use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::persist::JsonPersistable;

/// Auto-detected remote platform, persisted alongside the connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RemotePlatform {
    Windows,
    Linux,
    Macos,
    Unix,
}

/// 端口字段：老数据是纯数字（`Number`），新数据可以是 `${key}` 引用（`Ref`）。
///
/// 用 `#[serde(untagged)]` 保证向后兼容：旧 `connections.json` 里的 `"port": 22`（数字）
/// 反序列化成 `Number(22)`，`"port": "${db_port}"` 反序列化成 `Ref(...)`。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum PortSpec {
    Number(u16),
    Ref(String),
}

impl From<u16> for PortSpec {
    fn from(n: u16) -> Self {
        PortSpec::Number(n)
    }
}

impl PortSpec {
    /// 解析成 u16。纯数字（`Number` 或纯数字 `Ref`）直接解析；含 `${...}` 的引用在连接时
    /// 由 `env_vars::resolve_port` 展开（见 `commands/ssh.rs`）。
    pub fn resolve(&self) -> Result<u16, crate::error::AppError> {
        match self {
            PortSpec::Number(n) => Ok(*n),
            PortSpec::Ref(s) if !s.contains("${") => {
                s.trim()
                    .parse::<u16>()
                    .map_err(|_| crate::error::AppError::Config(format!("端口不是合法数字：{s}")))
            }
            PortSpec::Ref(s) => Err(crate::error::AppError::Config(format!(
                "端口环境变量需在连接时展开：{s}"
            ))),
        }
    }
}

/// A saved SSH connection configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedConnection {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: PortSpec,
    pub username: String,
    pub auth_method: String,
    pub key_path: Option<String>,
    /// 密钥库里那把私钥的 id（导入进来的私钥）。老数据没有这个字段，
    /// 为 `None` 时按 `key_path` 走——两条路都保留见 `ssh::key_store::resolve_pem`。
    #[serde(default)]
    pub key_id: Option<String>,
    pub group: Option<String>,
    pub last_connected: Option<DateTime<Utc>>,
    /// Whether ProxyJump is enabled. Missing on old data = disabled.
    #[serde(default)]
    pub use_jump: bool,
    #[serde(default)]
    pub jump_host: Option<String>,
    #[serde(default)]
    pub jump_port: Option<PortSpec>,
    #[serde(default)]
    pub jump_username: Option<String>,
    /// `withTarget` | `Password` | `PrivateKey`
    #[serde(default)]
    pub jump_auth_method: Option<String>,
    #[serde(default)]
    pub jump_key_path: Option<String>,
    /// 跳板机私钥的密钥库 id，语义同 `key_id`
    #[serde(default)]
    pub jump_key_id: Option<String>,
    /// 首次成功连接后自动探测到的远端平台；旧数据没有这个字段。
    #[serde(default)]
    pub remote_platform: Option<RemotePlatform>,
    /// 连接类型：`None` = 普通 SSH，`Some("bastion")` = 堡垒机。旧数据没有。
    #[serde(default)]
    pub connection_type: Option<String>,
    /// 堡垒机主机地址（`connection_type == "bastion"` 时使用）。
    #[serde(default)]
    pub bastion_host: Option<String>,
    /// 堡垒机 SSH 端口。
    #[serde(default)]
    pub bastion_port: Option<PortSpec>,
    /// 堡垒机登录用户名。
    #[serde(default)]
    pub bastion_username: Option<String>,
    /// 目标机地址（可选；填了则直达目标机，否则落到堡垒机菜单）。
    #[serde(default)]
    pub target_address: Option<String>,
    /// 目标机账号（可选；与 `target_address` 成对）。
    #[serde(default)]
    pub target_account: Option<String>,
    /// 多个标签（列表悬停提示 + 搜索匹配用）。旧数据没有这个字段。
    #[serde(default)]
    pub tags: Vec<String>,
    /// 自动保活：开启后后台每 3 分钟对每个在线会话发一次请求。旧数据没有 = 关闭。
    #[serde(default)]
    pub keep_alive: bool,
    /// 纯 `${VAR}` 引用（键为凭据种类，取值为纯引用）。真实值永远在密钥链；
    /// 只有引用本身随「普通配置」同步。见 `config::credential_refs`。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub credential_refs: BTreeMap<String, String>,
}

/// Store for managing saved SSH connections.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectionStore {
    pub connections: Vec<SavedConnection>,
}

impl ConnectionStore {
    pub fn new() -> Self {
        Self {
            connections: Vec::new(),
        }
    }

    pub fn add(&mut self, connection: SavedConnection) {
        self.connections.push(connection);
    }

    /// 写回一个已存在的连接，**保持它在数组里的位置**；不存在则追加到末尾。
    ///
    /// 为什么不能沿用 `remove` + `add`：数组顺序就是列表展示顺序
    /// （用户拖拽排序的结果），编辑一次连接把它甩到末尾会让排序白拖。
    pub fn replace_keeping_order(&mut self, connection: SavedConnection) {
        match self.connections.iter_mut().find(|c| c.id == connection.id) {
            Some(slot) => *slot = connection,
            None => self.connections.push(connection),
        }
    }

    /// 按给定顺序重排连接，并顺带写入目标分组（`None` = 未分组）。
    ///
    /// - 只重排 / 改分组，**不动 `last_connected` 等其他字段**
    /// - 请求里缺的 id 按原相对顺序补到末尾（并发新增的连接不能丢）
    /// - 请求里不存在的 id 忽略（可能来自旧快照）
    ///
    /// 返回 `(重排数量, 补齐数量, 忽略数量)`，调用方用于日志。
    pub fn apply_order(&mut self, order: &[(String, Option<String>)]) -> (usize, usize, usize) {
        let mut remaining: Vec<SavedConnection> = std::mem::take(&mut self.connections);
        let mut ordered: Vec<SavedConnection> = Vec::with_capacity(remaining.len());
        let mut ignored = 0usize;

        for (id, group) in order {
            match remaining.iter().position(|c| &c.id == id) {
                Some(idx) => {
                    let mut conn = remaining.remove(idx);
                    if &conn.group != group {
                        conn.group = group.clone();
                    }
                    ordered.push(conn);
                }
                None => ignored += 1,
            }
        }

        let appended = remaining.len();
        ordered.extend(remaining);
        let reordered = ordered.len() - appended;
        self.connections = ordered;
        (reordered, appended, ignored)
    }

    pub fn remove(&mut self, id: &str) -> bool {
        let len_before = self.connections.len();
        self.connections.retain(|c| c.id != id);
        self.connections.len() < len_before
    }

    pub fn get_all(&self) -> &[SavedConnection] {
        &self.connections
    }

    pub fn get_by_id(&self, id: &str) -> Option<&SavedConnection> {
        self.connections.iter().find(|c| c.id == id)
    }

    /// Store the platform detected after a successful connection.
    ///
    /// Returns whether the value changed. Unknown ids are ignored so a stale
    /// probe cannot recreate a connection deleted while it was running.
    pub fn set_remote_platform(&mut self, id: &str, platform: RemotePlatform) -> bool {
        match self.connections.iter_mut().find(|c| c.id == id) {
            Some(connection) if connection.remote_platform != Some(platform) => {
                connection.remote_platform = Some(platform);
                true
            }
            _ => false,
        }
    }

    /// Update `last_connected` timestamp for a connection.
    pub fn mark_connected(&mut self, id: &str) {
        if let Some(c) = self.connections.iter_mut().find(|c| c.id == id) {
            c.last_connected = Some(Utc::now());
        }
    }
}

impl JsonPersistable for ConnectionStore {
    const SOURCE: crate::data::DataSourceId = crate::data::DataSourceId::Connections;
}

impl Default for ConnectionStore {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn(id: &str, group: Option<&str>) -> SavedConnection {
        SavedConnection {
            id: id.into(),
            name: format!("name-{id}"),
            host: "127.0.0.1".into(),
            port: PortSpec::Number(22),
            username: "root".into(),
            auth_method: "Agent".into(),
            key_path: None,
            key_id: None,
            group: group.map(String::from),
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

    fn store_of(items: Vec<SavedConnection>) -> ConnectionStore {
        ConnectionStore { connections: items }
    }

    fn ids(store: &ConnectionStore) -> Vec<String> {
        store.get_all().iter().map(|c| c.id.clone()).collect()
    }

    #[test]
    fn apply_order_reorders_and_moves_between_groups() {
        let mut store = store_of(vec![
            conn("a", Some("prod")),
            conn("b", Some("test")),
            conn("c", Some("prod")),
        ]);

        // 把 c 拖到最前并移入 test 组
        let (reordered, appended, ignored) = store.apply_order(&[
            ("c".into(), Some("test".into())),
            ("a".into(), Some("prod".into())),
            ("b".into(), Some("test".into())),
        ]);

        assert_eq!(ids(&store), vec!["c", "a", "b"]);
        assert_eq!(reordered, 3);
        assert_eq!(appended, 0);
        assert_eq!(ignored, 0);
        assert_eq!(store.get_by_id("c").unwrap().group.as_deref(), Some("test"));
    }

    #[test]
    fn set_remote_platform_only_touches_the_matching_connection() {
        let mut store = store_of(vec![conn("a", None), conn("b", None)]);

        assert!(store.set_remote_platform("a", RemotePlatform::Windows));
        assert_eq!(
            store.get_by_id("a").unwrap().remote_platform,
            Some(RemotePlatform::Windows)
        );
        assert_eq!(store.get_by_id("b").unwrap().remote_platform, None);
        assert!(!store.set_remote_platform("missing", RemotePlatform::Linux));
    }

    #[test]
    fn remote_platform_uses_stable_lowercase_json_values() {
        assert_eq!(
            serde_json::to_string(&RemotePlatform::Windows).unwrap(),
            "\"windows\""
        );
        assert_eq!(
            serde_json::to_string(&RemotePlatform::Linux).unwrap(),
            "\"linux\""
        );
        assert_eq!(
            serde_json::to_string(&RemotePlatform::Macos).unwrap(),
            "\"macos\""
        );
        assert_eq!(
            serde_json::to_string(&RemotePlatform::Unix).unwrap(),
            "\"unix\""
        );
    }

    #[test]
    fn apply_order_clears_group_with_none() {
        let mut store = store_of(vec![conn("a", Some("prod"))]);
        store.apply_order(&[("a".into(), None)]);
        assert_eq!(store.get_by_id("a").unwrap().group, None);
    }

    /// 请求里缺的 id 补到末尾（并发新增的连接不能丢），未知 id 忽略。
    #[test]
    fn apply_order_appends_missing_and_ignores_unknown() {
        let mut store = store_of(vec![conn("a", None), conn("b", None), conn("c", None)]);

        let (reordered, appended, ignored) =
            store.apply_order(&[("c".into(), None), ("ghost".into(), None)]);

        assert_eq!(ids(&store), vec!["c", "a", "b"]);
        assert_eq!(reordered, 1);
        assert_eq!(appended, 2);
        assert_eq!(ignored, 1);
    }

    /// 排序只动顺序与分组，不碰 lastConnected 等其他字段。
    #[test]
    fn apply_order_keeps_other_fields() {
        let mut mark = conn("a", Some("prod"));
        mark.last_connected = Some(Utc::now());
        let mut store = store_of(vec![mark, conn("b", None)]);

        store.apply_order(&[("b".into(), None), ("a".into(), Some("prod".into()))]);

        let a = store.get_by_id("a").unwrap();
        assert!(a.last_connected.is_some());
        assert_eq!(a.name, "name-a");
        assert_eq!(a.host, "127.0.0.1");
    }

    /// 编辑已存在的连接不能改变它在列表里的位置（拖拽排序的结果要保住）。
    #[test]
    fn replace_keeping_order_keeps_slot() {
        let mut store = store_of(vec![conn("a", None), conn("b", None), conn("c", None)]);

        let mut edited = conn("b", Some("test"));
        edited.name = "改过名字".into();
        edited.host = "10.0.0.1".into();
        store.replace_keeping_order(edited);

        assert_eq!(ids(&store), vec!["a", "b", "c"]);
        assert_eq!(store.get_by_id("b").unwrap().name, "改过名字");
        assert_eq!(store.get_by_id("b").unwrap().host, "10.0.0.1");
    }

    #[test]
    fn replace_keeping_order_appends_new_connection() {
        let mut store = store_of(vec![conn("a", None)]);
        store.replace_keeping_order(conn("new", None));
        assert_eq!(ids(&store), vec!["a", "new"]);
    }

    /// 堡垒机字段全部 `#[serde(default)]`：老数据没有这些键也能反序列化，值全 None。
    #[test]
    fn bastion_fields_deserialize_with_defaults() {
        let c: SavedConnection = serde_json::from_str(
            r#"{"id":"b1","name":"堡垒","host":"","port":22,"username":"","authMethod":"Password","connectionType":"bastion","bastionHost":"10.11.0.3","bastionPort":7850,"bastionUsername":"gang.wu","targetAddress":"10.11.6.27","targetAccount":"gitlab-runner"}"#,
        )
        .unwrap();
        assert_eq!(c.connection_type.as_deref(), Some("bastion"));
        assert_eq!(c.bastion_host.as_deref(), Some("10.11.0.3"));
        assert_eq!(c.bastion_port, Some(PortSpec::Number(7850)));
        assert_eq!(c.bastion_username.as_deref(), Some("gang.wu"));
        assert_eq!(c.target_address.as_deref(), Some("10.11.6.27"));
        assert_eq!(c.target_account.as_deref(), Some("gitlab-runner"));

        // 老数据：没有这些字段时全为 None
        let old: SavedConnection = serde_json::from_str(
            r#"{"id":"x","name":"旧","host":"1.2.3.4","port":22,"username":"root","authMethod":"Password"}"#,
        )
        .unwrap();
        assert_eq!(old.connection_type, None);
        assert_eq!(old.bastion_host, None);
        assert_eq!(old.target_address, None);
    }

    #[test]
    fn tags_deserialize_with_default_for_old_data() {
        let old: SavedConnection = serde_json::from_str(
            r#"{"id":"x","name":"旧","host":"1.2.3.4","port":22,"username":"root","authMethod":"Password"}"#,
        )
        .unwrap();
        assert!(old.tags.is_empty(), "老数据缺 tags 字段必须回落空数组");
    }

    #[test]
    fn tags_roundtrip() {
        let c: SavedConnection = serde_json::from_str(
            r#"{"id":"x","name":"n","host":"h","port":22,"username":"u","authMethod":"Password","tags":["生产","堡垒机"]}"#,
        )
        .unwrap();
        assert_eq!(c.tags, vec!["生产", "堡垒机"]);
        let json = serde_json::to_string(&c).unwrap();
        assert!(json.contains("\"tags\":[\"生产\",\"堡垒机\"]"));
    }

    #[test]
    fn port_spec_deserializes_number_and_string() {
        let n: PortSpec = serde_json::from_str("22").unwrap();
        assert_eq!(n.resolve().unwrap(), 22);
        let r: PortSpec = serde_json::from_str("\"${db_port}\"").unwrap();
        assert!(matches!(r, PortSpec::Ref(s) if s == "${db_port}"));
    }

    #[test]
    fn old_connection_port_number_still_loads() {
        let c: SavedConnection = serde_json::from_str(
            r#"{"id":"x","name":"n","host":"h","port":22,"username":"u","authMethod":"Password"}"#,
        )
        .unwrap();
        assert!(matches!(c.port, PortSpec::Number(22)));
    }

    #[test]
    fn keep_alive_defaults_to_false_for_old_data() {
        let json =
            r#"{"id":"c","name":"n","host":"h","port":22,"username":"u","authMethod":"Password"}"#;
        let parsed: SavedConnection = serde_json::from_str(json).unwrap();
        assert!(!parsed.keep_alive);
    }

    #[test]
    fn keep_alive_round_trips_true() {
        let json = r#"{"id":"c","name":"n","host":"h","port":22,"username":"u","authMethod":"Password","keepAlive":true}"#;
        let parsed: SavedConnection = serde_json::from_str(json).unwrap();
        assert!(parsed.keep_alive);
    }
}
