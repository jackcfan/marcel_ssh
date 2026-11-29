//! 环境变量 `${key}` 的解析（连接时 Rust 侧替换）。
//!
//! 非加密变量的值在 `AppSettings.environment_variables` 里；加密变量的值在系统钥匙串
//! （`SecretSlot::EnvVarValue`，`Local` 档）。解析只在 Rust 侧、连接那一刻发生，前端
//! 只存字面 `${key}`。

use crate::config::keychain::{self, SecretSlot};
use crate::config::{connections::PortSpec, settings::AppSettings};
use crate::error::AppError;

/// 展开输入里的 `${key}`。精确匹配 `settings.environment_variables` 里的 key 才替换；
/// 未定义 / 加密变量本机无值都会报错，绝不静默保留字面 `${key}`。
pub fn resolve(input: &str, settings: &AppSettings) -> Result<String, AppError> {
    resolve_with(input, settings, &read_encrypted_value)
}

/// 读取一条加密环境变量的值（系统钥匙串）。拆出来是为了测试能注入假的读取器。
fn read_encrypted_value(key: &str) -> Result<Option<String>, AppError> {
    keychain::get(&SecretSlot::EnvVarValue(key.to_string()))
}

/// 与 [`resolve`] 相同的解析逻辑，但加密值读取器可注入（测试用）。
fn resolve_with(
    input: &str,
    settings: &AppSettings,
    read_encrypted: &dyn Fn(&str) -> Result<Option<String>, AppError>,
) -> Result<String, AppError> {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        match after.find('}') {
            Some(end) => {
                let key = &after[..end];
                out.push_str(&lookup(key, settings, read_encrypted)?);
                rest = &after[end + 1..];
            }
            None => {
                // 未闭合的 `${`：原文保留。
                out.push_str(&rest[start..]);
                return Ok(out);
            }
        }
    }
    out.push_str(rest);
    Ok(out)
}

fn lookup(
    key: &str,
    settings: &AppSettings,
    read_encrypted: &dyn Fn(&str) -> Result<Option<String>, AppError>,
) -> Result<String, AppError> {
    match settings.environment_variables.iter().find(|v| v.key == key) {
        None => Err(AppError::Config(format!("环境变量 `${{{key}}}` 未定义"))),
        Some(var) if var.encrypted => match read_encrypted(key)? {
            Some(value) => Ok(value),
            None => Err(AppError::Config(format!(
                "环境变量 `${{{key}}}` 在本设备未设置值，请到设置里填写"
            ))),
        },
        Some(var) => Ok(var.value.clone().unwrap_or_default()),
    }
}

/// 把端口规格解析成 u16：纯数字直接解析，`${key}` 引用先展开再解析成数字。
pub fn resolve_port(spec: &PortSpec, settings: &AppSettings) -> Result<u16, AppError> {
    match spec {
        PortSpec::Number(n) => Ok(*n),
        PortSpec::Ref(s) => {
            let resolved = resolve(s, settings)?;
            resolved.parse::<u16>().map_err(|_| {
                AppError::Config(format!("环境变量的值不是合法端口：{resolved}"))
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::settings::EnvironmentVariable;

    fn settings_with(vars: &[(&str, bool, Option<&str>)]) -> AppSettings {
        AppSettings {
            environment_variables: vars
                .iter()
                .map(|(key, encrypted, value)| EnvironmentVariable {
                    key: (*key).to_string(),
                    encrypted: *encrypted,
                    value: value.map(|v| v.to_string()),
                    remark: None,
                })
                .collect(),
            ..AppSettings::default()
        }
    }

    #[test]
    fn resolve_replaces_known_plain_var() {
        let settings = settings_with(&[("db_host", false, Some("1.2.3.4"))]);
        assert_eq!(resolve("${db_host}", &settings).unwrap(), "1.2.3.4");
    }

    #[test]
    fn resolve_errors_on_undefined_key() {
        let settings = AppSettings::default();
        let err = resolve("${nope}", &settings).unwrap_err().to_string();
        assert!(err.contains("未定义"), "{err}");
    }

    #[test]
    fn resolve_encrypted_without_local_value_errors() {
        let settings = settings_with(&[("db_password", true, None)]);
        let err = resolve_with("${db_password}", &settings, &|_| Ok(None))
            .unwrap_err()
            .to_string();
        assert!(err.contains("在本设备未设置值"), "{err}");
    }

    #[test]
    fn resolve_keeps_literal_when_no_brace() {
        let settings = AppSettings::default();
        assert_eq!(resolve("plain.host", &settings).unwrap(), "plain.host");
    }

    #[test]
    fn resolve_port_parses_number_and_resolves_ref() {
        let settings = settings_with(&[("db_port", false, Some("2222"))]);
        assert_eq!(resolve_port(&PortSpec::Number(22), &settings).unwrap(), 22);
        assert_eq!(
            resolve_port(&PortSpec::Ref("${db_port}".into()), &settings).unwrap(),
            2222
        );
    }

    #[test]
    fn resolve_port_errors_on_non_numeric() {
        let settings = AppSettings::default();
        assert!(resolve_port(&PortSpec::Ref("abc".into()), &settings).is_err());
    }
}
