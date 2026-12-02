//! 远端文件正文的独占 exec 通道传输（去 SFTP 化的数据面）。
//!
//! **为什么独占一条通道**：文件正文与元数据请求彼此独立。元数据走每条连接一个
//! 常驻 `sh`（`shell_fs`），正文传输每次现开一条 exec 通道跑 `cat` / 上传 wrapper，
//! 互不挤占；传输结束随即关闭通道，远端不会留下长期空闲进程。
//!
//! 本任务只落地下载（`cat` → 本地 sink）。上传 / 长任务在后续任务接入同一组
//! [`ExecChannel`] 抽象。
//!
//! **成功判据**：写入字节数必须等于调用方先 `stat` 得到的 `total`，**并且**收到
//! `Exit(0)`。两者缺一都不算成功——少了字节说明连接中断，多了字节说明源文件在
//! 传输中被追加（活跃日志），都不能把半截 / 变化中的内容当成完整文件交付。

// `pub(crate)`：Task 4 的 `shell_fs` 要直接引用 `RusshExec` / `FakeExec` 驱动
// 常驻 shell 的启动与重试，从 `shell_transfer::channel` 取比再加一层 re-export 清晰。
pub(crate) mod channel;

#[cfg(test)]
pub(crate) use channel::FakeExec;
pub(crate) use channel::{open_exec, ExecChannel, ExecEvent, SendOrRecv};

use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::watch;

use crate::error::AppError;
use crate::ssh::connection::SshManager;
use crate::ssh::shell_fs::{self, ShellStat};
use crate::ssh::shell_script::{decode_arg, normalize_delete_target, octal_arg, sh_command};

/// 传输「无数据进展」超时：120 秒收不到任何 stdout 就判定停滞。
///
/// 与现有 SFTP 传输的 120s 语义对齐：连接还活着但远端不再产出数据（挂起的
/// `cat`、被暂停的程序、走味的堡垒机会话）时，不能无限等下去。
const STALL_TIMEOUT: Duration = Duration::from_secs(120);

/// 收到 `ExitStatus` 后为尾部 stderr 留的收尾窗口。
///
/// 有的服务端发完 `exit-status` 就延迟甚至省略 `close`：成功判据是「字节数
/// 正确 + 退出码 0」，不是「等到 Closed」。给 stderr 300ms 收尾后立即判定，
/// 避免一次完整下载被 120 秒停滞超时误杀。
const EXIT_DRAIN: Duration = Duration::from_millis(300);

/// 远端长任务（递归删除 / 压缩解压）的显式超时。与现有 `REMOTE_TASK_TIMEOUT` 同值，
/// 后续任务会把那里改为引用这里。
pub(crate) const LONG_TASK_TIMEOUT: Duration = Duration::from_secs(1800);

/// stderr 只保留最后约 2 KB 用于报错：远端可能刷出大量诊断输出，完整保存既没有
/// 意义，也可能让一条错误消息变成几 MB。
const STDERR_TAIL_LIMIT: usize = 2048;

/// 拼出下载命令：把路径解码进 `$p` 后 `exec cat -- "$p"`。
///
/// 路径经 [`octal_arg`] 编码后作为位置参数传入，登录 shell（可能是 csh / fish）
/// 只会看到反斜杠和数字；真正解引用发生在 `sh -c` 里。
fn download_command(remote_path: &str) -> String {
    let script = format!("{}exec cat -- \"$p\";", decode_arg("p", 1));
    sh_command(&script, &[octal_arg(remote_path)])
}

/// 把新到的 stderr 追加进尾部缓冲，只保留最后 [`STDERR_TAIL_LIMIT`] 字节。
// `channel::RusshExec::send_or_recv` 也要在发送期间累积 stderr，故放行到子模块。
pub(super) fn push_stderr_tail(buf: &mut Vec<u8>, chunk: &[u8]) {
    buf.extend_from_slice(chunk);
    if buf.len() > STDERR_TAIL_LIMIT {
        buf.drain(..buf.len() - STDERR_TAIL_LIMIT);
    }
}

/// 中止传输并释放通道：尽力发 eof（让远端 `cat` 读到 EOF 退出）再 close。
///
/// **不能只靠 drop**：russh 0.60 的 `Channel` 没有 `Drop` 实现（`ChannelCloseOnDrop`
/// 只被 `into_stream()` 使用），直接丢下 `RusshExec` 既不会关通道、也不会通知远端，
/// `cat` 会一直挂到这个 SSH 会话结束。所有中途退出路径都必须显式走这里。
async fn close_quietly(ch: &mut dyn ExecChannel) {
    let _ = ch.send_eof().await;
    ch.close().await;
}

/// 取消收尾：先发 eof 再关通道；sink 原样保留，由调用方清理自己的 `.part` 文件。
async fn cancel_download(ch: &mut dyn ExecChannel) -> Result<u64, DownloadError> {
    close_quietly(ch).await;
    Err(DownloadError::Failed(AppError::Ssh("下载已取消".into())))
}

/// 等取消信号。sender 被丢弃（注册表撤销）后 `changed()` 会立即报错，
/// 这里转为永久挂起——没有 sender 就没人能再取消，不能让 select 空转。
async fn wait_cancel(cancel: &mut watch::Receiver<bool>) {
    loop {
        let cancelled = *cancel.borrow();
        if cancelled {
            return;
        }
        if cancel.changed().await.is_err() {
            std::future::pending::<()>().await;
            return;
        }
    }
}

/// 下载的完成判据。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DownloadExpectation {
    /// 已 stat 出大小：写入必须**恰好**等于它（GUI 下载 / 编辑器 / Agent 下载）。
    Exact(u64),
    /// 大小不可信：`/proc` / `/sys` 伪文件的 stat.size 常为 0，活跃日志又在持续
    /// 追加，用「等值校验」会把这些本来可读的文件判成失败。改为读到 EOF 为止，
    /// 超过 `max` 立即失败（有界，不会把无界流读进内存）。
    UntilEof { max: u64 },
}

impl From<u64> for DownloadExpectation {
    fn from(total: u64) -> Self {
        Self::Exact(total)
    }
}

/// 下载失败：普通错误，或 `UntilEof` 模式超过上限。
///
/// `TooLarge` 必须与普通错误分开：`read_all` 要把它映射成
/// [`ReadAllError::TooLarge`]，沿用「文件过大，改用 bash 分段读」的既有文案。
#[derive(Debug)]
pub(crate) enum DownloadError {
    Failed(AppError),
    TooLarge(u64),
}

impl DownloadError {
    /// 已知大小路径（`download`）的收尾：`TooLarge` 在该模式下不可达，仅作兜底。
    fn into_app(self) -> AppError {
        match self {
            Self::Failed(error) => error,
            Self::TooLarge(written) => AppError::Ssh(format!(
                "下载文件过大：已读取 {} 字节（上限见调用方）",
                written
            )),
        }
    }
}

impl std::fmt::Display for DownloadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Failed(error) => write!(f, "{error}"),
            Self::TooLarge(written) => write!(f, "下载文件过大：已读取 {} 字节", written),
        }
    }
}

impl std::error::Error for DownloadError {}

/// 收到退出码后再短暂收一下 stderr。
///
/// stderr 在 `exit-status` 之前通常已经到达，但部分服务端会把它排在后面；
/// 这里最多等 [`EXIT_DRAIN`]，通道关闭 / 事件耗尽就提前返回，绝不再等 `Closed`。
async fn drain_trailing_stderr(ch: &mut dyn ExecChannel, stderr: &mut Vec<u8>) {
    let deadline = tokio::time::Instant::now() + EXIT_DRAIN;
    loop {
        let event = tokio::select! {
            biased;
            _ = tokio::time::sleep_until(deadline) => return,
            event = ch.recv() => event,
        };
        match event {
            Some(ExecEvent::Stderr(data)) => push_stderr_tail(stderr, &data),
            Some(ExecEvent::Eof) | Some(ExecEvent::Stdout(_)) | Some(ExecEvent::Exit(_)) => {}
            Some(ExecEvent::Closed) | Some(ExecEvent::Rejected) | None => return,
        }
    }
}

/// 下载核心循环：从已打开的通道读 stdout → sink，处理停滞 / 取消 / 退出事实。
///
/// 拆成独立函数是为了让假通道测试跑到**真正的循环**（超时、取消、退出码判定），
/// 而不是只测命令拼装。`download`（已知大小）与 `read_all`（读到 EOF）只负责
/// 开通道并委托到这里。
pub(crate) async fn download_over(
    ch: &mut dyn ExecChannel,
    expectation: impl Into<DownloadExpectation>,
    sink: &mut (dyn AsyncWrite + Unpin + Send),
    cancel: &mut watch::Receiver<bool>,
    on_progress: &mut (dyn FnMut(u64) + Send),
) -> Result<u64, DownloadError> {
    let expectation = expectation.into();
    let mut written: u64 = 0;
    let mut stderr: Vec<u8> = Vec::new();
    // 只被 stdout 刷新：stderr / 退出码不算「有数据进展」。
    let mut deadline = tokio::time::Instant::now() + STALL_TIMEOUT;

    loop {
        let event = tokio::select! {
            biased;
            // 取消优先：与停滞超时同级处理，先 eof 关通道再返回。
            _ = wait_cancel(cancel) => return cancel_download(ch).await,
            _ = tokio::time::sleep_until(deadline) => {
                close_quietly(ch).await;
                return Err(DownloadError::Failed(AppError::Ssh(format!(
                    "下载停滞超过 {} 秒",
                    STALL_TIMEOUT.as_secs()
                ))));
            }
            event = ch.recv() => event,
        };

        match event {
            Some(ExecEvent::Stdout(data)) => {
                deadline = tokio::time::Instant::now() + STALL_TIMEOUT;
                if data.is_empty() {
                    continue;
                }
                // 本地写失败（磁盘满 / 权限 / SAF 关闭）是常见路径：必须显式关通道，
                // 否则远端 `cat` 和这条通道会一直挂到 SSH 会话结束。
                if let Err(e) = sink.write_all(&data).await {
                    close_quietly(ch).await;
                    return Err(DownloadError::Failed(AppError::Ssh(format!(
                        "写入本地文件失败: {e}"
                    ))));
                }
                written += data.len() as u64;
                // 上限 / 增长检测放在进度回调之前，避免 UI 闪现超过 100% 的进度。
                match expectation {
                    // 文案与 SFTP 传输保持逐字一致，用户迁移后看到同一种解释。
                    DownloadExpectation::Exact(total) if written > total => {
                        close_quietly(ch).await;
                        return Err(DownloadError::Failed(AppError::Ssh(format!(
                            "下载后大小与预期不一致：预期 {} 字节，实际写入 {} 字节，可能有程序正在更改此文件",
                            total, written
                        ))));
                    }
                    // 大小不可信：只按 max 封顶；读到多少算多少（成功在 EOF 收尾判定）。
                    DownloadExpectation::UntilEof { max } if written > max => {
                        close_quietly(ch).await;
                        return Err(DownloadError::TooLarge(written));
                    }
                    _ => {}
                }
                on_progress(written);
            }
            Some(ExecEvent::Stderr(data)) => push_stderr_tail(&mut stderr, &data),
            Some(ExecEvent::Exit(code)) => {
                // 成功判据是「字节数正确 + ExitStatus == 0」，不是「收到 Closed」。
                // 服务端可能只发 exit-status 就结束；这里先收一小段 stderr，
                // 然后立即按退出码定论并释放通道。
                drain_trailing_stderr(ch, &mut stderr).await;
                let result = finish_download(written, expectation, Some(code), &stderr);
                close_quietly(ch).await;
                return match result {
                    Ok(written) => {
                        sink.flush().await.map_err(|e| {
                            DownloadError::Failed(AppError::Ssh(format!(
                                "刷新本地文件失败: {e}"
                            )))
                        })?;
                        Ok(written)
                    }
                    Err(error) => Err(error),
                };
            }
            // Eof 只表示远端不再写数据，退出码 / 关闭事件之后才到，继续读。
            Some(ExecEvent::Eof) => {}
            // exec 被服务端拒绝（ForceCommand internal-sftp 等）：这不是「传输
            // 中途断线」，而是该服务器根本不提供命令通道，必须与常驻 shell 用
            // 同一句解释，否则 GUI / Agent 只能看到笼统的中断文案。
            Some(ExecEvent::Rejected) => {
                close_quietly(ch).await;
                return Err(DownloadError::Failed(AppError::Ssh(
                    shell_fs::EXEC_DISABLED.into(),
                )));
            }
            // `None` 与 Closed 等价：没有退出码就是连接没给出结论。
            Some(ExecEvent::Closed) | None => break,
        }
    }

    let written = finish_download(written, expectation, None, &stderr)?;
    // 把 sink 的缓冲刷出去：落盘错误必须在这里暴露，不能等调用方 rename 完才发现
    // 半截数据。真正的 sync_all 由调用方在原子替换前自己做。
    sink.flush()
        .await
        .map_err(|e| DownloadError::Failed(AppError::Ssh(format!("刷新本地文件失败: {e}"))))?;
    Ok(written)
}

/// 收尾判定。
///
/// `Exact`：成功必须「字节数等于 stat 大小」且「退出码为 0」。
/// `UntilEof`：只要退出码为 0 就成功（大小不可信，读到多少算多少）。
// `AppError` 被调用方直接消费，装箱只会让每个调用点多一次解引用。
#[allow(clippy::result_large_err)]
fn finish_download(
    written: u64,
    expectation: DownloadExpectation,
    exit: Option<u32>,
    stderr: &[u8],
) -> Result<u64, DownloadError> {
    // 远端 stderr 是不可信字节流：用 lossy 解码，绝不因为编码不合法而 panic。
    let stderr = String::from_utf8_lossy(stderr);
    let stderr = stderr.trim();
    match (exit, expectation) {
        (Some(0), DownloadExpectation::Exact(total)) if written == total => Ok(written),
        (Some(0), DownloadExpectation::UntilEof { .. }) => Ok(written),
        (Some(0), DownloadExpectation::Exact(total)) => Err(DownloadError::Failed(AppError::Ssh(
            format!("下载不完整：预期 {} 字节，实际写入 {} 字节", total, written),
        ))),
        (Some(code), _) if stderr.is_empty() => Err(DownloadError::Failed(AppError::Ssh(format!(
            "下载失败：远端命令退出码 {}",
            code
        )))),
        (Some(code), _) => Err(DownloadError::Failed(AppError::Ssh(format!(
            "下载失败：远端命令退出码 {}：{}",
            code, stderr
        )))),
        (None, _) => Err(DownloadError::Failed(AppError::Ssh(
            "下载中断：连接在传输完成前关闭".into(),
        ))),
    }
}

/// 下载远端普通文件到 `sink`。
///
/// `total` 是调用方事先 `stat` 的大小：它既是进度分母，也是完整性判据。
/// 进度回调每收到一段 stdout 就调用一次（节流由调用方负责）。
pub(crate) async fn download(
    ssh: &SshManager,
    session_id: &str,
    remote_path: &str,
    total: u64,
    sink: &mut (dyn AsyncWrite + Unpin + Send),
    cancel: &mut watch::Receiver<bool>,
    on_progress: &mut (dyn FnMut(u64) + Send),
) -> Result<u64, AppError> {
    download_expecting(
        ssh,
        session_id,
        remote_path,
        DownloadExpectation::Exact(total),
        sink,
        cancel,
        on_progress,
    )
    .await
    .map_err(DownloadError::into_app)
}

/// 开通道 + 按给定判据下载：`download`（已知大小）与 `read_all`（大小不可信）
/// 共用同一套循环，只是收尾判据不同。
async fn download_expecting(
    ssh: &SshManager,
    session_id: &str,
    remote_path: &str,
    expectation: DownloadExpectation,
    sink: &mut (dyn AsyncWrite + Unpin + Send),
    cancel: &mut watch::Receiver<bool>,
    on_progress: &mut (dyn FnMut(u64) + Send),
) -> Result<u64, DownloadError> {
    let mut ch = open_exec(ssh, session_id, &download_command(remote_path))
        .await
        .map_err(DownloadError::Failed)?;
    download_over(&mut *ch, expectation, sink, cancel, on_progress).await
}

// ===== 上传 =====

/// 取消上传后等待远端收尾的宽限。
///
/// wrapper 读到 stdin EOF 后会走短数据分支（`wc -c` 不匹配 → 删 sidecar →
/// `exit 5`），5 秒足够一次本地清理；再久就宁可关通道，也不能让取消按钮失灵。
const CANCEL_GRACE: Duration = Duration::from_secs(5);

/// 上传分块大小。与旧 SFTP 流式上传一致：128 KB 足以让 SSH 窗口保持满载，
/// 又不会让取消响应拖太久。
const UPLOAD_CHUNK: usize = 128 * 1024;

/// send / send_eof 失败后，为「远端拒绝目标」的退出码留的收尾窗口。
///
/// `upload.sh` 在读 stdin 之前就 `marcel_prepare`：目标已存在（replace=0）以 3
/// 退出、目标是目录以 7 退出。文件大于 SSH 窗口时，写失败可能先于退出状态到达
/// 本地；这 1 秒用来把确定性的拒绝文案从传输错误里捞出来。
const SEND_FAILURE_DRAIN: Duration = Duration::from_millis(1000);

/// 数据通道回报 sidecar 路径这一帧的长度上限。路径再长也就几 KB，超过说明
/// 远端根本没有按协议说话，不能无限往内存里堆。
const SIDECAR_LINE_LIMIT: usize = 8 * 1024;

/// `upload.sh` 与 `commit.sh` 共享的提交逻辑，以 shell 函数注入。
///
/// 为什么不分别写进两份脚本：一旦各写一份，任何一条语义修复（例如「目录判定
/// 必须放在链接解析之后」）都可能只改到一边。函数运行时读写调用方设置的全局
/// 变量 `target` / `replace` / `sidecar` / `mode` / `um`。
///
/// **脚本会被 [`sh_command`] 压成单行**：这里不能出现 `'`、`!`，也不能写 `#`
/// 注释——换行被压掉后，`#` 会把后面的整段脚本一起注释掉。
const COMMIT_FUNCTIONS: &str = r#"marcel_mode() { stat -c %a "$1" 2>/dev/null || stat -f %Lp "$1" 2>/dev/null; };
marcel_prepare() {
if [ -e "$target" ] || [ -L "$target" ]; then
if [ -L "$target" ]; then
real=$(readlink -f "$target" 2>/dev/null) && [ -n "$real" ] && target=$real;
fi;
fi;
[ -d "$target" ] && { echo E:ISDIR >&2; exit 7; };
if [ -e "$target" ] || [ -L "$target" ]; then
[ "$replace" = 1 ] || { echo E:EXISTS >&2; exit 3; };
fi;
[ -e "$target" ] && mode=$(marcel_mode "$target");
[ -n "$mode" ] || mode=$(printf %o $(( 0666 & ~0$um )));
};
marcel_parent() { case "$1" in */*) printf %s "${1%/*}";; *) printf .;; esac; };
marcel_finish() {
sdir=$(marcel_parent "$sidecar");
[ -z "$sdir" ] && sdir=/;
tdir=$(marcel_parent "$target");
[ -z "$tdir" ] && tdir=/;
sdev=$(stat -c %d -- "$sdir" 2>/dev/null || stat -f %d -- "$sdir" 2>/dev/null);
tdev=$(stat -c %d -- "$tdir" 2>/dev/null || stat -f %d -- "$tdir" 2>/dev/null);
if [ -n "$sdev" ] && [ -n "$tdev" ]; then
[ "$sdev" = "$tdev" ] || { echo E:XDEV >&2; exit 6; };
fi;
chmod "$mode" "$sidecar" 2>/dev/null;
mv -f "$sidecar" "$target" || exit 6;
trap - EXIT;
};
"#;

/// 归一化嵌入脚本的换行：`include_str!` 读原始字节，Windows 工作区可能检出
/// CRLF，远端 `sh` 会把 `\r` 当成命令的一部分（与 `shell_fs::init_script` 同理）。
fn normalise_script(script: &str) -> String {
    script.replace("\r\n", "\n")
}

/// 上传 wrapper 的完整脚本：共享提交函数 + 上传专属流程（接收数据）。
fn upload_script() -> String {
    format!(
        "{}{}",
        COMMIT_FUNCTIONS,
        normalise_script(include_str!("upload.sh"))
    )
}

/// 两阶段提交脚本：共享提交函数 + 提交专属流程（不含数据接收）。
fn commit_script() -> String {
    format!(
        "{}{}",
        COMMIT_FUNCTIONS,
        normalise_script(include_str!("commit.sh"))
    )
}

fn replace_flag(replace: bool) -> String {
    if replace { "1" } else { "0" }.to_string()
}

fn upload_command(remote_path: &str, size: u64, replace: bool) -> String {
    sh_command(
        &upload_script(),
        &[
            octal_arg(remote_path),
            size.to_string(),
            replace_flag(replace),
        ],
    )
}

fn commit_command(remote_path: &str, sidecar: &str, replace: bool) -> String {
    sh_command(
        &commit_script(),
        &[
            octal_arg(remote_path),
            octal_arg(sidecar),
            replace_flag(replace),
        ],
    )
}

/// 未知大小上传的数据通道脚本：解析目标 → 在**解析后目标的所在目录**创建
/// sidecar → 把 sidecar 路径用 NUL 分帧报告给客户端 → `cat` 收数据。
///
/// 为什么要先解析：`commit.sh` 会再次解析目标并 `mv`。如果 sidecar 建在原始
/// 路径的父目录、而目标是另一挂载点上的符号链接，`mv` 会退化成 copy+unlink，
/// 中途失败会截断既有目标。让数据通道和提交通道看到同一个真实目录，`mv`
/// 才始终在同文件系统内完成。
fn unknown_script() -> String {
    normalise_script(include_str!("unknown.sh"))
}

fn unknown_data_command(remote_path: &str) -> String {
    sh_command(&unknown_script(), &[octal_arg(remote_path)])
}

/// 取消 / 失败后的尽力清理：另开一条短通道删掉未提交的 sidecar。
fn unknown_cleanup_command(sidecar: &str) -> String {
    let script = format!("{}exec rm -f -- \"$p\";", decode_arg("p", 1));
    sh_command(&script, &[octal_arg(sidecar)])
}

/// 数据通道还没开始传数据就退出时的文案。
///
/// 8 是脚本「目标符号链接解析失败」的专用退出码：此时绝不能退化成跨设备
/// copy，只能放弃并报错。
fn map_sidecar_exit(code: u32, stderr: &[u8]) -> AppError {
    let text = String::from_utf8_lossy(stderr);
    let text = text.trim();
    match code {
        8 => AppError::Ssh(
            "无法解析远程目标的真实路径，已取消上传（符号链接可能指向不存在的位置）".into(),
        ),
        4 => AppError::Ssh(format!(
            "打开远程文件失败：{}；请检查目标目录写权限和磁盘空间",
            non_empty(text)
        )),
        _ => AppError::Ssh(format!(
            "上传失败：远端命令退出码 {code}{}",
            stderr_suffix(stderr)
        )),
    }
}

/// 读数据通道输出的第一帧 `SIDECAR:<path>\0`。
///
/// 用 NUL 而不是换行分帧：目录名可以包含换行（敌对路径测试就是这种名字），
/// 换行会在路径中间切断。客户端拿这个路径做失败清理，所以只接受绝对路径——
/// 远端异常输出不能诱导本地删掉别的相对路径。
async fn read_sidecar_path(
    ch: &mut dyn ExecChannel,
    cancel: &mut watch::Receiver<bool>,
) -> Result<String, AppError> {
    enum Outcome {
        Cancel,
        Stall,
        Event(Option<ExecEvent>),
    }
    let deadline = tokio::time::Instant::now() + STALL_TIMEOUT;
    let mut buf: Vec<u8> = Vec::new();
    let mut stderr: Vec<u8> = Vec::new();
    loop {
        let outcome = tokio::select! {
            biased;
            _ = wait_cancel(cancel) => Outcome::Cancel,
            _ = tokio::time::sleep_until(deadline) => Outcome::Stall,
            event = ch.recv() => Outcome::Event(event),
        };
        match outcome {
            Outcome::Cancel => return Err(cancel_upload(ch).await),
            Outcome::Stall => {
                close_quietly(ch).await;
                return Err(AppError::Ssh(format!(
                    "上传停滞超过 {} 秒",
                    STALL_TIMEOUT.as_secs()
                )));
            }
            Outcome::Event(Some(ExecEvent::Stdout(data))) => {
                buf.extend_from_slice(&data);
                if let Some(end) = buf.iter().position(|byte| *byte == 0) {
                    let text = String::from_utf8_lossy(&buf[..end]).into_owned();
                    let Some(path) = text.strip_prefix("SIDECAR:") else {
                        close_quietly(ch).await;
                        return Err(AppError::Ssh(format!("远端上传通道返回了意外输出：{text}")));
                    };
                    if !path.starts_with('/') {
                        close_quietly(ch).await;
                        return Err(AppError::Ssh(format!(
                            "远端上传通道返回了非法的 sidecar 路径：{path}"
                        )));
                    }
                    return Ok(path.to_string());
                }
                if buf.len() > SIDECAR_LINE_LIMIT {
                    close_quietly(ch).await;
                    return Err(AppError::Ssh(
                        "远端上传通道没有按协议返回 sidecar 路径".into(),
                    ));
                }
            }
            Outcome::Event(Some(ExecEvent::Stderr(data))) => push_stderr_tail(&mut stderr, &data),
            Outcome::Event(Some(ExecEvent::Exit(code))) => {
                close_quietly(ch).await;
                if code == 0 {
                    return Err(AppError::Ssh("远端上传通道没有返回 sidecar 路径".into()));
                }
                return Err(map_sidecar_exit(code, &stderr));
            }
            Outcome::Event(Some(ExecEvent::Eof)) => {}
            Outcome::Event(Some(ExecEvent::Closed))
            | Outcome::Event(Some(ExecEvent::Rejected))
            | Outcome::Event(None) => {
                close_quietly(ch).await;
                return Err(AppError::Ssh("上传中断：连接在传输完成前关闭".into()));
            }
        }
    }
}

/// 上传源的大小。
///
/// 已知时走单通道「声明大小 + 字节数校验」；未知（Android `content://` 的 pipe
/// provider，`fstat` 恒为 0）时走两阶段提交。
#[allow(dead_code)] // 调用面（sftp_upload_stream / Agent / MCP）在后续任务接入。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UploadSize {
    Known(u64),
    Unknown,
}

/// 把 stderr 尾部拼成「：原因」后缀；空 stderr 不产生多余标点。
fn stderr_suffix(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let text = text.trim();
    if text.is_empty() {
        String::new()
    } else {
        format!("：{text}")
    }
}

/// 远端只回了退出码、没给 stderr 时的兜底文案。
fn non_empty(stderr: &str) -> &str {
    if stderr.is_empty() {
        "未知错误"
    } else {
        stderr
    }
}

/// 退出码 5 的 wrapper stderr 形如 `E:SHORT 3`；解析不出来时退回本地已发送字节数。
fn short_count(stderr: &str) -> Option<u64> {
    let mut tokens = stderr.split_whitespace();
    while let Some(token) = tokens.next() {
        if token == "E:SHORT" {
            return tokens.next().and_then(|value| value.parse().ok());
        }
    }
    None
}

/// 已知大小上传的收尾判定：退出码 → 用户文案（与旧 SFTP 上传逐字对齐）。
fn finish_upload(
    exit: Option<u32>,
    size: u64,
    stderr: &[u8],
    written: u64,
) -> Result<u64, AppError> {
    let text = String::from_utf8_lossy(stderr);
    let text = text.trim();
    match exit {
        Some(0) => Ok(written),
        Some(3) => Err(AppError::Ssh(
            "远程文件已存在，请先删除或重命名再上传".into(),
        )),
        Some(7) => Err(AppError::Ssh("目标路径已存在同名目录".into())),
        Some(4) => Err(AppError::Ssh(format!(
            "打开远程文件失败：{}；请检查目标目录写权限和磁盘空间",
            non_empty(text)
        ))),
        Some(5) => Err(AppError::Ssh(format!(
            "上传不完整：预期 {size} 字节，实际上传 {} 字节",
            short_count(text).unwrap_or(written)
        ))),
        Some(6) => Err(AppError::Ssh(format!(
            "提交远程文件失败: {}",
            non_empty(text)
        ))),
        Some(code) => Err(AppError::Ssh(format!(
            "上传失败：远端命令退出码 {code}{}",
            stderr_suffix(stderr)
        ))),
        None => Err(AppError::Ssh("提交结果未知，请刷新确认".into())),
    }
}

/// 两阶段提交的收尾判定。
fn map_commit_exit(exit: Option<u32>, stderr: &[u8]) -> Result<(), AppError> {
    let text = String::from_utf8_lossy(stderr);
    let text = text.trim();
    match exit {
        Some(0) => Ok(()),
        Some(3) => Err(AppError::Ssh(
            "远程文件已存在，请先删除或重命名再上传".into(),
        )),
        Some(7) => Err(AppError::Ssh("目标路径已存在同名目录".into())),
        Some(6) => Err(AppError::Ssh(format!(
            "提交远程文件失败: {}",
            non_empty(text)
        ))),
        Some(code) => Err(AppError::Ssh(format!(
            "提交远程文件失败：远端命令退出码 {code}{}",
            stderr_suffix(stderr)
        ))),
        None => Err(AppError::Ssh("提交结果未知，请刷新确认".into())),
    }
}

/// 取消上传收尾：先发 eof（wrapper 读不到更多字节会走短数据分支删 sidecar），
/// 最多等 [`CANCEL_GRACE`] 让远端退出，再关通道。绝不在这里宣称成功。
async fn cancel_upload(ch: &mut dyn ExecChannel) -> AppError {
    let _ = ch.send_eof().await;
    let _ = tokio::time::timeout(CANCEL_GRACE, drain_until_exit(ch)).await;
    ch.close().await;
    AppError::Ssh("上传已取消".into())
}

/// 读到远端退出事实为止；`Eof` 之后还可能跟 `ExitStatus`，不能提前放弃。
async fn drain_until_exit(ch: &mut dyn ExecChannel) {
    loop {
        match ch.recv().await {
            Some(ExecEvent::Exit(_))
            | Some(ExecEvent::Closed)
            | Some(ExecEvent::Rejected)
            | None => return,
            _ => {}
        }
    }
}

/// 发送一块数据；`Ok(false)` 表示被取消（通道留给调用方收尾）。
async fn send_chunk(
    ch: &mut dyn ExecChannel,
    data: &[u8],
    cancel: &mut watch::Receiver<bool>,
) -> Result<bool, AppError> {
    let deadline = tokio::time::Instant::now() + STALL_TIMEOUT;
    let sent = tokio::select! {
        biased;
        _ = wait_cancel(cancel) => return Ok(false),
        _ = tokio::time::sleep_until(deadline) => {
            return Err(AppError::Ssh(format!(
                "上传停滞超过 {} 秒",
                STALL_TIMEOUT.as_secs()
            )));
        }
        result = ch.send(data) => result,
    };
    sent.map(|()| true)
        .map_err(|e| AppError::Ssh(format!("写入远程文件失败：{e}")))
}

/// 发送一块数据期间观察到的事实。
///
/// 只有 Known 上传路径需要 `Exit` / `Closed`：`upload.sh` 可能在消费任何字节
/// 之前就以 3 / 7 拒绝目标，客户端必须优先报出这个确定性结论。
enum ChunkSend {
    Sent,
    Cancelled,
    Exit(u32),
    /// 通道在退出码之前关闭；`rejected` 表示 exec 请求被服务端拒绝。
    Closed { rejected: bool },
    /// 传输层写失败；调用方应短暂 drain 退出事实后再决定文案。
    Failed(String),
}

/// 发送一块数据，同时观察远端是否已经退出。
///
/// 并发收事件由 [`ExecChannel::send_or_recv`] 负责（真实通道的读 / 写两半可以
/// 同时推进）；这里只保留取消 / 停滞超时与结果分类。
async fn send_chunk_watching_exit(
    ch: &mut dyn ExecChannel,
    data: &[u8],
    cancel: &mut watch::Receiver<bool>,
    stderr: &mut Vec<u8>,
) -> Result<ChunkSend, AppError> {
    let deadline = tokio::time::Instant::now() + STALL_TIMEOUT;
    let outcome = tokio::select! {
        biased;
        _ = wait_cancel(cancel) => return Ok(ChunkSend::Cancelled),
        _ = tokio::time::sleep_until(deadline) => {
            return Err(AppError::Ssh(format!(
                "上传停滞超过 {} 秒",
                STALL_TIMEOUT.as_secs()
            )));
        }
        result = ch.send_or_recv(data, stderr) => result,
    };
    Ok(match outcome {
        SendOrRecv::Sent => ChunkSend::Sent,
        SendOrRecv::Failed(e) => ChunkSend::Failed(e),
        SendOrRecv::Event(Some(ExecEvent::Exit(code))) => ChunkSend::Exit(code),
        SendOrRecv::Event(Some(ExecEvent::Rejected)) => ChunkSend::Closed { rejected: true },
        SendOrRecv::Event(Some(ExecEvent::Closed)) | SendOrRecv::Event(None) => {
            ChunkSend::Closed { rejected: false }
        }
        // stderr / EOF / stdout 已在实现内部消化，不应出现在这里。
        SendOrRecv::Event(Some(ExecEvent::Stderr(_)))
        | SendOrRecv::Event(Some(ExecEvent::Stdout(_)))
        | SendOrRecv::Event(Some(ExecEvent::Eof)) => {
            ChunkSend::Failed("上传中断：远端提前结束".into())
        }
    })
}

/// 把退出码映射成用户文案；退出码 0 但数据没发完不算成功。
fn map_early_upload_exit(code: u32, size: u64, stderr: &[u8], sent: u64) -> AppError {
    finish_upload(Some(code), size, stderr, sent)
        .err()
        .unwrap_or_else(|| AppError::Ssh(format!("上传失败：远端命令退出码 {code}")))
}

/// send / send_eof 失败后，短暂收一下退出事实。
///
/// 远端拒绝目标时会立刻 exit 3 / 7，但写失败可能先于 stderr / exit-status
/// 到达本地。收到非 0 退出就用确定性文案覆盖传输错误；超时 / 关闭则交给
/// 调用方报通用错误。
async fn drain_after_send_failure(
    ch: &mut dyn ExecChannel,
    stderr: &mut Vec<u8>,
    size: u64,
    sent: u64,
) -> Option<AppError> {
    let deadline = tokio::time::Instant::now() + SEND_FAILURE_DRAIN;
    loop {
        let event = tokio::select! {
            biased;
            _ = tokio::time::sleep_until(deadline) => return None,
            event = ch.recv() => event,
        };
        match event {
            Some(ExecEvent::Stderr(data)) => push_stderr_tail(stderr, &data),
            Some(ExecEvent::Exit(code)) if code != 0 => {
                return Some(map_early_upload_exit(code, size, stderr, sent))
            }
            // send 失败之后才到的 exit 0 不可信：远端可能只提交了一部分，
            // 仍按通用传输错误处理。
            Some(ExecEvent::Exit(_)) | Some(ExecEvent::Eof) | Some(ExecEvent::Stdout(_)) => {}
            Some(ExecEvent::Rejected) => {
                return Some(AppError::Ssh(shell_fs::EXEC_DISABLED.into()))
            }
            Some(ExecEvent::Closed) | None => return None,
        }
    }
}

/// Known 上传的数据泵：发送窗口挂起时同步观察远端退出。
///
/// 与 [`pump_source`] 分开的原因：只有 `upload.sh` 会在读 stdin 之前就
/// `marcel_prepare`，以 3 / 7 拒绝目标。文件大于 SSH 窗口时，send 会先失败；
/// 若不看 recv，用户看到的就是「写入远程文件失败 / 提交结果未知」，而不是
/// 旧 SFTP 路径给出的确定性拒绝文案。
async fn pump_known_source(
    ch: &mut dyn ExecChannel,
    source: &mut (dyn AsyncRead + Unpin + Send),
    size: u64,
    cancel: &mut watch::Receiver<bool>,
    on_progress: &mut (dyn FnMut(u64) + Send),
    stderr: &mut Vec<u8>,
) -> Result<u64, AppError> {
    let mut written: u64 = 0;
    let mut sent: u64 = 0;
    let mut buf = vec![0u8; UPLOAD_CHUNK];
    loop {
        let read = tokio::select! {
            biased;
            _ = wait_cancel(cancel) => return Err(cancel_upload(ch).await),
            result = source.read(&mut buf) => result,
        };
        let n = match read {
            Ok(0) => return Ok(sent),
            Ok(n) => n,
            Err(e) => {
                close_quietly(ch).await;
                return Err(AppError::Ssh(format!("读取本地文件失败: {e}")));
            }
        };
        written += n as u64;
        if written > size {
            close_quietly(ch).await;
            return Err(AppError::Ssh(format!(
                "上传后大小与预期不一致：预期 {size} 字节，实际 {written} 字节，可能有程序正在更改此文件"
            )));
        }
        match send_chunk_watching_exit(ch, &buf[..n], cancel, stderr).await {
            Ok(ChunkSend::Sent) => sent = written,
            Ok(ChunkSend::Cancelled) => return Err(cancel_upload(ch).await),
            Ok(ChunkSend::Exit(code)) => {
                close_quietly(ch).await;
                if code == 0 {
                    return if sent == size {
                        Ok(sent)
                    } else {
                        Err(AppError::Ssh(
                            "上传中断：远端命令在数据发送完成前退出".into(),
                        ))
                    };
                }
                return Err(map_early_upload_exit(code, size, stderr, sent));
            }
            Ok(ChunkSend::Closed { rejected: true }) => {
                close_quietly(ch).await;
                return Err(AppError::Ssh(shell_fs::EXEC_DISABLED.into()));
            }
            Ok(ChunkSend::Closed { rejected: false }) => {
                close_quietly(ch).await;
                return Err(AppError::Ssh("上传中断：连接在传输完成前关闭".into()));
            }
            Ok(ChunkSend::Failed(e)) => {
                let mapped = drain_after_send_failure(ch, stderr, size, sent).await;
                close_quietly(ch).await;
                return Err(
                    mapped.unwrap_or_else(|| AppError::Ssh(format!("写入远程文件失败：{e}")))
                );
            }
            Err(e) => {
                close_quietly(ch).await;
                return Err(e);
            }
        }
        on_progress(written);
    }
}

/// 把本地源推到远端，直到读到 EOF、被取消或出事。
///
/// `limit` 是已知大小：本地读到的字节数一旦超过它，说明源文件正在被追加，
/// 继续传只会把变化中的内容写出去，立刻中止（文案与旧 SFTP 上传一致）。
async fn pump_source(
    ch: &mut dyn ExecChannel,
    source: &mut (dyn AsyncRead + Unpin + Send),
    limit: Option<u64>,
    cancel: &mut watch::Receiver<bool>,
    on_progress: &mut (dyn FnMut(u64) + Send),
) -> Result<u64, AppError> {
    let mut written: u64 = 0;
    let mut buf = vec![0u8; UPLOAD_CHUNK];
    loop {
        let read = tokio::select! {
            biased;
            _ = wait_cancel(cancel) => return Err(cancel_upload(ch).await),
            result = source.read(&mut buf) => result,
        };
        let n = match read {
            Ok(0) => return Ok(written),
            Ok(n) => n,
            Err(e) => {
                close_quietly(ch).await;
                return Err(AppError::Ssh(format!("读取本地文件失败: {e}")));
            }
        };
        written += n as u64;
        if let Some(limit) = limit {
            if written > limit {
                close_quietly(ch).await;
                return Err(AppError::Ssh(format!(
                    "上传后大小与预期不一致：预期 {limit} 字节，实际 {written} 字节，可能有程序正在更改此文件"
                )));
            }
        }
        match send_chunk(ch, &buf[..n], cancel).await {
            Ok(true) => {}
            Ok(false) => return Err(cancel_upload(ch).await),
            Err(e) => {
                close_quietly(ch).await;
                return Err(e);
            }
        }
        on_progress(written);
    }
}

/// 等上传 wrapper 的退出事实，同时保留 stderr 尾部供报错。
///
/// 取消 / 停滞都在这里收尾：返回前已经关好通道。
async fn wait_upload_exit(
    ch: &mut dyn ExecChannel,
    cancel: &mut watch::Receiver<bool>,
    stderr: &mut Vec<u8>,
) -> Result<Option<u32>, AppError> {
    enum Outcome {
        Cancel,
        Stall,
        Event(Option<ExecEvent>),
    }
    let deadline = tokio::time::Instant::now() + STALL_TIMEOUT;
    loop {
        let outcome = tokio::select! {
            biased;
            _ = wait_cancel(cancel) => Outcome::Cancel,
            _ = tokio::time::sleep_until(deadline) => Outcome::Stall,
            event = ch.recv() => Outcome::Event(event),
        };
        match outcome {
            Outcome::Cancel => return Err(cancel_upload(ch).await),
            Outcome::Stall => {
                close_quietly(ch).await;
                return Err(AppError::Ssh(format!(
                    "上传停滞超过 {} 秒",
                    STALL_TIMEOUT.as_secs()
                )));
            }
            Outcome::Event(Some(ExecEvent::Exit(code))) => return Ok(Some(code)),
            Outcome::Event(Some(ExecEvent::Stderr(data))) => push_stderr_tail(stderr, &data),
            Outcome::Event(Some(ExecEvent::Eof)) | Outcome::Event(Some(ExecEvent::Stdout(_))) => {}
            // exec 被服务端拒绝：不能再用「提交结果未知」糊过去，用户需要知道
            // 是服务器禁用了命令通道（ForceCommand internal-sftp 等）。
            Outcome::Event(Some(ExecEvent::Rejected)) => {
                close_quietly(ch).await;
                return Err(AppError::Ssh(shell_fs::EXEC_DISABLED.into()));
            }
            Outcome::Event(Some(ExecEvent::Closed)) | Outcome::Event(None) => return Ok(None),
        }
    }
}

/// Known 路径的核心：把 `source` 的恰好 `size` 字节写进上传 wrapper，等它提交。
///
/// 拆成接收 `&mut dyn ExecChannel` 的函数，是为了让假通道测试覆盖退出码映射、
/// 取消与本地增长检测（Windows CI 没有真 SSH）。
pub(crate) async fn upload_over(
    ch: &mut dyn ExecChannel,
    source: &mut (dyn AsyncRead + Unpin + Send),
    size: u64,
    cancel: &mut watch::Receiver<bool>,
    on_progress: &mut (dyn FnMut(u64) + Send),
) -> Result<u64, AppError> {
    let mut stderr = Vec::new();
    let written =
        pump_known_source(ch, source, size, cancel, on_progress, &mut stderr).await?;
    if let Err(e) = ch.send_eof().await {
        // eof 失败通常也是远端先退出（可能正是 3 / 7）：同样先短暂 drain，
        // 能拿到确定性退出码时优先用它，而不是「提交结果未知」。
        let mapped = drain_after_send_failure(ch, &mut stderr, size, written).await;
        close_quietly(ch).await;
        return Err(mapped.unwrap_or_else(|| {
            // eof 都没发出去，远端可能已经提交也可能没有：不能宣称成功。
            AppError::Ssh(format!("提交结果未知，请刷新确认（{e}）"))
        }));
    }
    let exit = wait_upload_exit(ch, cancel, &mut stderr).await?;
    close_quietly(ch).await;
    finish_upload(exit, size, &stderr, written)
}

/// 两阶段提交的核心：等 `commit.sh` 的退出事实，按退出码映射文案。
async fn commit_over(ch: &mut dyn ExecChannel) -> Result<(), AppError> {
    let mut stderr = Vec::new();
    let deadline = tokio::time::Instant::now() + STALL_TIMEOUT;
    let exit = loop {
        let event = tokio::select! {
            biased;
            _ = tokio::time::sleep_until(deadline) => {
                close_quietly(ch).await;
                return Err(AppError::Ssh(
                    "提交远程文件失败：等待远端退出超时".into(),
                ));
            }
            event = ch.recv() => event,
        };
        match event {
            Some(ExecEvent::Exit(code)) => break Some(code),
            Some(ExecEvent::Stderr(data)) => push_stderr_tail(&mut stderr, &data),
            Some(ExecEvent::Eof) | Some(ExecEvent::Stdout(_)) => {}
            Some(ExecEvent::Closed) | Some(ExecEvent::Rejected) | None => break None,
        }
    };
    close_quietly(ch).await;
    map_commit_exit(exit, &stderr)
}

/// Unknown 路径的数据阶段：把本地字节全部写进 `cat > sidecar`，并要求 `Exit(0)`。
async fn stream_unknown_over(
    ch: &mut dyn ExecChannel,
    source: &mut (dyn AsyncRead + Unpin + Send),
    cancel: &mut watch::Receiver<bool>,
    on_progress: &mut (dyn FnMut(u64) + Send),
) -> Result<u64, AppError> {
    let written = pump_source(ch, source, None, cancel, on_progress).await?;
    if let Err(e) = ch.send_eof().await {
        close_quietly(ch).await;
        return Err(AppError::Ssh(format!(
            "上传中断：连接在传输完成前关闭（{e}）"
        )));
    }
    let mut stderr = Vec::new();
    let exit = wait_upload_exit(ch, cancel, &mut stderr).await?;
    close_quietly(ch).await;
    match exit {
        Some(0) => Ok(written),
        // 帧已经发出后 `cat > sidecar` 才失败（磁盘满、文件被替换等）：
        // 与启动阶段同一个「打开远程文件失败」文案。
        Some(4) => {
            let text = String::from_utf8_lossy(&stderr);
            Err(AppError::Ssh(format!(
                "打开远程文件失败：{}；请检查目标目录写权限和磁盘空间",
                non_empty(text.trim())
            )))
        }
        Some(code) => Err(AppError::Ssh(format!(
            "上传失败：远端命令退出码 {code}{}",
            stderr_suffix(&stderr)
        ))),
        None => Err(AppError::Ssh("上传中断：连接在传输完成前关闭".into())),
    }
}

/// 尽力清理未提交的 sidecar。清理本身失败不改变主错误。
async fn cleanup_unknown_sidecar(ssh: &SshManager, session_id: &str, sidecar: &str) {
    let Ok(mut ch) = open_exec(ssh, session_id, &unknown_cleanup_command(sidecar)).await else {
        return;
    };
    let _ = tokio::time::timeout(CANCEL_GRACE, drain_until_exit(&mut *ch)).await;
    ch.close().await;
}

/// 上传本地字节流到 `remote_path`。
///
/// `size` 已知时走单通道：远端 wrapper 声明大小、逐字节校验后才 `mv`，取消 /
/// 断线只会留下待清理的 sidecar，目标逐字节不变。大小未知时退回两阶段：先
/// `cat > sidecar`，确认本地读到 EOF 且远端 `Exit(0)` 后再开第二条通道提交。
// 参数与调用面（sftp_upload_stream 等）逐项对应，拆成结构体反而要每个调用点
// 重新拼装；与旧 SFTP 实现保持同一形态。
#[allow(dead_code, clippy::too_many_arguments)]
pub(crate) async fn upload(
    ssh: &SshManager,
    session_id: &str,
    remote_path: &str,
    source: &mut (dyn AsyncRead + Unpin + Send),
    size: UploadSize,
    replace: bool,
    cancel: &mut watch::Receiver<bool>,
    on_progress: &mut (dyn FnMut(u64) + Send),
) -> Result<u64, AppError> {
    match size {
        UploadSize::Known(size) => {
            let mut ch =
                open_exec(ssh, session_id, &upload_command(remote_path, size, replace)).await?;
            upload_over(&mut *ch, source, size, cancel, on_progress).await
        }
        UploadSize::Unknown => {
            // 未知大小不走 `remote_sidecar_path`：sidecar 必须由远端在解析后的目标
            // 目录里派生，保证 `mv` 与 sidecar 在同一文件系统；客户端从数据通道的
            // 第一帧拿到实际路径，用于失败清理。
            let mut data = open_exec(ssh, session_id, &unknown_data_command(remote_path)).await?;
            let sidecar = read_sidecar_path(&mut *data, cancel).await?;
            let written = match stream_unknown_over(&mut *data, source, cancel, on_progress).await {
                Ok(written) => written,
                Err(e) => {
                    cleanup_unknown_sidecar(ssh, session_id, &sidecar).await;
                    return Err(e);
                }
            };
            // 只有客户端确认本地源已完整读到 EOF 且数据通道 Exit(0) 才提交。
            let mut commit = match open_exec(
                ssh,
                session_id,
                &commit_command(remote_path, &sidecar, replace),
            )
            .await
            {
                Ok(ch) => ch,
                Err(e) => {
                    cleanup_unknown_sidecar(ssh, session_id, &sidecar).await;
                    return Err(e);
                }
            };
            commit_over(&mut *commit).await?;
            Ok(written)
        }
    }
}

/// 整块写远端文件（编辑器保存 / Agent / sysopen）。
#[allow(dead_code)] // 调用面在后续任务接入。
pub(crate) async fn write_all(
    ssh: &SshManager,
    session_id: &str,
    remote_path: &str,
    bytes: &[u8],
    replace: bool,
) -> Result<(), AppError> {
    let mut source: &[u8] = bytes;
    // sender 活到函数结束：没有 sender 就没有取消来源，传输不会被误取消。
    let (_tx, mut cancel) = watch::channel(false);
    upload(
        ssh,
        session_id,
        remote_path,
        &mut source,
        UploadSize::Known(bytes.len() as u64),
        replace,
        &mut cancel,
        &mut |_| {},
    )
    .await?;
    Ok(())
}

/// 整读远端文件失败的原因。
///
/// 分开报出目录 / 超限 / 其他错误，是因为编辑器（2MB 上限）与 Agent
/// （`read_size_limit_error`）要各自生成原有文案，不能在这里统一成一句话。
#[allow(dead_code)] // 调用面在后续任务接入。
#[derive(Debug)]
pub(crate) enum ReadAllError {
    IsDir,
    TooLarge(u64),
    Other(AppError),
}

/// stat 之后的准入判定；必须在打开下载通道之前调用。
// `AppError` 被调用方直接消费，装箱只会让每个调用点多一次解引用。
#[allow(clippy::result_large_err)]
fn check_read_stat(stat: &ShellStat, max: u64) -> Result<(), ReadAllError> {
    if stat.is_dir {
        return Err(ReadAllError::IsDir);
    }
    if stat.size > max {
        return Err(ReadAllError::TooLarge(stat.size));
    }
    Ok(())
}

/// 整读远端文件到内存，上限 `max` 字节。
///
/// **不做 stat.size 等值校验**：`/proc` / `/sys` 伪文件的 stat.size 常为 0，
/// 活跃日志还会在读取期间继续增长；旧 SFTP 路径同样只按上限检查。这里用
/// [`DownloadExpectation::UntilEof`] 读到 EOF，超过 `max` 才失败。stat 仍用于
/// 目录判定与「明显超限」的预检（省掉一次无谓的通道打开）。
#[allow(dead_code, clippy::result_large_err)] // 调用面在后续任务接入。
pub(crate) async fn read_all(
    ssh: &SshManager,
    session_id: &str,
    path: &str,
    max: u64,
) -> Result<(Vec<u8>, ShellStat), ReadAllError> {
    let stat = shell_fs::stat(ssh, session_id, path)
        .await
        .map_err(|error| ReadAllError::Other(error.into_app("读取文件", path)))?;
    check_read_stat(&stat, max)?;

    let (_tx, mut cancel) = watch::channel(false);
    let mut buf = Vec::new();
    match download_expecting(
        ssh,
        session_id,
        path,
        DownloadExpectation::UntilEof { max },
        &mut buf,
        &mut cancel,
        &mut |_| {},
    )
    .await
    {
        Ok(_) => Ok((buf, stat)),
        Err(DownloadError::TooLarge(written)) => Err(ReadAllError::TooLarge(written)),
        Err(DownloadError::Failed(error)) => Err(ReadAllError::Other(error)),
    }
}

// ===== 长任务（递归删除） =====

/// 长任务 stdout / stderr 各自保留的字节上限。
///
/// `rm -rf` 正常几乎不输出，但远端诊断输出可能非常长：完整收集既没有意义，
/// 也可能让一条结果消息撑爆内存。与 stderr 尾部策略一致，保留**最后** 8 KB，
/// 因为失败原因通常出现在末尾。
const LONG_OUTPUT_LIMIT: usize = 8 * 1024;

/// 长任务通道的结果：远端退出码 + 有界的 stdout / stderr。
#[allow(dead_code)] // stdout / stderr 的消费方在后续任务接入。
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct LongOutput {
    pub exit: u32,
    pub stdout: String,
    pub stderr: String,
}

/// [`run_long`] 的失败分类。
///
/// 分开 `Lost` 与 `Other`，是为了让调用方能把「远端明确给出非零退出」、
/// 「连接中途没了」和「本机主动停止等待」讲成三句不同的话——尤其超时 / 取消
/// 时远端进程可能还在跑，不能对用户说成失败即没发生。
#[derive(Debug)]
pub(crate) enum LongError {
    TimedOut,
    Cancelled,
    Lost,
    Other(AppError),
}

/// 把新到的输出追加进尾部缓冲，只保留最后 [`LONG_OUTPUT_LIMIT`] 字节。
fn push_output_tail(buf: &mut Vec<u8>, chunk: &[u8]) {
    buf.extend_from_slice(chunk);
    if buf.len() > LONG_OUTPUT_LIMIT {
        buf.drain(..buf.len() - LONG_OUTPUT_LIMIT);
    }
}

/// 长任务核心循环：收 stdout / stderr（各自有界），以 `ExitStatus` 为完成事实。
///
/// 拆出接收 `&mut dyn ExecChannel` 的版本，假通道测试才能覆盖超时、取消、`Lost`
/// 这些路径（与 `download_over` 同样的理由）。
async fn run_long_over(
    ch: &mut dyn ExecChannel,
    timeout: Duration,
    mut cancel: Option<&mut watch::Receiver<bool>>,
) -> Result<LongOutput, LongError> {
    let deadline = tokio::time::Instant::now() + timeout;
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();

    loop {
        let event = match cancel.as_deref_mut() {
            Some(rx) => tokio::select! {
                biased;
                // 取消优先：与现有传输路径一致，先关通道再返回。
                _ = wait_cancel(rx) => {
                    close_quietly(ch).await;
                    return Err(LongError::Cancelled);
                }
                _ = tokio::time::sleep_until(deadline) => {
                    close_quietly(ch).await;
                    return Err(LongError::TimedOut);
                }
                event = ch.recv() => event,
            },
            None => tokio::select! {
                biased;
                _ = tokio::time::sleep_until(deadline) => {
                    close_quietly(ch).await;
                    return Err(LongError::TimedOut);
                }
                event = ch.recv() => event,
            },
        };

        match event {
            Some(ExecEvent::Stdout(data)) => push_output_tail(&mut stdout, &data),
            Some(ExecEvent::Stderr(data)) => push_output_tail(&mut stderr, &data),
            Some(ExecEvent::Exit(code)) => {
                // 退出码是唯一完成事实；随后的 Eof / Close 不再等待。
                close_quietly(ch).await;
                return Ok(LongOutput {
                    exit: code,
                    stdout: String::from_utf8_lossy(&stdout).into_owned(),
                    stderr: String::from_utf8_lossy(&stderr).into_owned(),
                });
            }
            // Eof 只表示不再有数据，退出码之后才到，继续等。
            Some(ExecEvent::Eof) => {}
            // exec 被服务端拒绝：与常驻 shell 同一句话，而不是笼统的「删除中断」。
            Some(ExecEvent::Rejected) => {
                close_quietly(ch).await;
                return Err(LongError::Other(AppError::Ssh(
                    shell_fs::EXEC_DISABLED.into(),
                )));
            }
            // 通道先于 ExitStatus 消失：不能把它伪装成某个退出码。
            Some(ExecEvent::Closed) | None => {
                close_quietly(ch).await;
                return Err(LongError::Lost);
            }
        }
    }
}

/// 在独占通道上跑一条长任务（递归删除 / 后续压缩解压）。
///
/// `script` 必须是编译期常量（[`sh_command`] 会压成单行并拒绝引号 / 感叹号），
/// `args` 由调用方预先编码：路径用 [`octal_arg`]，数字直接 `to_string()`。
#[allow(dead_code)] // 调用面在后续任务接入。
pub(crate) async fn run_long(
    ssh: &SshManager,
    session_id: &str,
    script: &str,
    args: &[String],
    timeout: Duration,
    cancel: Option<&mut watch::Receiver<bool>>,
) -> Result<LongOutput, LongError> {
    let mut ch = open_exec(ssh, session_id, &sh_command(script, args))
        .await
        .map_err(LongError::Other)?;
    run_long_over(&mut *ch, timeout, cancel).await
}

/// 递归删除命令：`rm -rf -- "$p"`，路径经八进制编码作为位置参数传入。
fn delete_recursive_command(target: &str) -> String {
    let script = format!("{}rm -rf -- \"$p\";", decode_arg("p", 1));
    sh_command(&script, &[octal_arg(target)])
}

/// 删除超时文案：本机只是停止等待，远端的 `rm -rf` 不受 SSH 通道关闭影响。
fn delete_timeout_message(timeout: Duration) -> String {
    format!(
        "删除等待超时（{} 分钟）：本机已停止等待，远端删除可能仍在继续，请稍后刷新确认",
        timeout.as_secs() / 60
    )
}

/// 在已打开的通道上等删除结果：退出码 0 才算成功，其余分类成可行动的文案。
async fn remove_recursive_over(
    ch: &mut dyn ExecChannel,
    timeout: Duration,
) -> Result<(), AppError> {
    match run_long_over(ch, timeout, None).await {
        Ok(LongOutput { exit: 0, .. }) => Ok(()),
        Ok(out) => Err(AppError::Ssh(format!(
            "删除失败：远端命令退出码 {}{}",
            out.exit,
            stderr_suffix(out.stderr.as_bytes())
        ))),
        Err(LongError::TimedOut) => Err(AppError::Ssh(delete_timeout_message(timeout))),
        // remove_recursive 目前不传取消源，这里只是保持枚举完整；若将来接入取消，
        // 文案同样必须说明远端可能继续。
        Err(LongError::Cancelled) => Err(AppError::Ssh(
            "删除已取消：本机已停止等待，远端删除可能仍在继续，请稍后刷新确认".into(),
        )),
        Err(LongError::Lost) => Err(AppError::Ssh(
            "删除中断：连接在删除完成前断开，远端删除可能仍在继续，请刷新确认".into(),
        )),
        Err(LongError::Other(e)) => Err(e),
    }
}

/// 递归删除远端目录 / 文件。
///
/// **先 [`normalize_delete_target`] 再开通道**：根目录这类目标必须在本地直接
/// 拒绝，既不产生远程往返，也不会因为会话恰好不可用而把「拒绝删除 /」说成
/// 「会话不存在」。关闭通道只能停止本机等待，远端 `rm` 可能继续执行，超时 /
/// 取消 / 中断文案都如实说明这一点。
#[allow(dead_code)] // 调用面在后续任务接入。
pub(crate) async fn remove_recursive(
    ssh: &SshManager,
    session_id: &str,
    path: &str,
    timeout: Duration,
) -> Result<(), AppError> {
    let target = normalize_delete_target(path)?;
    let mut ch = open_exec(ssh, session_id, &delete_recursive_command(&target)).await?;
    remove_recursive_over(&mut *ch, timeout).await
}

#[cfg(test)]
mod tests {
    use std::pin::Pin;
    use std::task::{Context, Poll};
    use std::time::Duration;

    use tokio::io::AsyncWrite;
    use tokio::sync::watch;
    use tokio::time::Instant;

    use super::{
        download_command, download_over, push_stderr_tail, DownloadError, DownloadExpectation,
        ExecEvent, FakeExec, STDERR_TAIL_LIMIT,
    };

    fn watch_flag(initial: bool) -> (watch::Sender<bool>, watch::Receiver<bool>) {
        watch::channel(initial)
    }

    #[tokio::test]
    async fn download_succeeds_on_exact_bytes_and_exit_zero() {
        let mut fake = FakeExec::new(vec![
            ExecEvent::Stdout(b"hello ".to_vec()),
            ExecEvent::Stdout(b"world".to_vec()),
            ExecEvent::Exit(0),
            ExecEvent::Eof,
            ExecEvent::Closed,
        ]);
        let mut sink = Vec::new();
        let (_tx, mut cancel) = watch_flag(false);
        let mut progress = Vec::new();
        let mut on_progress = |written: u64| progress.push(written);

        let written = download_over(&mut fake, 11, &mut sink, &mut cancel, &mut on_progress)
            .await
            .expect("字节数与 Exit(0) 都满足时应成功");

        assert_eq!(written, 11);
        assert_eq!(sink, b"hello world");
        assert_eq!(progress, vec![6, 11], "每段 stdout 后都回调一次累计字节数");
        assert!(fake.sent().is_empty(), "下载不应向远端写入数据");
    }

    #[tokio::test]
    async fn download_fails_without_exit_status() {
        let mut fake = FakeExec::new(vec![
            ExecEvent::Stdout(b"abcde".to_vec()),
            ExecEvent::Closed,
        ]);
        let mut sink = Vec::new();
        let (_tx, mut cancel) = watch_flag(false);

        let error = download_over(&mut fake, 5, &mut sink, &mut cancel, &mut |_| {})
            .await
            .expect_err("没有 Exit 就不能算下载完成");

        assert!(
            error.to_string().contains("下载中断：连接在传输完成前关闭"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn download_fails_on_growth() {
        let mut fake = FakeExec::new(vec![
            ExecEvent::Stdout(b"abcdef".to_vec()),
            ExecEvent::Exit(0),
            ExecEvent::Closed,
        ]);
        let mut sink = Vec::new();
        let (_tx, mut cancel) = watch_flag(false);

        let error = download_over(&mut fake, 4, &mut sink, &mut cancel, &mut |_| {})
            .await
            .expect_err("写入超过 stat 大小说明源文件正在被修改");

        let message = error.to_string();
        assert!(message.contains("预期 4 字节"), "{message}");
        assert!(message.contains("实际写入 6 字节"), "{message}");
        assert!(message.contains("可能有程序正在更改此文件"), "{message}");
    }

    /// `/proc` / `/sys` 伪文件的 stat.size 为 0，但 `cat` 有输出：整读路径不能再
    /// 用「写入 == stat 大小」判失败，必须读到 EOF 就成功。
    #[tokio::test]
    async fn download_until_eof_succeeds_when_stat_size_is_zero() {
        let mut fake = FakeExec::new(vec![
            ExecEvent::Stdout(b"abc".to_vec()),
            ExecEvent::Stdout(b"de".to_vec()),
            ExecEvent::Exit(0),
            ExecEvent::Eof,
            ExecEvent::Closed,
        ]);
        let mut sink = Vec::new();
        let (_tx, mut cancel) = watch_flag(false);

        let written = download_over(
            &mut fake,
            DownloadExpectation::UntilEof { max: 10 },
            &mut sink,
            &mut cancel,
            &mut |_| {},
        )
        .await
        .expect("stat.size=0 但有输出时应读到 EOF 成功");

        assert_eq!(written, 5);
        assert_eq!(sink, b"abcde");
    }

    /// 大小不可信不等于没有上限：超过 max 必须立即停读并报 `TooLarge`，
    /// 让 `read_all` 沿用「文件过大，改用 bash 分段读」的既有文案。
    #[tokio::test]
    async fn download_until_eof_reports_too_large() {
        let mut fake = FakeExec::new(vec![
            ExecEvent::Stdout(b"0123456789".to_vec()),
            ExecEvent::Stdout(b"x".to_vec()),
            ExecEvent::Exit(0),
            ExecEvent::Closed,
        ]);
        let mut sink = Vec::new();
        let (_tx, mut cancel) = watch_flag(false);

        let error = download_over(
            &mut fake,
            DownloadExpectation::UntilEof { max: 10 },
            &mut sink,
            &mut cancel,
            &mut |_| {},
        )
        .await
        .expect_err("超过 max 必须失败");

        assert!(
            matches!(error, DownloadError::TooLarge(11)),
            "应是 TooLarge(11)，实际 {error:?}"
        );
        assert!(fake.is_closed(), "超限后必须关闭通道");
    }

    #[tokio::test]
    async fn download_fails_on_short_read() {
        let mut fake = FakeExec::new(vec![
            ExecEvent::Stdout(b"abc".to_vec()),
            ExecEvent::Exit(0),
            ExecEvent::Closed,
        ]);
        let mut sink = Vec::new();
        let (_tx, mut cancel) = watch_flag(false);

        let error = download_over(&mut fake, 10, &mut sink, &mut cancel, &mut |_| {})
            .await
            .expect_err("写入少于预期不能算成功");

        assert!(
            error
                .to_string()
                .contains("下载不完整：预期 10 字节，实际写入 3 字节"),
            "{error}"
        );
    }

    /// 成功判据是「字节数正确 + Exit(0)」，不是「收到 Closed」。
    /// 服务端只发 exit-status、延迟 / 省略 close 时不能被 120 秒停滞超时误杀。
    #[tokio::test]
    async fn download_succeeds_on_exit_zero_without_close() {
        let mut fake = FakeExec::new(vec![
            ExecEvent::Stdout(b"abcde".to_vec()),
            ExecEvent::Exit(0),
        ]);
        let mut sink = Vec::new();
        let (_tx, mut cancel) = watch_flag(false);

        let written = download_over(&mut fake, 5, &mut sink, &mut cancel, &mut |_| {})
            .await
            .expect("Exit(0) 与预期字节数已满足，不应再等 Closed");

        assert_eq!(written, 5);
        assert_eq!(sink, b"abcde");
        assert!(fake.is_closed(), "结束前必须释放通道");
    }

    /// `UntilEof` 同样以 Exit(0) 收尾，不依赖 Closed。
    #[tokio::test]
    async fn download_until_eof_succeeds_on_exit_zero_without_close() {
        let mut fake = FakeExec::new(vec![
            ExecEvent::Stdout(b"abc".to_vec()),
            ExecEvent::Exit(0),
        ]);
        let mut sink = Vec::new();
        let (_tx, mut cancel) = watch_flag(false);

        let written = download_over(
            &mut fake,
            DownloadExpectation::UntilEof { max: 10 },
            &mut sink,
            &mut cancel,
            &mut |_| {},
        )
        .await
        .expect("Exit(0) 后应直接成功");

        assert_eq!(written, 3);
        assert_eq!(sink, b"abc");
        assert!(fake.is_closed());
    }

    /// 非零退出没有后续 Closed 时仍要报错，并带上退出前的 stderr。
    #[tokio::test]
    async fn download_reports_stderr_on_nonzero_exit_without_close() {
        let mut fake = FakeExec::new(vec![
            ExecEvent::Stderr(b"cat: /x: No such file or directory\n".to_vec()),
            ExecEvent::Exit(1),
        ]);
        let mut sink = Vec::new();
        let (_tx, mut cancel) = watch_flag(false);

        let error = download_over(&mut fake, 0, &mut sink, &mut cancel, &mut |_| {})
            .await
            .expect_err("非 0 退出必须报错");
        let message = error.to_string();

        assert!(
            message.contains("cat: /x: No such file or directory"),
            "{message}"
        );
        assert!(message.contains("退出码 1"), "{message}");
        assert!(fake.is_closed(), "报错前也必须释放通道");
    }

    /// `ForceCommand internal-sftp` 等服务端会直接拒绝 exec；必须给出与常驻
    /// shell 相同的解释，而不是笼统的「下载中断」。
    #[tokio::test]
    async fn download_reports_exec_rejected() {
        let mut fake = FakeExec::new(vec![ExecEvent::Rejected]);
        let mut sink = Vec::new();
        let (_tx, mut cancel) = watch_flag(false);

        let error = download_over(&mut fake, 0, &mut sink, &mut cancel, &mut |_| {})
            .await
            .expect_err("exec 被拒必须报错");

        assert!(
            error
                .to_string()
                .contains("当前服务器禁止命令通道（exec），文件功能不可用"),
            "{error}"
        );
        assert!(fake.is_closed());
    }

    #[tokio::test(start_paused = true)]
    async fn download_cancel_closes_channel() {
        let mut fake = FakeExec::stalling();
        let mut sink = Vec::new();
        let (tx, mut cancel) = watch_flag(false);
        // 挂起 1 秒后取消：此时循环正阻塞在 recv 上。
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let _ = tx.send(true);
        });

        let error = download_over(&mut fake, 10, &mut sink, &mut cancel, &mut |_| {})
            .await
            .expect_err("取消必须返回错误");

        assert!(error.to_string().contains("下载已取消"), "{error}");
        assert!(fake.eof_sent(), "取消时应向远端发 eof");
        assert!(fake.is_closed(), "取消时应关闭通道");
    }

    #[tokio::test]
    async fn download_reports_stderr_on_nonzero_exit() {
        let mut fake = FakeExec::new(vec![
            ExecEvent::Stderr(b"cat: /x: No such file or directory\n".to_vec()),
            ExecEvent::Exit(1),
            ExecEvent::Closed,
        ]);
        let mut sink = Vec::new();
        let (_tx, mut cancel) = watch_flag(false);

        let error = download_over(&mut fake, 0, &mut sink, &mut cancel, &mut |_| {})
            .await
            .expect_err("非 0 退出必须报错");

        let message = error.to_string();
        assert!(
            message.contains("cat: /x: No such file or directory"),
            "{message}"
        );
        assert!(message.contains("退出码 1"), "{message}");
    }

    #[tokio::test(start_paused = true)]
    async fn download_stalls_after_120s() {
        let mut fake = FakeExec::stalling();
        let mut sink = Vec::new();
        let (_tx, mut cancel) = watch_flag(false);

        let started = Instant::now();
        let error = download_over(&mut fake, 10, &mut sink, &mut cancel, &mut |_| {})
            .await
            .expect_err("120 秒无 stdout 必须报停滞");
        let elapsed = started.elapsed();

        assert!(error.to_string().contains("下载停滞超过 120 秒"), "{error}");
        assert!(
            elapsed >= Duration::from_secs(120),
            "应在 120 秒后超时，实际 {elapsed:?}"
        );
        assert!(
            elapsed < Duration::from_secs(121),
            "不应超出 120 秒太多，实际 {elapsed:?}"
        );
    }

    /// 恒失败的 sink：模拟磁盘满 / 权限错误。
    struct FailingSink;

    impl AsyncWrite for FailingSink {
        fn poll_write(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            _buf: &[u8],
        ) -> Poll<std::io::Result<usize>> {
            Poll::Ready(Err(std::io::Error::other("disk full")))
        }

        fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    /// 回归：本地写失败时不能只靠 drop（russh 的 Channel 没有 Drop），必须显式
    /// eof + close，否则远端 `cat` 和通道会挂到 SSH 会话结束。
    #[tokio::test]
    async fn download_closes_channel_when_sink_write_fails() {
        let mut fake = FakeExec::new(vec![
            ExecEvent::Stdout(b"abc".to_vec()),
            ExecEvent::Exit(0),
            ExecEvent::Closed,
        ]);
        let mut sink = FailingSink;
        let (_tx, mut cancel) = watch_flag(false);

        let error = download_over(&mut fake, 3, &mut sink, &mut cancel, &mut |_| {})
            .await
            .expect_err("本地写入失败必须报错");

        assert!(error.to_string().contains("写入本地文件失败"), "{error}");
        assert!(fake.eof_sent(), "写入失败时应向远端发 eof");
        assert!(fake.is_closed(), "写入失败时应关闭通道");
    }

    #[test]
    fn stderr_tail_keeps_only_the_last_2kb() {
        let mut buf = Vec::new();
        push_stderr_tail(&mut buf, &b"a".repeat(3000));
        push_stderr_tail(&mut buf, b"tail");
        assert_eq!(buf.len(), STDERR_TAIL_LIMIT);
        assert!(buf.ends_with(b"tail"));
    }

    #[test]
    fn download_command_encodes_path_and_stays_single_line() {
        let command = download_command("/tmp/it's");
        assert!(!command.contains('\n'), "{command}");
        assert!(command.contains("exec cat -- \"$p\";"), "{command}");
        // 路径按字节八进制编码，登录 shell 看不到单引号。
        assert!(
            command.contains(r"'\057\164\155\160\057\151\164\047\163'"),
            "{command}"
        );
    }
}

/// 上传 / 两阶段提交的假通道测试：Windows CI 也覆盖退出码映射、两阶段提交、
/// 取消与本地增长检测，不必等一台真服务器。
#[cfg(test)]
mod upload_tests {
    use std::time::Duration;

    use tokio::sync::watch;
    use tokio::time::Instant;

    use super::{
        check_read_stat, commit_command, commit_over, commit_script, octal_arg, read_sidecar_path,
        stream_unknown_over, unknown_script, upload_command, upload_over, upload_script,
        ReadAllError, ShellStat, UploadSize, COMMIT_FUNCTIONS,
    };
    use crate::ssh::shell_transfer::{ExecChannel, ExecEvent, FakeExec, SendOrRecv};

    fn watch_flag(initial: bool) -> (watch::Sender<bool>, watch::Receiver<bool>) {
        watch::channel(initial)
    }

    /// 驱动一次 Known 路径上传，返回（结果文案、是否发过 eof、是否已关闭通道）。
    async fn run_upload(
        events: Vec<ExecEvent>,
        source: &[u8],
        size: u64,
    ) -> (Result<u64, String>, bool, bool) {
        let mut fake = FakeExec::new(events);
        let mut source: &[u8] = source;
        let (_tx, mut cancel) = watch_flag(false);
        let result = upload_over(&mut fake, &mut source, size, &mut cancel, &mut |_| {})
            .await
            .map_err(|error| error.to_string());
        (result, fake.eof_sent(), fake.is_closed())
    }

    fn stat_of(size: u64, is_dir: bool) -> ShellStat {
        ShellStat {
            is_dir,
            is_file: !is_dir,
            is_symlink: false,
            size,
            mode: if is_dir { 0o040755 } else { 0o100644 },
            mtime: 0,
        }
    }

    #[test]
    fn upload_size_variants_exist() {
        assert!(matches!(UploadSize::Unknown, UploadSize::Unknown));
        assert!(matches!(UploadSize::Known(3), UploadSize::Known(3)));
    }

    #[test]
    fn upload_command_pins_trap_rendering_and_stays_single_line() {
        let command = upload_command("/tmp/it's", 10, true);
        assert!(!command.contains('\n'), "脚本必须压成单行：{command}");
        // trap 在双引号里必须保留反斜杠 + 美元符，远端 sh 才会在触发时引用 $sidecar。
        assert!(
            command.contains(r#"trap "rm -f \"\$sidecar\"" EXIT;"#),
            "{command}"
        );
        assert!(
            command.contains(r#"trap "rm -f \"\$sidecar\"; exit 1" HUP INT TERM;"#),
            "{command}"
        );
        assert!(
            command.contains("head -c \"$size\" > \"$sidecar\" || exit 4;"),
            "{command}"
        );
        // wc -c 必须数值比较：BSD 的输出带前导空格，字符串比较永远不相等。
        assert!(command.contains("[ \"$got\" -eq \"$size\" ]"), "{command}");
        // 路径只出现在位置参数里（八进制编码），不拼进脚本文本。
        assert!(
            command.contains(octal_arg("/tmp/it's").as_str()),
            "{command}"
        );
    }

    #[test]
    fn commit_command_renders_parameters_and_trap() {
        let command = commit_command("/t/f", "/t/.f.marcel-upload-1", false);
        assert!(!command.contains('\n'), "{command}");
        assert!(
            command.contains(r#"trap "rm -f \"\$sidecar\"" EXIT;"#),
            "{command}"
        );
        assert!(
            command.contains(r#"sidecar=$(printf "$2"; printf x);"#),
            "{command}"
        );
        assert!(command.contains("marcel_prepare;"), "{command}");
        assert!(command.contains("marcel_finish;"), "{command}");
        assert!(command.contains(octal_arg("/t/f").as_str()), "{command}");
        assert!(
            command.contains(octal_arg("/t/.f.marcel-upload-1").as_str()),
            "{command}"
        );
    }

    /// `upload.sh` / `commit.sh` 会被 `sh_command` 压成单行并包进单引号：
    /// 含 `'` 会 panic（脚本常量写错），含 `!` 会触发部分 shell 的历史展开。
    ///
    /// `#` 只禁止**注释**：`${target##*/}` 里的 `#` 是参数展开操作符，不是注释；
    /// 但换行被压成空格后，真正的注释（行首 `#` 或 `; #`）会把后面整段脚本吞掉。
    ///
    /// `init.sh` 不在此列：它经 stdin 整段写入（保留换行），单引号与 `!` 都合法。
    #[test]
    fn scripts_are_single_line_safe() {
        for (name, script) in [
            ("upload.sh", include_str!("upload.sh")),
            ("commit.sh", include_str!("commit.sh")),
            ("unknown.sh", include_str!("unknown.sh")),
        ] {
            assert!(!script.contains('\''), "{name} 含单引号");
            assert!(!script.contains('!'), "{name} 含感叹号");
            assert!(
                !script
                    .lines()
                    .any(|line| line.trim_start().starts_with('#')),
                "{name} 含注释行，压成单行后会吞掉后续脚本"
            );
            assert!(
                !script.replace('\n', " ").contains("# "),
                "{name} 含行尾注释，压成单行后会吞掉后续脚本"
            );
        }
        // 共享函数不走 include_str!，单独钉住同样的约束。
        assert!(
            !COMMIT_FUNCTIONS.contains('\''),
            "COMMIT_FUNCTIONS 含单引号"
        );
        assert!(!COMMIT_FUNCTIONS.contains('!'), "COMMIT_FUNCTIONS 含感叹号");
        assert!(
            !COMMIT_FUNCTIONS.replace('\n', " ").contains("# "),
            "COMMIT_FUNCTIONS 含行尾注释，压成单行后会吞掉后续脚本"
        );
    }

    /// 与 `init_script` 同理：`include_str!` 读到 CRLF 时远端 `sh` 会整份失效，
    /// 拼接成脚本前必须归一化。
    #[test]
    fn upload_scripts_have_no_carriage_returns() {
        assert!(!upload_script().contains('\r'));
        assert!(!commit_script().contains('\r'));
        assert!(!unknown_script().contains('\r'));
    }

    /// 裸相对路径（没有 `/`）不能直接把 `${target%/*}` 当父目录用：对 `notes.txt`
    /// 它会原样返回文件名，sidecar 会被拼到 `notes.txt/` 下面。
    ///
    /// 行为由 `upload_real_sh_tests` 在 unix 上实跑验证；CI 只在 Windows 上跑，
    /// 这里至少钉住脚本里的回退分支，防止修复被静默删掉。
    #[test]
    fn scripts_fall_back_to_current_dir_for_bare_relative_targets() {
        for (name, script) in [
            ("upload.sh", include_str!("upload.sh")),
            ("unknown.sh", include_str!("unknown.sh")),
        ] {
            assert!(
                script.contains("*/*) dir=${target%/*};;"),
                "{name} 缺目录派生分支"
            );
            assert!(script.contains("*) dir=.;;"), "{name} 缺当前目录回退");
        }
        assert!(
            COMMIT_FUNCTIONS.contains("marcel_parent()"),
            "共享提交函数缺父目录帮助函数"
        );
        assert!(
            COMMIT_FUNCTIONS.contains("*) printf .;;"),
            "marcel_parent 缺当前目录回退"
        );
    }

    #[tokio::test]
    async fn upload_succeeds_on_exact_bytes_and_exit_zero() {
        let mut fake = FakeExec::new(vec![ExecEvent::Exit(0), ExecEvent::Eof, ExecEvent::Closed]);
        let mut source: &[u8] = b"hello world";
        let (_tx, mut cancel) = watch_flag(false);
        let mut progress = Vec::new();
        let mut on_progress = |written: u64| progress.push(written);

        let written = upload_over(&mut fake, &mut source, 11, &mut cancel, &mut on_progress)
            .await
            .expect("字节数与 Exit(0) 都满足时应成功");

        assert_eq!(written, 11);
        assert_eq!(fake.sent(), b"hello world".as_slice());
        assert_eq!(progress, vec![11], "每发送一段都应回调累计字节数");
        assert!(fake.eof_sent(), "数据发完后必须向远端发 eof");
        assert!(fake.is_closed(), "结束后必须关闭通道");
    }

    #[tokio::test]
    async fn upload_maps_exit_codes() {
        // 3：目标已存在且未要求替换
        let (result, eof, closed) = run_upload(
            vec![
                ExecEvent::Stderr(b"E:EXISTS\n".to_vec()),
                ExecEvent::Exit(3),
                ExecEvent::Closed,
            ],
            b"abc",
            3,
        )
        .await;
        let error = result.unwrap_err();
        assert!(
            error.contains("远程文件已存在，请先删除或重命名再上传"),
            "{error}"
        );
        assert!(eof && closed);

        // 7：目标是目录
        let (result, ..) = run_upload(
            vec![
                ExecEvent::Stderr(b"E:ISDIR\n".to_vec()),
                ExecEvent::Exit(7),
                ExecEvent::Closed,
            ],
            b"abc",
            3,
        )
        .await;
        let error = result.unwrap_err();
        assert!(error.contains("目标路径已存在同名目录"), "{error}");

        // 4：打开 sidecar 失败
        let (result, ..) = run_upload(
            vec![
                ExecEvent::Stderr(b"sh: cannot create /x/y: Permission denied\n".to_vec()),
                ExecEvent::Exit(4),
                ExecEvent::Closed,
            ],
            b"abc",
            3,
        )
        .await;
        let error = result.unwrap_err();
        assert!(
            error.contains("打开远程文件失败：sh: cannot create /x/y: Permission denied；请检查目标目录写权限和磁盘空间"),
            "{error}"
        );

        // 5：实际字节数少于声明大小；got 从远端 stderr 的 E:SHORT 读取
        let (result, ..) = run_upload(
            vec![
                ExecEvent::Stderr(b"E:SHORT 3\n".to_vec()),
                ExecEvent::Exit(5),
                ExecEvent::Closed,
            ],
            b"abc",
            10,
        )
        .await;
        let error = result.unwrap_err();
        assert!(
            error.contains("上传不完整：预期 10 字节，实际上传 3 字节"),
            "{error}"
        );

        // 6：提交失败
        let (result, ..) = run_upload(
            vec![
                ExecEvent::Stderr(b"mv: cannot move\n".to_vec()),
                ExecEvent::Exit(6),
                ExecEvent::Closed,
            ],
            b"abc",
            3,
        )
        .await;
        let error = result.unwrap_err();
        assert!(
            error.contains("提交远程文件失败: mv: cannot move"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn upload_closed_without_exit_reports_unknown_commit() {
        let (result, eof, closed) = run_upload(vec![ExecEvent::Closed], b"abc", 3).await;
        let error = result.unwrap_err();
        assert!(error.contains("提交结果未知，请刷新确认"), "{error}");
        assert!(eof && closed);
    }

    /// exec 被拒绝时不能再报「提交结果未知」：服务器根本没有提供命令通道。
    #[tokio::test]
    async fn upload_reports_exec_rejected() {
        let (result, eof, closed) = run_upload(vec![ExecEvent::Rejected], b"abc", 3).await;
        let error = result.unwrap_err();
        assert!(
            error.contains("当前服务器禁止命令通道（exec），文件功能不可用"),
            "{error}"
        );
        assert!(eof && closed);
    }

    /// 目录目标的文案与 replace 无关（目录优先于「已存在」判断）。
    /// 客户端只看退出码；「replace=0 时脚本仍以 7 退出」由真实 sh 测试覆盖。
    #[tokio::test]
    async fn upload_maps_isdir_exit_before_exists() {
        let (result, ..) = run_upload(
            vec![
                ExecEvent::Stderr(b"E:ISDIR\n".to_vec()),
                ExecEvent::Exit(7),
                ExecEvent::Closed,
            ],
            b"abc",
            3,
        )
        .await;
        let error = result.unwrap_err();
        assert!(error.contains("目标路径已存在同名目录"), "{error}");
        assert!(!error.contains("远程文件已存在"), "{error}");
    }

    /// 首个 send 就失败、退出码 7 随后才「到达」的通道。
    ///
    /// 复现文件大于 SSH 窗口的真实顺序：写失败先发生，客户端必须在 drain
    /// 窗口里读到 Exit(7)，否则只会报「写入远程文件失败」。
    struct SendFailsThenExit {
        exit_ready: bool,
        closed: bool,
    }

    #[async_trait::async_trait]
    impl ExecChannel for SendFailsThenExit {
        async fn send(&mut self, _data: &[u8]) -> Result<(), String> {
            // send 失败之后，远端退出事实才算「到达」本地。
            self.exit_ready = true;
            Err("ssh window is full".into())
        }

        async fn send_eof(&mut self) -> Result<(), String> {
            Ok(())
        }

        async fn recv(&mut self) -> Option<ExecEvent> {
            if self.exit_ready {
                Some(ExecEvent::Exit(7))
            } else {
                // 退出事实没到之前 recv 必须挂起，让 select 先去尝试 send。
                std::future::pending::<()>().await;
                None
            }
        }

        async fn close(&mut self) {
            self.closed = true;
        }
    }

    /// 任何数据都还没发出去、远端已经 Exit(3) 的通道。
    ///
    /// `send` 永久挂起模拟窗口满；recv 先交付退出码。客户端必须立刻停止发送
    /// 并报「已存在」，而不是继续等 send。
    struct ExitBeforeSend {
        exit: Option<u32>,
        sent: Vec<u8>,
        closed: bool,
    }

    #[async_trait::async_trait]
    impl ExecChannel for ExitBeforeSend {
        async fn send(&mut self, _data: &[u8]) -> Result<(), String> {
            std::future::pending::<()>().await;
            Ok(())
        }

        async fn send_eof(&mut self) -> Result<(), String> {
            Ok(())
        }

        async fn recv(&mut self) -> Option<ExecEvent> {
            match self.exit.take() {
                Some(code) => Some(ExecEvent::Exit(code)),
                None => {
                    std::future::pending::<()>().await;
                    None
                }
            }
        }

        /// 窗口已满：send 永远不会完成，只能从 recv 拿到提前退出的事实。
        async fn send_or_recv(
            &mut self,
            _data: &[u8],
            _stderr: &mut Vec<u8>,
        ) -> SendOrRecv {
            SendOrRecv::Event(self.recv().await)
        }

        async fn close(&mut self) {
            self.closed = true;
        }
    }

    #[tokio::test]
    async fn upload_reports_directory_when_send_fails_before_exit_7() {
        let mut fake = SendFailsThenExit {
            exit_ready: false,
            closed: false,
        };
        let mut source: &[u8] = b"payload";
        let (_tx, mut cancel) = watch_flag(false);

        let error = upload_over(&mut fake, &mut source, 7, &mut cancel, &mut |_| {})
            .await
            .expect_err("远端已拒绝时不能宣称成功");

        assert!(
            error.to_string().contains("目标路径已存在同名目录"),
            "send 失败后必须优先报出 Exit(7) 的确定性文案: {error}"
        );
        assert!(fake.closed, "失败返回前必须关闭通道");
    }

    #[tokio::test]
    async fn upload_reports_exists_when_exit_3_arrives_before_any_send() {
        let mut fake = ExitBeforeSend {
            exit: Some(3),
            sent: Vec::new(),
            closed: false,
        };
        let mut source: &[u8] = b"payload";
        let (_tx, mut cancel) = watch_flag(false);

        let error = upload_over(&mut fake, &mut source, 7, &mut cancel, &mut |_| {})
            .await
            .expect_err("远端已拒绝时不能宣称成功");

        assert!(
            error
                .to_string()
                .contains("远程文件已存在，请先删除或重命名再上传"),
            "提前到达的 Exit(3) 必须映射成「已存在」: {error}"
        );
        assert!(fake.sent.is_empty(), "收到提前退出后不得再发送数据");
        assert!(fake.closed, "失败返回前必须关闭通道");
    }

    /// 未知大小的数据通道必须先报告 sidecar 路径，客户端在此之前不得发送数据。
    #[tokio::test]
    async fn unknown_sidecar_line_is_read_before_streaming() {
        let mut fake = FakeExec::new(vec![
            ExecEvent::Stdout(b"SIDECAR:/mnt/real/.f.marcel-upload-1\0".to_vec()),
            ExecEvent::Exit(0),
            ExecEvent::Closed,
        ]);
        let (_tx, mut cancel) = watch_flag(false);
        let path = read_sidecar_path(&mut fake, &mut cancel)
            .await
            .expect("第一帧应是 sidecar 路径");
        assert_eq!(path, "/mnt/real/.f.marcel-upload-1");
        assert!(fake.sent().is_empty(), "拿到 sidecar 路径之前不能发送数据");
    }

    /// NUL 分帧：路径里有换行、且跨两个 stdout 分片时也必须原样拼回。
    #[tokio::test]
    async fn unknown_sidecar_frame_keeps_hostile_path_intact() {
        let mut fake = FakeExec::new(vec![
            ExecEvent::Stdout(b"SIDECAR:/mnt/re".to_vec()),
            ExecEvent::Stdout(b"al/.f\nn.marcel-upload-1\0".to_vec()),
            ExecEvent::Closed,
        ]);
        let (_tx, mut cancel) = watch_flag(false);
        let path = read_sidecar_path(&mut fake, &mut cancel).await.unwrap();
        assert_eq!(path, "/mnt/real/.f\nn.marcel-upload-1");
    }

    /// 目标符号链接解析失败时只能不提交、报错，绝不能猜一个路径去 mv。
    #[tokio::test]
    async fn unknown_sidecar_resolution_failure_is_reported() {
        let mut fake = FakeExec::new(vec![
            ExecEvent::Stderr(b"readlink: not found\n".to_vec()),
            ExecEvent::Exit(8),
            ExecEvent::Closed,
        ]);
        let (_tx, mut cancel) = watch_flag(false);
        let error = read_sidecar_path(&mut fake, &mut cancel)
            .await
            .expect_err("解析失败必须报错而不是猜路径");
        assert!(
            error.to_string().contains("无法解析远程目标的真实路径"),
            "{error}"
        );
        assert!(fake.is_closed());
    }

    /// sidecar 打不开（exit 4）必须映射成「打开远程文件失败」，而不是通用退出码。
    #[tokio::test]
    async fn unknown_sidecar_open_failure_is_reported() {
        let mut fake = FakeExec::new(vec![
            ExecEvent::Stderr(b"sh: cannot create /x/y: Permission denied\n".to_vec()),
            ExecEvent::Exit(4),
            ExecEvent::Closed,
        ]);
        let (_tx, mut cancel) = watch_flag(false);
        let error = read_sidecar_path(&mut fake, &mut cancel)
            .await
            .expect_err("打不开 sidecar 必须报错");
        assert!(
            error
                .to_string()
                .contains("打开远程文件失败：sh: cannot create /x/y: Permission denied"),
            "{error}"
        );
        assert!(fake.is_closed());
    }

    /// 帧发出之后 `cat > sidecar` 才失败（磁盘满等）也走同一文案。
    #[tokio::test]
    async fn unknown_data_stage_maps_open_failure() {
        let mut fake = FakeExec::new(vec![
            ExecEvent::Stderr(b"sh: cannot create /x/y: No space left on device\n".to_vec()),
            ExecEvent::Exit(4),
            ExecEvent::Closed,
        ]);
        let mut source: &[u8] = b"";
        let (_tx, mut cancel) = watch_flag(false);
        let error = stream_unknown_over(&mut fake, &mut source, &mut cancel, &mut |_| {})
            .await
            .expect_err("远端 cat 打开失败必须报错");
        assert!(
            error
                .to_string()
                .contains("打开远程文件失败：sh: cannot create /x/y: No space left on device"),
            "{error}"
        );
        assert!(fake.is_closed());
    }

    /// 两阶段提交阶段：数据通道已确认 Exit(0)，提交通道在 ExitStatus 前关闭。
    #[tokio::test]
    async fn upload_unknown_when_closed_without_exit() {
        let mut commit = FakeExec::new(vec![ExecEvent::Closed]);
        let error = commit_over(&mut commit)
            .await
            .expect_err("提交通道没有 Exit 不能宣称成功");
        assert!(
            error.to_string().contains("提交结果未知，请刷新确认"),
            "{error}"
        );
        assert!(commit.is_closed());
    }

    #[tokio::test]
    async fn upload_detects_local_growth() {
        // 本地读到 6 字节、声明 4 字节：说明源文件正被追加，不能把变化中的内容传上去。
        let (result, eof, closed) =
            run_upload(vec![ExecEvent::Exit(0), ExecEvent::Closed], b"abcdef", 4).await;
        let error = result.unwrap_err();
        assert!(error.contains("预期 4 字节"), "{error}");
        assert!(error.contains("实际 6 字节"), "{error}");
        assert!(error.contains("可能有程序正在更改此文件"), "{error}");
        assert!(eof && closed);
    }

    #[tokio::test(start_paused = true)]
    async fn upload_cancel_sends_eof_and_waits_for_exit() {
        let mut fake = FakeExec::stalling();
        let (tx, mut cancel) = watch_flag(false);
        let mut source: &[u8] = b"payload";
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let _ = tx.send(true);
        });

        let started = Instant::now();
        let error = upload_over(&mut fake, &mut source, 7, &mut cancel, &mut |_| {})
            .await
            .expect_err("取消必须返回错误");
        let elapsed = started.elapsed();

        assert!(error.to_string().contains("上传已取消"), "{error}");
        assert!(
            fake.eof_sent(),
            "取消时应先向远端发 eof，让 wrapper 清理 sidecar"
        );
        assert!(fake.is_closed(), "取消时最终还是必须关闭通道");
        assert!(
            elapsed >= Duration::from_secs(5),
            "发 eof 后应最多等 5 秒 Exit，实际 {elapsed:?}"
        );
        assert!(
            elapsed < Duration::from_secs(7),
            "不应无限等待，实际 {elapsed:?}"
        );
    }

    #[test]
    fn read_all_reports_too_large_before_download() {
        // read_all 在 stat 之后、打开下载通道之前调用这个判定：超限时根本不会开通道。
        assert!(matches!(
            check_read_stat(&stat_of(11, false), 10),
            Err(ReadAllError::TooLarge(11))
        ));
        assert!(matches!(check_read_stat(&stat_of(10, false), 10), Ok(())));
        assert!(matches!(
            check_read_stat(&stat_of(0, true), 10),
            Err(ReadAllError::IsDir)
        ));
    }
}

/// 长任务 exec 通道的假通道测试：覆盖输出收集、超时 / 取消关通道、`Lost`
/// 与退出码的区分，以及递归删除的前置校验和文案。
#[cfg(test)]
mod long_task_tests {
    use std::time::Duration;

    use tokio::sync::watch;

    use super::{
        delete_recursive_command, normalize_delete_target, octal_arg, remove_recursive,
        remove_recursive_over, run_long_over, LongError,
    };
    use crate::ssh::connection::SshManager;
    use crate::ssh::shell_transfer::{ExecEvent, FakeExec};

    fn watch_flag(initial: bool) -> (watch::Sender<bool>, watch::Receiver<bool>) {
        watch::channel(initial)
    }

    /// 成功路径：stdout / stderr 原样收齐，退出码单独保留，通道收尾关闭。
    #[tokio::test]
    async fn run_long_collects_output_and_exit() {
        let mut fake = FakeExec::new(vec![
            ExecEvent::Stdout(b"done\n".to_vec()),
            ExecEvent::Stderr(b"warn: partial\n".to_vec()),
            ExecEvent::Exit(0),
        ]);
        let out = run_long_over(&mut fake, Duration::from_secs(60), None)
            .await
            .expect("收到 Exit 就应完成");
        assert_eq!(out.exit, 0);
        assert_eq!(out.stdout, "done\n");
        assert_eq!(out.stderr, "warn: partial\n");
        assert!(fake.is_closed(), "成功返回也必须释放通道");
    }

    /// 超时：必须关通道，并且错误种类要能被调用方识别为「本机停止等待」。
    #[tokio::test(start_paused = true)]
    async fn run_long_timeout_closes_channel() {
        let mut fake = FakeExec::stalling();
        let result = run_long_over(&mut fake, Duration::from_secs(5), None).await;
        assert!(matches!(result, Err(LongError::TimedOut)));
        assert!(fake.is_closed(), "超时返回前必须关闭通道");
    }

    /// 取消：与超时一样先关闭通道；远端命令是否继续由服务端决定。
    #[tokio::test(start_paused = true)]
    async fn run_long_cancel_closes_channel() {
        let mut fake = FakeExec::stalling();
        let (tx, mut cancel) = watch_flag(false);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let _ = tx.send(true);
        });
        let result = run_long_over(&mut fake, Duration::from_secs(60), Some(&mut cancel)).await;
        assert!(matches!(result, Err(LongError::Cancelled)));
        assert!(fake.is_closed(), "取消返回前必须关闭通道");
    }

    /// 通道在 ExitStatus 之前消失是 Lost，不能伪装成某个非零退出码。
    #[tokio::test]
    async fn run_long_lost_before_exit_is_distinct_from_exit_code() {
        let mut fake = FakeExec::new(vec![ExecEvent::Closed]);
        let result = run_long_over(&mut fake, Duration::from_secs(60), None).await;
        assert!(matches!(result, Err(LongError::Lost)));
    }

    /// exec 被拒绝不是「连接中途断开」：递归删除也必须报命令通道不可用。
    #[tokio::test]
    async fn run_long_reports_exec_rejected() {
        let mut fake = FakeExec::new(vec![ExecEvent::Rejected]);
        let result = run_long_over(&mut fake, Duration::from_secs(60), None).await;
        match result {
            Err(LongError::Other(error)) => assert!(
                error
                    .to_string()
                    .contains("当前服务器禁止命令通道（exec），文件功能不可用"),
                "{error}"
            ),
            other => panic!("应是 Other(禁止命令通道)，实际 {other:?}"),
        }
    }

    /// 非零退出是远端给出的事实，必须原样带回 exit，而不是当成 Lost。
    #[tokio::test]
    async fn run_long_nonzero_exit_is_not_lost() {
        let mut fake = FakeExec::new(vec![ExecEvent::Exit(2)]);
        let out = run_long_over(&mut fake, Duration::from_secs(60), None)
            .await
            .expect("非零退出仍是一份完整结果");
        assert_eq!(out.exit, 2);
    }

    /// 根目录必须在打开通道之前被拒绝：假 ssh 没有任何会话，若先开通道
    /// 错误会变成「会话不存在」，说明校验顺序错了。
    #[tokio::test]
    async fn remove_recursive_rejects_root_before_opening_channel() {
        let ssh = SshManager::new();
        let error = remove_recursive(&ssh, "no-such-session", "/", Duration::from_secs(10))
            .await
            .expect_err("根目录必须拒绝");
        assert!(error.to_string().contains("拒绝删除根目录"), "{error}");
        assert!(!error.to_string().contains("会话不存在"), "{error}");
    }

    /// 末尾斜杠要在编码进命令前剥掉：否则 `rm -rf` 会跟随符号链接删到目标目录。
    #[test]
    fn remove_recursive_strips_trailing_slash() {
        let target = normalize_delete_target("/a/link/").unwrap();
        let command = delete_recursive_command(&target);
        assert!(
            command.contains(&octal_arg(&target)),
            "命令里应包含归一化后的编码路径: {command}"
        );
        assert!(
            !command.trim_end().ends_with("\\057'"),
            "编码路径不能以斜杠结尾: {command}"
        );
        assert!(command.contains(r#"rm -rf -- "$p""#), "{command}");
    }

    /// 非零退出要把远端 stderr 带进用户文案，不能只说一个退出码。
    #[tokio::test]
    async fn remove_recursive_reports_nonzero_exit_with_stderr() {
        let mut fake = FakeExec::new(vec![
            ExecEvent::Stderr(b"rm: cannot remove '/x': Permission denied\n".to_vec()),
            ExecEvent::Exit(1),
        ]);
        let error = remove_recursive_over(&mut fake, Duration::from_secs(60))
            .await
            .expect_err("非零退出必须报错");
        let message = error.to_string();
        assert!(message.contains("删除失败"), "{message}");
        assert!(message.contains("Permission denied"), "{message}");
    }

    /// 超时文案必须诚实说明远端删除可能仍在继续。
    #[tokio::test(start_paused = true)]
    async fn remove_recursive_timeout_says_remote_may_continue() {
        let mut fake = FakeExec::stalling();
        let error = remove_recursive_over(&mut fake, Duration::from_secs(120))
            .await
            .expect_err("超时必须报错");
        assert!(
            error.to_string().contains("删除等待超时（2 分钟）"),
            "{error}"
        );
        assert!(
            error.to_string().contains("远端删除可能仍在继续"),
            "{error}"
        );
        assert!(fake.is_closed());
    }
}

/// 用本机真实 `sh` 跑两份 wrapper 脚本。Windows 上没有 POSIX sh / 权限位语义，
/// 整组测试按平台门控（CI 只在 Windows 上跑，这里需要本地 unix 环境手动执行）。
#[cfg(unix)]
#[cfg(test)]
mod upload_real_sh_tests {
    use std::io::Write;
    use std::os::unix::fs::{symlink, PermissionsExt};
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};

    use super::{commit_script, octal_arg, unknown_script, upload_script};

    fn tmpdir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("marcel-upload-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 直接传参时不再经过外层登录 shell，去掉 `octal_arg` 的外层单引号，
    /// 保留 `\ooo`（`decode_arg` 的 `printf "$1"` 会还原成原始字节）。
    fn encoded(path: &Path) -> String {
        octal_arg(path.to_str().unwrap())
            .trim_matches('\'')
            .to_string()
    }

    fn run_script(
        script: &str,
        args: &[String],
        input: &[u8],
        umask: &str,
    ) -> std::process::Output {
        run_script_in(None, script, args, input, umask)
    }

    /// 同 [`run_script`]，但可指定远端 shell 的工作目录 —— 裸相对路径
    /// （`notes.txt`）的 sidecar 必须落在这一步的 cwd 里。
    fn run_script_in(
        cwd: Option<&Path>,
        script: &str,
        args: &[String],
        input: &[u8],
        umask: &str,
    ) -> std::process::Output {
        let one_line = format!("umask {umask}; {}", script.replace('\n', " "));
        let mut command = Command::new("sh");
        command
            .arg("-c")
            .arg(one_line)
            .arg("sh")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(dir) = cwd {
            command.current_dir(dir);
        }
        let mut child = command.spawn().unwrap();
        {
            let mut stdin = child.stdin.take().unwrap();
            // 目标提前拒绝（exit 3 / 7）时远端已不读 stdin，写失败是正常的。
            let _ = stdin.write_all(input);
        }
        child.wait_with_output().unwrap()
    }

    fn run_wrapper(target: &Path, size: u64, replace: bool, input: &[u8]) -> std::process::Output {
        let args = [
            encoded(target),
            size.to_string(),
            if replace { "1" } else { "0" }.to_string(),
        ];
        run_script(&upload_script(), &args, input, "027")
    }

    fn run_commit(target: &Path, sidecar: &Path, replace: bool) -> std::process::Output {
        let args = [
            encoded(target),
            encoded(sidecar),
            if replace { "1" } else { "0" }.to_string(),
        ];
        run_script(&commit_script(), &args, b"", "027")
    }

    fn sidecars(dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains(".marcel-upload-"))
            .collect()
    }

    fn mode_of(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn wrapper_uploads_new_file_with_default_mode() {
        let dir = tmpdir("new");
        let target = dir.join("f");

        let out = run_wrapper(&target, 5, false, b"hello");

        assert_eq!(
            out.status.code(),
            Some(0),
            "stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"hello");
        // 目标原本不存在：按原 umask（027）算默认权限 0666 & ~027 = 0640。
        assert_eq!(mode_of(&target), 0o640);
        assert!(sidecars(&dir).is_empty(), "成功提交后不应残留 sidecar");

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn wrapper_short_input_keeps_target_and_removes_sidecar() {
        let dir = tmpdir("short");
        let target = dir.join("f");
        std::fs::write(&target, b"old").unwrap();

        // 声明 10 字节，只给 3 字节：wrapper 必须放弃提交并清理 sidecar。
        let out = run_wrapper(&target, 10, true, b"abc");

        assert_eq!(
            out.status.code(),
            Some(5),
            "stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(String::from_utf8_lossy(&out.stderr).contains("E:SHORT 3"));
        assert_eq!(
            std::fs::read(&target).unwrap(),
            b"old",
            "目标必须是逐字节不变的旧内容"
        );
        assert!(sidecars(&dir).is_empty(), "失败后不应残留 sidecar");

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn wrapper_refuses_existing_without_replace() {
        let dir = tmpdir("exists");
        let target = dir.join("f");
        std::fs::write(&target, b"old").unwrap();

        let out = run_wrapper(&target, 3, false, b"new");

        assert_eq!(
            out.status.code(),
            Some(3),
            "stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"old");
        assert!(sidecars(&dir).is_empty());

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn wrapper_refuses_directory_target() {
        let dir = tmpdir("isdir");
        let target = dir.join("d");
        std::fs::create_dir(&target).unwrap();

        // replace=1 也要在链接解析之后拒绝目录：否则 mv 会把 sidecar 移进目录。
        let out = run_wrapper(&target, 3, true, b"new");

        assert_eq!(
            out.status.code(),
            Some(7),
            "stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            std::fs::read_dir(&target).unwrap().count(),
            0,
            "目录里不应出现任何新文件"
        );
        assert!(sidecars(&dir).is_empty());

        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 目录目标与 replace 无关：GUI 上传（replace=0）也必须拿到 exit 7。
    #[test]
    fn wrapper_refuses_directory_target_without_replace() {
        let dir = tmpdir("isdir-noreplace");
        let target = dir.join("d");
        std::fs::create_dir(&target).unwrap();

        let out = run_wrapper(&target, 3, false, b"new");

        assert_eq!(
            out.status.code(),
            Some(7),
            "stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            std::fs::read_dir(&target).unwrap().next().is_none(),
            "目录里不应出现任何新文件"
        );
        assert!(sidecars(&dir).is_empty());

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn wrapper_preserves_mode_and_writes_through_symlink() {
        let dir = tmpdir("symlink");
        let real = dir.join("real");
        std::fs::write(&real, b"old").unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o600)).unwrap();
        let link = dir.join("l");
        symlink(&real, &link).unwrap();

        let out = run_wrapper(&link, 3, true, b"new");

        assert_eq!(
            out.status.code(),
            Some(0),
            "stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            std::fs::read(&real).unwrap(),
            b"new",
            "必须写穿链接指向的真实文件"
        );
        assert_eq!(mode_of(&real), 0o600, "必须还原目标原有权限");
        let link_type = std::fs::symlink_metadata(&link).unwrap().file_type();
        assert!(
            link_type.is_symlink(),
            "链接本身必须保留，不能被普通文件替换"
        );
        assert!(sidecars(&dir).is_empty());

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn wrapper_uploads_to_hostile_path() {
        let dir = tmpdir("hostile");
        let target = dir.join("多\n行 it's");

        let out = run_wrapper(&target, 4, false, b"data");

        assert_eq!(
            out.status.code(),
            Some(0),
            "stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"data");
        assert!(
            sidecars(&dir).is_empty(),
            "含换行 / 单引号的文件名也要清干净 sidecar"
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 解析未知大小数据通道输出的 `SIDECAR:<path>\0` 帧。
    fn parse_sidecar_frame(stdout: &[u8]) -> String {
        let end = stdout
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or_else(|| {
                panic!(
                    "stdout 里没有 NUL 分帧：{:?}",
                    String::from_utf8_lossy(stdout)
                )
            });
        let text = String::from_utf8_lossy(&stdout[..end]);
        text.strip_prefix("SIDECAR:")
            .map(|path| path.to_string())
            .unwrap_or_else(|| panic!("第一帧不是 SIDECAR：{text}"))
    }

    /// 目标是「指向另一个目录的符号链接」：未知大小的数据通道必须把 sidecar
    /// 建在解析后目标的目录里，提交通道的 mv 才不会跨文件系统。
    #[test]
    fn unknown_data_places_sidecar_next_to_resolved_target() {
        let dir = tmpdir("unknown-symlink");
        let real_dir = dir.join("real");
        std::fs::create_dir(&real_dir).unwrap();
        let real_file = real_dir.join("f");
        std::fs::write(&real_file, b"old").unwrap();
        // 生产代码判的是 `[ -L "$target" ]`：只有**末级**是符号链接才会解析。
        // 中间目录是链接时由内核解析，sidecar 与 mv 走同一条路径，不需要脚本插手。
        let link = dir.join("link");
        symlink(&real_file, &link).unwrap();

        let out = run_script(&unknown_script(), &[encoded(&link)], b"payload", "027");
        assert_eq!(
            out.status.code(),
            Some(0),
            "stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );

        let sidecar = parse_sidecar_frame(&out.stdout);
        let sidecar_path = Path::new(&sidecar);
        assert_eq!(
            sidecar_path.parent(),
            Some(real_dir.as_path()),
            "sidecar 必须与解析后的目标同目录：{sidecar}"
        );
        assert_eq!(std::fs::read(sidecar_path).unwrap(), b"payload");

        // 提交通道会再次解析目标；此时 mv 与 sidecar 同目录，不跨设备。
        let out = run_commit(&link, sidecar_path, true);
        assert_eq!(
            out.status.code(),
            Some(0),
            "stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(std::fs::read(&real_file).unwrap(), b"payload");
        assert!(!sidecar_path.exists(), "提交后 sidecar 必须已移走");
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink(),
            "原始符号链接必须保留"
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// sidecar 打不开必须真正返回 exit 4，而不是让 `exec` 的重定向失败把 shell
    /// 直接杀掉（POSIX 下 sh→1 / dash→2，客户端只能报通用退出码）。
    #[test]
    fn unknown_data_reports_open_failure_as_exit_4() {
        let dir = tmpdir("unknown-open-fail");
        // 目标的父级是一个普通文件：sidecar 目录不可用，创建必然失败。
        let not_dir = dir.join("afile");
        std::fs::write(&not_dir, b"x").unwrap();
        let target = not_dir.join("f");

        let out = run_script(&unknown_script(), &[encoded(&target)], b"data", "027");

        assert_eq!(
            out.status.code(),
            Some(4),
            "stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            out.stdout.is_empty(),
            "打不开 sidecar 时不应输出 SIDECAR 帧"
        );
        assert!(!String::from_utf8_lossy(&out.stderr).is_empty());

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn commit_script_commits_sidecar_and_restores_default_mode() {
        let dir = tmpdir("commit");
        let target = dir.join("f");
        let sidecar = dir.join(".f.marcel-upload-test");
        std::fs::write(&sidecar, b"newdata").unwrap();
        std::fs::set_permissions(&sidecar, std::fs::Permissions::from_mode(0o600)).unwrap();

        let out = run_commit(&target, &sidecar, false);

        assert_eq!(
            out.status.code(),
            Some(0),
            "stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"newdata");
        assert_eq!(mode_of(&target), 0o640);
        assert!(!sidecar.exists(), "提交后 sidecar 必须已移走");

        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 裸相对路径（无 `/`）的 sidecar 派生：`${target%/*}` 对 `notes.txt` 会原样
    /// 返回文件名，必须显式回退到当前目录，否则会去 `notes.txt/` 下建临时文件。
    #[test]
    fn wrapper_uploads_bare_relative_path() {
        let dir = tmpdir("relative");
        let args = [
            encoded(Path::new("notes.txt")),
            "5".to_string(),
            "0".to_string(),
        ];

        let out = run_script_in(Some(&dir), &upload_script(), &args, b"hello", "027");

        assert_eq!(
            out.status.code(),
            Some(0),
            "stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(std::fs::read(dir.join("notes.txt")).unwrap(), b"hello");
        assert!(sidecars(&dir).is_empty(), "成功提交后不应残留 sidecar");

        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 未知大小数据通道同样要处理裸相对路径：sidecar 必须落在 cwd，而不是被
    /// 拼成 `notes.txt/.notes.txt...`。
    #[test]
    fn unknown_data_bare_relative_target_uses_cwd() {
        let dir = tmpdir("unknown-relative");
        let args = [encoded(Path::new("notes.txt"))];

        let out = run_script_in(Some(&dir), &unknown_script(), &args, b"payload", "027");

        assert_eq!(
            out.status.code(),
            Some(0),
            "stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        let sidecar = parse_sidecar_frame(&out.stdout);
        assert!(
            sidecar.starts_with("./.notes.txt.marcel-upload-"),
            "sidecar 应落在 cwd：{sidecar}"
        );
        assert_eq!(std::fs::read(dir.join(&sidecar)).unwrap(), b"payload");

        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 提交通道的共享片段也要按同样口径派生父目录：裸相对 sidecar / target
    /// 都不能让设备号检查把文件名当成目录。
    #[test]
    fn commit_script_handles_bare_relative_paths() {
        let dir = tmpdir("commit-relative");
        let sidecar_name = ".notes.txt.marcel-upload-test";
        std::fs::write(dir.join(sidecar_name), b"newdata").unwrap();
        let args = [
            encoded(Path::new("notes.txt")),
            encoded(Path::new(sidecar_name)),
            "0".to_string(),
        ];

        let out = run_script_in(Some(&dir), &commit_script(), &args, b"", "027");

        assert_eq!(
            out.status.code(),
            Some(0),
            "stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(std::fs::read(dir.join("notes.txt")).unwrap(), b"newdata");
        assert!(
            !dir.join(sidecar_name).exists(),
            "提交后 sidecar 必须已移走"
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
