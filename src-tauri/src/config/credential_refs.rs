//! 连接凭据的纯 `${VAR}` 引用：kind ↔ 密钥链槽位、纯引用判定、净化与旧数据迁移。
//!
//! 规则只有一条：**只有整串由 `${...}` 与空白组成的值**才允许离开密钥链、存进
//! `SavedConnection.credential_refs` 随普通配置同步；带任何字面量片段的（`prefix${A}`）
//! 仍按直接值处理，留在密钥链里由「机密」档决定是否同步。

use std::collections::BTreeMap;

use crate::config::connections::SavedConnection;
use crate::config::keychain::SecretSlot;

/// 可引用的连接凭据种类（JSON 名，同时是 `credential_refs` 的键）。
///
/// 与 `SecretSlot::for_connection` 的 7 个槽位不同：这里**不含 sudo 密码**——它的值是
/// 带目标三元组的 JSON，不是纯字符串。
pub const CREDENTIAL_REF_KINDS: [&str; 6] = [
    "loginPassword",
    "keyPassphrase",
    "jumpPassword",
    "jumpPassphrase",
    "bastionPassword",
    "bastionOtpSeed",
];

/// 某个 kind 对应的密钥链槽位；不认识的 kind 返回 `None`。
pub fn slot_for(connection_id: &str, kind: &str) -> Option<SecretSlot> {
    match kind {
        "loginPassword" => Some(SecretSlot::SshPassword(connection_id.to_string())),
        "keyPassphrase" => Some(SecretSlot::SshKeyPassphrase(connection_id.to_string())),
        "jumpPassword" => Some(SecretSlot::JumpPassword(connection_id.to_string())),
        "jumpPassphrase" => Some(SecretSlot::JumpKeyPassphrase(connection_id.to_string())),
        "bastionPassword" => Some(SecretSlot::BastionPassword(connection_id.to_string())),
        "bastionOtpSeed" => Some(SecretSlot::BastionOtpSeed(connection_id.to_string())),
        _ => None,
    }
}

/// 值是不是"纯引用"：整串只由若干 `${...}` 与空白组成。
///
/// `prefix${A}`、`${A}-suffix` 这类带字面量片段的不算——它们本身就含真实秘密，
/// 必须留在密钥链里按直接值处理。
pub fn is_pure_env_ref(value: &str) -> bool {
    let mut rest = value.trim();
    if rest.is_empty() {
        return false;
    }
    let mut matched = false;
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            return matched;
        }
        let Some(after) = rest.strip_prefix("${") else {
            return false;
        };
        let Some(end) = after.find('}') else {
            return false;
        };
        if end == 0 {
            return false; // `${}` 不是变量名
        }
        matched = true;
        rest = &after[end + 1..];
    }
}

/// 丢掉不认识的 kind 与非纯引用，保证配置里不可能出现真实密码。
pub fn sanitize(refs: &mut BTreeMap<String, String>) {
    refs.retain(|kind, value| {
        CREDENTIAL_REF_KINDS.contains(&kind.as_str()) && is_pure_env_ref(value)
    });
}

/// 对一条连接做同样的净化（保存与同步落地两个入口共用）。
pub fn sanitize_connection(conn: &mut SavedConnection) {
    sanitize(&mut conn.credential_refs);
}

/// 启动加载兜底：清掉本机配置里可能被手工编辑 / 历史 bug 写入的非纯引用。
/// 返回是否改过（调用方据此决定要不要回写）。
pub fn sanitize_connections(connections: &mut [SavedConnection]) -> bool {
    let mut changed = false;
    for conn in connections {
        let before = conn.credential_refs.len();
        sanitize_connection(conn);
        changed |= conn.credential_refs.len() != before;
    }
    changed
}

/// 从一条连接里移除某个凭据的引用（显式清除用）。返回是否真的移除了键。
pub fn remove_ref(conn: &mut SavedConnection, kind: &str) -> bool {
    conn.credential_refs.remove(kind).is_some()
}

/// 启动迁移：把密钥链里的纯引用搬进连接 JSON，返回"落盘成功后应删除"的槽位。
///
/// **只读不删**——删除由调用方在 `JsonStore::mutate` 成功返回后做，保证不会出现
/// "文档没写成、密钥链已删"。直接值一律不动；配置里已有另一条引用时也不动密钥链。
pub fn migrate_legacy_references(
    connections: &mut [SavedConnection],
    read: &dyn Fn(&SecretSlot) -> Option<String>,
) -> Vec<SecretSlot> {
    let mut to_delete = Vec::new();
    for conn in connections {
        for kind in CREDENTIAL_REF_KINDS {
            let Some(slot) = slot_for(&conn.id, kind) else {
                continue;
            };
            let Some(value) = read(&slot) else {
                continue;
            };
            if !is_pure_env_ref(&value) {
                continue;
            }
            match conn.credential_refs.get(kind) {
                Some(existing) if existing == &value => to_delete.push(slot),
                Some(_) => {} // 配置里已有另一条引用：以配置为准
                None => {
                    conn.credential_refs.insert(kind.to_string(), value);
                    to_delete.push(slot);
                }
            }
        }
    }
    to_delete
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pure_env_ref_accepts_only_whole_references() {
        for ok in ["${A}", " ${A} ", "${A}${B}", "${A} ${B}"] {
            assert!(is_pure_env_ref(ok), "{ok}");
        }
        for bad in [
            "prefix${A}",
            "${A}-suffix",
            "${A}x",
            "${}",
            "${A",
            "plain",
            "",
        ] {
            assert!(!is_pure_env_ref(bad), "{bad}");
        }
    }

    #[test]
    fn sanitize_drops_unknown_kinds_and_literals() {
        let mut refs = BTreeMap::from([
            ("bastionPassword".to_string(), "${PW}".to_string()),
            ("bastionOtpSeed".to_string(), "REAL-SECRET".to_string()),
            ("nope".to_string(), "${X}".to_string()),
        ]);
        sanitize(&mut refs);
        assert_eq!(refs.keys().collect::<Vec<_>>(), vec!["bastionPassword"]);
    }

    #[test]
    fn sanitize_connections_reports_whether_anything_changed() {
        let mut conn = sample_conn();
        conn.credential_refs
            .insert("bastionPassword".into(), "${PW}".into());
        conn.credential_refs
            .insert("bastionOtpSeed".into(), "REAL".into());
        let mut store = vec![conn];

        assert!(sanitize_connections(&mut store), "脏值被清掉要报变化");
        assert_eq!(store[0].credential_refs.len(), 1);
        assert!(!sanitize_connections(&mut store), "已经干净就不该报变化");
    }

    #[test]
    fn empty_refs_are_omitted_and_values_round_trip() {
        let mut conn: SavedConnection = serde_json::from_value(serde_json::json!({
            "id": "c1",
            "name": "n",
            "host": "h",
            "port": 22,
            "username": "u",
            "authMethod": "Password",
        }))
        .unwrap();
        let value = serde_json::to_value(&conn).unwrap();
        assert!(value.get("credentialRefs").is_none(), "{value}");

        conn.credential_refs
            .insert("bastionPassword".into(), "${PW}".into());
        let value = serde_json::to_value(&conn).unwrap();
        assert_eq!(value["credentialRefs"]["bastionPassword"], "${PW}");
        let back: SavedConnection = serde_json::from_value(value).unwrap();
        assert_eq!(back.credential_refs, conn.credential_refs);
    }

    #[test]
    fn remove_ref_clears_only_that_kind() {
        let mut conn: SavedConnection = serde_json::from_value(serde_json::json!({
            "id": "c1",
            "name": "n",
            "host": "h",
            "port": 22,
            "username": "u",
            "authMethod": "Password",
        }))
        .unwrap();
        conn.credential_refs
            .insert("bastionPassword".into(), "${PW}".into());
        conn.credential_refs
            .insert("bastionOtpSeed".into(), "${OTP}".into());

        assert!(remove_ref(&mut conn, "bastionPassword"));
        assert!(!conn.credential_refs.contains_key("bastionPassword"));
        assert!(conn.credential_refs.contains_key("bastionOtpSeed"));
        assert!(!remove_ref(&mut conn, "bastionPassword"));
    }

    fn sample_conn() -> SavedConnection {
        serde_json::from_value(serde_json::json!({
            "id": "c1",
            "name": "n",
            "host": "h",
            "port": 22,
            "username": "u",
            "authMethod": "Password",
        }))
        .unwrap()
    }

    #[test]
    fn migration_moves_pure_refs_and_reports_slots() {
        let mut conn = sample_conn();
        let slots = migrate_legacy_references(std::slice::from_mut(&mut conn), &|slot| {
            (slot.account() == "bastion:c1").then(|| "${PW}".to_string())
        });
        assert_eq!(
            conn.credential_refs
                .get("bastionPassword")
                .map(String::as_str),
            Some("${PW}")
        );
        assert_eq!(slots.len(), 1);
        assert_eq!(slots[0].account(), "bastion:c1");
    }

    #[test]
    fn migration_leaves_direct_values_alone_and_is_idempotent() {
        let mut conn = sample_conn();
        let slots = migrate_legacy_references(std::slice::from_mut(&mut conn), &|slot| {
            (slot.account() == "bastion:c1").then(|| "DIRECT".to_string())
        });
        assert!(conn.credential_refs.is_empty(), "直接值不迁移");
        assert!(slots.is_empty(), "不能删直接值");

        // 第二次：引用已存在且相等 → 仍返回槽位，补删上次失败的残留。
        conn.credential_refs
            .insert("bastionPassword".into(), "${PW}".into());
        let slots = migrate_legacy_references(std::slice::from_mut(&mut conn), &|slot| {
            (slot.account() == "bastion:c1").then(|| "${PW}".to_string())
        });
        assert_eq!(slots.len(), 1);
    }
}
