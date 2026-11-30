//! Agent 输入框 `@` 路径补全的远端目录列举命令。
//!
//! 实际列举在 [`crate::ssh::path_shell`]：连接上常驻一个 `sh`，按 shell 视角列目录，
//! **不走 SFTP**（SFTP 可能被 chroot，根与 shell 不一致），也不拿 SFTP 当后备。

use tauri::State;

use crate::error::AppError;
use crate::ssh::path_shell::{self, RemotePathEntry};
use crate::util::validate_sftp_remote_path;
use crate::AppState;

/// 以 shell 视角列出远端目录，供 `@` 路径补全使用。
#[tauri::command]
pub async fn remote_list_dir_for_completion(
    state: State<'_, AppState>,
    session_id: String,
    path: String,
) -> Result<Vec<RemotePathEntry>, AppError> {
    let path = validate_sftp_remote_path(&path)?;
    let conn = state
        .ssh_manager
        .get_connection(&session_id)
        .await
        .ok_or_else(|| AppError::Ssh(format!("会话不存在: {}", session_id)))?;
    let started = std::time::Instant::now();
    let result = path_shell::list_dir(&conn, &path).await;
    // 补全延迟排查用（RUST_LOG=debug）：每次列举的总耗时，首次含起 shell。
    log::debug!(
        "@ 补全列举 {} 耗时 {:?}，{}",
        path,
        started.elapsed(),
        match &result {
            Ok(entries) => format!("{} 项", entries.len()),
            Err(e) => format!("失败: {e}"),
        }
    );
    result
}
