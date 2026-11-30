// 外部调用执行器
//
// 为外部 MCP client 提供的独立执行路径。
//
// 架构边界：
// - 直接使用 `SshManager` 的无头连接（`connect_headless`）+ `command_exec`
// - 不经过 agent 工具层（那是给内置 agent 用的）
// - **命令与受保护路径经过风险评估**：由注入的 `approval_gate` 在提交执行前按
//   「安全与审批」的规则判定（危险命令拒绝、需审批的拦截），见
//   `approval_gate` 与 `docs/mcp-server.md` 的安全说明。`None`（测试/无设置）时不评估。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex as TokioMutex;

use crate::command_exec::{CommandExecutionManager, CommandSource, CommandTicket, SubmitOutcome};
use crate::config::connections::{ConnectionStore, SavedConnection};
use crate::config::settings::AppSettings;
use crate::data::JsonStore;
use crate::error::AppError;
use crate::mcp_server::approval_gate::{ApprovalTarget, McpApprovalGate};
use crate::mcp_server::sftp_ops::{FileInfo, SftpExecutor, TransferResult};
use crate::ssh::auth::AuthMethod;
use crate::ssh::connection::ConnectionConfig;
use crate::SshManager;

/// 「连接不存在」错误的前缀。
///
/// **唯一权威来源**：`external_executor` 按它造错误，`tools::map_app_error`
/// 按它判 1001 错误码。两边各写一份字面量迟早会漂移——漂移的后果是错误码
/// 悄悄退化成 -32603（内部错误），调用方再也分不清「id 打错了」和「服务炸了」。
pub const CONNECTION_NOT_FOUND_PREFIX: &str = "Connection not found: ";

/// 构造「连接不存在」错误。
pub fn connection_not_found_err(connection_id: &str) -> AppError {
    AppError::Config(format!("{}{}", CONNECTION_NOT_FOUND_PREFIX, connection_id))
}

/// 这个错误是不是「会话本身没了」。
///
/// 判据来自 `command_exec::executor::run_raw` 与 `SshManager` 的文案：
/// 会话查不到、开 exec 通道失败、通道以 None 结束（会话死亡）。
/// 只有这几类才值得丢掉缓存重建——命令自身报错（非零退出、命令超时）
/// 重试是没意义的，反而会重复副作用。
fn is_dead_session_error(err: &AppError) -> bool {
    let msg = err.to_string();
    msg.contains("会话不存在")
        || msg.contains("打开 exec 通道失败")
        || msg.contains("SSH 连接已断开")
}

/// 外部调用执行器
pub struct ExternalExecutor {
    /// 连接表。GUI 内启动 MCP 服务时要直接复用 `AppState.connection_store` 那一份
    /// （`JsonStore` 的 `Clone` 共享同一份数据），共用同一个实例才能让「GUI 里新增的
    /// 连接」立刻对 MCP 调用可见。若各持一份快照，用户在界面上加完连接、外部 agent
    /// 却看不到，是极难查的坑。
    connection_store: JsonStore<ConnectionStore>,
    command_exec: Arc<CommandExecutionManager>,
    ssh_manager: Arc<SshManager>,
    sftp_executor: SftpExecutor,
    /// `connection_id → session_id`：无头会话复用。
    ///
    /// 每次调用都重连一遍会让「执行 10 条命令」变成 10 次完整握手；缓存后
    /// 一个连接只握手一次。会话死了（get_connection 查不到）就重建。
    sessions: TokioMutex<HashMap<String, String>>,
    /// 临时连接（`create_connection` 建的）的凭据，**只在内存**。
    ///
    /// 刻意不写系统密钥链：临时连接的语义就是「随进程生灭」，
    /// 落盘反而制造出没人清理的凭据残留。
    temp_auth: RwLock<HashMap<String, AuthMethod>>,
    /// 命令/文件权限闸门。`None` = 不评估（测试与无设置场景）；生产路径经
    /// [`Self::with_approval_gate`] 注入。
    approval_gate: Option<Arc<McpApprovalGate>>,
    /// 应用设置：已保存连接装配时解析 `${key}` 环境变量（`build_connection_config`）。
    ///
    /// `None` = 无设置（测试 / 未注入），此时环境变量解析回落到 `AppSettings::default()`
    /// 的空列表——历史上这就是 MCP 无头连接报「环境变量未定义」的根因。
    settings: Option<JsonStore<AppSettings>>,
}

/// 连接信息（不含敏感数据）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectionInfo {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub user: String,
    /// 是否是本进程内临时创建、未落盘的连接
    pub temporary: bool,
    /// 标签列表（搜索匹配 + 展示用）
    pub tags: Vec<String>,
}

/// 命令执行结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandOutput {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
}

/// 连接测试结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TestConnectionResult {
    pub status: String,
    pub latency_ms: u64,
    pub server_version: Option<String>,
    pub error: Option<String>,
}

/// 断开指定连接的结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DisconnectResult {
    pub connection_id: String,
    /// `"disconnected"`（关闭了一个活动会话）或 `"not_connected"`（本就无活动会话）。
    pub status: String,
}

/// 把一条 `SavedConnection` 映射成对外返回的 `ConnectionInfo`（不含敏感数据）。
///
/// `list_connections` 与 `search_connections` 共用，避免两处重复字段映射。
fn connection_info_from(conn: &SavedConnection, temp_ids: &[String]) -> ConnectionInfo {
    ConnectionInfo {
        id: conn.id.clone(),
        name: conn.name.clone(),
        host: conn.host.clone(),
        port: conn.port.resolve().unwrap_or(22),
        user: conn.username.clone(),
        temporary: temp_ids.contains(&conn.id),
        tags: conn.tags.clone(),
    }
}

impl ExternalExecutor {
    pub fn new(
        connection_store: JsonStore<ConnectionStore>,
        command_exec: Arc<CommandExecutionManager>,
        ssh_manager: Arc<SshManager>,
    ) -> Self {
        let sftp_executor = SftpExecutor::new(ssh_manager.clone());
        Self {
            connection_store,
            command_exec,
            ssh_manager,
            sftp_executor,
            sessions: TokioMutex::new(HashMap::new()),
            temp_auth: RwLock::new(HashMap::new()),
            approval_gate: None,
            settings: None,
        }
    }

    /// 注入命令/文件权限闸门（生产路径用）。`new` 建的不带闸门，测试与无设置场景不评估。
    pub fn with_approval_gate(mut self, gate: Arc<McpApprovalGate>) -> Self {
        self.approval_gate = Some(gate);
        self
    }

    /// 注入应用设置（生产路径用）：已保存连接装配时据此解析 `${key}` 环境变量。
    ///
    /// 不注入时回落到空的默认设置，连接里若引用了 `${key}` 会报「环境变量未定义」。
    /// 与 `with_approval_gate` 一样按 `build_registry` 里「有设置才注入」的门控走。
    pub fn with_settings(mut self, settings: JsonStore<AppSettings>) -> Self {
        self.settings = Some(settings);
        self
    }

    /// 列出所有连接（不含敏感信息）
    pub async fn list_connections(&self) -> Result<Vec<ConnectionInfo>, AppError> {
        let temp_ids: Vec<String> = self.temp_auth.read().keys().cloned().collect();
        let store = self.connection_store.read().await;
        Ok(store
            .get_all()
            .iter()
            .map(|conn| connection_info_from(conn, &temp_ids))
            .collect())
    }

    /// 按关键词搜索连接：大小写不敏感的子串匹配 name / host / tags，行为同 GUI 连接面板的搜索框。
    /// 空查询返回全部（空子串自然匹配一切）。
    pub async fn search_connections(&self, query: &str) -> Result<Vec<ConnectionInfo>, AppError> {
        let q = query.to_lowercase();
        let temp_ids: Vec<String> = self.temp_auth.read().keys().cloned().collect();
        let store = self.connection_store.read().await;
        Ok(store
            .get_all()
            .iter()
            .filter(|conn| {
                conn.name.to_lowercase().contains(&q)
                    || conn.host.to_lowercase().contains(&q)
                    || conn.tags.iter().any(|t| t.to_lowercase().contains(&q))
            })
            .map(|conn| connection_info_from(conn, &temp_ids))
            .collect())
    }

    /// 该连接是否在册（已保存的 + 本进程创建的临时连接）。
    ///
    /// 给 `agent_task` 做前置校验用：连接 id 写错时当场拒绝，比让模型
    /// 烧掉两轮工具调用才发现要便宜得多。
    pub async fn connection_exists(&self, connection_id: &str) -> bool {
        self.connection_store
            .read()
            .await
            .get_by_id(connection_id)
            .is_some()
    }

    /// 取已保存的连接（克隆一份，避免持锁跨 await）。
    async fn saved_connection(&self, connection_id: &str) -> Result<SavedConnection, AppError> {
        let store = self.connection_store.read().await;
        store
            .get_by_id(connection_id)
            .cloned()
            .ok_or_else(|| connection_not_found_err(connection_id))
    }

    #[cfg(test)]
    pub(crate) async fn register_test_session(&self, connection_id: &str, session_id: &str) {
        self.sessions
            .lock()
            .await
            .insert(connection_id.to_string(), session_id.to_string());
    }

    /// 取得（必要时建立）该连接的无头会话，返回 `session_id`。
    ///
    /// 复用规则：缓存里有、且 `SshManager` 里那一代会话仍在 → 直接用；
    /// 否则重新握手。会话死亡不需要调用方感知，这里透明重建。
    async fn ensure_session(&self, connection_id: &str) -> Result<String, AppError> {
        {
            let sessions = self.sessions.lock().await;
            if let Some(session_id) = sessions.get(connection_id) {
                if self.ssh_manager.get_connection(session_id).await.is_some() {
                    return Ok(session_id.clone());
                }
            }
        }

        let config = self.build_connection_config(connection_id).await?;
        let session_id = self.ssh_manager.connect_headless(config).await?;

        log::info!(
            "[MCP External] 无头会话建立: connection={} → session={}",
            connection_id,
            session_id
        );

        self.sessions
            .lock()
            .await
            .insert(connection_id.to_string(), session_id.clone());

        Ok(session_id)
    }

    /// 装配连接配置：临时连接用内存里的凭据，已保存的连接走共享的
    /// 「密钥链 → 配置」装配（与 `ssh_reconnect` 同一处，见
    /// [`crate::commands::ssh::build_saved_connection_config`]）。
    ///
    /// 已保存连接里 `${key}` 环境变量在 `build_saved_connection_config` 内按
    /// 这里给的设置解析——所以必须是注入过的真实设置，而不是空的默认设置。
    async fn settings_snapshot(&self) -> AppSettings {
        match &self.settings {
            Some(store) => store.snapshot().await,
            None => AppSettings::default(),
        }
    }

    async fn build_connection_config(
        &self,
        connection_id: &str,
    ) -> Result<ConnectionConfig, AppError> {
        let saved = self.saved_connection(connection_id).await?;

        let temp = self.temp_auth.read().get(connection_id).cloned();
        let Some(auth_method) = temp else {
            let settings = self.settings_snapshot().await;
            return crate::commands::ssh::build_saved_connection_config(
                &saved,
                connection_id,
                false,
                &settings,
            );
        };

        Ok(ConnectionConfig {
            host: saved.host,
            port: saved.port.resolve()?,
            username: saved.username,
            auth_method,
            connection_id: Some(connection_id.to_string()),
            keep_alive: saved.keep_alive,
            trust_new_host_key: false,
            // 临时连接不支持跳板机（外部调用没有配置跳板机的入口）
            jump: None,
            bastion_target: None,
        })
    }

    /// 按连接反查审批要展示的目标（best-effort：查不到返回 `None`，不影响审批）。
    ///
    /// 堡垒机连接的 `host` / `username` 是堡垒机入口，真实目标在
    /// `target_address` / `target_account`；两者任缺一个表示落在堡垒机菜单、没有
    /// 具体目标机，此时省略目标行（否则会拼出 `"@"` 这种误导性标签）。
    async fn approval_target(&self, connection_id: &str) -> Option<ApprovalTarget> {
        let conn = self.saved_connection(connection_id).await.ok()?;
        let (username, host) = if conn.connection_type.as_deref() == Some("bastion") {
            (
                conn.target_account.unwrap_or_default(),
                conn.target_address.unwrap_or_default(),
            )
        } else {
            (conn.username, conn.host)
        };
        if username.trim().is_empty() || host.trim().is_empty() {
            return None;
        }
        Some(ApprovalTarget { username, host })
    }

    /// 命令执行前的权限闸门检查（`ssh_execute` 工具与 `agent_task` 内部命令共用）。
    ///
    /// 刻意放在工具层而不是 `execute_command` 内部：`execute_command` 还被
    /// `get_working_directory`（`pwd`）与 `test_connection`（`echo OK` / `uname -sr`）
    /// 这类只读诊断当内部探针用，那些不该被命令审批拦住。
    pub async fn check_command(
        &self,
        connection_id: &str,
        command: &str,
        purpose: Option<&str>,
    ) -> Result<(), AppError> {
        if let Some(gate) = &self.approval_gate {
            let target = self.approval_target(connection_id).await;
            gate.check_command(command, target.as_ref(), purpose).await?;
        }
        Ok(())
    }

    /// SFTP 远端路径的权限闸门检查（实现同 `check_command`，只传目标不传命令目的）。
    async fn check_remote_path(
        &self,
        connection_id: &str,
        remote_path: &str,
    ) -> Result<(), AppError> {
        if let Some(gate) = &self.approval_gate {
            let target = self.approval_target(connection_id).await;
            gate.check_remote_path(remote_path, target.as_ref()).await?;
        }
        Ok(())
    }

    /// 执行 SSH 命令（裸执行；权限闸门由 `check_command` 在工具层先过）
    pub async fn execute_command(
        &self,
        connection_id: &str,
        command: &str,
        timeout_ms: Option<u64>,
    ) -> Result<CommandOutput, AppError> {
        log::info!(
            "[MCP External] execute_command: connection={}, timeout={:?}ms",
            connection_id,
            timeout_ms
        );

        let session_id = self.ensure_session(connection_id).await?;

        match self.submit_on(&session_id, command, timeout_ms).await {
            Ok(out) => Ok(out),
            Err(e) if is_dead_session_error(&e) => {
                // 会话可能在两次调用之间死掉（网络抖动、服务端超时踢人）。
                // 缓存里的那一代此时已经没用了：丢掉、重建、重试一次。
                //
                // 这正是不必每次调用都探活的原因——代价只在真的坏掉时付一次，
                // 而不是每次都多开一条通道去问「你还活着吗」。
                log::info!(
                    "[MCP External] 会话 {} 已失效（{}），重建后重试一次",
                    session_id,
                    e
                );
                self.sessions.lock().await.remove(connection_id);
                let fresh = self.ensure_session(connection_id).await?;
                self.submit_on(&fresh, command, timeout_ms).await
            }
            Err(e) => Err(e),
        }
    }

    /// 在指定会话上跑一条命令并归一化结果。
    async fn submit_on(
        &self,
        session_id: &str,
        command: &str,
        timeout_ms: Option<u64>,
    ) -> Result<CommandOutput, AppError> {
        let ticket = CommandTicket::new(session_id, command, CommandSource::ExternalMcp).timeout(
            timeout_ms
                .map(Duration::from_millis)
                .unwrap_or(Duration::from_secs(30)),
        );

        // 无 AppHandle：无头路径没有流式事件可言，`submit_opt` 正是为此准备的。
        match self.command_exec.submit_opt(None, ticket).await {
            SubmitOutcome::Completed { output, exit } => Ok(CommandOutput {
                stdout: output,
                stderr: String::new(), // exec 通道 stdout/stderr 合流，见 executor 模块注释
                exit_code: exit.code.unwrap_or(1) as i32,
            }),
            SubmitOutcome::TimedOut { output } => Err(AppError::Agent(format!(
                "Command timed out。已收到的部分输出：{}",
                output
            ))),
            SubmitOutcome::Cancelled { reason } => {
                Err(AppError::Agent(format!("Command cancelled: {:?}", reason)))
            }
            SubmitOutcome::Failed { error } => Err(error),
        }
    }

    /// 获取会话的当前工作目录（用于相对路径解析）
    pub async fn get_working_directory(&self, connection_id: &str) -> Result<String, AppError> {
        let result = self
            .execute_command(connection_id, "pwd", Some(10_000))
            .await?;

        if result.exit_code != 0 {
            return Err(AppError::Agent(format!(
                "获取工作目录失败: {}",
                result.stdout
            )));
        }

        Ok(result.stdout.trim().to_string())
    }

    /// 动态创建临时连接（不保存到配置文件）
    ///
    /// 凭据只留在本进程内存里，进程结束即消失。返回的 connection_id
    /// 可立即用于 `ssh_execute` / `sftp_*`。
    pub async fn create_connection(
        &self,
        name: &str,
        host: &str,
        port: u16,
        username: &str,
        auth_method: &str,
        password: Option<&str>,
        private_key_path: Option<&str>,
        passphrase: Option<&str>,
    ) -> Result<String, AppError> {
        // 外部契约是小写（见工具 schema 的 enum），内部 SavedConnection 用
        // 首字母大写——在边界处转换，两边各自保持自己的约定。
        let (auth, stored_auth_method) = match auth_method {
            "password" => {
                let password = password
                    .ok_or_else(|| AppError::Config("auth_method=password 需要 password".into()))?;
                (
                    AuthMethod::Password {
                        password: password.to_string(),
                    },
                    "Password",
                )
            }
            "private_key" => {
                let key_path = private_key_path.ok_or_else(|| {
                    AppError::Config("auth_method=private_key 需要 private_key_path".into())
                })?;
                (
                    AuthMethod::PrivateKey {
                        key_id: None,
                        key_path: Some(key_path.to_string()),
                        passphrase: passphrase.map(str::to_string),
                    },
                    "PrivateKey",
                )
            }
            other => {
                return Err(AppError::Config(format!(
                    "不支持的认证方式: {}（应为 password 或 private_key）",
                    other
                )))
            }
        };

        let connection_id = format!("mcp-temp-{}", uuid::Uuid::new_v4());

        // 临时连接**只改内存、不落盘、不广播**（随进程生灭，刻意不进 connections.json）：
        // 这是 `mutate_transient` 唯一的合法用途。
        self.connection_store
            .mutate_transient(|store| {
                store.add(SavedConnection {
                    id: connection_id.clone(),
                    name: name.to_string(),
                    host: host.to_string(),
                    port: port.into(),
                    username: username.to_string(),
                    auth_method: stored_auth_method.to_string(),
                    key_path: private_key_path.map(str::to_string),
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
                });
            })
            .await;

        self.temp_auth.write().insert(connection_id.clone(), auth);

        log::info!(
            "[MCP External] 临时连接已创建: {} ({}@{}:{})",
            connection_id,
            username,
            host,
            port
        );

        Ok(connection_id)
    }

    /// 测试连接可用性
    ///
    /// 只读诊断：建会话 + 跑一条 `echo`，把「连不上」与「连上了但命令跑不动」
    /// 都如实报出来，而不是让调用方从后续操作的失败里去猜。
    pub async fn test_connection(
        &self,
        connection_id: &str,
    ) -> Result<TestConnectionResult, AppError> {
        let start = std::time::Instant::now();

        // 建会话本身失败（网络/认证/主机密钥）——直接如实上报
        let session_id = match self.ensure_session(connection_id).await {
            Ok(id) => id,
            Err(e) => {
                return Ok(TestConnectionResult {
                    status: "failed".to_string(),
                    latency_ms: start.elapsed().as_millis() as u64,
                    server_version: None,
                    error: Some(e.to_string()),
                })
            }
        };

        let probe = self
            .execute_command(connection_id, "echo OK", Some(10_000))
            .await;

        let latency_ms = start.elapsed().as_millis() as u64;

        match probe {
            Ok(out) if out.exit_code == 0 && out.stdout.trim() == "OK" => {
                // 会话既已建立，顺手取一次远端版本（失败不影响结论）
                let version = self
                    .execute_command(connection_id, "uname -sr", Some(5_000))
                    .await
                    .ok()
                    .map(|o| o.stdout.trim().to_string())
                    .filter(|s| !s.is_empty());

                let _ = session_id;
                Ok(TestConnectionResult {
                    status: "connected".to_string(),
                    latency_ms,
                    server_version: version,
                    error: None,
                })
            }
            Ok(out) => Ok(TestConnectionResult {
                status: "failed".to_string(),
                latency_ms,
                server_version: None,
                error: Some(format!(
                    "命令返回非预期结果：exit_code={}, stdout={}",
                    out.exit_code, out.stdout
                )),
            }),
            Err(e) => Ok(TestConnectionResult {
                status: "failed".to_string(),
                latency_ms,
                server_version: None,
                error: Some(e.to_string()),
            }),
        }
    }

    // ========== SFTP ==========

    pub async fn sftp_upload(
        &self,
        connection_id: &str,
        local_path: &str,
        remote_path: &str,
    ) -> Result<TransferResult, AppError> {
        self.check_remote_path(connection_id, remote_path).await?;
        let session_id = self.ensure_session(connection_id).await?;
        self.sftp_executor
            .upload(&session_id, local_path, remote_path)
            .await
    }

    pub async fn sftp_download(
        &self,
        connection_id: &str,
        remote_path: &str,
        local_path: &str,
    ) -> Result<TransferResult, AppError> {
        self.check_remote_path(connection_id, remote_path).await?;
        let session_id = self.ensure_session(connection_id).await?;
        self.sftp_executor
            .download(&session_id, remote_path, local_path)
            .await
    }

    pub async fn sftp_list(
        &self,
        connection_id: &str,
        remote_path: &str,
    ) -> Result<Vec<FileInfo>, AppError> {
        let session_id = self.ensure_session(connection_id).await?;
        self.sftp_executor.list(&session_id, remote_path).await
    }

    pub async fn sftp_delete(
        &self,
        connection_id: &str,
        remote_path: &str,
        recursive: bool,
    ) -> Result<(), AppError> {
        self.check_remote_path(connection_id, remote_path).await?;
        let session_id = self.ensure_session(connection_id).await?;
        self.sftp_executor
            .delete(&session_id, remote_path, recursive)
            .await
    }

    /// 断开指定连接的无头会话（幂等）。
    ///
    /// 连接不存在 → `connection_not_found_err`（工具层映射 1001）；
    /// 连接在册但无活动会话 → `status = "not_connected"`（成功、不报错）。
    pub async fn disconnect_connection(
        &self,
        connection_id: &str,
    ) -> Result<DisconnectResult, AppError> {
        if !self.connection_exists(connection_id).await {
            return Err(connection_not_found_err(connection_id));
        }
        let session_id = self.sessions.lock().await.remove(connection_id);
        let status = match session_id {
            Some(sid) => {
                self.ssh_manager.disconnect_headless(&sid).await;
                "disconnected"
            }
            None => "not_connected",
        };
        Ok(DisconnectResult {
            connection_id: connection_id.to_string(),
            status: status.to_string(),
        })
    }

    /// 断开本执行器建立的全部无头会话，返回关闭数量。
    pub async fn disconnect_all_connections(&self) -> usize {
        let session_ids: Vec<String> =
            self.sessions.lock().await.drain().map(|(_, v)| v).collect();
        for session_id in &session_ids {
            self.ssh_manager.disconnect_headless(session_id).await;
        }
        session_ids.len()
    }

    /// 收尾：关掉本执行器建立的全部无头会话。
    ///
    /// 进程退出前调用，避免留下没人认领的会话条目。
    pub async fn shutdown(&self) {
        self.disconnect_all_connections().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::settings::{AppSettings, EnvironmentVariable};
    use crate::mcp_server::approval_gate::{ApprovalPrompt, ApprovalRequest, PromptAnswer};

    struct RecordingPrompt(Arc<std::sync::Mutex<Vec<ApprovalRequest>>>);

    #[async_trait::async_trait]
    impl ApprovalPrompt for RecordingPrompt {
        async fn ask(&self, request: ApprovalRequest) -> PromptAnswer {
            self.0.lock().unwrap().push(request);
            PromptAnswer::Approved
        }
    }

    /// 一个带「记录型审批闸门」的执行器，外加一条端口非 22 的已保存连接。
    async fn executor_with_recording_gate(
    ) -> (
        ExternalExecutor,
        String,
        Arc<std::sync::Mutex<Vec<ApprovalRequest>>>,
    ) {
        let ssh = crate::SshManager::new();
        let dir = std::env::temp_dir().join(format!("marcel-exec-gate-{}", uuid::Uuid::new_v4()));
        let exec_mgr = Arc::new(
            CommandExecutionManager::new(
                ssh.clone(),
                dir.join("jobs_temp"),
                dir.join("ledger.jsonl"),
            )
            .await,
        );
        let store = JsonStore::new(&dir, ConnectionStore::new(), None);
        let executor = ExternalExecutor::new(store, exec_mgr, Arc::new(ssh));
        let id = executor
            .create_connection(
                "prod",
                "prod.example.com",
                2222,
                "deploy",
                "password",
                Some("pw"),
                None,
                None,
            )
            .await
            .unwrap();
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let settings = JsonStore::new(&dir, AppSettings::default(), None);
        let gate = crate::mcp_server::approval_gate::McpApprovalGate::with_prompt(
            settings,
            Arc::new(RecordingPrompt(seen.clone())),
        );
        (executor.with_approval_gate(Arc::new(gate)), id, seen)
    }

    #[tokio::test]
    async fn check_command_resolves_target_from_saved_connection() {
        let (executor, id, seen) = executor_with_recording_gate().await;
        executor
            .check_command(&id, "systemctl restart nginx", Some("重启 nginx"))
            .await
            .expect("批准后应放行");
        let req = seen.lock().unwrap().last().cloned().unwrap();
        assert_eq!(req.target.unwrap().label(), "deploy@prod.example.com");
    }

    #[tokio::test]
    async fn unknown_connection_still_asks_without_target() {
        let (executor, _id, seen) = executor_with_recording_gate().await;
        executor
            .check_command("missing", "systemctl restart nginx", None)
            .await
            .expect("目标查不到不能拦截审批");
        let req = seen.lock().unwrap().last().cloned().unwrap();
        assert!(req.target.is_none());
        assert!(req.purpose.is_none());
    }

    /// 堡垒机连接的 host/username 为空，真实目标在 target_address/target_account；
    /// 审批目标必须显示目标机，而不是拼出一个「@」。
    async fn make_bastion(executor: &ExternalExecutor, id: &str, target: Option<(&str, &str)>) {
        executor
            .connection_store
            .mutate_transient(|store| {
                let mut conn = store.get_by_id(id).cloned().expect("连接应存在");
                conn.connection_type = Some("bastion".into());
                conn.host.clear();
                conn.username.clear();
                if let Some((account, address)) = target {
                    conn.target_account = Some(account.into());
                    conn.target_address = Some(address.into());
                }
                store.replace_keeping_order(conn);
            })
            .await;
    }

    #[tokio::test]
    async fn check_command_uses_bastion_target_machine() {
        let (executor, id, seen) = executor_with_recording_gate().await;
        make_bastion(&executor, &id, Some(("ops", "10.0.0.8"))).await;
        executor
            .check_command(&id, "systemctl restart nginx", None)
            .await
            .expect("批准后应放行");
        let req = seen.lock().unwrap().last().cloned().unwrap();
        assert_eq!(req.target.unwrap().label(), "ops@10.0.0.8");
    }

    #[tokio::test]
    async fn bastion_without_target_omits_target_line() {
        let (executor, id, seen) = executor_with_recording_gate().await;
        make_bastion(&executor, &id, None).await;
        executor
            .check_command(&id, "systemctl restart nginx", None)
            .await
            .expect("批准后应放行");
        let req = seen.lock().unwrap().last().cloned().unwrap();
        assert!(req.target.is_none(), "没有目标机时应省略目标行，而不是显示 @");
    }

    #[test]
    fn dead_session_errors_are_classified_for_retry() {
        // 只有「会话没了」才值得丢缓存重连。判据来自 command_exec 与
        // SshManager 的文案——文案改了这里必须跟着改，否则自愈会悄悄失效。
        assert!(is_dead_session_error(&AppError::Ssh(
            "会话不存在: abc".into()
        )));
        assert!(is_dead_session_error(&AppError::Ssh(
            "打开 exec 通道失败: 通道关闭".into()
        )));
        assert!(is_dead_session_error(&AppError::Ssh(
            "SSH 连接已断开".into()
        )));
    }

    #[test]
    fn command_errors_are_not_retried() {
        // 命令自身的失败重试没有意义，还可能有副作用（重复执行写操作）
        assert!(!is_dead_session_error(&AppError::Agent(
            "Command timed out".into()
        )));
        assert!(!is_dead_session_error(&AppError::Config(
            "Connection not found: x".into()
        )));
        assert!(!is_dead_session_error(&AppError::Ssh(
            "读取文件失败".into()
        )));
        assert!(!is_dead_session_error(&AppError::SudoAuthRequired));
    }

    #[test]
    fn connection_not_found_error_carries_the_shared_prefix() {
        let err = connection_not_found_err("conn-7");
        assert!(err.to_string().contains(CONNECTION_NOT_FOUND_PREFIX));
        assert!(err.to_string().contains("conn-7"));
    }

    #[tokio::test]
    async fn connection_exists_reflects_the_store() {
        let ssh = crate::SshManager::new();
        let dir = std::env::temp_dir().join(format!("marcel-exec-test-{}", uuid::Uuid::new_v4()));
        let exec_mgr = Arc::new(
            CommandExecutionManager::new(
                ssh.clone(),
                dir.join("jobs_temp"),
                dir.join("ledger.jsonl"),
            )
            .await,
        );
        let store = JsonStore::new(&dir, ConnectionStore::new(), None);
        let executor = ExternalExecutor::new(store.clone(), exec_mgr, Arc::new(ssh));

        // 空表：查不到
        assert!(!executor.connection_exists("nope").await);

        // 建一条临时连接后：查得到（这是 agent_task 前置校验的依据）
        let id = executor
            .create_connection(
                "t",
                "example.com",
                22,
                "u",
                "password",
                Some("pw"),
                None,
                None,
            )
            .await
            .expect("建临时连接应成功");
        assert!(executor.connection_exists(&id).await);

        // 关键：临时连接必须能被看见——store 是共享锁而不是快照
        let listed = executor.list_connections().await.unwrap();
        assert!(listed.iter().any(|c| c.id == id && c.temporary));
    }

    #[tokio::test]
    async fn create_connection_rejects_bad_auth_method() {
        let ssh = crate::SshManager::new();
        let dir = std::env::temp_dir().join(format!("marcel-exec-test-{}", uuid::Uuid::new_v4()));
        let exec_mgr = Arc::new(
            CommandExecutionManager::new(
                ssh.clone(),
                dir.join("jobs_temp"),
                dir.join("ledger.jsonl"),
            )
            .await,
        );
        let store = JsonStore::new(&dir, ConnectionStore::new(), None);
        let executor = ExternalExecutor::new(store, exec_mgr, Arc::new(ssh));

        // 大小写在边界处归一：内部存 "Password"，外部只认小写 "password"
        let id = executor
            .create_connection(
                "t",
                "h.example.com",
                22,
                "u",
                "password",
                Some("pw"),
                None,
                None,
            )
            .await
            .unwrap();
        let saved = executor.saved_connection(&id).await.unwrap();
        assert_eq!(
            saved.auth_method, "Password",
            "内部 SavedConnection 用首字母大写，与 GUI 侧一致"
        );

        let err = executor
            .create_connection(
                "t",
                "h.example.com",
                22,
                "u",
                "PASSWORD",
                Some("pw"),
                None,
                None,
            )
            .await
            .expect_err("大写不该被接受——外部契约是小写");
        assert!(err.to_string().contains("password"));
    }

    /// 构造一个不连真实服务器的执行器 + 共享 store（seed 带 tags 的连接用）。
    async fn test_executor() -> (ExternalExecutor, JsonStore<ConnectionStore>) {
        let ssh = SshManager::new();
        let dir = std::env::temp_dir().join(format!("marcel-exec-test-{}", uuid::Uuid::new_v4()));
        let exec_mgr = Arc::new(
            CommandExecutionManager::new(
                ssh.clone(),
                dir.join("jobs_temp"),
                dir.join("ledger.jsonl"),
            )
            .await,
        );
        let store = JsonStore::new(&dir, ConnectionStore::new(), None);
        let executor = ExternalExecutor::new(store.clone(), exec_mgr, Arc::new(ssh));
        (executor, store)
    }

    fn saved_connection(id: &str, name: &str, host: &str, tags: Vec<String>) -> SavedConnection {
        SavedConnection {
            id: id.to_string(),
            name: name.to_string(),
            host: host.to_string(),
            port: 22u16.into(),
            username: "u".to_string(),
            auth_method: "Password".to_string(),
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
            tags,
            keep_alive: false,
            credential_refs: Default::default(),
        }
    }

    #[tokio::test]
    async fn disconnect_connection_errors_on_unknown_id() {
        let (executor, _) = test_executor().await;
        let err = executor.disconnect_connection("nope").await.unwrap_err();
        assert!(err.to_string().contains(CONNECTION_NOT_FOUND_PREFIX));
    }

    #[tokio::test]
    async fn disconnect_connection_returns_not_connected_without_session() {
        let (executor, _) = test_executor().await;
        let id = executor
            .create_connection("t", "h", 22, "u", "password", Some("pw"), None, None)
            .await
            .unwrap();
        let r = executor.disconnect_connection(&id).await.unwrap();
        assert_eq!(r.status, "not_connected");
        assert_eq!(r.connection_id, id);
    }

    #[tokio::test]
    async fn disconnect_connection_disconnects_and_clears_cache() {
        let (executor, _) = test_executor().await;
        let id = executor
            .create_connection("t", "h", 22, "u", "password", Some("pw"), None, None)
            .await
            .unwrap();
        executor.register_test_session(&id, "fake-session").await;
        let r = executor.disconnect_connection(&id).await.unwrap();
        assert_eq!(r.status, "disconnected");
        let again = executor.disconnect_connection(&id).await.unwrap();
        assert_eq!(again.status, "not_connected");
    }

    #[tokio::test]
    async fn disconnect_all_connections_returns_count() {
        let (executor, _) = test_executor().await;
        let id1 = executor
            .create_connection("a", "h1", 22, "u", "password", Some("pw"), None, None)
            .await
            .unwrap();
        let id2 = executor
            .create_connection("b", "h2", 22, "u", "password", Some("pw"), None, None)
            .await
            .unwrap();
        executor.register_test_session(&id1, "s1").await;
        executor.register_test_session(&id2, "s2").await;
        assert_eq!(executor.disconnect_all_connections().await, 2);
        assert_eq!(executor.disconnect_all_connections().await, 0);
    }

    #[tokio::test]
    async fn search_connections_matches_case_insensitively() {
        let (executor, _) = test_executor().await;
        executor
            .create_connection("生产机", "prod.example.com", 22, "u", "password", Some("pw"), None, None)
            .await
            .unwrap();
        executor
            .create_connection("开发机", "dev.example.com", 22, "u", "password", Some("pw"), None, None)
            .await
            .unwrap();

        let by_host = executor.search_connections("PROD").await.unwrap();
        assert_eq!(by_host.len(), 1);
        assert_eq!(by_host[0].host, "prod.example.com");

        let by_name = executor.search_connections("生产").await.unwrap();
        assert_eq!(by_name.len(), 1);
        assert_eq!(by_name[0].name, "生产机");
    }

    #[tokio::test]
    async fn search_connections_matches_tags() {
        let (executor, store) = test_executor().await;
        store
            .mutate_transient(|s| {
                s.add(saved_connection(
                    "prod-1",
                    "A机",
                    "a.example.com",
                    vec!["生产".to_string()],
                ));
            })
            .await;

        let hits = executor.search_connections("生产").await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "prod-1");
        assert!(hits[0].tags.contains(&"生产".to_string()));
    }

    #[tokio::test]
    async fn list_connections_includes_tags() {
        let (executor, store) = test_executor().await;
        store
            .mutate_transient(|s| {
                s.add(saved_connection(
                    "c1",
                    "生产机",
                    "h",
                    vec!["生产".to_string(), "堡垒机".to_string()],
                ));
            })
            .await;

        let listed = executor.list_connections().await.unwrap();
        let c = listed.iter().find(|c| c.id == "c1").unwrap();
        assert_eq!(c.tags, vec!["生产".to_string(), "堡垒机".to_string()]);
    }

    #[tokio::test]
    async fn search_connections_empty_query_returns_all() {
        let (executor, _) = test_executor().await;
        executor
            .create_connection("a", "h1", 22, "u", "password", Some("pw"), None, None)
            .await
            .unwrap();
        executor
            .create_connection("b", "h2", 22, "u", "password", Some("pw"), None, None)
            .await
            .unwrap();
        let all = executor.search_connections("").await.unwrap();
        assert_eq!(all.len(), 2);
    }

    #[tokio::test]
    async fn build_connection_config_resolves_env_vars_from_injected_settings() {
        let (executor, store) = test_executor().await;
        let dir = std::env::temp_dir().join(format!("marcel-exec-env-{}", uuid::Uuid::new_v4()));

        // 设置里定义 db_host；连接用 ${db_host} 引用它。
        let settings = AppSettings {
            environment_variables: vec![EnvironmentVariable {
                key: "db_host".into(),
                encrypted: false,
                value: Some("1.2.3.4".into()),
                remark: None,
            }],
            ..AppSettings::default()
        };
        let executor = executor.with_settings(JsonStore::new(&dir, settings, None));

        // 堡垒机连接：bastion_host 引用 ${db_host}，解析发生在读密钥链之前，
        // 所以这条路径能断言「环境变量被解析」而不必真的准备密钥链。
        store
            .mutate_transient(|s| {
                s.add(SavedConnection {
                    id: "bastion-env".into(),
                    name: "堡垒".into(),
                    host: String::new(),
                    port: 22u16.into(),
                    username: String::new(),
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
                    connection_type: Some("bastion".into()),
                    bastion_host: Some("${db_host}".into()),
                    bastion_port: Some(7850u16.into()),
                    bastion_username: Some("gang.wu".into()),
                    target_address: None,
                    target_account: None,
                    tags: vec![],
                    keep_alive: false,
                    credential_refs: Default::default(),
                });
            })
            .await;

        let err = executor
            .build_connection_config("bastion-env")
            .await
            .unwrap_err();
        let msg = err.to_string();
        // 关键断言：host 的环境变量已解析，随后才走到读堡垒机密码；
        // 报「未定义」说明装配用了空默认设置（回归点）。
        assert!(
            !msg.contains("未定义"),
            "环境变量应已解析，而非报未定义：{msg}"
        );
    }
}
