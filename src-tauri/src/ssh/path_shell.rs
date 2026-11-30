//! Agent `@` 路径补全用的**常驻列目录 shell**。
//!
//! **刻意不走 SFTP**：SFTP 子系统可能被 sshd 单独限制（`ChrootDirectory`、
//! `ForceCommand internal-sftp -d …`），它眼里的 `/` 未必是 shell 里的 `/`。补全要
//! 与终端 Tab 补全看到同一棵目录树，所以用 shell 列目录，也不拿 SFTP 当后备。
//!
//! **为什么常驻**：每次现开 exec 通道，远端都要起登录 shell（读 `~/.bashrc` 等）再起
//! `sh`，实测单次约 470ms，而网络往返只有几毫秒。这里每个连接只在首次补全时起一个
//! `sh`，之后每次列举只是往它的 stdin 写一行、读回一段输出，约一个往返。
//!
//! 协议（stdout；stderr 在 shell 里 `exec 2>/dev/null` 丢弃，也不读 ExtendedData）：
//! 每次请求写一行 `marcel_ls '<path>' <id>`，回复是一串 NUL 结尾的记录：
//! `BEGIN:<id>`，随后 `d<name>`（目录，含指向目录的符号链接）/ `f<name>`（其它）
//! 或一条 `E:<reason>`（`missing` / `notdir` / `denied`），最后 `END:<id>`。
//! 请求 id 单调递增，超时后整条通道作废重建，不做流内重同步。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use russh::client;
use russh::{Channel, ChannelMsg};
use serde::Serialize;
use tokio::sync::Mutex;

use super::session::SshConnection;
use super::sftp_shared::{Reap, IDLE_EVICTION};
use crate::error::AppError;
use crate::util::shell_escape;

const BEGIN_MARK: &str = "__MARCEL_LS_BEGIN__";
const END_MARK: &str = "__MARCEL_LS_END__";

/// 单次列举的上限（含首次起 shell）。补全是交互路径，慢到这个程度宁可报错。
const LIST_TIMEOUT: Duration = Duration::from_secs(15);

/// 起 shell 后写入一次：丢弃 stderr，定义列举函数。
///
/// 用户登录 shell 可能是 fish / csh，所以 exec 的命令只是 `sh`，函数定义交给它。
/// 函数体是纯 POSIX sh；路径作为 `$1` 传入，请求 id 为 `$2`。
const SHELL_INIT: &str = r#"exec 2>/dev/null
marcel_ls() {
  d=$1
  printf "%s\000" "__MARCEL_LS_BEGIN__:$2"
  if [ ! -e "$d" ]; then printf "%s\000" E:missing
  elif [ ! -d "$d" ]; then printf "%s\000" E:notdir
  elif [ ! -r "$d" ] || [ ! -x "$d" ]; then printf "%s\000" E:denied
  else
    case "$d" in */) p=$d ;; *) p=$d/ ;; esac
    for f in "$p".* "$p"*; do
      n=${f#"$p"}
      case "$n" in .|..|"") continue ;; esac
      if [ ! -e "$f" ] && [ ! -L "$f" ]; then continue; fi
      if [ -d "$f" ]; then printf "d%s\000" "$n"; else printf "f%s\000" "$n"; fi
    done
  fi
  printf "%s\000" "__MARCEL_LS_END__:$2"
}
"#;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RemotePathEntry {
    pub name: String,
    pub is_dir: bool,
}

/// 一次请求要写进 shell 的那一行。
fn request_line(path: &str, id: u64) -> String {
    format!("marcel_ls {} {}\n", shell_escape(path), id)
}

/// 在累积的 stdout 里找第 `id` 次请求的完整回复；还没收全返回 `None`。
fn take_reply(buf: &[u8], id: u64) -> Option<&[u8]> {
    let begin = format!("{BEGIN_MARK}:{id}\0");
    let end = format!("{END_MARK}:{id}\0");
    let start = find(buf, begin.as_bytes())? + begin.len();
    let stop = start + find(&buf[start..], end.as_bytes())?;
    Some(&buf[start..stop])
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// 解析 BEGIN 与 END 之间的记录。
fn parse_reply(reply: &[u8], path: &str) -> Result<Vec<RemotePathEntry>, AppError> {
    let mut entries = Vec::new();
    for record in reply.split(|b| *b == 0).filter(|r| !r.is_empty()) {
        let text = String::from_utf8_lossy(record);
        if let Some(reason) = text.strip_prefix("E:") {
            let message = match reason {
                "missing" => "目录不存在",
                "notdir" => "不是目录",
                "denied" => "没有权限",
                other => other,
            };
            return Err(AppError::Ssh(format!("无法列出目录 {}: {}", path, message)));
        }
        // 类型标记是单个 ASCII 字符。
        if let Some(name) = text.strip_prefix('d') {
            entries.push(RemotePathEntry {
                name: name.to_string(),
                is_dir: true,
            });
        } else if let Some(name) = text.strip_prefix('f') {
            entries.push(RemotePathEntry {
                name: name.to_string(),
                is_dir: false,
            });
        }
    }
    Ok(entries)
}

/// 一次请求失败的原因：决定要不要换新 shell 重试。
enum ListError {
    /// 通道已经关了 / 写不进去：对端没处理这个请求（或 shell 已退出），可以重建后重试。
    ChannelGone(String),
    /// 超时：结果未知，通道作废但不重试。
    TimedOut,
    /// shell 正常回复了「目录不可列」（不存在 / 不是目录 / 没权限）：通道照常可用。
    Rejected(AppError),
}

/// 常驻的列目录 shell：一条 exec 通道上跑着的 `sh`。
pub(crate) struct PathListShell {
    /// 一次只处理一个请求；`Option` 只是为了 Drop 时能把通道移出去异步关闭。
    channel: Mutex<Option<Channel<client::Msg>>>,
    next_id: AtomicU64,
}

impl PathListShell {
    async fn start(
        handle: &Mutex<client::Handle<super::client::Client>>,
    ) -> Result<Self, AppError> {
        let channel = handle
            .lock()
            .await
            .channel_open_session()
            .await
            .map_err(|e| AppError::Ssh(format!("打开补全通道失败: {}", e)))?;
        channel
            .exec(true, "sh")
            .await
            .map_err(|e| AppError::Ssh(format!("启动补全 shell 失败: {}", e)))?;
        channel
            .data(SHELL_INIT.as_bytes())
            .await
            .map_err(|e| AppError::Ssh(format!("初始化补全 shell 失败: {}", e)))?;
        Ok(Self {
            channel: Mutex::new(Some(channel)),
            next_id: AtomicU64::new(1),
        })
    }

    async fn list(&self, path: &str) -> Result<Vec<RemotePathEntry>, ListError> {
        let mut guard = self.channel.lock().await;
        let channel = guard
            .as_mut()
            .ok_or_else(|| ListError::ChannelGone("补全通道已关闭".into()))?;
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        channel
            .data(request_line(path, id).as_bytes())
            .await
            .map_err(|e| ListError::ChannelGone(e.to_string()))?;

        let mut buf = Vec::new();
        let read = async {
            loop {
                match channel.wait().await {
                    Some(ChannelMsg::Data { data }) => {
                        buf.extend_from_slice(&data);
                        if let Some(reply) = take_reply(&buf, id) {
                            return Ok(reply.to_vec());
                        }
                    }
                    Some(ChannelMsg::Failure) => {
                        return Err(ListError::ChannelGone("远端拒绝启动 sh".into()))
                    }
                    Some(ChannelMsg::Eof) | Some(ChannelMsg::Close) | None => {
                        return Err(ListError::ChannelGone("补全 shell 已退出".into()))
                    }
                    // stderr、exit-status、window 调整、exec 的 Success 应答等一律忽略。
                    Some(_) => {}
                }
            }
        };
        match tokio::time::timeout(LIST_TIMEOUT, read).await {
            Ok(Ok(reply)) => parse_reply(&reply, path).map_err(ListError::Rejected),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(ListError::TimedOut),
        }
    }
}

impl Drop for PathListShell {
    /// 回收 / 作废时关掉通道：远端 `sh` 读到 EOF 退出，不在服务器上留空闲进程。
    fn drop(&mut self) {
        let Some(channel) = self.channel.get_mut().take() else {
            return;
        };
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                let _ = channel.eof().await;
                let _ = channel.close().await;
            });
        }
    }
}

/// 以 shell 视角列出远端目录。复用连接上的常驻 shell；复用的 shell 已经死掉时
/// 换一个新的重试一次。
pub(crate) async fn list_dir(
    conn: &Arc<SshConnection>,
    path: &str,
) -> Result<Vec<RemotePathEntry>, AppError> {
    let mut retried = false;
    loop {
        let lease = conn
            .path_shell
            .get_or_create(|| PathListShell::start(&conn.handle))
            .await?;
        if lease.created {
            spawn_reaper(conn, lease.epoch);
        }
        match lease.value.list(path).await {
            Ok(entries) => return Ok(entries),
            Err(ListError::Rejected(error)) => return Err(error),
            Err(ListError::ChannelGone(msg)) => {
                conn.path_shell.invalidate(lease.epoch).await;
                if lease.created || retried {
                    return Err(AppError::Ssh(format!("无法列出目录 {}: {}", path, msg)));
                }
                log::info!(
                    "会话 {} 的补全 shell 已失效（{}），重建后重试",
                    conn.id,
                    msg
                );
                retried = true;
            }
            Err(ListError::TimedOut) => {
                conn.path_shell.invalidate(lease.epoch).await;
                return Err(AppError::Ssh(format!(
                    "列出目录 {} 超时（{} 秒）",
                    path,
                    LIST_TIMEOUT.as_secs()
                )));
            }
        }
    }
}

/// 空闲回收：与共享 SFTP 会话同一节奏，闲置超过 [`IDLE_EVICTION`] 就关掉。
fn spawn_reaper(conn: &Arc<SshConnection>, epoch: u64) {
    let weak = Arc::downgrade(conn);
    tokio::spawn(async move {
        let mut wait = IDLE_EVICTION;
        loop {
            tokio::time::sleep(wait).await;
            let Some(conn) = weak.upgrade() else { return };
            match conn.path_shell.reap(epoch, IDLE_EVICTION).await {
                Reap::Gone => return,
                Reap::Wait(next) => wait = next,
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, is_dir: bool) -> RemotePathEntry {
        RemotePathEntry {
            name: name.into(),
            is_dir,
        }
    }

    #[test]
    fn takes_only_the_reply_for_the_requested_id() {
        let buf = b"junk__MARCEL_LS_BEGIN__:1\0dold\0__MARCEL_LS_END__:1\0\
__MARCEL_LS_BEGIN__:2\0dbin\0f.bashrc\0__MARCEL_LS_END__:2\0";
        let reply = take_reply(buf, 2).unwrap();
        assert_eq!(
            parse_reply(reply, "/").unwrap(),
            vec![entry("bin", true), entry(".bashrc", false)]
        );
    }

    #[test]
    fn incomplete_reply_is_not_taken() {
        assert!(take_reply(b"__MARCEL_LS_BEGIN__:3\0dbin\0", 3).is_none());
        assert!(take_reply(b"__MARCEL_LS_BEGIN__:3\0dbin\0__MARCEL_LS_END__:3", 3).is_none());
        // id 前缀相同也不能误认（13 不是 1）。
        assert!(take_reply(b"__MARCEL_LS_BEGIN__:13\0__MARCEL_LS_END__:13\0", 1).is_none());
    }

    #[test]
    fn keeps_names_with_newlines_and_unicode() {
        let reply = "f多\n行\0d数据\0".as_bytes();
        assert_eq!(
            parse_reply(reply, "/").unwrap(),
            vec![entry("多\n行", false), entry("数据", true)]
        );
    }

    #[test]
    fn empty_directory_is_ok() {
        assert_eq!(parse_reply(b"", "/empty").unwrap(), vec![]);
    }

    #[test]
    fn reports_listing_errors() {
        let err = parse_reply(b"E:denied\0", "/root").unwrap_err().to_string();
        assert!(err.contains("/root") && err.contains("没有权限"), "{err}");
        assert!(parse_reply(b"E:missing\0", "/x")
            .unwrap_err()
            .to_string()
            .contains("不存在"));
    }

    #[test]
    fn request_line_quotes_the_path() {
        assert_eq!(
            request_line("/tmp/it's here", 7),
            "marcel_ls '/tmp/it'\\''s here' 7\n"
        );
    }

    /// 在本机 `sh` 上真实跑一遍协议：一个常驻进程连续处理多次请求。
    #[cfg(unix)]
    #[test]
    fn shell_protocol_against_real_sh() {
        use std::io::{Read, Write};
        use std::process::{Command, Stdio};

        let dir = std::env::temp_dir().join(format!("marcel-ls-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("file.txt"), "").unwrap();
        std::fs::write(dir.join(".hidden"), "").unwrap();
        std::fs::write(dir.join("it's"), "").unwrap();
        std::os::unix::fs::symlink(dir.join("sub"), dir.join("link")).unwrap();
        let path = dir.to_str().unwrap().to_string();

        let mut child = Command::new("sh")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        {
            let stdin = child.stdin.as_mut().unwrap();
            stdin.write_all(SHELL_INIT.as_bytes()).unwrap();
            stdin.write_all(request_line(&path, 1).as_bytes()).unwrap();
            stdin
                .write_all(request_line(&format!("{path}/nope"), 2).as_bytes())
                .unwrap();
            stdin
                .write_all(request_line(&format!("{path}/sub"), 3).as_bytes())
                .unwrap();
        }
        drop(child.stdin.take());
        let mut out = Vec::new();
        child.stdout.take().unwrap().read_to_end(&mut out).unwrap();
        child.wait().unwrap();

        let mut entries = parse_reply(take_reply(&out, 1).unwrap(), &path).unwrap();
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(
            entries,
            vec![
                entry(".hidden", false),
                entry("file.txt", false),
                entry("it's", false),
                entry("link", true),
                entry("sub", true),
            ]
        );
        assert!(parse_reply(take_reply(&out, 2).unwrap(), "/nope").is_err());
        assert_eq!(
            parse_reply(take_reply(&out, 3).unwrap(), "/sub").unwrap(),
            vec![]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
