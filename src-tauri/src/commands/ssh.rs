use tauri::{AppHandle, State};

use crate::command_exec::{CancelReason, CommandSource, CommandTicket, SubmitOutcome};
use crate::config::connections::SavedConnection;
use crate::config::env_vars;
use crate::config::keychain::{self, SecretSlot};
use crate::config::settings::AppSettings;
use crate::emit_event;
use crate::error::AppError;
use crate::ssh::auth::{AuthMethod, JumpConfig, OtpCredential};
use crate::ssh::connection::{BastionTarget, ConnectionConfig};
use crate::AppState;
use serde_json::json;
use std::time::Duration;

#[tauri::command]
pub fn ssh_respond_credential(
    state: State<'_, AppState>,
    interaction_id: String,
    password: Option<String>,
) -> Result<(), AppError> {
    let password = password.map(zeroize::Zeroizing::new);
    if password
        .as_ref()
        .is_some_and(|p| p.contains(['\n', '\r', '\0']))
    {
        return Err(AppError::Config("sudo 密码不能包含换行或空字符".into()));
    }
    if state
        .agent_interaction
        .respond_credential(&interaction_id, password)
    {
        Ok(())
    } else {
        Err(AppError::Cancelled("这次密码请求已结束".into()))
    }
}

/// Build runtime jump config from a saved connection + keychain secrets.
/// Returns `Ok(None)` when jump is not enabled.
/// `pub(crate)`：多机操控（multi_host）静默拉起复用同一构建逻辑。
/// 读取一条连接凭据的原始值：连接 JSON 里的纯引用优先，其次密钥链，最后 `None`。
///
/// 返回**未解析**的字符串（可能是 `${VAR}` 或直接值），由调用方继续
/// `env_vars::resolve`。`read` 注入是为了单测不碰真实密钥链。
pub(crate) fn credential_value_with(
    saved: &SavedConnection,
    connection_id: &str,
    kind: &str,
    read: &dyn Fn(&SecretSlot) -> Result<Option<String>, AppError>,
) -> Result<Option<String>, AppError> {
    if let Some(reference) = saved.credential_refs.get(kind) {
        if crate::config::credential_refs::is_pure_env_ref(reference) {
            return Ok(Some(reference.clone()));
        }
    }
    match crate::config::credential_refs::slot_for(connection_id, kind) {
        Some(slot) => read(&slot),
        None => Ok(None),
    }
}

/// 生产路径：用真实密钥链读取。
pub(crate) fn credential_value(
    saved: &SavedConnection,
    connection_id: &str,
    kind: &str,
) -> Result<Option<String>, AppError> {
    credential_value_with(saved, connection_id, kind, &|slot| keychain::get(slot))
}

pub(crate) fn build_jump_config(
    saved: &SavedConnection,
    connection_id: &str,
    target_auth: &AuthMethod,
    settings: &AppSettings,
) -> Result<Option<JumpConfig>, AppError> {
    if !saved.use_jump {
        return Ok(None);
    }
    let host = saved
        .jump_host
        .as_deref()
        .filter(|h| !h.is_empty())
        .ok_or_else(|| AppError::Config("已启用跳板机但未配置主机".into()))?
        .to_string();
    let host = env_vars::resolve(&host, settings)?;
    let port = match &saved.jump_port {
        Some(p) => env_vars::resolve_port(p, settings)?,
        None => 22,
    };
    let username = saved
        .jump_username
        .as_deref()
        .filter(|u| !u.is_empty())
        .ok_or_else(|| AppError::Config("已启用跳板机但未配置用户名".into()))?
        .to_string();
    let username = env_vars::resolve(&username, settings)?;

    let method = saved.jump_auth_method.as_deref().unwrap_or("withTarget");
    let auth_method = match method {
        "withTarget" => clone_auth_method(target_auth),
        "Password" => {
            let password = credential_value(saved, connection_id, "jumpPassword")?
                .ok_or_else(|| AppError::needs_password().for_jump())?;
            let password = env_vars::resolve(&password, settings)?;
            AuthMethod::Password { password }
        }
        "PrivateKey" => {
            let passphrase = credential_value(saved, connection_id, "jumpPassphrase")?;
            build_private_key_auth(
                saved.jump_key_id.as_deref(),
                saved.jump_key_path.as_deref(),
                passphrase,
                "跳板机的私钥",
                settings,
            )
            .map_err(AppError::for_jump)?
        }
        other => {
            return Err(AppError::Config(format!(
                "不支持的跳板机认证方式: {}",
                other
            )));
        }
    };

    Ok(Some(JumpConfig {
        host,
        port,
        username,
        auth_method,
    }))
}

fn clone_auth_method(auth: &AuthMethod) -> AuthMethod {
    match auth {
        AuthMethod::Password { password } => AuthMethod::Password {
            password: password.clone(),
        },
        AuthMethod::PasswordWithOtp { password, otp } => AuthMethod::PasswordWithOtp {
            password: password.clone(),
            otp: otp.clone(),
        },
        AuthMethod::PrivateKey {
            key_id,
            key_path,
            passphrase,
        } => AuthMethod::PrivateKey {
            key_id: key_id.clone(),
            key_path: key_path.clone(),
            passphrase: passphrase.clone(),
        },
    }
}

/// 拼堡垒机的 SSH 登录名：target 账号与地址**都**非空（trim 后）才拼 `@账号@地址`，
/// 否则只返回堡垒机用户名。
pub fn compose_bastion_username(
    bastion_username: &str,
    target_account: Option<&str>,
    target_address: Option<&str>,
) -> String {
    let account = target_account.map(str::trim).filter(|s| !s.is_empty());
    let address = target_address.map(str::trim).filter(|s| !s.is_empty());
    match (account, address) {
        (Some(account), Some(address)) => format!("{bastion_username}@{account}@{address}"),
        _ => bastion_username.to_string(),
    }
}

/// 从已保存的堡垒机连接 + 密钥链组装运行时连接配置。
///
/// 有 OTP 种子则用 `OtpCredential::Seed`（连接时现算码）；否则用 `otp_code`（前端弹窗
/// 索取的一次性码）；两者都没有返回 `needs_otp`。目标地址与账号成对给出时设置
/// `bastion_target`，让会话元数据报目标机。
pub(crate) fn build_bastion_connection_config(
    saved: &SavedConnection,
    connection_id: &str,
    otp_code: Option<String>,
    trust_new_host_key: bool,
    settings: &AppSettings,
) -> Result<ConnectionConfig, AppError> {
    let host = saved
        .bastion_host
        .clone()
        .filter(|h| !h.is_empty())
        .ok_or_else(|| AppError::Config("堡垒机主机地址不能为空".into()))?;
    let host = env_vars::resolve(&host, settings)?;
    let port = match &saved.bastion_port {
        Some(p) => env_vars::resolve_port(p, settings)?,
        None => 22,
    };
    let bastion_username = saved
        .bastion_username
        .clone()
        .filter(|u| !u.is_empty())
        .ok_or_else(|| AppError::Config("堡垒机用户名不能为空".into()))?;
    let bastion_username = env_vars::resolve(&bastion_username, settings)?;
    let password = credential_value(saved, connection_id, "bastionPassword")?
        .ok_or_else(AppError::needs_password)?;
    let password = env_vars::resolve(&password, settings)?;
    // 用户这次亲手输入的码优先于保存的种子：种子被轮换/打错时，手输一个能救回来。
    let otp = match otp_code {
        Some(code) => OtpCredential::Code { code },
        None => match credential_value(saved, connection_id, "bastionOtpSeed")? {
            Some(seed) => OtpCredential::Seed {
                seed: env_vars::resolve(&seed, settings)?,
            },
            None => return Err(AppError::needs_otp()),
        },
    };
    let target_address = saved
        .target_address
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| env_vars::resolve(s, settings))
        .transpose()?;
    let target_account = saved
        .target_account
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| env_vars::resolve(s, settings))
        .transpose()?;
    let username = compose_bastion_username(&bastion_username, target_account.as_deref(), target_address.as_deref());
    let bastion_target = match (target_address, target_account) {
        (Some(address), Some(account)) => Some(BastionTarget {
            host: address,
            username: account,
        }),
        _ => None,
    };
    Ok(ConnectionConfig {
        host,
        port,
        username,
        auth_method: AuthMethod::PasswordWithOtp { password, otp },
        connection_id: Some(connection_id.to_string()),
        keep_alive: saved.keep_alive,
        trust_new_host_key,
        jump: None,
        bastion_target,
    })
}

/// 组装私钥认证方式：优先密钥库 id（导入进来的私钥），否则回落到手填的文件路径。
///
/// 两者都为空时**在这里**给出一句能照做的提示——放进下层的话，用户看到的会是
/// 一句底层的"文件不存在"，而他真正缺的是"去选一把私钥"。`subject` 让跳板机
/// 那条路说清是哪一把私钥缺了。
fn build_private_key_auth(
    key_id: Option<&str>,
    key_path: Option<&str>,
    passphrase: Option<String>,
    subject: &str,
    settings: &AppSettings,
) -> Result<AuthMethod, AppError> {
    let key_id = key_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let key_path = key_path
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if key_id.is_none() && key_path.is_none() {
        return Err(AppError::Config(format!(
            "这个连接还没有指定{}，请在连接设置里选择或导入一把",
            subject
        )));
    }
    let key_path = key_path.map(|p| env_vars::resolve(&p, settings)).transpose()?;
    let passphrase = passphrase.map(|p| env_vars::resolve(&p, settings)).transpose()?;
    Ok(AuthMethod::PrivateKey {
        key_id,
        key_path,
        passphrase,
    })
}

/// 从 SavedConnection 的认证方式 + keychain 组装运行时 AuthMethod。
/// 密码 / 私钥 passphrase 在 Rust 侧读取，绝不进 WebView。
/// `pub(crate)`：多机操控静默拉起复用（`multi_host::spawn_connection`）。
pub(crate) fn build_connect_auth_method(
    saved: &SavedConnection,
    settings: &AppSettings,
) -> Result<AuthMethod, AppError> {
    match saved.auth_method.as_str() {
        "Password" => {
            let password = credential_value(saved, &saved.id, "loginPassword")?
                .ok_or_else(AppError::needs_password)?;
            let password = env_vars::resolve(&password, settings)?;
            Ok(AuthMethod::Password { password })
        }
        "PrivateKey" => {
            let passphrase = credential_value(saved, &saved.id, "keyPassphrase")?;
            build_private_key_auth(
                saved.key_id.as_deref(),
                saved.key_path.as_deref(),
                passphrase,
                "私钥",
                settings,
            )
        }
        other => Err(AppError::Config(format!("不支持的认证方式: {}", other))),
    }
}

/// Establish a new SSH connection. Returns the session ID.
///
/// On success, the backend spawns a background task that emits
/// `ssh://output/{session_id}` events with terminal data and
/// `ssh://status/{session_id}` events with connection lifecycle updates.
///
/// If `config.jump` is absent but `connection_id` points to a saved connection
/// with `useJump`, jump credentials are loaded from the keychain here so the
/// frontend never needs to handle jump secrets.
#[tauri::command]
pub async fn ssh_connect(
    app: AppHandle,
    state: State<'_, AppState>,
    mut config: ConnectionConfig,
) -> Result<String, AppError> {
    if let Some(ref connection_id) = config.connection_id {
        let saved = {
            let store = state.connection_store.read().await;
            store.get_by_id(connection_id).cloned()
        };
        if let Some(saved) = saved {
            // 前端直连路径可能传字面 `${key}`（端口传 0 占位），这里按保存连接解析覆盖。
            let settings = state.settings.snapshot().await;
            config.host = env_vars::resolve(&saved.host, &settings)?;
            config.username = env_vars::resolve(&saved.username, &settings)?;
            config.port = env_vars::resolve_port(&saved.port, &settings)?;
            if let AuthMethod::PrivateKey { key_path, .. } = &mut config.auth_method {
                let resolved = key_path
                    .as_deref()
                    .map(|p| env_vars::resolve(p, &settings))
                    .transpose()?;
                *key_path = resolved;
            }
            if config.jump.is_none() {
                config.jump =
                    build_jump_config(&saved, connection_id, &config.auth_method, &settings)?;
            }
        }
    }
    state.ssh_manager.connect(config, app).await
}

/// 连接一个堡垒机连接：从密钥链读堡垒机密码与 OTP 种子，按组合用户名直达目标机。
/// 无种子时用 `otp_code`（前端弹窗索取）；两者都没有则返回 `needs_otp`。
#[tauri::command]
pub async fn ssh_connect_bastion(
    app: AppHandle,
    state: State<'_, AppState>,
    connection_id: String,
    otp_code: Option<String>,
    trust_new_host_key: Option<bool>,
) -> Result<String, AppError> {
    let saved = {
        let store = state.connection_store.read().await;
        store
            .get_by_id(&connection_id)
            .ok_or_else(|| AppError::Config(format!("未找到连接: {}", connection_id)))?
            .clone()
    };
    let settings = state.settings.snapshot().await;
    let config = build_bastion_connection_config(
        &saved,
        &connection_id,
        otp_code,
        trust_new_host_key.unwrap_or(false),
        &settings,
    )?;
    state.ssh_manager.connect(config, app).await
}

/// Disconnect an active SSH session.
#[tauri::command]
pub async fn ssh_disconnect(
    app: AppHandle,
    state: State<'_, AppState>,
    forwards: State<'_, crate::port_forward::PortForwardManager>,
    session_id: String,
) -> Result<(), AppError> {
    crate::commands::sftp::cleanup_session_sysopen(&app, &state, &session_id).await;
    // 用户主动关会话：名下的端口转发一并释放（远端掉线不走这里，转发留着等重连）
    forwards.stop_session(&app, &session_id);
    state
        .agent_interaction
        .cancel_session_interactions(&app, &session_id);
    state.ssh_manager.disconnect(&session_id).await
}

/// Send input data to an SSH session's shell channel.
#[tauri::command]
pub async fn ssh_send_input(
    state: State<'_, AppState>,
    session_id: String,
    data: String,
) -> Result<(), AppError> {
    state
        .ssh_manager
        .send_input(&session_id, data.as_bytes())
        .await
}

/// Resize the PTY associated with an SSH session.
#[tauri::command]
pub async fn ssh_resize(
    state: State<'_, AppState>,
    session_id: String,
    cols: u32,
    rows: u32,
) -> Result<(), AppError> {
    state.ssh_manager.resize(&session_id, cols, rows).await
}

/// List currently active SSH session IDs.
#[tauri::command]
pub async fn ssh_list_sessions(state: State<'_, AppState>) -> Result<Vec<String>, AppError> {
    Ok(state.ssh_manager.list_sessions().await)
}

/// 在远程 SSH 会话上执行命令并返回输出。
///
/// 这是**用户主动触发**的命令（由 ProcessPanel 调用，用于进程管理），无需风险评估，原因：
///   - 风险评估是为面向 LLM 的 Agent 命令（`bash` tool）设计的，LLM 输出不可信。
///   - `ssh_exec` 由用户通过终端 UI 组件调用——该用户本身已通过 `ssh_send_input`
///     拥有完整的交互式 shell。如果 WebView 被攻破，`ssh_send_input` 同样危险。
///   - 在此加风险评估会导致用户自定义的黑名单（如屏蔽 `kill`）悄悄破坏 ProcessPanel 功能。
///   - 面向 LLM 的真正入口：`agent/tools/bash.rs` → `RiskAssessor::assess_command()`。
///
/// 经 command_exec 统一管理器执行（120s 超时，行为与旧实现一致）。
#[tauri::command]
pub async fn ssh_exec(
    app: AppHandle,
    state: State<'_, AppState>,
    session_id: String,
    command: String,
    interactive_sudo: Option<bool>,
) -> Result<String, AppError> {
    let ticket = CommandTicket::new(&session_id, &command, CommandSource::User)
        .interactive_sudo(interactive_sudo.unwrap_or(false));
    match state.command_exec.submit(&app, ticket).await {
        SubmitOutcome::Completed { output, .. } => Ok(output),
        SubmitOutcome::TimedOut { .. } => Err(AppError::Ssh(format!(
            "命令在 120 秒后超时: {}",
            crate::command_exec::executor::timeout_preview(&command)
        ))),
        SubmitOutcome::Cancelled {
            reason: CancelReason::Disconnected,
        } => Err(AppError::Ssh("命令已取消（会话断开）".into())),
        SubmitOutcome::Cancelled { .. } => Err(AppError::Cancelled(
            "已取消密码输入并关闭命令通道；远端已执行的操作不会回退".into(),
        )),
        SubmitOutcome::Failed { error } => Err(error),
    }
}

/// 执行长时间运行的 SSH 命令，支持取消和流式输出。
///
/// 与 `ssh_exec` 的区别：
/// - 默认 30 分钟超时（`ssh_exec` 是 120 秒）
/// - 通过 `task_id` 支持取消（前端调 `ssh_exec_long_cancel`）
/// - 实时 emit `ssh-long-output` 事件（含 chunk）
/// - 完成/取消/超时分别 emit `ssh-long-done` / `ssh-long-cancelled` / `ssh-long-error`
///
/// 安全：与 `ssh_exec` 同级，不走风险评估。调用方（如压缩功能）负责命令构造和路径校验。
///
/// 返回值：命令完整输出（合并 stdout+stderr）。命令本身非零退出不算 Err——
/// 调用方需通过输出内容（如 OK/FAILED 标记）判断业务成功与否。
///
/// 执行与取消注册由 command_exec 统一管理器闭环；本函数只负责把
/// 管理器的结果映射回旧的事件协议（前端零变化）。
#[tauri::command]
pub async fn ssh_exec_long(
    app: AppHandle,
    state: State<'_, AppState>,
    session_id: String,
    command: String,
    task_id: String,
    timeout_secs: Option<u64>,
) -> Result<String, AppError> {
    let ticket = CommandTicket::new(&session_id, &command, CommandSource::User)
        .timeout(Duration::from_secs(timeout_secs.unwrap_or(1800))) // 默认 30 分钟
        .cancellable(task_id.clone(), "命令已取消")
        .streaming("ssh-long-output", task_id.clone());

    match state.command_exec.submit(&app, ticket).await {
        SubmitOutcome::Completed { output, .. } => {
            emit_event(&app, "ssh-long-done", &json!({ "taskId": &task_id }));
            Ok(output)
        }
        SubmitOutcome::TimedOut { .. } => {
            emit_event(
                &app,
                "ssh-long-error",
                &json!({ "taskId": &task_id, "message": "命令超时" }),
            );
            Err(AppError::Ssh("命令在超时后未完成".into()))
        }
        SubmitOutcome::Cancelled { reason } => match reason {
            CancelReason::User
            | CancelReason::Agent
            | CancelReason::Task
            | CancelReason::RuntimeRestart => {
                emit_event(&app, "ssh-long-cancelled", &json!({ "taskId": &task_id }));
                Err(AppError::Ssh("命令已取消".into()))
            }
            CancelReason::Disconnected => {
                emit_event(
                    &app,
                    "ssh-long-error",
                    &json!({ "taskId": &task_id, "message": "SSH 连接已断开" }),
                );
                Err(AppError::Ssh("SSH 连接已断开，命令已中止".into()))
            }
        },
        SubmitOutcome::Failed { error } => {
            emit_event(
                &app,
                "ssh-long-error",
                &json!({ "taskId": &task_id, "message": error.to_string() }),
            );
            Err(error)
        }
    }
}

/// 取消正在运行的 `ssh_exec_long` 任务。
#[tauri::command]
pub async fn ssh_exec_long_cancel(
    state: State<'_, AppState>,
    task_id: String,
) -> Result<(), AppError> {
    // 未命中（任务不存在或已结束）也返回 Ok，与旧行为一致
    let _ = state.command_exec.cancel(&task_id).await;
    Ok(())
}

/// 使用已保存的密码连接 SSH。密码在 Rust 侧从系统密钥链读取，不经过前端。
/// 安全：密码永远不会暴露给 WebView。
///
/// `trust_new_host_key` 默认 false；仅当用户在 HostKeyMismatch 弹窗里
/// 明确选择「信任新密钥」后才传 true，触发后端 `KnownHostsStore::replace`
/// 覆盖已记录的指纹而不是拒绝握手。
#[tauri::command]
pub async fn ssh_connect_with_saved_password(
    app: AppHandle,
    state: State<'_, AppState>,
    connection_id: String,
    trust_new_host_key: Option<bool>,
) -> Result<String, AppError> {
    let saved = {
        let store = state.connection_store.read().await;
        store
            .get_by_id(&connection_id)
            .ok_or_else(|| AppError::Config(format!("未找到连接: {}", connection_id)))?
            .clone()
    };

    let settings = state.settings.snapshot().await;
    let config = build_saved_connection_config(
        &saved,
        &connection_id,
        trust_new_host_key.unwrap_or(false),
        &settings,
    )?;
    state.ssh_manager.connect(config, app).await
}

/// 使用已保存的私钥 passphrase 连接 SSH。passphrase 在 Rust 侧从系统密钥链读取
/// （account = "pk:{connection_id}"），不经过前端。
/// 安全：passphrase 永远不会暴露给 WebView。
///
/// `trust_new_host_key` 默认 false；仅当用户在 HostKeyMismatch 弹窗里
/// 明确选择「信任新密钥」后才传 true。
#[tauri::command]
pub async fn ssh_connect_with_saved_passphrase(
    app: AppHandle,
    state: State<'_, AppState>,
    connection_id: String,
    trust_new_host_key: Option<bool>,
) -> Result<String, AppError> {
    let saved = {
        let store = state.connection_store.read().await;
        store
            .get_by_id(&connection_id)
            .ok_or_else(|| AppError::Config(format!("未找到连接: {}", connection_id)))?
            .clone()
    };

    let settings = state.settings.snapshot().await;
    let config = build_saved_connection_config(
        &saved,
        &connection_id,
        trust_new_host_key.unwrap_or(false),
        &settings,
    )?;
    state.ssh_manager.connect(config, app).await
}

///
/// 根据 saved connection 的 auth_method 从 keychain 取凭证：
/// - Password：从 keychain 取密码（account = connection_id）
/// - PrivateKey：从 keychain 取 passphrase（account = "pk:{connection_id}"），无 passphrase 则用 None（未加密私钥）
///
/// 密码缺失返回 `KeyAuth(needs_password)`，私钥解码时另行区分口令与文件问题。
/// 安全：密码/passphrase 都在 Rust 侧从 keychain 读取，不经过前端。
///
/// 从「已保存的连接 + 系统密钥链」装配运行时连接配置。
///
/// 密码与私钥密码短语都**只在 Rust 侧**从密钥链取，不经前端。
///
/// 这是装配已保存连接的**唯一入口**：`ssh_reconnect` 与 MCP 无头连接
/// （`mcp_server::external_executor`）共用它，避免两处各写一套认证装配
/// 而在某条路径上漏掉某个认证方式或跳板机配置。
pub(crate) fn build_saved_connection_config(
    saved: &SavedConnection,
    connection_id: &str,
    trust_new_host_key: bool,
    settings: &AppSettings,
) -> Result<ConnectionConfig, AppError> {
    if saved.connection_type.as_deref() == Some("bastion") {
        return build_bastion_connection_config(
            saved,
            connection_id,
            None,
            trust_new_host_key,
            settings,
        );
    }
    let auth_method = build_connect_auth_method(saved, settings)?;
    let jump = build_jump_config(saved, connection_id, &auth_method, settings)?;

    Ok(ConnectionConfig {
        host: env_vars::resolve(&saved.host, settings)?,
        port: env_vars::resolve_port(&saved.port, settings)?,
        username: env_vars::resolve(&saved.username, settings)?,
        auth_method,
        connection_id: Some(connection_id.to_string()),
        keep_alive: saved.keep_alive,
        trust_new_host_key,
        jump,
        bastion_target: None,
    })
}

/// 用已保存的密码重连一个已有 session。
///
/// `trust_new_host_key` 默认 false；仅当用户在 HostKeyMismatch 弹窗里
/// 明确选择「信任新密钥」后才传 true。
#[tauri::command]
pub async fn ssh_reconnect(
    app: AppHandle,
    state: State<'_, AppState>,
    session_id: String,
    connection_id: String,
    trust_new_host_key: Option<bool>,
) -> Result<(), AppError> {
    let saved = {
        let store = state.connection_store.read().await;
        store
            .get_by_id(&connection_id)
            .ok_or_else(|| AppError::Config(format!("未找到连接: {}", connection_id)))?
            .clone()
    };

    let settings = state.settings.snapshot().await;
    let config = build_saved_connection_config(
        &saved,
        &connection_id,
        trust_new_host_key.unwrap_or(false),
        &settings,
    )?;

    state.ssh_manager.reconnect(session_id, config, app).await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 组合用户名：target 账号与地址**都**非空才拼 `@账号@地址`，否则只返回堡垒机用户名。
    #[test]
    fn compose_bastion_username_composes_or_falls_back() {
        assert_eq!(
            compose_bastion_username("gang.wu", Some("gitlab-runner"), Some("10.11.6.27")),
            "gang.wu@gitlab-runner@10.11.6.27"
        );
        assert_eq!(compose_bastion_username("gang.wu", None, None), "gang.wu");
        assert_eq!(
            compose_bastion_username("gang.wu", Some("gitlab-runner"), None),
            "gang.wu"
        );
        assert_eq!(
            compose_bastion_username("gang.wu", None, Some("10.11.6.27")),
            "gang.wu"
        );
        // 空串 / 纯空白当作没填，绝不拼出 `user@@`
        assert_eq!(
            compose_bastion_username("gang.wu", Some(""), Some("10.11.6.27")),
            "gang.wu"
        );
        assert_eq!(
            compose_bastion_username("gang.wu", Some("  "), Some("  ")),
            "gang.wu"
        );
    }

    fn saved_conn() -> SavedConnection {
        SavedConnection {
            id: "c1".into(),
            name: "n".into(),
            host: "h".into(),
            port: crate::config::connections::PortSpec::Number(22),
            username: "u".into(),
            auth_method: "Password".into(),
            key_path: None,
            key_id: None,
            group: None,
            last_connected: None,
            use_jump: false,
            jump_host: None,
            jump_port: None,
            jump_username: None,
            jump_auth_method: None,
            jump_key_path: None,
            jump_key_id: None,
            remote_platform: None,
            connection_type: None,
            bastion_host: None,
            bastion_port: None,
            bastion_username: None,
            target_address: None,
            target_account: None,
            tags: vec![],
            keep_alive: false,
            credential_refs: Default::default(),
        }
    }

    fn env_settings() -> AppSettings {
        use crate::config::settings::EnvironmentVariable;
        AppSettings {
            environment_variables: vec![
                EnvironmentVariable {
                    key: "db_host".into(),
                    encrypted: false,
                    value: Some("1.2.3.4".into()),
                    remark: None,
                },
                EnvironmentVariable {
                    key: "db_user".into(),
                    encrypted: false,
                    value: Some("root".into()),
                    remark: None,
                },
                EnvironmentVariable {
                    key: "db_port".into(),
                    encrypted: false,
                    value: Some("2222".into()),
                    remark: None,
                },
            ],
            ..AppSettings::default()
        }
    }

    #[test]
    fn build_jump_config_resolves_host_and_username() {
        let mut saved = saved_conn();
        saved.use_jump = true;
        saved.jump_host = Some("${db_host}".into());
        saved.jump_username = Some("${db_user}".into());
        saved.jump_auth_method = Some("withTarget".into());
        let target_auth = AuthMethod::Password {
            password: "pw".into(),
        };
        let settings = env_settings();

        let jump = build_jump_config(&saved, "c1", &target_auth, &settings)
            .unwrap()
            .unwrap();

        assert_eq!(jump.host, "1.2.3.4");
        assert_eq!(jump.username, "root");
    }

    #[test]
    fn build_jump_config_resolves_port_ref() {
        let mut saved = saved_conn();
        saved.use_jump = true;
        saved.jump_host = Some("${db_host}".into());
        saved.jump_username = Some("${db_user}".into());
        saved.jump_port = Some(crate::config::connections::PortSpec::Ref(
            "${db_port}".into(),
        ));
        saved.jump_auth_method = Some("withTarget".into());
        let target_auth = AuthMethod::Password {
            password: "pw".into(),
        };
        let settings = env_settings();

        let jump = build_jump_config(&saved, "c1", &target_auth, &settings)
            .unwrap()
            .unwrap();

        assert_eq!(jump.port, 2222);
    }

    #[test]
    fn credential_ref_from_json_wins_over_keychain() {
        let mut saved = saved_conn();
        saved
            .credential_refs
            .insert("loginPassword".into(), "${PW}".into());
        let raw =
            credential_value_with(&saved, &saved.id, "loginPassword", &|_| {
                Ok(Some("OLD".into()))
            })
            .unwrap();
        assert_eq!(raw.as_deref(), Some("${PW}"));
    }

    #[test]
    fn credential_falls_back_to_keychain_without_ref() {
        let saved = saved_conn();
        let raw =
            credential_value_with(&saved, &saved.id, "loginPassword", &|_| {
                Ok(Some("DIRECT".into()))
            })
            .unwrap();
        assert_eq!(raw.as_deref(), Some("DIRECT"));
    }

    #[test]
    fn non_pure_ref_value_is_treated_as_direct() {
        let mut saved = saved_conn();
        saved
            .credential_refs
            .insert("loginPassword".into(), "prefix${PW}".into());
        let raw =
            credential_value_with(&saved, &saved.id, "loginPassword", &|_| Ok(None)).unwrap();
        assert_eq!(raw, None, "非纯引用不算引用，回落到密钥链");
    }
}
