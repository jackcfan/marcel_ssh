//! 文件夹上传引擎 —— 自 `commands/sftp.rs` 整体外迁。
//!
//! 本地目录收集条目 → 打包 zip（可取消、带进度）→ 流式上传到远端 /tmp →
//! 远端 unzip 解压。阶段进度经 `sftp-folder-upload-status` 事件推送，
//! 字节进度复用 `sftp-upload-progress`，完成复用 `sftp-upload-done`。

use serde_json::json;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::AppHandle;

use crate::command_exec::CommandSource;
use crate::emit_event;
use crate::error::AppError;
use crate::ssh::connection::SshManager;
use crate::ssh::shell_fs::{self, FsErrorKind, ShellFsError, ShortRemove};
use crate::ssh::shell_transfer::{self, UploadSize};
use crate::util::{shell_escape, validate_local_path, validate_sftp_remote_path};

use super::{
    check_cancelled, command_reported_ok, extract_failure_message, ProgressThrottle,
    REMOTE_TASK_TIMEOUT,
};

fn folder_upload_percent(phase: &str, written: u64, total: u64) -> u8 {
    let ratio = if total > 0 {
        (written.min(total) as f64 / total as f64).clamp(0.0, 1.0)
    } else {
        0.0
    };

    match phase {
        "checking" => 5,
        "zipping" => (5.0 + ratio * 30.0).round() as u8,
        "uploading" => (35.0 + ratio * 50.0).round() as u8,
        "extracting" => 90,
        _ => 0,
    }
}

fn emit_folder_upload_status(
    app: &AppHandle,
    upload_id: &str,
    phase: &str,
    written: u64,
    total: u64,
) {
    emit_event(
        app,
        "sftp-folder-upload-status",
        json!({
            "uploadId": upload_id,
            "phase": phase,
            "written": written,
            "total": total,
            "percent": folder_upload_percent(phase, written, total),
        }),
    );
}

fn zip_local_folder<F>(
    local_path: &Path,
    compression_level: i64,
    cancelled: &AtomicBool,
    mut on_progress: F,
) -> Result<std::path::PathBuf, AppError>
where
    F: FnMut(u64, u64),
{
    let tmp_dir = std::env::temp_dir().join("marcel-ssh-zip");
    std::fs::create_dir_all(&tmp_dir)
        .map_err(|e| AppError::Ssh(format!("创建临时目录失败: {}", e)))?;

    let zip_path = tmp_dir.join(format!("{}.zip", uuid::Uuid::new_v4()));

    let zip_file = std::fs::File::create(&zip_path)
        .map_err(|e| AppError::Ssh(format!("创建本地zip文件失败: {}", e)))?;
    let mut zip_writer = zip::ZipWriter::new(zip_file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .compression_level(Some(compression_level));

    let mut entries: Vec<(String, std::path::PathBuf)> = Vec::new();
    if let Err(e) = collect_dir_entries(local_path, "", &mut entries) {
        let _ = std::fs::remove_file(&zip_path);
        return Err(e);
    }

    let total_files = entries.len();
    let mut processed: usize = 0;

    for (rel_path, full_path) in &entries {
        if cancelled.load(Ordering::Relaxed) {
            let _ = std::fs::remove_file(&zip_path);
            return Err(AppError::Ssh("上传已取消".into()));
        }

        if full_path.is_dir() {
            if let Err(e) = zip_writer.add_directory_from_path(Path::new(&rel_path), options) {
                let _ = std::fs::remove_file(&zip_path);
                return Err(AppError::Ssh(format!("zip添加目录失败: {}", e)));
            }
        } else {
            let file_result = std::fs::File::open(full_path);
            match file_result {
                Ok(mut file) => {
                    if let Err(e) = zip_writer.start_file_from_path(Path::new(&rel_path), options) {
                        let _ = std::fs::remove_file(&zip_path);
                        return Err(AppError::Ssh(format!("zip添加文件失败: {}", e)));
                    }
                    if let Err(e) = std::io::copy(&mut file, &mut zip_writer) {
                        let _ = std::fs::remove_file(&zip_path);
                        return Err(AppError::Ssh(format!("zip写入文件失败: {}", e)));
                    }
                }
                Err(e) => {
                    let _ = std::fs::remove_file(&zip_path);
                    return Err(AppError::Ssh(format!(
                        "打开本地文件失败 {}: {}",
                        full_path.display(),
                        e
                    )));
                }
            }
        }
        processed += 1;
        on_progress(processed as u64, total_files as u64);
        log::debug!("zip打包进度: {}/{} ({})", processed, total_files, rel_path);
    }

    if let Err(e) = zip_writer.finish() {
        let _ = std::fs::remove_file(&zip_path);
        return Err(AppError::Ssh(format!("zip打包完成失败: {}", e)));
    }

    Ok(zip_path)
}

fn collect_dir_entries(
    dir: &Path,
    prefix: &str,
    entries: &mut Vec<(String, std::path::PathBuf)>,
) -> Result<(), AppError> {
    let dir_entries = std::fs::read_dir(dir)
        .map_err(|e| AppError::Ssh(format!("读取本地目录失败 {}: {}", dir.display(), e)))?;

    for entry in dir_entries {
        let entry = entry.map_err(|e| AppError::Ssh(format!("读取目录条目失败: {}", e)))?;
        let name = entry.file_name().to_string_lossy().to_string();
        let full_path = entry.path();
        let rel_path = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{}/{}", prefix, name)
        };

        let file_type = entry
            .file_type()
            .map_err(|e| AppError::Ssh(format!("获取文件类型失败: {}", e)))?;

        if file_type.is_dir() {
            entries.push((format!("{}/", rel_path), full_path.clone()));
            collect_dir_entries(&full_path, &rel_path, entries)?;
        } else if file_type.is_file() {
            entries.push((rel_path, full_path));
        }
    }

    Ok(())
}

fn collect_local_top_level_names(dir: &Path) -> Result<Vec<String>, AppError> {
    let entries = std::fs::read_dir(dir)
        .map_err(|e| AppError::Ssh(format!("读取本地目录失败 {}: {}", dir.display(), e)))?;
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| AppError::Ssh(format!("读取目录条目失败: {}", e)))?;
        names.push(entry.file_name().to_string_lossy().to_string());
    }
    Ok(names)
}

/// 列出远端目录顶层的名字。协议层的 `list` 已经过滤掉 `.` / `..`，这里直接取
/// `name`；失败一律转成用户可见错误（不能把「读不到目录」当成空目录，否则冲突
/// 预检会静默放行并覆盖远端已有条目）。
async fn collect_remote_top_level_names(
    ssh: &SshManager,
    session_id: &str,
    dir: &str,
) -> Result<Vec<String>, AppError> {
    let entries = shell_fs::list(ssh, session_id, dir)
        .await
        .map_err(|error| error.into_app("读取远端目录", dir))?;
    Ok(entries.into_iter().map(|entry| entry.name).collect())
}

fn find_name_collisions(local_names: &[String], remote_names: &[String]) -> Vec<String> {
    let remote_set: std::collections::HashSet<&String> = remote_names.iter().collect();
    let mut collisions: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for name in local_names {
        if remote_set.contains(name) {
            collisions.insert(name.clone());
        }
    }
    collisions.into_iter().collect()
}

/// 文件夹上传编排（`sftp_upload_folder_stream` 命令的实现主体，薄壳留在
/// sftp.rs，签名与错误不变）：校验 → 冲突预检 → 空目录特判 → zip 打包
/// （spawn_blocking，取消经 watch→AtomicBool 桥接）→ 流式上传 → 远端解压，
/// 收尾每条出口都删远端临时压缩包。
pub(super) async fn upload_folder_stream(
    app: AppHandle,
    state: &crate::AppState,
    session_id: String,
    local_path: String,
    remote_path: String,
    upload_id: String,
    flat: bool,
) -> Result<(), AppError> {
    let local_path = validate_local_path(&local_path)?;
    let remote_path = validate_sftp_remote_path(&remote_path)?;

    let _cancel_registration = state.upload_cancel.register(&upload_id);
    let mut cancel_rx = _cancel_registration.receiver();

    let local = Path::new(&local_path);
    if !local.is_dir() {
        return Err(AppError::Ssh("本地路径不是目录".into()));
    }

    check_cancelled(&cancel_rx, "上传已取消")?;
    emit_folder_upload_status(&app, &upload_id, "checking", 0, 1);

    let check_cmd = crate::ssh::sftp_extract::build_unzip_check_cmd();
    let check_output = state
        .command_exec
        .exec_simple(&app, &session_id, check_cmd, CommandSource::SystemTask)
        .await?;
    if !crate::ssh::sftp_extract::has_unzip(&check_output) {
        return Err(AppError::Ssh(
            "远端服务器缺少 unzip，无法解压文件夹上传包。请安装 unzip 后重试。".into(),
        ));
    }

    check_cancelled(&cancel_rx, "上传已取消")?;

    if flat {
        let local_names = collect_local_top_level_names(local)?;
        let remote_names =
            collect_remote_top_level_names(&state.ssh_manager, &session_id, &remote_path).await?;
        let collisions = find_name_collisions(&local_names, &remote_names);
        if !collisions.is_empty() {
            return Err(AppError::Ssh(format!(
                "远端目录已存在同名条目：{}，请先处理后再上传",
                collisions.join("、")
            )));
        }
    } else {
        // `stat` 成功即目标已存在；只有远端明确回「不存在」才继续上传。通道故障 /
        // 权限不足等错误必须原样上报——把它当成「不存在」会直接覆盖远端目录。
        match shell_fs::stat(&state.ssh_manager, &session_id, &remote_path).await {
            Ok(_) => {
                return Err(AppError::Ssh(
                    "远端已存在同名目录，请重命名或选择上传到当前目录".into(),
                ));
            }
            Err(ShellFsError::Rejected(FsErrorKind::Missing)) => {}
            Err(error) => {
                return Err(error.into_app("检查远端目录", &remote_path));
            }
        }
    }

    check_cancelled(&cancel_rx, "上传已取消")?;

    // 空文件夹特判：zip 对空目录只能写出 22 字节的空归档，远端 unzip 大概率
    // 非 0 退出，整条 `&&` 链当场断掉——连目标目录都不会建（用户看到「上传失败」
    // 却也不知道其实什么都没传）。这里直接跳过 zip / 上传 / 解压：
    // 非 flat 模式只需在远端建出这个空目录；flat 模式目标目录已存在，无事可做。
    if collect_local_top_level_names(local)?.is_empty() {
        if !flat {
            // 用 OK 标记判定成功：exec_simple 对非零退出码也返回 Ok(output)，
            // 只看是否 Err 会把「权限不足」当成功。
            let cmd = format!("mkdir -p {} && echo OK", shell_escape(&remote_path));
            let output = state
                .command_exec
                .exec_simple(&app, &session_id, &cmd, CommandSource::SystemTask)
                .await?;
            if !command_reported_ok(&output) {
                return Err(AppError::Ssh(format!(
                    "创建远端目录失败: {}",
                    output.trim()
                )));
            }
        }
        emit_event(&app, "sftp-upload-done", json!({ "uploadId": &upload_id }));
        return Ok(());
    }

    emit_folder_upload_status(&app, &upload_id, "zipping", 0, 1);

    let compression_level = state
        .settings
        .read()
        .await
        .folder_upload_compression_level
        .clamp(0, 9);

    let local_path_owned = local_path.clone();
    let zip_app = app.clone();
    let zip_upload_id = upload_id.clone();
    let cancelled = std::sync::Arc::new(AtomicBool::new(false));
    let cancelled_clone = cancelled.clone();
    let cancelled_weak = Arc::downgrade(&cancelled);

    // Background task: watch for cancellation signal and set the atomic flag
    {
        let mut rx = cancel_rx.clone();
        let weak = cancelled_weak;
        tokio::spawn(async move {
            loop {
                if rx.changed().await.is_err() {
                    break;
                }
                if *rx.borrow() {
                    if let Some(flag) = weak.upgrade() {
                        flag.store(true, Ordering::Relaxed);
                    }
                    break;
                }
            }
        });
    }

    let zip_path = tokio::task::spawn_blocking(move || {
        zip_local_folder(
            Path::new(&local_path_owned),
            compression_level,
            &cancelled_clone,
            |written, total| {
                emit_folder_upload_status(&zip_app, &zip_upload_id, "zipping", written, total);
            },
        )
    })
    .await
    .map_err(|e| AppError::Ssh(format!("zip打包任务失败: {}", e)))??;

    let zip_meta = tokio::fs::metadata(&zip_path).await.map_err(|e| {
        let _ = std::fs::remove_file(&zip_path);
        AppError::Ssh(format!("读取zip文件信息失败: {}", e))
    })?;
    let total = zip_meta.len();

    // 打包体积同样不设上限（压缩包大小由目录内容决定，超限与否不再由本机判定）。
    emit_folder_upload_status(&app, &upload_id, "uploading", 0, total);

    let tmp_remote = format!("/tmp/marcel-upload-{}.zip", uuid::Uuid::new_v4());

    let mut local_file = tokio::fs::File::open(&zip_path).await.map_err(|e| {
        let _ = std::fs::remove_file(&zip_path);
        AppError::Ssh(format!("打开本地zip文件失败: {}", e))
    })?;

    // 同一套进度节流：数据面每 128KB 回调一次，但只有节流放行才发事件（进度 +
    // 阶段状态两条）。一个 2GB 的包按 128KB 切是 3 万多次回调，全打给前端 store
    // 没有意义。
    let mut throttle = ProgressThrottle::new();
    let mut on_progress = |written: u64| {
        if !throttle.should_emit(written) {
            return;
        }
        emit_event(
            &app,
            "sftp-upload-progress",
            json!({ "uploadId": &upload_id, "written": written, "total": total }),
        );
        emit_folder_upload_status(&app, &upload_id, "uploading", written, total);
    };

    // 临时包固定用 replace=false：文件名带 uuid，理论上不会撞名；真撞上说明远端
    // /tmp 已有别人的文件，覆盖它比报错更危险。大小已知，走单通道校验后提交。
    let upload_result = shell_transfer::upload(
        &state.ssh_manager,
        &session_id,
        &tmp_remote,
        &mut local_file,
        UploadSize::Known(total),
        false,
        &mut cancel_rx,
        &mut on_progress,
    )
    .await;

    drop(local_file);

    let _ = tokio::fs::remove_file(&zip_path).await;

    // 收尾：上传之后的每条出口（上传失败/取消、字节数不符、解压失败、超时、
    // 成功）都必须删掉远端临时压缩包。原实现只在「上传失败」时删，成功或
    // 解压失败都会把整包 zip 永远留在 /tmp。
    let outcome: Result<(), AppError> = async {
        let uploaded = upload_result?;

        // shell_transfer 的成功判据已经是「远端收满 `total` 字节且 wrapper 提交
        // 成功」，这里再核一次，防止将来数据面实现变化后静默放过不完整上传。
        if uploaded != total {
            return Err(AppError::Ssh(format!(
                "上传不完整：预期 {} 字节，实际上传 {} 字节",
                total, uploaded
            )));
        }

        check_cancelled(&cancel_rx, "上传已取消")?;
        emit_folder_upload_status(&app, &upload_id, "extracting", 0, 1);

        let exec_cmd = crate::ssh::sftp_extract::build_extract_cmd(&tmp_remote, &remote_path);
        // 解压大文件夹可能远超命令执行默认 120s，显式放宽到远端长任务超时
        // （与压缩路径一致），避免上传完成后卡在解压阶段被误报超时。
        let output = state
            .command_exec
            .exec_simple_with_timeout(
                &app,
                &session_id,
                &exec_cmd,
                CommandSource::SystemTask,
                REMOTE_TASK_TIMEOUT,
            )
            .await?;

        if !command_reported_ok(&output) {
            return Err(AppError::Ssh(extract_failure_message(&output)));
        }

        emit_event(&app, "sftp-upload-done", json!({ "uploadId": &upload_id }));

        Ok(())
    }
    .await;

    // 收尾清理临时包：失败不影响主结果（临时文件残留在 /tmp 比误报上传失败更
    // 可接受），与原先 SFTP 的清理语义一致。
    let _ = shell_fs::remove_short(
        &state.ssh_manager,
        &session_id,
        &tmp_remote,
        ShortRemove::File,
    )
    .await;

    outcome
}

#[cfg(test)]
mod tests {
    use super::{find_name_collisions, folder_upload_percent};

    #[test]
    fn maps_folder_upload_phases_to_overall_percent() {
        assert_eq!(folder_upload_percent("checking", 0, 0), 5);
        assert_eq!(folder_upload_percent("zipping", 0, 10), 5);
        assert_eq!(folder_upload_percent("zipping", 5, 10), 20);
        assert_eq!(folder_upload_percent("zipping", 10, 10), 35);
        assert_eq!(folder_upload_percent("uploading", 0, 100), 35);
        assert_eq!(folder_upload_percent("uploading", 50, 100), 60);
        assert_eq!(folder_upload_percent("uploading", 100, 100), 85);
        assert_eq!(folder_upload_percent("extracting", 0, 0), 90);
    }

    #[test]
    fn clamps_folder_upload_progress_ratio() {
        assert_eq!(folder_upload_percent("uploading", 150, 100), 85);
        assert_eq!(folder_upload_percent("unknown", 0, 0), 0);
    }

    #[test]
    fn finds_no_collision_when_disjoint() {
        let local = vec!["a.txt".to_string(), "lib".to_string()];
        let remote = vec!["b.txt".to_string(), "doc".to_string()];
        assert!(find_name_collisions(&local, &remote).is_empty());
    }

    #[test]
    fn detects_file_and_dir_name_collisions() {
        let local = vec!["a.txt".to_string(), "lib".to_string(), "c.png".to_string()];
        let remote = vec!["lib".to_string(), "c.png".to_string(), "other".to_string()];
        let collisions = find_name_collisions(&local, &remote);
        assert_eq!(collisions, vec!["c.png".to_string(), "lib".to_string()]);
    }

    #[test]
    fn collision_list_is_sorted_and_deduped() {
        let local = vec![
            "z.txt".to_string(),
            "z.txt".to_string(),
            "a.txt".to_string(),
        ];
        let remote = vec!["a.txt".to_string(), "z.txt".to_string()];
        let collisions = find_name_collisions(&local, &remote);
        assert_eq!(collisions, vec!["a.txt".to_string(), "z.txt".to_string()]);
    }

    #[test]
    fn handles_empty_inputs() {
        assert!(find_name_collisions(&[], &[]).is_empty());
        assert!(find_name_collisions(&["a.txt".to_string()], &[]).is_empty());
        assert!(find_name_collisions(&[], &["a.txt".to_string()]).is_empty());
    }
}
