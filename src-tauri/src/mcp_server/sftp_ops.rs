// SFTP 操作的 MCP 对外接口
//
// 与 `external_executor` 分工：那边负责「connection_id → 无头会话」的解析，
// 这里只做纯远端文件动作，参数一律是已经解析好的 `session_id`。
// 这样会话解析只有一处（executor），文件操作侧不重复建连逻辑。
//
// 数据面已整体去 SFTP 化：元数据走每条连接一个常驻文件管理 shell（`shell_fs`），
// 文件正文走独占 exec 通道（`shell_transfer`）。上传 / 下载都不再把整个文件读进
// 内存——MCP 客户端可能传几个 GB 的文件，旧实现 `read_to_end` / `write_all(&content)`
// 会直接把内存打满。

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::error::AppError;
use crate::ssh::shell_fs::{self, ShellEntry, ShortRemove};
use crate::ssh::shell_transfer::{self, UploadSize};
use crate::SshManager;

/// SFTP 传输结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferResult {
    pub success: bool,
    pub bytes_transferred: u64,
    pub duration_ms: u64,
}

/// SFTP 文件/目录信息
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileInfo {
    pub name: String,
    pub path: String,
    pub size: u64,
    pub is_dir: bool,
    pub modified: Option<u64>,
    pub permissions: Option<String>,
}

/// SFTP 操作执行器
pub struct SftpExecutor {
    ssh_manager: Arc<SshManager>,
}

impl SftpExecutor {
    pub fn new(ssh_manager: Arc<SshManager>) -> Self {
        Self { ssh_manager }
    }

    /// 上传本地文件到远端
    ///
    /// 流式写入：本地文件以 `UploadSize::Known(len)` 交给传输引擎，由远端 wrapper
    /// 逐字节校验后才原子提交。schema 承诺「自动创建远程目录（如果不存在）」，
    /// 所以父目录先用 `mkdir_p` 补齐。
    pub async fn upload(
        &self,
        session_id: &str,
        local_path: &str,
        remote_path: &str,
    ) -> Result<TransferResult, AppError> {
        log::info!(
            "[MCP SFTP] upload: session={}, local={}, remote={}",
            session_id,
            local_path,
            remote_path
        );

        // remote_path 会原样进远端命令：必须是合法绝对路径，拒绝 `..` 与 NUL。
        let remote_path = crate::util::validate_sftp_remote_path(remote_path)?;

        let mut local = tokio::fs::File::open(local_path).await.map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                AppError::Config(format!("本地文件不存在: {}", local_path))
            } else {
                AppError::from(e)
            }
        })?;
        // 只读元数据拿大小，不再整文件读进内存。
        let size = local.metadata().await?.len();

        let start = Instant::now();

        // schema 承诺「自动创建远程目录（如果不存在）」，这里兑现它。
        if let Some(parent) = Path::new(&remote_path).parent() {
            if let Some(parent) = parent.to_str() {
                shell_fs::mkdir_p(&self.ssh_manager, session_id, parent)
                    .await
                    .map_err(|error| error.into_app("创建远端目录", parent))?;
            }
        }

        // MCP 调用没有用户可见的取消按钮：给传输引擎一个永不触发的取消源。
        // sender 必须活到传输结束（`_cancel_tx` 绑定到函数作用域），否则通道关闭后
        // 引擎里的取消分支会一直处于「无人能取消」的挂起状态。
        let (_cancel_tx, mut cancel_rx) = watch::channel(false);
        let mut on_progress = |_written: u64| {};

        let written = shell_transfer::upload(
            &self.ssh_manager,
            session_id,
            &remote_path,
            &mut local,
            UploadSize::Known(size),
            true,
            &mut cancel_rx,
            &mut on_progress,
        )
        .await?;

        Ok(TransferResult {
            success: true,
            bytes_transferred: written,
            duration_ms: start.elapsed().as_millis() as u64,
        })
    }

    /// 从远端下载文件到本地
    ///
    /// 先 `stat` 拿大小（既是进度分母也是完整性判据），流式写入
    /// `<local>.marcel-mcp-<uuid>.part`，成功后 rename 到目标；任何一步失败都删掉
    /// `.part`，绝不在目标路径留下半截文件。
    pub async fn download(
        &self,
        session_id: &str,
        remote_path: &str,
        local_path: &str,
    ) -> Result<TransferResult, AppError> {
        log::info!(
            "[MCP SFTP] download: session={}, remote={}, local={}",
            session_id,
            remote_path,
            local_path
        );

        let start = Instant::now();

        let stat = shell_fs::stat(&self.ssh_manager, session_id, remote_path)
            .await
            .map_err(|error| error.into_app("读取文件信息", remote_path))?;

        // 本地父目录不存在就建出来（外部调用方给的路径未必已存在）
        if let Some(parent) = Path::new(local_path).parent() {
            if !parent.as_os_str().is_empty() {
                tokio::fs::create_dir_all(parent)
                    .await
                    .map_err(|e| AppError::Ssh(format!("创建本地目录失败: {}", e)))?;
            }
        }

        // 每个调用生成独立 uuid：同一目标并发下载时不会互相覆盖 .part。
        let part_path = format!("{}.marcel-mcp-{}.part", local_path, uuid::Uuid::new_v4());
        let mut sink = tokio::fs::File::create(&part_path)
            .await
            .map_err(|e| AppError::Ssh(format!("创建本地临时文件失败: {}", e)))?;

        // 同上传：MCP 没有用户取消入口，给一个永不触发的取消源。
        let (_cancel_tx, mut cancel_rx) = watch::channel(false);
        let mut on_progress = |_written: u64| {};

        let written = match shell_transfer::download(
            &self.ssh_manager,
            session_id,
            remote_path,
            stat.size,
            &mut sink,
            &mut cancel_rx,
            &mut on_progress,
        )
        .await
        {
            Ok(written) => written,
            Err(error) => {
                drop(sink);
                let _ = tokio::fs::remove_file(&part_path).await;
                return Err(error);
            }
        };
        drop(sink);

        if let Err(e) = tokio::fs::rename(&part_path, local_path).await {
            let _ = tokio::fs::remove_file(&part_path).await;
            return Err(AppError::Ssh(format!("保存下载文件失败: {}", e)));
        }

        Ok(TransferResult {
            success: true,
            bytes_transferred: written,
            duration_ms: start.elapsed().as_millis() as u64,
        })
    }

    /// 列出远端目录
    pub async fn list(
        &self,
        session_id: &str,
        remote_path: &str,
    ) -> Result<Vec<FileInfo>, AppError> {
        log::info!(
            "[MCP SFTP] list: session={}, remote={}",
            session_id,
            remote_path
        );

        let entries = shell_fs::list(&self.ssh_manager, session_id, remote_path)
            .await
            .map_err(|error| error.into_app("读取目录", remote_path))?;

        let mut files: Vec<FileInfo> = entries
            .iter()
            .map(|entry| file_info(remote_path, entry))
            .collect();
        // 目录项顺序由远端给，排序保证同一目录两次调用结果稳定。
        files.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(files)
    }

    /// 删除远端文件或目录
    pub async fn delete(
        &self,
        session_id: &str,
        remote_path: &str,
        recursive: bool,
    ) -> Result<(), AppError> {
        log::info!(
            "[MCP SFTP] delete: session={}, remote={}, recursive={}",
            session_id,
            remote_path,
            recursive
        );

        if recursive {
            // 递归删除是长任务：几十万个小文件远超命令通道默认的 120s。
            return shell_transfer::remove_recursive(
                &self.ssh_manager,
                session_id,
                remote_path,
                shell_transfer::LONG_TASK_TIMEOUT,
            )
            .await;
        }

        // 非递归删除只有一次往返：先 stat 决定按文件还是按空目录删。
        // 符号链接即使指向目录也必须按「文件」（删链接本身）处理，否则 `rmdir`
        // 会去删链接目标本身。
        let stat = shell_fs::stat(&self.ssh_manager, session_id, remote_path)
            .await
            .map_err(|error| error.into_app("读取文件信息", remote_path))?;
        let kind = if stat.is_dir && !stat.is_symlink {
            ShortRemove::EmptyDir
        } else {
            ShortRemove::File
        };
        shell_fs::remove_short(&self.ssh_manager, session_id, remote_path, kind)
            .await
            .map_err(|error| error.into_app("删除", remote_path))
    }
}

/// 把一条 `ShellEntry` 转成 MCP 对外结构。
///
/// `mode` 是包含文件类型位的完整 st_mode；`permissions` 原样输出完整八进制，
/// 与旧 SFTP 实现（`metadata.permissions()` 格式化整个 st_mode）保持一致——
/// 外部 MCP 客户端一直看到的是 `"100644"` / `"40755"`，迁移后不能缩成 `"644"`。
/// `path` 的拼接沿用旧规则：去掉目录末尾的 `/` 再拼名字，因此根目录 `/` 会得到
/// `/x` 而不是 `//x`。
fn file_info(dir: &str, entry: &ShellEntry) -> FileInfo {
    FileInfo {
        name: entry.name.clone(),
        path: format!("{}/{}", dir.trim_end_matches('/'), entry.name),
        size: entry.size,
        is_dir: entry.is_dir,
        modified: Some(entry.mtime),
        permissions: Some(format!("{:o}", entry.mode)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, mode: u32) -> ShellEntry {
        ShellEntry {
            name: name.to_string(),
            is_dir: true,
            is_file: false,
            is_symlink: false,
            size: 42,
            mode,
            mtime: 1_700_000_000,
        }
    }

    #[test]
    fn file_info_exposes_mtime_and_permissions() {
        let info = file_info("/home/user", &entry("dir", 0o040755));
        assert_eq!(info.name, "dir");
        assert_eq!(info.path, "/home/user/dir");
        assert_eq!(info.size, 42);
        assert!(info.is_dir);
        assert_eq!(info.modified, Some(1_700_000_000));
        assert_eq!(info.permissions.as_deref(), Some("40755"));

        // 普通文件的完整 st_mode 同样带类型位：旧实现的 MCP 客户端看到的是 100644。
        let file = file_info("/home/user", &entry("file.txt", 0o100644));
        assert_eq!(file.permissions.as_deref(), Some("100644"));
    }

    #[test]
    fn file_info_joins_root_directory_without_double_slash() {
        let info = file_info("/", &entry("x", 0o100644));
        assert_eq!(info.path, "/x");
    }
}
