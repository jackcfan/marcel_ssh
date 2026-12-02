//! 常驻文件管理 shell：线协议（[`protocol`]）+ 初始化脚本 + 运行时。
//!
//! 远端文件功能整体去 SFTP 化：元数据（列目录 / stat / mkdir / rename / rm / home）
//! 走每条连接一个常驻 `sh`。请求写一行 `marcel_<op> '<path>' … <id>`，回复以 NUL
//! 分帧、由 `__MARCEL_FS_BEGIN__:<id>` / `__MARCEL_FS_END__:<id>` 包裹。
//!
//! 运行时负责三件事：
//! - **启动探测**：起 `sh` → 写 `init.sh` → 10s 内等 READY；exec 被禁 / 命令被
//!   ForceCommand 替换 / 没响应分别给出可区分的中文错误。
//! - **失效与重试**：同一通道上一次只处理一个请求（15s 超时）。只读操作（list /
//!   stat / home）在通道失效或超时后重建重试一次；写操作（mkdir / mkdir_p /
//!   rename / rm）只有「请求没写出去」才重试，发出后失败一律报结果未知。
//! - **空闲回收**：与共享 SFTP 会话同一节奏（[`IDLE_EVICTION`]），不让远端长期挂着
//!   空闲 `sh` 进程和通道名额。

mod protocol;

pub(crate) use protocol::{
    parse_list, parse_ready, parse_stat, parse_text, parse_unit, request_line, take_reply, Dialect,
    FsErrorKind, ShellEntry, ShellStat, StatFlavor,
};

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::Mutex;

use super::session::SshConnection;
use super::sftp_shared::{Lease, Reap, SharedSlot, IDLE_EVICTION};
use super::shell_script::normalize_delete_target;
use super::shell_transfer::channel::{open_exec, ExecChannel, ExecEvent};
use crate::error::AppError;
use crate::ssh::connection::SshManager;

/// 启动就绪超时：起登录 shell 再起 `sh` 在慢网络上约 1s，10s 足够；再久说明对端
/// 根本没在跑我们写的脚本（堡垒机菜单 / internal-sftp 占着命令通道）。
const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);

/// 单次请求超时。补全、列表、mkdir 都是交互路径，慢到这个程度宁可作废通道。
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

/// 只保留启动输出的前这么多字节用于报错：远端可能刷出整份登录 banner 或脚本回显，
/// 全部塞进错误消息既没用又可能让一条错误变成几 MB。
const OUTPUT_SAMPLE: usize = 200;

/// 找 READY 时保留的输出窗口。READY 总在启动后不久，超过这个量说明对端不是我们的
/// 脚本（或者疯了），丢掉旧数据不会误伤识别。
const READY_SCAN_LIMIT: usize = 64 * 1024;

/// exec 被服务端拒绝时的统一文案。`shell_transfer` 的独占通道也要用它，
/// 保证「常驻 shell 起不来」和「单次传输被拒」对用户是同一句话。
pub(crate) const EXEC_DISABLED: &str = "当前服务器禁止命令通道（exec），文件功能不可用";
const NO_RESPONSE: &str =
    "当前服务器的命令通道没有响应（可能被替换为 internal-sftp 或堡垒机菜单）";
const MISSING_STAT: &str = "远端缺少 stat / find，无法列目录";

/// 常驻 shell 启动时整段写入 stdin 的初始化脚本。
///
/// 单独成文件而不是 Rust 字符串：脚本里大量 `\0` / 引号，原始字符串反而更难读；
/// `include_str!` 在编译期嵌入，桌面 / 移动两套构建拿到的是同一份。
///
/// **必须归一化换行**：`include_str!` 读的是文件原始字节，Windows 工作区在
/// `.gitattributes` 生效前（或用户手工改过）可能检出 CRLF；远端 `sh` 遇到
/// `then\r`、`out=$(...)\r` 会把 `\r` 当成命令的一部分，整份脚本静默失效。
pub(crate) fn init_script() -> &'static str {
    static NORMALISED: OnceLock<String> = OnceLock::new();
    NORMALISED
        .get_or_init(|| include_str!("init.sh").replace("\r\n", "\n"))
        .as_str()
}

/// `shell_fs` 对上层暴露的错误。
///
/// 三个变体分别对应三种处置方式：远端明确拒绝（可据此展示原因）、结果未知
/// （不能宣称成功）、文件功能整体不可用（与具体路径无关）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ShellFsError {
    /// 远端完整回复了 `E:<reason>`：通道本身正常。
    Rejected(FsErrorKind),
    /// 请求写出后通道失效 / 超时：操作可能已经生效，必须让用户刷新确认。
    OutcomeUnknown(String),
    /// 连文件管理 shell 都起不来 / 能力缺失：与单次操作无关。
    Unavailable(String),
}

impl ShellFsError {
    /// 渲染成用户可见的中文错误：`{action}失败：{path}：{原因}`。
    ///
    /// `path` 为空（如 `home`）时省略路径段，避免出现「失败：：」这样的标点。
    pub(crate) fn into_app(self, action: &str, path: &str) -> AppError {
        let prefix = action_context(action, path);
        match self {
            Self::Rejected(kind) => {
                AppError::Ssh(format!("{prefix}：{}", describe_kind(&kind)))
            }
            Self::OutcomeUnknown(detail) => {
                let suffix = if detail.is_empty() {
                    String::new()
                } else {
                    format!("（{detail}）")
                };
                AppError::Ssh(format!("{prefix}：结果未知，请刷新确认{suffix}"))
            }
            // Unavailable 的文案自身就是完整句子（例如「当前服务器禁止命令通道…」），
            // 再套「{action}失败：{path}」只会把全局故障说成单次操作失败。
            Self::Unavailable(message) => AppError::Ssh(message),
        }
    }
}

/// 「{action}失败：{path}」；`path` 为空（如 `home`）时省略路径段。
fn action_context(action: &str, path: &str) -> String {
    if path.is_empty() {
        format!("{action}失败")
    } else {
        format!("{action}失败：{path}")
    }
}

fn describe_kind(kind: &FsErrorKind) -> String {
    match kind {
        FsErrorKind::Missing => "目录不存在".into(),
        FsErrorKind::NotDir => "不是目录".into(),
        FsErrorKind::Denied => "没有权限".into(),
        FsErrorKind::Exists => "目标已存在".into(),
        FsErrorKind::MissingParent => "上级目录不存在".into(),
        FsErrorKind::CrossDevice => "不能跨文件系统操作".into(),
        FsErrorKind::IsDir => "目标是目录".into(),
        // 远端 stderr 原文（或协议解析失败的原因）已经足够具体。
        FsErrorKind::Failed(message) => message.clone(),
    }
}

/// 把 `AppError` 里的用户文案取出来（不想要 `SSH error: ` 前缀）。
fn error_text(error: AppError) -> String {
    match error {
        AppError::Ssh(message) => message,
        other => other.to_string(),
    }
}

/// 一次请求失败的原因：决定要不要换新 shell 重试。
#[derive(Debug)]
enum RequestError {
    /// 请求根本没写出去：任何操作都可以安全地换新通道重试。
    NotSent(String),
    /// 请求写出后通道失效 / 超时：只读可以重试，写操作结果未知。
    AfterSend(String),
}

/// [`roundtrip`] 的失败原因。
#[derive(Debug)]
enum RoundtripError {
    /// `send()` 报错：请求没有写进通道。
    NotSent(String),
    /// 通道在收到完整回复前关闭 / 远端拒绝。
    ChannelGone(String),
    /// 超时没有收到完整回复。
    TimedOut,
}

/// 常驻的文件管理 shell：一条 exec 通道上跑着的 `sh`。
///
/// 一次只处理一个请求（持锁跨越整个往返），所以响应与请求 id 天然一一对应，
/// 不需要处理并发请求的交错回复。
pub(crate) struct ShellFs {
    /// `Option` 只是为了失效 / Drop 时能把通道移出去关闭。
    channel: Mutex<Option<Box<dyn ExecChannel>>>,
    /// 请求 id 单调递增。通道重建时新实例从 1 重新开始，不会与旧数据混淆
    /// （旧通道已被丢弃）。
    next_id: AtomicU64,
    /// 启动探测出的远端能力组合。`stat=none` 时 list / stat 直接拒绝。
    dialect: Dialect,
}

impl ShellFs {
    /// 起一条常驻 shell 并完成启动探测。
    async fn start(ssh: &SshManager, session_id: &str) -> Result<Self, ShellFsError> {
        let mut channel = open_exec(ssh, session_id, "sh")
            .await
            .map_err(|error| ShellFsError::Unavailable(error_text(error)))?;
        let dialect = match start_over(&mut *channel, STARTUP_TIMEOUT).await {
            Ok(dialect) => dialect,
            Err(error) => {
                // 启动失败也不能把半开的通道留在会话上：exec 被拒 / 被 ForceCommand
                // 接管的通道可能还挂着远端进程，关掉后每次重试才是干净的开局。
                let _ = channel.send_eof().await;
                channel.close().await;
                return Err(error);
            }
        };
        Ok(Self::from_channel(channel, dialect))
    }

    fn from_channel(channel: Box<dyn ExecChannel>, dialect: Dialect) -> Self {
        Self {
            channel: Mutex::new(Some(channel)),
            next_id: AtomicU64::new(1),
            dialect,
        }
    }

    fn next_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    /// 在常驻 shell 上发一行请求并读回完整回复。
    ///
    /// 任何失败都会让本地通道引用作废（调用方随后作废槽位），因为超时后流里可能
    /// 残留迟到的回复，无法低成本重新同步。
    async fn request(&self, line: &str, id: u64) -> Result<Vec<u8>, RequestError> {
        let mut guard = self.channel.lock().await;
        let Some(channel) = guard.as_mut() else {
            return Err(RequestError::NotSent("文件管理 shell 已关闭".into()));
        };
        let result = roundtrip(&mut **channel, line, id, REQUEST_TIMEOUT).await;
        if result.is_err() {
            if let Some(mut dead) = guard.take() {
                dead.close().await;
            }
        }
        result.map_err(|error| match error {
            RoundtripError::NotSent(detail) => RequestError::NotSent(detail),
            RoundtripError::ChannelGone(detail) => RequestError::AfterSend(detail),
            RoundtripError::TimedOut => {
                RequestError::AfterSend(format!("请求超时（{} 秒）", REQUEST_TIMEOUT.as_secs()))
            }
        })
    }
}

impl Drop for ShellFs {
    /// 回收 / 作废时关掉通道：远端 `sh` 读到 EOF 退出，不在服务器上留空闲进程。
    fn drop(&mut self) {
        let Some(mut channel) = self.channel.get_mut().take() else {
            return;
        };
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                let _ = channel.send_eof().await;
                channel.close().await;
            });
        }
    }
}

/// 启动探测：写入 `init.sh`，等 READY 行并解析出方言。
///
/// 拆成接收 `&mut dyn ExecChannel` 的独立函数，假通道才能在 Windows 上覆盖三种
/// 失败分类（exec 被拒 / 命令被替换 / 无响应）。
async fn start_over(
    ch: &mut dyn ExecChannel,
    timeout: Duration,
) -> Result<Dialect, ShellFsError> {
    ch.send(init_script().as_bytes())
        .await
        .map_err(|e| ShellFsError::Unavailable(format!("初始化文件管理 shell 失败：{e}")))?;

    let wait = async {
        let mut scan = Vec::new();
        let mut head = Vec::new();
        loop {
            match ch.recv().await {
                Some(ExecEvent::Stdout(data)) => {
                    if head.len() < OUTPUT_SAMPLE {
                        let take = data.len().min(OUTPUT_SAMPLE - head.len());
                        head.extend_from_slice(&data[..take]);
                    }
                    scan.extend_from_slice(&data);
                    if scan.len() > READY_SCAN_LIMIT {
                        scan.drain(..scan.len() - READY_SCAN_LIMIT);
                    }
                    if let Some(dialect) = parse_ready(&scan) {
                        return Ok(dialect);
                    }
                }
                // exec 请求被 sshd 明确拒绝（ChannelMsg::Failure）。
                Some(ExecEvent::Rejected) => {
                    return Err(ShellFsError::Unavailable(EXEC_DISABLED.into()))
                }
                // 进程已结束还没等到 READY：命令通道被 ForceCommand / 堡垒机接管，
                // 或远端缺 sh。把已收到的输出给用户，便于自行判断。
                Some(ExecEvent::Eof) | Some(ExecEvent::Closed) | Some(ExecEvent::Exit(_))
                | None => {
                    return Err(ShellFsError::Unavailable(format!(
                        "远端没有执行文件管理 shell（可能被 ForceCommand / 堡垒机替换，或缺少 sh）：{}",
                        String::from_utf8_lossy(&head)
                    )))
                }
                // 初始化脚本的 stderr 没有价值（脚本本身 `exec 2>/dev/null`）。
                Some(ExecEvent::Stderr(_)) => {}
            }
        }
    };

    match tokio::time::timeout(timeout, wait).await {
        Ok(result) => result,
        Err(_) => Err(ShellFsError::Unavailable(NO_RESPONSE.into())),
    }
}

/// 在一条通道上发一个请求并读回第 `id` 个完整回复。
///
/// 拆出来是为了让假通道能直接驱动它（超时、通道消失、正常回复），不必经过
/// `SshManager`。
async fn roundtrip(
    ch: &mut dyn ExecChannel,
    line: &str,
    id: u64,
    timeout: Duration,
) -> Result<Vec<u8>, RoundtripError> {
    ch.send(line.as_bytes())
        .await
        .map_err(RoundtripError::NotSent)?;

    let read = async {
        let mut buf = Vec::new();
        loop {
            match ch.recv().await {
                Some(ExecEvent::Stdout(data)) => {
                    buf.extend_from_slice(&data);
                    if let Some(reply) = take_reply(&buf, id) {
                        return Ok(reply.to_vec());
                    }
                }
                Some(ExecEvent::Rejected) => {
                    return Err(RoundtripError::ChannelGone("远端拒绝文件管理 shell".into()))
                }
                Some(ExecEvent::Eof) | Some(ExecEvent::Closed) | None => {
                    return Err(RoundtripError::ChannelGone("文件管理 shell 已退出".into()))
                }
                // stderr / 退出码 / 其它控制消息与回复内容无关。
                Some(ExecEvent::Stderr(_)) | Some(ExecEvent::Exit(_)) => {}
            }
        }
    };

    match tokio::time::timeout(timeout, read).await {
        Ok(result) => result,
        Err(_) => Err(RoundtripError::TimedOut),
    }
}

/// 常驻 shell 的宿主：生产是某条 [`SshConnection`] 的槽位，测试是可注入的假通道。
///
/// 抽出这一步是因为「重建 shell」需要 `SshManager` + 会话 id，而重试策略本身
/// 与连接无关；假宿主让 Windows CI 也能覆盖重试路径。
#[async_trait]
trait ShellHost {
    async fn acquire(&self) -> Result<Lease<ShellFs>, ShellFsError>;
    async fn invalidate(&self, epoch: u64);
}

/// 生产宿主：连接上的 `shell_fs` 槽位。
struct ConnectionHost<'a> {
    ssh: &'a SshManager,
    conn: Arc<SshConnection>,
}

impl<'a> ConnectionHost<'a> {
    async fn new(ssh: &'a SshManager, session_id: &str) -> Result<Self, ShellFsError> {
        let conn = ssh
            .get_connection(session_id)
            .await
            .ok_or_else(|| ShellFsError::Unavailable(format!("会话不存在：{session_id}")))?;
        Ok(Self { ssh, conn })
    }
}

#[async_trait]
impl ShellHost for ConnectionHost<'_> {
    async fn acquire(&self) -> Result<Lease<ShellFs>, ShellFsError> {
        let conn = self.conn.clone();
        let lease = self
            .conn
            .shell_fs
            .get_or_create(|| ShellFs::start(self.ssh, &conn.id))
            .await?;
        if lease.created {
            spawn_reaper(&conn, lease.epoch);
        }
        Ok(lease)
    }

    async fn invalidate(&self, epoch: u64) {
        self.conn.shell_fs.invalidate(epoch).await;
    }
}

/// 只读操作的公共流程：取 shell → 检查能力 → 发请求 → 解析。
///
/// 通道失效 / 超时（两类都是 [`RequestError`]）都重建重试一次：只读操作不改变
/// 远端状态，重放无副作用。
async fn run_read<H, T, L, P>(
    host: &H,
    line_for: L,
    parse: P,
    require_stat: bool,
    action: &str,
    path: &str,
) -> Result<T, ShellFsError>
where
    H: ShellHost + ?Sized,
    L: Fn(u64) -> String,
    P: Fn(&[u8]) -> Result<T, FsErrorKind>,
{
    let mut retried = false;
    loop {
        let lease = host.acquire().await?;
        // stat=none 时连普通目录都列不出：与其返回空列表（会被误读成空目录），
        // 不如明确报能力缺失。home / mkdir 等不依赖 stat，照常可用。
        if require_stat && lease.value.dialect.stat == StatFlavor::None {
            return Err(ShellFsError::Unavailable(MISSING_STAT.into()));
        }
        let id = lease.value.next_id();
        let line = line_for(id);
        match lease.value.request(&line, id).await {
            Ok(reply) => return parse(&reply).map_err(ShellFsError::Rejected),
            Err(error) => {
                host.invalidate(lease.epoch).await;
                let detail = match error {
                    RequestError::NotSent(detail) | RequestError::AfterSend(detail) => detail,
                };
                if !retried {
                    log::info!("文件管理 shell 请求失败（{detail}），重建后重试一次：{action} {path}");
                    retried = true;
                    continue;
                }
                return Err(ShellFsError::Unavailable(format!(
                    "{}：文件管理 shell 不可用（{detail}）",
                    action_context(action, path)
                )));
            }
        }
    }
}

/// 写操作的公共流程。
///
/// 只有「请求没写出去」（`send()` 报错）才安全重试一次；写出后通道失效或超时时，
/// `mkdir` / `mv` / `rm` 可能已经在远端生效，重放会造成误报甚至重复操作，所以
/// 统一报 [`ShellFsError::OutcomeUnknown`]，由用户刷新确认。
async fn run_write<H, L, P>(
    host: &H,
    line_for: L,
    parse: P,
    action: &str,
    path: &str,
) -> Result<(), ShellFsError>
where
    H: ShellHost + ?Sized,
    L: Fn(u64) -> String,
    P: Fn(&[u8]) -> Result<(), FsErrorKind>,
{
    let mut retried = false;
    loop {
        let lease = host.acquire().await?;
        let id = lease.value.next_id();
        let line = line_for(id);
        match lease.value.request(&line, id).await {
            Ok(reply) => return parse(&reply).map_err(ShellFsError::Rejected),
            Err(RequestError::NotSent(detail)) if !retried => {
                host.invalidate(lease.epoch).await;
                log::info!("文件管理 shell 未收到请求（{detail}），重建后重试一次：{action} {path}");
                retried = true;
            }
            Err(error) => {
                host.invalidate(lease.epoch).await;
                return Err(match error {
                    RequestError::NotSent(detail) => ShellFsError::Unavailable(format!(
                        "{}：文件管理 shell 不可用（{detail}）",
                        action_context(action, path)
                    )),
                    RequestError::AfterSend(detail) => ShellFsError::OutcomeUnknown(detail),
                });
            }
        }
    }
}

/// 以 shell 视角列出远端目录。
pub(crate) async fn list(
    ssh: &SshManager,
    session_id: &str,
    dir: &str,
) -> Result<Vec<ShellEntry>, ShellFsError> {
    let host = ConnectionHost::new(ssh, session_id).await?;
    run_read(
        &host,
        |id| request_line("ls", &[dir], id),
        parse_list,
        true,
        "列出目录",
        dir,
    )
    .await
}

/// 读取单个路径的元数据（跟随符号链接，与 SFTP `metadata` 语义一致）。
pub(crate) async fn stat(
    ssh: &SshManager,
    session_id: &str,
    path: &str,
) -> Result<ShellStat, ShellFsError> {
    let host = ConnectionHost::new(ssh, session_id).await?;
    run_read(
        &host,
        |id| request_line("stat", &[path], id),
        parse_stat,
        true,
        "读取文件信息",
        path,
    )
    .await
}

/// 创建单个目录；目标已存在时返回 `Rejected(Exists)`。
pub(crate) async fn mkdir(
    ssh: &SshManager,
    session_id: &str,
    path: &str,
) -> Result<(), ShellFsError> {
    let host = ConnectionHost::new(ssh, session_id).await?;
    run_write(
        &host,
        |id| request_line("mkdir", &[path], id),
        parse_unit,
        "创建目录",
        path,
    )
    .await
}

/// 递归创建目录（`mkdir -p` 语义，已存在视为成功）。
pub(crate) async fn mkdir_p(
    ssh: &SshManager,
    session_id: &str,
    path: &str,
) -> Result<(), ShellFsError> {
    let host = ConnectionHost::new(ssh, session_id).await?;
    run_write(
        &host,
        |id| request_line("mkdirp", &[path], id),
        parse_unit,
        "创建目录",
        path,
    )
    .await
}

/// 重命名 / 移动；目标已存在时拒绝（与 OpenSSH SFTP `rename` 一致）。
///
/// 跨文件系统返回 `Rejected(CrossDevice)`，调用方据此改走独占长通道的 `mv`。
pub(crate) async fn rename(
    ssh: &SshManager,
    session_id: &str,
    old: &str,
    new: &str,
) -> Result<(), ShellFsError> {
    let host = ConnectionHost::new(ssh, session_id).await?;
    let described = format!("{old} → {new}");
    run_write(
        &host,
        |id| request_line("rename", &[old, new], id),
        parse_unit,
        "重命名",
        &described,
    )
    .await
}

/// 短删除的种类：普通文件（`rm -f`）或空目录（`rmdir`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShortRemove {
    File,
    EmptyDir,
}

impl ShortRemove {
    fn protocol_kind(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::EmptyDir => "dir",
        }
    }
}

/// 删除一个文件或空目录；非空目录会由远端 `rmdir` 报错。
///
/// 删除目标先经 [`normalize_delete_target`]：去掉尾部 `/`（否则 `rm` 对符号链接的
/// 语义会变）并拒绝根目录。
pub(crate) async fn remove_short(
    ssh: &SshManager,
    session_id: &str,
    path: &str,
    kind: ShortRemove,
) -> Result<(), ShellFsError> {
    let target = normalize_delete_target(path)
        .map_err(|error| ShellFsError::Rejected(FsErrorKind::Failed(error_text(error))))?;
    let host = ConnectionHost::new(ssh, session_id).await?;
    run_write(
        &host,
        |id| request_line("rm", &[target.as_str(), kind.protocol_kind()], id),
        parse_unit,
        "删除",
        &target,
    )
    .await
}

/// 远端登录用户的家目录（`cd && pwd -P`，回退 `$HOME`）。
pub(crate) async fn home(ssh: &SshManager, session_id: &str) -> Result<String, ShellFsError> {
    let host = ConnectionHost::new(ssh, session_id).await?;
    run_read(
        &host,
        |id| request_line("home", &[], id),
        parse_text,
        false,
        "获取家目录",
        "",
    )
    .await
}

/// 空闲回收：与共享 SFTP 会话同一节奏，闲置超过 [`IDLE_EVICTION`] 就关掉。
fn spawn_reaper(conn: &Arc<SshConnection>, epoch: u64) {
    let weak = Arc::downgrade(conn);
    tokio::spawn(async move {
        let mut wait = IDLE_EVICTION;
        loop {
            tokio::time::sleep(wait).await;
            let Some(conn) = weak.upgrade() else { return };
            match conn.shell_fs.reap(epoch, IDLE_EVICTION).await {
                Reap::Gone => return,
                Reap::Wait(next) => wait = next,
            }
        }
    });
}

/// 在本机 `sh` 上真实跑一遍协议。Windows 上没有 `sh`，整组测试按平台门控；
/// 真实 sh 测试需在 unix 环境手动执行（CI 只在 Windows 上跑）。
#[cfg(unix)]
#[cfg(test)]
mod real_sh_tests {
    use std::io::{Read, Write};
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};

    /// `Lister` 没有从 `shell_fs` 再导出（非测试构建用不到），与兄弟 `tests` 模块
    /// 一样直接从 `protocol` 取，避免 `#[cfg(unix)]` 目标在这行上编译失败。
    use super::protocol::Lister;
    use super::*;

    /// 起一个本机 `sh`，先写 `prelude`（测试用覆盖变量），再写初始化脚本与请求，
    /// 关闭 stdin 后读完 stdout。返回整个输出缓冲，调用方按 id 逐个 `take_reply`。
    fn run_sh(prelude: &str, requests: &[String]) -> Vec<u8> {
        let mut child = Command::new("sh")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        {
            let stdin = child.stdin.as_mut().unwrap();
            if !prelude.is_empty() {
                stdin.write_all(prelude.as_bytes()).unwrap();
            }
            stdin.write_all(init_script().as_bytes()).unwrap();
            for line in requests {
                stdin.write_all(line.as_bytes()).unwrap();
            }
        }
        drop(child.stdin.take());
        let mut out = Vec::new();
        child.stdout.take().unwrap().read_to_end(&mut out).unwrap();
        child.wait().unwrap();
        out
    }

    fn tmpdir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("marcel-fs-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 路径转成请求行参数用的 `String`（测试目录都在 UTF-8 下）。
    fn s(p: &Path) -> String {
        p.to_str().unwrap().to_string()
    }

    #[test]
    fn real_sh_ready_and_basic_ops() {
        let dir = tmpdir("basic");
        let mkdir_target = dir.join("a");
        let src = dir.join("src");
        let existed = dir.join("existed");
        let empty = dir.join("empty");
        let missing_parent = dir.join("no-such-parent").join("x");
        std::fs::write(&src, b"x").unwrap();
        std::fs::write(&existed, b"y").unwrap();
        std::fs::create_dir_all(&empty).unwrap();

        let a = s(&mkdir_target);
        let src = s(&src);
        let existed = s(&existed);
        let empty = s(&empty);
        let missing_parent = s(&missing_parent);
        let requests = vec![
            request_line("mkdir", &[a.as_str()], 1),
            request_line("mkdir", &[a.as_str()], 2),
            request_line("mkdir", &[missing_parent.as_str()], 3),
            request_line("rename", &[src.as_str(), existed.as_str()], 4),
            request_line("rm", &[src.as_str(), "file"], 5),
            request_line("rm", &[empty.as_str(), "dir"], 6),
            request_line("home", &[], 7),
        ];
        let out = run_sh("", &requests);

        assert!(parse_ready(&out).is_some(), "READY 行无法解析");
        assert_eq!(parse_unit(take_reply(&out, 1).unwrap()), Ok(()));
        assert_eq!(
            parse_unit(take_reply(&out, 2).unwrap()),
            Err(FsErrorKind::Exists)
        );
        assert_eq!(
            parse_unit(take_reply(&out, 3).unwrap()),
            Err(FsErrorKind::MissingParent)
        );
        assert_eq!(
            parse_unit(take_reply(&out, 4).unwrap()),
            Err(FsErrorKind::Exists)
        );
        assert_eq!(parse_unit(take_reply(&out, 5).unwrap()), Ok(()));
        assert_eq!(parse_unit(take_reply(&out, 6).unwrap()), Ok(()));
        let home = parse_text(take_reply(&out, 7).unwrap()).unwrap();
        assert!(!home.is_empty());

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ls_reports_symlinks_and_dangling_links() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tmpdir("links");
        let sub = dir.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::os::unix::fs::symlink(&sub, dir.join("link")).unwrap();
        std::os::unix::fs::symlink(dir.join("nowhere"), dir.join("dead")).unwrap();
        let f = dir.join("f");
        std::fs::write(&f, b"0123456789").unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o640)).unwrap();

        let dir_s = s(&dir);
        let out = run_sh("", &[request_line("ls", &[dir_s.as_str()], 1)]);
        let entries = parse_list(take_reply(&out, 1).unwrap()).unwrap();
        let get = |name: &str| {
            entries
                .iter()
                .find(|e| e.name == name)
                .unwrap_or_else(|| panic!("列表里没有 {name}：{entries:?}"))
        };

        let sub = get("sub");
        assert!(sub.is_dir && !sub.is_file && !sub.is_symlink, "{sub:?}");
        // 指向目录的符号链接：同时是 dir 与 symlink，类型位取 lstat 的链接类型。
        let link = get("link");
        assert!(link.is_dir && link.is_symlink && !link.is_file, "{link:?}");
        assert_eq!(link.mode & 0o170000, 0o120000, "{link:?}");
        // 悬空链接既不是 dir 也不是 file，但必须留在列表里。
        let dead = get("dead");
        assert!(!dead.is_dir && !dead.is_file && dead.is_symlink, "{dead:?}");
        let f = get("f");
        assert_eq!(f.mode, 0o100640, "{f:?}");
        assert!(f.is_file && !f.is_symlink, "{f:?}");
        assert_eq!(f.size, 10, "{f:?}");

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ls_follows_symlinked_directory_start_point() {
        let dir = tmpdir("symlink-root");
        let target = dir.join("target");
        std::fs::create_dir_all(target.join("inner")).unwrap();
        std::fs::write(target.join("f"), b"x").unwrap();
        // 起始点是链接：部分 find 版本（findutils 4.9 实测）不加 -H 会直接返回空列表。
        std::os::unix::fs::symlink(&target, dir.join("root")).unwrap();
        // 目标里再放一个指向目录的链接：遍历中遇到的链接不能被跟随，仍按链接报告。
        std::os::unix::fs::symlink(target.join("inner"), target.join("dirlink")).unwrap();
        let root = s(&dir.join("root"));

        // 默认方言（GNU 主机上是 find）与强制 POSIX 回退都必须进入链接起始点。
        for prelude in ["", "marcel_lister=posix\n"] {
            let out = run_sh(prelude, &[request_line("ls", &[root.as_str()], 1)]);
            let entries = parse_list(take_reply(&out, 1).unwrap()).unwrap();
            let mut names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
            names.sort_unstable();
            assert_eq!(names, ["dirlink", "f", "inner"], "prelude={prelude:?}");

            let dirlink = entries.iter().find(|e| e.name == "dirlink").unwrap();
            // %y 取 lstat 类型（链接），%Y 取跟随后的类型（目录），语义与普通目录内列举一致。
            assert!(
                dirlink.is_symlink && dirlink.is_dir && !dirlink.is_file,
                "prelude={prelude:?}: {dirlink:?}"
            );
            assert_eq!(dirlink.mode & 0o170000, 0o120000, "{dirlink:?}");
        }

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn real_sh_handles_hostile_names() {
        let dir = tmpdir("hostile");
        let names = ["it's", "多\n行", "100%", "a\\b"];
        for name in names {
            std::fs::write(dir.join(name), b"x").unwrap();
        }

        let dir_s = s(&dir);
        let mut requests = vec![request_line("ls", &[dir_s.as_str()], 1)];
        for (i, name) in names.iter().enumerate() {
            let path = s(&dir.join(name));
            requests.push(request_line("stat", &[path.as_str()], i as u64 + 2));
        }
        let out = run_sh("", &requests);

        let entries = parse_list(take_reply(&out, 1).unwrap()).unwrap();
        let mut got: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        got.sort_unstable();
        let mut want: Vec<&str> = names.to_vec();
        want.sort_unstable();
        assert_eq!(got, want);

        for (i, name) in names.iter().enumerate() {
            let id = i as u64 + 2;
            let stat = parse_stat(take_reply(&out, id).unwrap())
                .unwrap_or_else(|e| panic!("stat {name:?} 失败：{e:?}"));
            assert!(stat.is_file, "{name:?}: {stat:?}");
        }

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn posix_lister_handles_large_directory() {
        let dir = tmpdir("large");
        for i in 0..3000u64 {
            std::fs::write(
                dir.join(format!("f{i:04}")),
                vec![b'x'; (i % 7 + 1) as usize],
            )
            .unwrap();
        }
        let dir_s = s(&dir);

        // 在 init 之前设置 marcel_lister=posix，强制走 POSIX 回退（GNU 主机上也能验证）。
        let started = std::time::Instant::now();
        let out = run_sh(
            "marcel_lister=posix\n",
            &[request_line("ls", &[dir_s.as_str()], 1)],
        );
        let elapsed = started.elapsed();
        assert_eq!(parse_ready(&out).unwrap().lister, Lister::Posix);
        let entries = parse_list(take_reply(&out, 1).unwrap()).unwrap();
        assert_eq!(entries.len(), 3000);
        assert!(
            elapsed < std::time::Duration::from_secs(15),
            "POSIX 列举 3000 个文件耗时 {elapsed:?}"
        );

        // 本机能用 GNU find 时，两套 lister 的 size / mode 必须一致。
        let out = run_sh("", &[request_line("ls", &[dir_s.as_str()], 1)]);
        if parse_ready(&out).unwrap().lister == Lister::GnuFind {
            let gnu = parse_list(take_reply(&out, 1).unwrap()).unwrap();
            let key = |v: &[ShellEntry]| {
                let mut rows: Vec<(String, u64, u32)> =
                    v.iter().map(|e| (e.name.clone(), e.size, e.mode)).collect();
                rows.sort_unstable();
                rows
            };
            assert_eq!(key(&entries), key(&gnu));
        }

        std::fs::remove_dir_all(&dir).unwrap();
    }
}

/// 运行时的假通道测试：不依赖真实 SSH（Windows CI 也覆盖启动分类、重试与超时）。
#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::time::Duration;

    use async_trait::async_trait;
    use tokio::sync::Mutex;

    use super::protocol::Lister;
    use super::*;
    use crate::ssh::shell_transfer::FakeExec;

    fn dialect() -> Dialect {
        Dialect {
            lister: Lister::GnuFind,
            stat: StatFlavor::Gnu,
        }
    }

    fn shell(events: Vec<ExecEvent>) -> ShellFs {
        ShellFs::from_channel(Box::new(FakeExec::new(events)), dialect())
    }

    /// 包一层 BEGIN / END 标记，模拟 init.sh 的一条完整回复。
    fn wrapped(id: u64, body: &str) -> Vec<u8> {
        format!("__MARCEL_FS_BEGIN__:{id}\0{body}__MARCEL_FS_END__:{id}\0").into_bytes()
    }

    fn list_reply(id: u64) -> Vec<u8> {
        wrapped(id, "d\0d\x004096\x00755\x001700000000\0bin\0")
    }

    /// 按顺序发放预置的常驻 shell；槽位语义（复用 / 失效）与生产一致。
    struct FakeHost {
        slot: SharedSlot<ShellFs>,
        queued: Mutex<VecDeque<ShellFs>>,
    }

    impl FakeHost {
        fn new(shells: Vec<ShellFs>) -> Self {
            Self {
                slot: SharedSlot::new(),
                queued: Mutex::new(shells.into()),
            }
        }

        async fn remaining(&self) -> usize {
            self.queued.lock().await.len()
        }
    }

    #[async_trait]
    impl ShellHost for FakeHost {
        async fn acquire(&self) -> Result<Lease<ShellFs>, ShellFsError> {
            self.slot
                .get_or_create(|| async {
                    self.queued.lock().await.pop_front().ok_or_else(|| {
                        ShellFsError::Unavailable("测试里没有更多假通道".into())
                    })
                })
                .await
        }

        async fn invalidate(&self, epoch: u64) {
            self.slot.invalidate(epoch).await;
        }
    }

    /// 写入就失败的通道：模拟「请求还没发出去，通道已经死了」。
    struct FailSend;

    #[async_trait]
    impl ExecChannel for FailSend {
        async fn send(&mut self, _data: &[u8]) -> Result<(), String> {
            Err("channel closed".into())
        }
        async fn send_eof(&mut self) -> Result<(), String> {
            Ok(())
        }
        async fn recv(&mut self) -> Option<ExecEvent> {
            None
        }
        async fn close(&mut self) {}
    }

    #[tokio::test(start_paused = true)]
    async fn start_classifies_rejected_exec() {
        let mut fake = FakeExec::new(vec![ExecEvent::Rejected]);
        let error = start_over(&mut fake, STARTUP_TIMEOUT).await.unwrap_err();
        let ShellFsError::Unavailable(message) = error else {
            panic!("应归类为 Unavailable：{error:?}");
        };
        assert!(message.contains("禁止命令通道"), "{message}");
    }

    #[tokio::test(start_paused = true)]
    async fn start_classifies_replaced_command() {
        let mut fake = FakeExec::new(vec![
            ExecEvent::Stdout("Welcome to JumpServer\r\n".into()),
            ExecEvent::Closed,
        ]);
        let error = start_over(&mut fake, STARTUP_TIMEOUT).await.unwrap_err();
        let ShellFsError::Unavailable(message) = error else {
            panic!("应归类为 Unavailable：{error:?}");
        };
        assert!(
            message.contains("可能被 ForceCommand / 堡垒机替换"),
            "{message}"
        );
        assert!(message.contains("Welcome"), "{message}");
    }

    #[tokio::test(start_paused = true)]
    async fn replaced_command_message_keeps_first_200_bytes() {
        let mut fake = FakeExec::new(vec![
            ExecEvent::Stdout(vec![b'x'; 300]),
            ExecEvent::Closed,
        ]);
        let error = start_over(&mut fake, STARTUP_TIMEOUT).await.unwrap_err();
        let ShellFsError::Unavailable(message) = error else {
            panic!("应归类为 Unavailable：{error:?}");
        };
        assert_eq!(message.matches('x').count(), 200, "{message}");
    }

    #[tokio::test(start_paused = true)]
    async fn start_times_out_without_ready() {
        let mut fake = FakeExec::stalling();
        let started = tokio::time::Instant::now();
        let error = start_over(&mut fake, STARTUP_TIMEOUT).await.unwrap_err();
        let elapsed = started.elapsed();
        let ShellFsError::Unavailable(message) = error else {
            panic!("应归类为 Unavailable：{error:?}");
        };
        assert!(message.contains("没有响应"), "{message}");
        assert!(
            elapsed <= Duration::from_secs(11),
            "虚拟耗时应在 10 秒左右，实际 {elapsed:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn roundtrip_times_out_without_a_reply() {
        let mut fake = FakeExec::stalling();
        let error = roundtrip(&mut fake, "marcel_home 1\n", 1, REQUEST_TIMEOUT)
            .await
            .unwrap_err();
        assert!(matches!(error, RoundtripError::TimedOut), "{error:?}");
    }

    #[tokio::test]
    async fn rejected_reply_maps_to_the_protocol_error_kind() {
        let host = FakeHost::new(vec![shell(vec![ExecEvent::Stdout(wrapped(1, "E:denied\0"))])]);
        let error = run_read(
            &host,
            |id| request_line("ls", &["/root"], id),
            parse_list,
            true,
            "列出目录",
            "/root",
        )
        .await
        .unwrap_err();
        assert!(
            matches!(error, ShellFsError::Rejected(FsErrorKind::Denied)),
            "{error:?}"
        );
        assert_eq!(host.remaining().await, 0, "服务器正常拒绝不应重建通道");
    }

    #[tokio::test]
    async fn readonly_request_retries_once_after_channel_gone() {
        // 第一个通道：请求写出后立即关闭（recv 直接返回 None）。
        let host = FakeHost::new(vec![
            shell(Vec::new()),
            shell(vec![ExecEvent::Stdout(list_reply(1))]),
        ]);
        let entries = run_read(
            &host,
            |id| request_line("ls", &["/"], id),
            parse_list,
            true,
            "列出目录",
            "/",
        )
        .await
        .expect("只读操作应在重建通道后重试成功");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "bin");
        assert_eq!(host.remaining().await, 0);
    }

    #[tokio::test]
    async fn write_request_after_send_reports_unknown() {
        let host = FakeHost::new(vec![
            shell(Vec::new()),
            shell(vec![ExecEvent::Stdout(wrapped(1, "OK\0"))]),
        ]);
        let error = run_write(
            &host,
            |id| request_line("mkdir", &["/x"], id),
            parse_unit,
            "创建目录",
            "/x",
        )
        .await
        .unwrap_err();
        assert!(matches!(error, ShellFsError::OutcomeUnknown(_)), "{error:?}");
        assert_eq!(host.remaining().await, 1, "写操作发出后失败不许重试");
    }

    #[tokio::test]
    async fn write_request_retries_when_never_sent() {
        let host = FakeHost::new(vec![
            ShellFs::from_channel(Box::new(FailSend), dialect()),
            shell(vec![ExecEvent::Stdout(wrapped(1, "OK\0"))]),
        ]);
        run_write(
            &host,
            |id| request_line("mkdir", &["/x"], id),
            parse_unit,
            "创建目录",
            "/x",
        )
        .await
        .expect("请求没写出去时写操作也可以安全重试");
        assert_eq!(host.remaining().await, 0);
    }

    #[tokio::test]
    async fn missing_stat_blocks_list_and_stat() {
        let host = FakeHost::new(vec![ShellFs::from_channel(
            Box::new(FakeExec::new(Vec::new())),
            Dialect {
                lister: Lister::Posix,
                stat: StatFlavor::None,
            },
        )]);
        let error = run_read(
            &host,
            |id| request_line("ls", &["/"], id),
            parse_list,
            true,
            "列出目录",
            "/",
        )
        .await
        .unwrap_err();
        assert!(
            matches!(&error, ShellFsError::Unavailable(m) if m.contains("缺少 stat")),
            "{error:?}"
        );
    }

    /// 回归：`include_str!` 读到 CRLF 时远端 `sh` 会整份失效，写入前必须归一化。
    #[test]
    fn init_script_has_no_carriage_returns() {
        assert!(!init_script().contains('\r'));
    }

    #[test]
    fn into_app_renders_chinese_context() {
        let message = ShellFsError::Rejected(FsErrorKind::Denied)
            .into_app("创建目录", "/a")
            .to_string();
        assert!(message.contains("创建目录失败：/a：没有权限"), "{message}");

        let message = ShellFsError::OutcomeUnknown("连接中断".into())
            .into_app("重命名", "/b")
            .to_string();
        assert!(message.contains("重命名失败：/b：结果未知，请刷新确认"), "{message}");

        let message = ShellFsError::Unavailable("禁止命令通道".into())
            .into_app("列出目录", "/c")
            .to_string();
        assert!(message.contains("禁止命令通道"), "{message}");
    }
}
