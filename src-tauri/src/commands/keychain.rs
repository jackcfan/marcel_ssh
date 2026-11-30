use tauri::State;

use crate::config::keychain::{self, SecretSlot};
use crate::error::AppError;
use crate::AppState;

/// Save a password for a connection into the OS keychain.
#[tauri::command]
pub async fn config_save_password(connection_id: String, password: String) -> Result<(), AppError> {
    keychain::set(&SecretSlot::SshPassword(connection_id), &password)
}

/// Check whether a password has been saved for a connection.
/// Does NOT return the password itself — only a boolean.
/// 安全：不将密码返回给前端，只返回是否已保存。
#[tauri::command]
pub async fn config_has_password(connection_id: String) -> Result<bool, AppError> {
    keychain::has(&SecretSlot::SshPassword(connection_id))
}

/// Remove a stored password from the keychain without deleting the connection.
#[tauri::command]
pub async fn config_delete_password(connection_id: String) -> Result<(), AppError> {
    keychain::delete(&SecretSlot::SshPassword(connection_id))
}

/// Save a private-key passphrase for a connection into the OS keychain.
/// 存储 account 为 "pk:{connection_id}"，与主密码条目分开。
#[tauri::command]
pub async fn config_save_passphrase(
    connection_id: String,
    passphrase: String,
) -> Result<(), AppError> {
    keychain::set(&SecretSlot::SshKeyPassphrase(connection_id), &passphrase)
}

/// Check whether a private-key passphrase has been saved for a connection.
/// 安全：不将 passphrase 返回给前端，只返回是否已保存。
#[tauri::command]
pub async fn config_has_passphrase(connection_id: String) -> Result<bool, AppError> {
    keychain::has(&SecretSlot::SshKeyPassphrase(connection_id))
}

/// Remove a stored private-key passphrase from the keychain.
#[tauri::command]
pub async fn config_delete_passphrase(connection_id: String) -> Result<(), AppError> {
    keychain::delete(&SecretSlot::SshKeyPassphrase(connection_id))
}

/// Check whether a sudo password has been saved for a connection.
/// 安全：只回布尔，绝不把密码或目标三元组回给前端。
#[tauri::command]
pub async fn config_has_sudo_password(connection_id: String) -> Result<bool, AppError> {
    keychain::has(&SecretSlot::SudoPassword(connection_id))
}

/// Remove a saved sudo password from the keychain.
///
/// 值是带目标三元组的 JSON；这里整条删掉，不需要知道它属于哪台机器。
#[tauri::command]
pub async fn config_delete_sudo_password(connection_id: String) -> Result<(), AppError> {
    keychain::delete(&SecretSlot::SudoPassword(connection_id))
}

/// Save jump-host password (`jump:{connection_id}`).
#[tauri::command]
pub async fn config_save_jump_password(
    connection_id: String,
    password: String,
) -> Result<(), AppError> {
    keychain::set(&SecretSlot::JumpPassword(connection_id), &password)
}

/// Check whether a jump-host password is stored.
#[tauri::command]
pub async fn config_has_jump_password(connection_id: String) -> Result<bool, AppError> {
    keychain::has(&SecretSlot::JumpPassword(connection_id))
}

/// Remove jump-host password from keychain.
#[tauri::command]
pub async fn config_delete_jump_password(connection_id: String) -> Result<(), AppError> {
    keychain::delete(&SecretSlot::JumpPassword(connection_id))
}

/// Save jump-host private-key passphrase (`jump:pk:{connection_id}`).
#[tauri::command]
pub async fn config_save_jump_passphrase(
    connection_id: String,
    passphrase: String,
) -> Result<(), AppError> {
    keychain::set(&SecretSlot::JumpKeyPassphrase(connection_id), &passphrase)
}

/// Check whether a jump-host passphrase is stored.
#[tauri::command]
pub async fn config_has_jump_passphrase(connection_id: String) -> Result<bool, AppError> {
    keychain::has(&SecretSlot::JumpKeyPassphrase(connection_id))
}

/// Remove jump-host passphrase from keychain.
#[tauri::command]
pub async fn config_delete_jump_passphrase(connection_id: String) -> Result<(), AppError> {
    keychain::delete(&SecretSlot::JumpKeyPassphrase(connection_id))
}

/// Save bastion-host password (`bastion:{connection_id}`).
#[tauri::command]
pub async fn config_save_bastion_password(
    connection_id: String,
    password: String,
) -> Result<(), AppError> {
    keychain::set(&SecretSlot::BastionPassword(connection_id), &password)
}

/// Check whether a bastion-host password is stored.
#[tauri::command]
pub async fn config_has_bastion_password(connection_id: String) -> Result<bool, AppError> {
    keychain::has(&SecretSlot::BastionPassword(connection_id))
}

/// Remove bastion-host password from keychain.
#[tauri::command]
pub async fn config_delete_bastion_password(connection_id: String) -> Result<(), AppError> {
    keychain::delete(&SecretSlot::BastionPassword(connection_id))
}

/// Save bastion OTP seed (`bastion:otp:{connection_id}`). 有它则连接时自动算 TOTP。
#[tauri::command]
pub async fn config_save_bastion_otp_seed(
    connection_id: String,
    seed: String,
) -> Result<(), AppError> {
    keychain::set(&SecretSlot::BastionOtpSeed(connection_id), &seed)
}

/// Check whether a bastion OTP seed is stored.
#[tauri::command]
pub async fn config_has_bastion_otp_seed(connection_id: String) -> Result<bool, AppError> {
    keychain::has(&SecretSlot::BastionOtpSeed(connection_id))
}

/// Remove bastion OTP seed from keychain.
#[tauri::command]
pub async fn config_delete_bastion_otp_seed(connection_id: String) -> Result<(), AppError> {
    keychain::delete(&SecretSlot::BastionOtpSeed(connection_id))
}

/// 清除一条连接的某个凭据：从连接配置里移除纯引用 + 删密钥链槽位。
///
/// **先落盘引用移除、成功后删密钥链**：反过来的话，文档保存失败会留下"引用还在、
/// 值已经没了"的半截状态。环境变量本身不动（用户可能在别处还用它）。
#[tauri::command]
pub async fn config_clear_connection_credential(
    state: State<'_, AppState>,
    connection_id: String,
    kind: String,
) -> Result<(), AppError> {
    let Some(slot) = crate::config::credential_refs::slot_for(&connection_id, &kind) else {
        return Err(AppError::Config(format!("未知的凭据类型：{kind}")));
    };
    state
        .connection_store
        .mutate(|store| {
            if let Some(conn) = store
                .connections
                .iter_mut()
                .find(|c| c.id == connection_id)
            {
                crate::config::credential_refs::remove_ref(conn, &kind);
            }
            Ok(())
        })
        .await?;
    keychain::delete(&slot)
}

/// 表单回显用：已保存凭证的形态。
///
/// `None` = 没存过；`Some(false)` = 普通值；`Some(true)` = `${变量}` 环境变量引用。
/// **不回传凭证内容**，只回答「有没有、是不是引用」——表单据此把输入框回显成
/// `********` 或 `${********}`，让用户一眼看出这条连接到底录没录密码。
///
/// `kind` 与连接表单里的密码类字段一一对应。sudo 密码不在其中：它不在表单里编辑，
/// 值也不是纯字符串（带目标三元组的 JSON）。
#[tauri::command]
pub async fn config_stored_secret_shape(
    connection_id: String,
    kind: String,
) -> Result<Option<bool>, AppError> {
    let slot = match kind.as_str() {
        "login_password" => SecretSlot::SshPassword(connection_id),
        "passphrase" => SecretSlot::SshKeyPassphrase(connection_id),
        "jump_password" => SecretSlot::JumpPassword(connection_id),
        "jump_passphrase" => SecretSlot::JumpKeyPassphrase(connection_id),
        "bastion_password" => SecretSlot::BastionPassword(connection_id),
        "bastion_otp_seed" => SecretSlot::BastionOtpSeed(connection_id),
        other => return Err(AppError::Config(format!("未知的凭证类型：{other}"))),
    };
    Ok(keychain::get(&slot)?.map(|value| is_env_reference(&value)))
}

/// 凭证里存的是不是 `${key}` 环境变量引用（保存时就是把字面量写进钥匙串的）。
fn is_env_reference(value: &str) -> bool {
    let value = value.trim();
    value.len() > 3 && value.starts_with("${") && value.ends_with('}')
}

/// 把一条连接的密钥复制到另一条（只补 target 里空缺的槽位，不覆盖用户新填的）。
/// 用于「复制连接」：新连接继承原连接的密码 / 私钥口令 / 跳板机 / 堡垒机 / OTP 种子。
#[tauri::command]
pub async fn config_copy_connection_secrets(
    source_id: String,
    target_id: String,
) -> Result<(), AppError> {
    let source = SecretSlot::for_connection(&source_id);
    let target = SecretSlot::for_connection(&target_id);
    for (src, dst) in source.into_iter().zip(target.into_iter()) {
        if keychain::has(&dst)? {
            continue;
        }
        if let Some(secret) = keychain::get(&src)? {
            keychain::set(&dst, &secret)?;
        }
    }
    Ok(())
}

/// Save a per-channel LLM API key to the system keychain.
/// 多渠道模型服务：每个渠道独立密钥，account = `llm_channel_{channel_id}`。
#[tauri::command]
pub async fn config_save_llm_channel_api_key(
    channel_id: String,
    api_key: String,
) -> Result<(), AppError> {
    keychain::set(&SecretSlot::LlmChannel(channel_id), &api_key)?;
    Ok(())
}

// config_get_llm_api_key 已移除。前端通过 SettingsResponse.channelKeyStatus
// （每渠道 has_key 布尔）判断是否有 API Key，避免将原始 API Key 返回给 WebView。

/// Remove a per-channel LLM API key from the system keychain.
#[tauri::command]
pub async fn config_delete_llm_channel_api_key(channel_id: String) -> Result<(), AppError> {
    keychain::delete(&SecretSlot::LlmChannel(channel_id))?;
    Ok(())
}

/// 读取某渠道的自定义请求头（键 → 值）。没有任何自定义头时返回空 map。
///
/// **返回映射而不是原文**，前端按 key 逐行渲染。值不做掩码：用户需要能改
/// `x-opencode-session` 这类非机密指纹头。真正机密的东西（API Key）不走这里。
#[tauri::command]
pub async fn config_get_llm_channel_headers(
    channel_id: String,
) -> Result<std::collections::BTreeMap<String, String>, AppError> {
    let Some(json) = keychain::get(&SecretSlot::LlmChannelHeaders(channel_id.clone()))? else {
        return Ok(Default::default());
    };
    match serde_json::from_str(&json) {
        Ok(map) => Ok(map),
        Err(e) => {
            // 坏数据不该让设置页打不开：记一条 warn，当成「没有自定义头」。
            log::warn!(
                "渠道 {} 的自定义请求头无法解析，按空处理: {}",
                channel_id,
                e
            );
            Ok(Default::default())
        }
    }
}

/// 保存某渠道的自定义请求头。传空 map 等于清空（删掉密钥链条目）。
#[tauri::command]
pub async fn config_save_llm_channel_headers(
    channel_id: String,
    headers: std::collections::BTreeMap<String, String>,
) -> Result<(), AppError> {
    if headers.is_empty() {
        keychain::delete(&SecretSlot::LlmChannelHeaders(channel_id))?;
        return Ok(());
    }
    let json = serde_json::to_string(&headers)
        .map_err(|e| AppError::Config(format!("序列化自定义请求头失败：{}", e)))?;
    keychain::set(&SecretSlot::LlmChannelHeaders(channel_id), &json)
}

/// Save the web search API key to the system keychain.
#[tauri::command]
pub async fn config_save_web_search_api_key(api_key: String) -> Result<(), AppError> {
    keychain::set(&SecretSlot::WebSearchApiKey, &api_key)?;
    Ok(())
}

/// Remove the web search API key from the system keychain.
#[tauri::command]
pub async fn config_delete_web_search_api_key() -> Result<(), AppError> {
    keychain::delete(&SecretSlot::WebSearchApiKey)?;
    Ok(())
}

/// Save the custom search API key to the system keychain. 原始 Key 永不回传 WebView。
#[tauri::command]
pub async fn config_save_custom_search_api_key(api_key: String) -> Result<(), AppError> {
    keychain::set(&SecretSlot::CustomSearchApiKey, &api_key)?;
    Ok(())
}

/// Remove the custom search API key from the system keychain.
#[tauri::command]
pub async fn config_delete_custom_search_api_key() -> Result<(), AppError> {
    keychain::delete(&SecretSlot::CustomSearchApiKey)?;
    Ok(())
}

/// Save the custom page-fetch service key (optional) to the system keychain.
/// 原始 Key 永不回传 WebView，前端只通过 `hasCustomFetchApiKey` 知道配没配。
#[tauri::command]
pub async fn config_save_custom_fetch_api_key(api_key: String) -> Result<(), AppError> {
    keychain::set(&SecretSlot::CustomFetchApiKey, &api_key)?;
    Ok(())
}

/// Remove the custom page-fetch service key from the system keychain.
#[tauri::command]
pub async fn config_delete_custom_fetch_api_key() -> Result<(), AppError> {
    keychain::delete(&SecretSlot::CustomFetchApiKey)?;
    Ok(())
}

/// Save the Tavily page-fetch key to the system keychain.
/// 原始 Key 永不回传 WebView，前端只通过 `hasTavilyFetchApiKey` 知道配没配。
#[tauri::command]
pub async fn config_save_tavily_fetch_api_key(api_key: String) -> Result<(), AppError> {
    keychain::set(&SecretSlot::TavilyFetchApiKey, &api_key)?;
    Ok(())
}

/// Remove the Tavily page-fetch key from the system keychain.
#[tauri::command]
pub async fn config_delete_tavily_fetch_api_key() -> Result<(), AppError> {
    keychain::delete(&SecretSlot::TavilyFetchApiKey)?;
    Ok(())
}

/// Save the DeepSeek tools API key (web search + web fetch) to the system keychain.
/// 原始 Key 永不回传 WebView，前端只通过 `hasDeepseekToolsApiKey` 知道配没配。
#[tauri::command]
pub async fn config_save_deepseek_tools_api_key(api_key: String) -> Result<(), AppError> {
    keychain::set(&SecretSlot::DeepseekToolsApiKey, &api_key)?;
    Ok(())
}

/// Remove the DeepSeek tools API key from the system keychain.
#[tauri::command]
pub async fn config_delete_deepseek_tools_api_key() -> Result<(), AppError> {
    keychain::delete(&SecretSlot::DeepseekToolsApiKey)?;
    Ok(())
}

/// Save the TypeSafe (Jev) API key to the system keychain.
///
/// 供「命令审批引擎 = Jev」使用。与渠道密钥一样，原始 Key 永不回传 WebView——
/// 前端只能通过 `SettingsResponse.hasJevApiKey` 知道配没配。
#[tauri::command]
pub async fn config_save_jev_api_key(api_key: String) -> Result<(), AppError> {
    keychain::set(&SecretSlot::JevApiKey, &api_key)?;
    Ok(())
}

/// Remove the TypeSafe (Jev) API key from the system keychain.
#[tauri::command]
pub async fn config_delete_jev_api_key() -> Result<(), AppError> {
    keychain::delete(&SecretSlot::JevApiKey)?;
    Ok(())
}

/// Save an encrypted environment variable value (`env:{key}`). 原始值永不回传 WebView。
#[tauri::command]
pub async fn config_save_env_var_value(key: String, value: String) -> Result<(), AppError> {
    keychain::set(&SecretSlot::EnvVarValue(key), &value)
}

/// Check whether an encrypted environment variable has a value on this device.
/// 安全：只回布尔，绝不把值回给前端。
#[tauri::command]
pub async fn config_has_env_var_value(key: String) -> Result<bool, AppError> {
    keychain::has(&SecretSlot::EnvVarValue(key))
}

/// Remove an encrypted environment variable value from the keychain.
#[tauri::command]
pub async fn config_delete_env_var_value(key: String) -> Result<(), AppError> {
    keychain::delete(&SecretSlot::EnvVarValue(key))
}

#[cfg(test)]
mod tests {
    use super::is_env_reference;

    #[test]
    fn recognizes_env_references_only() {
        assert!(is_env_reference("${db_password}"));
        assert!(is_env_reference("  ${otp_seed}  "));
        assert!(!is_env_reference("plain-password"));
        assert!(!is_env_reference("${}"));
        assert!(!is_env_reference("${unclosed"));
        assert!(!is_env_reference("prefix ${key}"));
    }
}
