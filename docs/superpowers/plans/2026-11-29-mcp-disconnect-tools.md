# MCP 连接工具（断开 + 搜索）实现计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 给 MCP Server 增加三个工具：`disconnect_connection`（断开指定连接）、`disconnect_all_connections`（断开所有连接）、`search_connections`（按关键词搜索连接，行为同 GUI 搜索框）。

**Architecture:** 在 `ExternalExecutor` 增加三个幂等/只读方法（复用 `SshManager::disconnect_headless` 与 `ConnectionStore::get_all`），在 `ToolRegistry` 增加三个 schema、分发与调用函数。断开只关本执行器缓存的**无头会话**、不删连接定义；搜索做大小写不敏感的子串匹配 name/host/tags。

**Tech Stack:** Rust（Tauri v2 后端）、`serde_json`、`tokio`、`parking_lot`。

**Spec:** `docs/superpowers/specs/2026-11-29-mcp-disconnect-tools-design.md`

## Global Constraints

- **不自动 commit**：用户自行提交（记忆 no-auto-commit）。本计划所有任务**都不含 commit 步骤**，改完留在 working tree，交用户审阅后自行提交。
- 错误码约定：连接 id 不存在必须走 `connection_not_found_err` → 工具层映射 1001，消息 `Connection not found: <id>`，前缀只出现一次（不复用 `McpError::connection_not_found`，否则会双前缀）。
- 断开语义：`disconnect_connection` 对「连接在册但无活动会话」幂等成功（`not_connected`），**不报错**；只有「连接不存在」才报错。
- 边界：断开**只**作用于 `ExternalExecutor.sessions` 里由 `connect_headless` 建立的会话；不删连接定义（临时连接断开后仍在 `list_connections` 里）。
- 搜索语义：与 GUI 对齐——大小写不敏感子串匹配 `name` / `host` / 任意 `tag`（**不含** username）；空查询返回全部；返回结构同 `list_connections`（`ConnectionInfo`，不含 tags、不含凭据）。
- 命名遵循现有 snake_case 工具约定；schema 沿用 `inputSchema.type = "object"` + `additionalProperties: false`。

## Review Focus

1. **`disconnect_connection` 传不存在的 id** → 1001，不是 -32603 / method_not_found。→ `disconnect_connection_not_found_is_1001`（Task 2）。
2. **连接在册但从未建立会话** → 幂等成功 `not_connected`。→ `disconnect_connection_without_session_is_not_connected`（Task 2）。
3. **断开后缓存必须清掉**，否则下次复用已死 session_id。→ `disconnect_connection_closes_cached_session_then_idempotent`（Task 2）。
4. **`disconnect_all_connections` 返回数量**准确（N 会话 → N，清空后再调 → 0）。→ `disconnect_all_connections_disconnects_and_returns_count`（Task 2）。
5. **断开不得删除连接定义**（临时连接仍在 `list_connections`）。→ `disconnect_does_not_delete_connection`（Task 2）。
6. **搜索大小写不敏感**（大写关键词命中小写数据）。→ `search_connections_matches_case_insensitively`（Task 1）。
7. **搜索匹配 tags**，不只 name/host。→ `search_connections_matches_tags`（Task 1）。
8. **空查询返回全部**，不返回空。→ `search_connections_empty_query_returns_all`（Task 1）。
9. **搜索结果不泄漏凭据**。→ `search_connections_does_not_leak_credentials`（Task 2）。

（「不碰有头会话」由结构保证：`ExternalExecutor.sessions` 只登记自己 `connect_headless` 的会话，无测试可写，不列测试。）

---

### Task 1: 执行器层 — 三个方法与结果结构体

**Files:**
- Modify: `src-tauri/src/mcp_server/external_executor.rs`

**Interfaces:**
- Produces（Task 2 依赖）:
  - `pub struct DisconnectResult { pub connection_id: String, pub status: String }`（`Serialize` + `Deserialize`）
  - `ExternalExecutor::disconnect_connection(&self, connection_id: &str) -> Result<DisconnectResult, AppError>`
  - `ExternalExecutor::disconnect_all_connections(&self) -> usize`
  - `ExternalExecutor::search_connections(&self, query: &str) -> Result<Vec<ConnectionInfo>, AppError>`

- [ ] **Step 1: 在 `TestConnectionResult` 之后（约 `external_executor.rs:107`）加结果结构体**

```rust
/// 断开指定连接的结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DisconnectResult {
    pub connection_id: String,
    /// `"disconnected"`（关闭了一个活动会话）或 `"not_connected"`（本就无活动会话）。
    pub status: String,
}
```

- [ ] **Step 2: 给 `ConnectionInfo` 加 `tags` 字段，抽 `connection_info_from` helper 并让 `list_connections` 复用它**

先在 `ConnectionInfo` 结构体（`external_executor.rs:82-90`）加一行 `pub tags: Vec<String>,`（放在 `temporary` 之后）。再把 `list_connections`（约 `external_executor.rs:134-149`）里 `store.get_all().iter().map(...)` 的字段映射抽成一个模块级私有函数（放在 `ConnectionInfo` 之后），`list_connections` 改为调用它（行为不变）：

```rust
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
```

`list_connections` 变为：

```rust
pub async fn list_connections(&self) -> Result<Vec<ConnectionInfo>, AppError> {
    let temp_ids: Vec<String> = self.temp_auth.read().keys().cloned().collect();
    let store = self.connection_store.read().await;
    Ok(store
        .get_all()
        .iter()
        .map(|conn| connection_info_from(conn, &temp_ids))
        .collect())
}
```

- [ ] **Step 3: 在 `shutdown` 之前（约 `external_executor.rs:557`）加两个断开方法**

```rust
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
```

要点：`.remove()` / `.drain().collect()` 的临时锁守卫在语句结束即释放，**不在持有 `sessions` 锁的情况下跨 `disconnect_headless().await`**。

- [ ] **Step 4: 在 `list_connections` 之后加 `search_connections`**

```rust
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
```

- [ ] **Step 5: 把 `shutdown()` 重构为复用 `disconnect_all_connections`**（`external_executor.rs:560`）

```rust
pub async fn shutdown(&self) {
    self.disconnect_all_connections().await;
}
```

- [ ] **Step 6: 加执行器级测试**（`mod tests`，setup 同 `connection_exists_reflects_the_store`）

断开（4 个）：

```rust
#[tokio::test]
async fn disconnect_connection_errors_on_unknown_id() { /* err 前缀是 CONNECTION_NOT_FOUND_PREFIX */ }
#[tokio::test]
async fn disconnect_connection_returns_not_connected_without_session() { /* status == "not_connected" */ }
#[tokio::test]
async fn disconnect_connection_disconnects_and_clears_cache() { /* 首次 "disconnected"，二次 "not_connected" */ }
#[tokio::test]
async fn disconnect_all_connections_returns_count() { /* 2 → 0 */ }
```

搜索（4 个，seed 带 tags 的连接用 `store.mutate_transient(|s| s.add(SavedConnection { id, name, host, port: 22.into(), username, tags: vec![…], ..其余字段同 create_connection 默认 }))`）：

```rust
#[tokio::test]
async fn search_connections_matches_case_insensitively() {
    // name="生产机"、host="prod.example.com"；query "PROD" / "生产" 都命中
}
#[tokio::test]
async fn search_connections_matches_tags() {
    // tags=vec!["生产"]；query "生产" 命中（name/host 都不含该词，证明来自 tag）；
    // 且返回项的 tags 包含 "生产"（验证 ConnectionInfo 带上 tags）
}
#[tokio::test]
async fn list_connections_includes_tags() {
    // 带 tags 的连接在 list_connections 里 tags 字段非空、值一致
}
#[tokio::test]
async fn search_connections_empty_query_returns_all() {
    // query "" 返回全部连接
}
```

- [ ] **Step 7: 运行测试确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml disconnect_ && cargo test --manifest-path src-tauri/Cargo.toml search_connections_`
Expected: 7 个新测试 PASS，既有测试不受影响。

---

### Task 2: 工具层 — schema、分发、调用与测试修正

**Files:**
- Modify: `src-tauri/src/mcp_server/tools.rs`
- Modify: `src-tauri/src/mcp_server/stdio_transport.rs`（`tools_list_returns_nine_tools` 数量断言）
- Modify: `src-tauri/src/mcp_server/mod.rs`（`build_registry` 的「9 个基础工具」注释）
- Modify: `src-tauri/src/mcp_server/agent_task.rs`（`base_tool_definitions` 的「9 个」注释）

**Interfaces:**
- Consumes（Task 1）: `DisconnectResult`、`disconnect_connection`、`disconnect_all_connections`、`search_connections`。
- Produces: 工具名 `"disconnect_connection"`、`"disconnect_all_connections"`、`"search_connections"`；schema 函数 `disconnect_connection_schema()`、`disconnect_all_connections_schema()`、`search_connections_schema()`。

- [ ] **Step 1: 写失败的工具级测试（先跑红）**

在 `mod tests` 内新增（复用 `test_registry()`；解析返回用 `match &r.content[0] { crate::mcp_server::protocol::ContentItem::Text { text } => text.clone() }` 后 `serde_json::from_str::<serde_json::Value>`）：

```rust
#[tokio::test]
async fn disconnect_connection_schema_has_required_fields() {
    // name == "disconnect_connection"；required 含 "connection_id"
}
#[tokio::test]
async fn disconnect_all_connections_schema_takes_no_args() {
    // name == "disconnect_all_connections"；properties 为空
}
#[tokio::test]
async fn search_connections_schema_has_required_query() {
    // name == "search_connections"；required 含 "query"
}

#[tokio::test]
async fn disconnect_connection_not_found_is_1001() {
    // call_tool("disconnect_connection", {connection_id:"does-not-exist"}) → code 1001、message "Connection not found: does-not-exist"
}
#[tokio::test]
async fn disconnect_connection_without_session_is_not_connected() {
    // create_connection 后调用 → status "not_connected"
}
#[tokio::test]
async fn disconnect_connection_closes_cached_session_then_idempotent() {
    // register_test_session 后首次 "disconnected"，二次 "not_connected"
}
#[tokio::test]
async fn disconnect_all_connections_disconnects_and_returns_count() {
    // 两个会话 → {"disconnected":2}；再调 → {"disconnected":0}
}
#[tokio::test]
async fn disconnect_does_not_delete_connection() {
    // 断开后 list_connections 仍含该 id 且 temporary
}
#[tokio::test]
async fn search_connections_filters_by_keyword() {
    // create_connection(name/host 各异) 后 query 命中部分 → 返回数组只含命中的
}
#[tokio::test]
async fn search_connections_returns_empty_on_no_match() {
    // query 无匹配 → 返回空数组
}
#[tokio::test]
async fn search_connections_does_not_leak_credentials() {
    // 返回 JSON 不含 password / key
}
```

- [ ] **Step 2: 运行确认失败**

Run: `cargo test --manifest-path src-tauri/Cargo.toml disconnect_ && cargo test --manifest-path src-tauri/Cargo.toml search_connections_`
Expected: 编译失败（schema 函数不存在）或运行时失败（`call_tool("disconnect_connection"/"search_connections", …)` 返回 -32601 method_not_found）。

- [ ] **Step 3: 加三个 schema 函数**（`test_connection_schema` 之后、`agent_task_schema` 之前，约 `tools.rs:377`）

```rust
fn disconnect_connection_schema() -> serde_json::Value {
    json!({
        "name": "disconnect_connection",
        "description": "断开指定连接的无头会话（如果当前有活动会话）。幂等：没有活动会话时返回 status=not_connected 而不报错；断开后下次调用该连接的工具会重新握手。连接不存在时返回 1001 错误。",
        "inputSchema": {
            "type": "object",
            "properties": {
                "connection_id": { "type": "string", "description": "SSH 连接 ID（从 list_connections 获取）" }
            },
            "required": ["connection_id"],
            "additionalProperties": false
        }
    })
}

fn disconnect_all_connections_schema() -> serde_json::Value {
    json!({
        "name": "disconnect_all_connections",
        "description": "断开本 MCP 进程建立的全部无头会话。幂等，返回断开数量（无会话时为 0）。",
        "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
    })
}

fn search_connections_schema() -> serde_json::Value {
    json!({
        "name": "search_connections",
        "description": "按关键词搜索已保存的连接（大小写不敏感，子串匹配 name、host、tags，行为同 GUI 连接面板的搜索框）。返回与 list_connections 相同结构的连接数组，不含凭据。",
        "inputSchema": {
            "type": "object",
            "properties": {
                "query": { "type": "string", "description": "搜索关键词（匹配名称、主机地址或标签）" }
            },
            "required": ["query"],
            "additionalProperties": false
        }
    })
}
```

- [ ] **Step 4: 把三个 schema 加入 `base_schemas`**（`tools.rs:131-137` 的 `vec![…]`，`test_connection_schema()` 之后追加，保持 `list_connections` 在首位）

```rust
Self::disconnect_connection_schema(),
Self::disconnect_all_connections_schema(),
Self::search_connections_schema(),
```

- [ ] **Step 5: 加三个调用函数**（`call_test_connection` 之后、`impl` 结束的 `}` 之前，约 `tools.rs:733`）

```rust
async fn call_disconnect_connection(&self, arguments: serde_json::Value) -> Result<ToolCallResult, McpError> {
    let connection_id = arguments.get("connection_id").and_then(|v| v.as_str())
        .ok_or_else(|| McpError::invalid_params("Missing 'connection_id'"))?;
    let result = self.executor.disconnect_connection(connection_id).await.map_err(map_app_error)?;
    let json = serde_json::to_string(&result)
        .map_err(|e| McpError::internal_error(format!("JSON serialization failed: {}", e)))?;
    Ok(ToolCallResult::text(json))
}

async fn call_disconnect_all_connections(&self, _arguments: serde_json::Value) -> Result<ToolCallResult, McpError> {
    let disconnected = self.executor.disconnect_all_connections().await;
    let response = json!({ "disconnected": disconnected });
    let json = serde_json::to_string(&response)
        .map_err(|e| McpError::internal_error(format!("JSON serialization failed: {}", e)))?;
    Ok(ToolCallResult::text(json))
}

async fn call_search_connections(&self, arguments: serde_json::Value) -> Result<ToolCallResult, McpError> {
    let query = arguments.get("query").and_then(|v| v.as_str())
        .ok_or_else(|| McpError::invalid_params("Missing 'query'"))?;
    let connections = self.executor.search_connections(query).await
        .map_err(|e| McpError::internal_error(format!("Failed to search connections: {}", e)))?;
    let json = serde_json::to_string(&connections)
        .map_err(|e| McpError::internal_error(format!("JSON serialization failed: {}", e)))?;
    Ok(ToolCallResult::text(json))
}
```

- [ ] **Step 6: 在 `dispatch_base` 加三个 match 分支**（`tools.rs:115-125` 的 `match name` 内）

```rust
"disconnect_connection" => self.call_disconnect_connection(arguments).await,
"disconnect_all_connections" => self.call_disconnect_all_connections(arguments).await,
"search_connections" => self.call_search_connections(arguments).await,
```

- [ ] **Step 7: 修正所有硬编码的「9」工具数**（新增三个工具后这些会红或过时；最终基础工具 12 个）

  - `tools.rs:844-845` `local_file_tools_can_be_left_out`：`with.len()` `9` → `12`；`without.len()` `7` → `10`。
  - `tools.rs:859` `list_tools_returns_nine`：重命名为 `list_tools_returns_twelve`，`assert_eq!(tools.len(), 9, …)` → `12`，期望名单数组追加 `"disconnect_connection"`、`"disconnect_all_connections"`、`"search_connections"`。
  - `tools.rs:1097` 与 `1102` `agent_task_listed_only_when_runner_exists`：`base.len()` `9` → `12`；`with_agent.len()` `10` → `13`。
  - `stdio_transport.rs:241` 测试重命名为 `tools_list_returns_twelve_tools`；`:255` `assert_eq!(tools.len(), 9)` → `12`（`:257` 的「list_connections 恒在首位」不变）。
  - 注释同步：`tools.rs:106`「分发 9 个」→「分发 12 个」；`mod.rs:144`「只有 9 个基础工具」→「只有 12 个基础工具」；`agent_task.rs:394`「基础工具（9 个）」→「基础工具（12 个）」。

- [ ] **Step 8: 运行全部 MCP 测试确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml mcp_server`
Expected: 全 PASS（含 Step 1 的 11 个新测试、Step 7 修正后的数量断言、既有测试）。

---

### Task 3: 文档

**Files:**
- Modify: `docs/mcp-server.md`

- [ ] **Step 1: 更新工具数量**

`docs/mcp-server.md:142-143`：「共 9 个基础工具」→「共 12 个基础工具」（`agent_task` 仍为可选，措辞不变）。

- [ ] **Step 2: 在 `test_connection` 小节之后（约 `docs/mcp-server.md:230`）新增三个工具小节**

```markdown
### `disconnect_connection`

断开指定连接的无头会话（如果当前有活动会话）。

| 参数 | 类型 | 必填 | 说明 |
|------|------|------|------|
| `connection_id` | string | ✅ | 连接 ID |

```jsonc
// 返回
{ "connection_id": "conn-1", "status": "disconnected" }   // 有会话被关闭
{ "connection_id": "conn-1", "status": "not_connected" }  // 本就无活动会话（幂等，不报错）
```

> 幂等：连接在册但无活动会话时返回 `not_connected`，不报错；连接不存在时返回
> `Connection not found`（1001）。断开只关无头会话，不删除连接定义——断开后连接
> 仍在 `list_connections` 里，下次调用该连接的工具会重新握手。

### `disconnect_all_connections`

断开本 MCP 进程建立的全部无头会话。

```jsonc
// 参数：无
// 返回
{ "disconnected": 3 }   // 本次关闭的会话数；无会话时为 0
```

### `search_connections`

按关键词搜索连接（大小写不敏感，子串匹配名称、主机、标签，行为同 GUI 连接面板的搜索框）。

| 参数 | 类型 | 必填 | 说明 |
|------|------|------|------|
| `query` | string | ✅ | 搜索关键词 |

```jsonc
// 返回：与 list_connections 相同的结构（数组）
[ { "id": "conn-1", "name": "生产服务器", "host": "prod.example.com",
    "port": 22, "user": "deploy", "temporary": false, "tags": ["生产"] } ]
```

> 空查询返回全部连接；无匹配返回空数组。返回不含凭据，含 `tags` 字段。
```

- [ ] **Step 3: 更新既有 `list_connections` 小节的返回示例**（`docs/mcp-server.md:149-156`）

给示例加上 `"tags"` 字段，并在说明里补一句「`temporary: true` 表示临时连接；`tags` 为标签数组」。

```jsonc
[
  { "id": "conn-1", "name": "生产服务器", "host": "prod.example.com",
    "port": 22, "user": "deploy", "temporary": false, "tags": ["生产"] }
]
```

- [ ] **Step 4: 自检**

确认文档中「工具清单」的数量、三个新小节的返回示例与 `tools.rs` 实际返回一致（`DisconnectResult` 字段名 `connection_id` / `status`；`disconnect_all_connections` 返回 `disconnected` 字段；`search_connections` 返回 `ConnectionInfo` 数组）。

---

## 完成检查

- `cargo test --manifest-path src-tauri/Cargo.toml mcp_server` 全绿。
- 变更**不提交**，留在 working tree 交用户审阅（记忆 no-auto-commit）。
