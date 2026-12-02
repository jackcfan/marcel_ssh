//! Agent 输入框 `@` 路径补全的远端目录列举命令。
//!
//! 实际列举在 [`crate::ssh::shell_fs`]：连接上常驻一个 `sh`，按 shell 视角列目录，
//! **不走 SFTP**（SFTP 可能被 chroot，根与 shell 不一致），也不拿 SFTP 当后备。

use serde::Serialize;
use tauri::State;

use crate::error::AppError;
use crate::ssh::shell_fs;
use crate::util::validate_sftp_remote_path;
use crate::AppState;

/// 补全列表里的一项。`name` / `is_dir` 的序列化结构是对前端的既有契约，不能变。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RemotePathEntry {
    pub name: String,
    pub is_dir: bool,
}

/// 以 shell 视角列出远端目录，供 `@` 路径补全使用。
#[tauri::command]
pub async fn remote_list_dir_for_completion(
    state: State<'_, AppState>,
    session_id: String,
    path: String,
) -> Result<Vec<RemotePathEntry>, AppError> {
    let path = validate_sftp_remote_path(&path)?;
    let started = std::time::Instant::now();
    // 补全只需要名字与是否目录；`ShellEntry` 的其余字段留给文件管理器（Task 7）。
    let result: Result<Vec<RemotePathEntry>, AppError> =
        shell_fs::list(&state.ssh_manager, &session_id, &path)
            .await
            .map(|entries| {
                entries
                    .into_iter()
                    .map(|entry| RemotePathEntry {
                        name: entry.name,
                        is_dir: entry.is_dir,
                    })
                    .collect()
            })
            .map_err(|error| error.into_app("列出目录", &path));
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
