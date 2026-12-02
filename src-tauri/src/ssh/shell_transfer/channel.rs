//! 独占 exec 通道的抽象：把 russh 的 `Channel` 收窄成文件传输真正需要的几个动作。
//!
//! **为什么需要这层抽象**：文件正文传输（`cat` 下载、上传 wrapper）的协议全在数据
//! 事件与退出码上，跟 SSH 连接本身无关。抽出 [`ExecChannel`] 后，传输循环（含停滞
//! 超时、取消、stderr 截断）可以在 Windows CI 上用 [`FakeExec`] 直接测，不必等一台
//! 真服务器；Task 4 的常驻 shell 启动 / 重试也复用同一组假通道。
//!
//! [`ExecEvent`] 只映射传输关心的 `ChannelMsg`：stdout / stderr / 退出码 / EOF /
//! 关闭 / 被拒。`Data` 与 `ExtendedData` 都带完整负载，`ExitStatus` 是远端退出事实，
//! `Failure` 表示 exec 请求被 sshd 拒绝——其余变体（window 调整、agent 应答等）一律
//! 忽略，它们不改变“数据流是否还在”的判断。

use async_trait::async_trait;
use russh::{client, ChannelMsg, ChannelReadHalf, ChannelWriteHalf};

use crate::error::AppError;
use crate::ssh::connection::SshManager;

/// 独占 exec 通道上收到的一条事件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ExecEvent {
    Stdout(Vec<u8>),
    Stderr(Vec<u8>),
    Exit(u32),
    Eof,
    /// 服务端关闭了通道；`recv` 返回 `None` 与它等价。
    Closed,
    /// exec 请求被拒绝（sshd 不允许命令通道 / ForceCommand 拦截等）。
    Rejected,
}

/// 文件传输用的最小通道接口。`recv` 返回 `None` 等价于 [`ExecEvent::Closed`]。
#[async_trait]
pub(crate) trait ExecChannel: Send {
    async fn send(&mut self, data: &[u8]) -> Result<(), String>;
    async fn send_eof(&mut self) -> Result<(), String>;
    async fn recv(&mut self) -> Option<ExecEvent>;
    async fn close(&mut self);

    /// 发送一块数据，同时观察远端是否已经退出。
    ///
    /// 单独成方法（而不是在调用方 `select!` `send` 与 `recv`）是因为两者都要
    /// `&mut self`，而真实通道的读写两半其实互不冲突。默认实现串行发送，
    /// 适合不会因 SSH 窗口阻塞的假通道；[`RusshExec`] 覆盖它，在 send 挂起时
    /// 并行读 recv，提前看到 upload wrapper 的 exit 3 / 7。
    ///
    /// `stderr` 由实现自行累积：side 事件不能返回给调用方，否则 send future
    /// 会被丢弃并重发，已经进入 SSH 缓冲的分片会重复写入。
    async fn send_or_recv(&mut self, data: &[u8], _stderr: &mut Vec<u8>) -> SendOrRecv {
        match self.send(data).await {
            Ok(()) => SendOrRecv::Sent,
            Err(e) => SendOrRecv::Failed(e),
        }
    }
}

/// [`ExecChannel::send_or_recv`] 的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SendOrRecv {
    /// 数据已完整写入通道。
    Sent,
    /// 传输层写失败（窗口耗尽 / 通道关闭）。
    Failed(String),
    /// 发送期间收到远端事实；side 事件（stderr / EOF / stdout）已被实现消化。
    Event(Option<ExecEvent>),
}

/// `ChannelMsg` → [`ExecEvent`]；与数据流无关的消息返回 `None`。
fn exec_event(msg: ChannelMsg) -> Option<ExecEvent> {
    match msg {
        ChannelMsg::Data { data } => Some(ExecEvent::Stdout(data.to_vec())),
        ChannelMsg::ExtendedData { data, .. } => Some(ExecEvent::Stderr(data.to_vec())),
        ChannelMsg::ExitStatus { exit_status } => Some(ExecEvent::Exit(exit_status)),
        ChannelMsg::Eof => Some(ExecEvent::Eof),
        ChannelMsg::Close => Some(ExecEvent::Closed),
        ChannelMsg::Failure => Some(ExecEvent::Rejected),
        // window 调整、exec 的 Success 应答、XON/XOFF 等与数据流无关。
        _ => None,
    }
}

/// [`ExecChannel`] 的 russh 实现：读写两半分开持有。
///
/// **为什么要 split**：真实通道的 send 与 recv 可以并行；拆成两半后
/// [`ExecChannel::send_or_recv`] 才能在一次 `select!` 里同时推进发送与接收。
pub(crate) struct RusshExec {
    read: ChannelReadHalf,
    write: ChannelWriteHalf<client::Msg>,
}

#[async_trait]
impl ExecChannel for RusshExec {
    async fn send(&mut self, data: &[u8]) -> Result<(), String> {
        self.write.data(data).await.map_err(|e| e.to_string())
    }

    async fn send_eof(&mut self) -> Result<(), String> {
        self.write.eof().await.map_err(|e| e.to_string())
    }

    async fn recv(&mut self) -> Option<ExecEvent> {
        loop {
            let msg = self.read.wait().await?;
            if let Some(event) = exec_event(msg) {
                return Some(event);
            }
        }
    }

    async fn close(&mut self) {
        // 关闭是尽力而为：调用方已经在报错 / 收尾，关不掉也不会改变结果。
        let _ = self.write.close().await;
    }

    async fn send_or_recv(&mut self, data: &[u8], stderr: &mut Vec<u8>) -> SendOrRecv {
        // 只创建一次 send future：side 事件到达时不能取消再重发，
        // 否则 `Channel::data` 已写入 SSH 缓冲的分片会被重复发送。
        let send = self.write.data(data);
        tokio::pin!(send);
        loop {
            tokio::select! {
                biased;
                result = &mut send => {
                    return match result {
                        Ok(()) => SendOrRecv::Sent,
                        Err(e) => SendOrRecv::Failed(e.to_string()),
                    };
                }
                msg = self.read.wait() => match msg {
                    None => return SendOrRecv::Event(None),
                    Some(msg) => match exec_event(msg) {
                        Some(ExecEvent::Stderr(data)) => {
                            super::push_stderr_tail(stderr, &data);
                        }
                        Some(ExecEvent::Eof) | Some(ExecEvent::Stdout(_)) => {}
                        Some(event) => return SendOrRecv::Event(Some(event)),
                        None => {}
                    },
                },
            }
        }
    }
}

/// 打开一条独占 exec 通道并立即执行 `command`。
///
/// 命令由 [`super::download`] 等调用方用 [`crate::ssh::shell_script::sh_command`]
/// 预先拼好（单行、参数八进制编码），这里只负责开通道。
///
/// 开通道失败的文案是共享的：Task 4 的常驻 shell 启动也会复用同一句话，用户在
/// 「文件功能不可用」与「会话数达到上限」之间能对上号。
pub(crate) async fn open_exec(
    ssh: &SshManager,
    session_id: &str,
    command: &str,
) -> Result<Box<dyn ExecChannel>, AppError> {
    let conn = ssh
        .get_connection(session_id)
        .await
        .ok_or_else(|| AppError::Ssh(format!("会话不存在: {}", session_id)))?;
    let channel = conn
        .handle
        .lock()
        .await
        .channel_open_session()
        .await
        .map_err(|e| {
            AppError::Ssh(format!(
                "打开文件通道失败：{e}（服务器可能限制了会话通道数量）"
            ))
        })?;
    channel
        .exec(true, command.as_bytes())
        .await
        .map_err(|e| AppError::Ssh(format!("执行文件命令失败：{e}")))?;
    let (read, write) = channel.split();
    Ok(Box::new(RusshExec { read, write }))
}

/// 测试用假通道：预置一串事件，按序交付；同时记录写入的字节与 eof / close。
///
/// `cfg(test) pub(crate)` 而不是私有：Task 4 的 `shell_fs` 测试在别的模块里也要
/// 用它驱动常驻 shell 的请求-回复循环。
#[cfg(test)]
pub(crate) struct FakeExec {
    script: std::collections::VecDeque<ExecEvent>,
    /// 脚本耗尽后 `recv` 永久挂起，模拟“远端既没数据也没关通道”的停滞。
    block_when_exhausted: bool,
    sent: Vec<u8>,
    eof_sent: bool,
    closed: bool,
}

#[cfg(test)]
impl FakeExec {
    pub(crate) fn new(script: Vec<ExecEvent>) -> Self {
        Self {
            script: script.into(),
            block_when_exhausted: false,
            sent: Vec::new(),
            eof_sent: false,
            closed: false,
        }
    }

    /// 永不产出事件的通道：用于停滞超时 / 挂起中的取消。
    pub(crate) fn stalling() -> Self {
        Self {
            block_when_exhausted: true,
            ..Self::new(Vec::new())
        }
    }

    pub(crate) fn sent(&self) -> &[u8] {
        &self.sent
    }

    pub(crate) fn eof_sent(&self) -> bool {
        self.eof_sent
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.closed
    }
}

#[cfg(test)]
#[async_trait]
impl ExecChannel for FakeExec {
    async fn send(&mut self, data: &[u8]) -> Result<(), String> {
        self.sent.extend_from_slice(data);
        Ok(())
    }

    async fn send_eof(&mut self) -> Result<(), String> {
        self.eof_sent = true;
        Ok(())
    }

    async fn recv(&mut self) -> Option<ExecEvent> {
        if let Some(event) = self.script.pop_front() {
            return Some(event);
        }
        if self.block_when_exhausted {
            // 永不返回的 future：让 select 的其它分支（取消 / 停滞超时）决定结果。
            std::future::pending::<()>().await;
        }
        None
    }

    async fn close(&mut self) {
        self.closed = true;
    }
}
