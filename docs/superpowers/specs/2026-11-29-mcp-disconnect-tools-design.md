# MCP 新增「断开连接 / 搜索连接」工具

## 意图与为什么

MCP 目前只有 `list_connections` / `ssh_execute` / `sftp_*` 等工具，会话是**懒建立**的（首次调用才 `connect_headless` 握手并缓存进 `ExternalExecutor.sessions`），只有进程退出时由 `shutdown()` 统一清理。外部 agent 无法主动关闭一个已经建立的连接、也无法一键清掉所有会话——只能等进程结束。

用户要补两个入口：`disconnect_connection`（断开指定连接）、`disconnect_all_connections`（断开所有连接）。

## 目标 / 非目标 / 反目标

- 目标：
  1. 新增 `disconnect_connection(connection_id)`：关闭该连接对应的无头会话、从缓存移除，幂等。
  2. 新增 `disconnect_all_connections()`：关闭本执行器建立的全部无头会话，返回关闭数量。
- 非目标：
  - 不删除连接定义（已保存的连接、`create_connection` 建的临时连接在断开后仍留在 `list_connections` 里）。
  - 不动 GUI 的有头终端会话（MCP 只管理自己 `connect_headless` 建立的会话）。
- 反目标（做错就算失败）：
  - 断开了却仍留在缓存表里 → 下次调用拿到已死的 session_id（现有 `ensure_session` 有探活，但会多付一次失败重试）。
  - 把有头会话一起关掉（越权，MCP 不该碰前端终端的会话）。

## 约束

- `ExternalExecutor.sessions` 是 `connection_id → session_id` 的 `TokioMutex<HashMap>`，断开要「先从 map 移除、再 `disconnect_headless`」。
- `SshManager::disconnect_headless(session_id)` 已幂等（不存在的 id 视为已清理），可直接复用。
- 错误码约定：连接 id 不存在 → 沿用 `connection_not_found_err`（`Connection not found: ` 前缀，映射 1001），和 `ssh_execute` 等工具一致。

## 备选方案（已排除）

1. **`disconnect_connection` 对不存在的 id 也幂等返回成功**：会掩盖调用方把 id 打错的 bug，且和其余工具「id 不存在报错」的约定不一致，被否。
2. **断开临时连接时顺带把它从 `temp_auth` / transient store 里删掉（即「删除连接」）**：混淆了「断开」与「删除」两个概念；用户这次只要断开，删除是另一回事，被否。

## 选定的做法

### 后端（`src-tauri/src/mcp_server/external_executor.rs`）

- 新增结果结构体 `DisconnectResult { connection_id: String, status: String }`，`status` 取 `"disconnected"` 或 `"not_connected"`。
- `disconnect_connection(connection_id)`：
  1. 先 `connection_exists(connection_id)` 校验（已保存的 + 临时建的都算）；不存在 → `connection_not_found_err`。
  2. 从 `sessions` 取出并移除该 connection 的 session_id；取到了 → `disconnect_headless(session_id)`，返回 `"disconnected"`；没取到 → 返回 `"not_connected"`（幂等，不报错）。
- `disconnect_all_connections()`：`sessions.lock().await.drain()` 收集全部 session_id，逐个 `disconnect_headless`，返回关闭数量（`DisconnectAllResult { disconnected: usize }` 或直接 usize）。

### 工具层（`src-tauri/src/mcp_server/tools.rs`）

- `base_schemas` 追加两个 schema（`disconnect_connection`、`disconnect_all_connections`）。
- `dispatch_base` / `call_tool` 路由到 `ExternalExecutor` 的对应方法，`map_app_error` 已有 `Connection not found` → 1001 的映射，无需改。
- 补齐单元测试（含：断开会话后缓存已清、无会话时 `not_connected`、不存在 id 报 1001、断开所有返回数量）。

### 文档

- 更新 `docs/mcp-server.md` 的工具清单与说明。

## `search_connections` — 按关键词搜索连接

### 意图与为什么

外部 agent 想按名字 / 主机 / 标签快速定位连接，不必先 `list_connections` 再自己过滤。行为与 GUI 连接面板的搜索框一致（`ConnectionList.tsx` 的 `filteredConnections`）。

### 行为（与 GUI 对齐）

- 大小写不敏感的子串匹配（`query.to_lowercase()`）。
- 匹配字段：`name`、`host`、任意 `tag`（**不含** username，与 GUI 一致）。
- 空查询返回全部（空子串自然匹配一切，与 GUI 的 `includes("")` 一致）。
- 返回结构同 `list_connections`：`ConnectionInfo`（id / name / host / port / user / temporary / tags），**不含凭据**。

### 选定的做法

- `ConnectionInfo` 增加 `tags: Vec<String>`；`list_connections` 与 `search_connections` 都带上 tags。
- `ExternalExecutor` 抽一个私有 helper `connection_info_from(conn, temp_ids)`，`list_connections` 与 `search_connections` 共用，避免两处重复字段映射。
- `search_connections(query) -> Result<Vec<ConnectionInfo>, AppError>`：`query.to_lowercase()` 后按 name / host / tags 过滤 `store.get_all()`。
- `tools.rs` 加 `search_connections_schema`（`required: ["query"]`）+ `call_search_connections` + dispatch。

## 留给实现者的裁定

- `disconnect_all_connections` 的返回值形状：返回 `{ "disconnected": N }`（对象）比裸数字更一致，后续好扩展；实现时定。
- 是否需要给 `disconnect_connection` 加「断开后连接是否仍存在」之类的额外字段：不需要，保持最小。
