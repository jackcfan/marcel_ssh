//! 同步适配器专用的 SFTP 访问令牌。
//!
//! 会话文件功能已经整体迁到 shell，`SshManager::open_sftp` /
//! `SshManager::with_shared_sftp` 只剩同步存储适配器一个调用方。为了让「以后别再有人
//! 从会话代码里打开 SFTP」成为**编译期**约束、而不是靠人肉审查，这两个方法要求调用方
//! 出示 [`SyncSftpAccess`]。
//!
//! 构造函数是 `pub(in crate::sync)`：只有 `crate::sync` 及其后代模块造得出令牌。
//! `crate::commands`、`crate::agent`、`crate::mcp_server` 等会话侧代码拿不到令牌，新写的
//! SFTP 调用会在编译时直接失败——这正是本类型存在的唯一理由，所以它刻意保持零大小、
//! 不带任何字段与依赖，避免把 `crate::ssh` 和同步的业务类型绑在一起。
//!
//! 之所以不用 `pub(in crate::sync)` 直接修饰方法：可见性路径必须是方法所在的 `crate::ssh`
//! 的祖先模块，而 `crate::sync` 不是它的祖先。

/// 证明调用方在同步模块内的令牌。
pub struct SyncSftpAccess(());

impl SyncSftpAccess {
    /// 只有 `crate::sync` 内部能构造。
    pub(in crate::sync) fn new() -> Self {
        Self(())
    }

    /// 单元测试专用：`ssh::manager` 自己的端到端测试要直接驱动这两个方法，但它不在
    /// `crate::sync` 里，正常路径造不出令牌。仅库内 `cfg(test)` 可见：生产代码与
    /// 集成测试（`src-tauri/tests/`，按非 test 配置编译依赖库）都拿不到。
    #[cfg(test)]
    pub(crate) fn for_tests() -> Self {
        Self(())
    }
}
