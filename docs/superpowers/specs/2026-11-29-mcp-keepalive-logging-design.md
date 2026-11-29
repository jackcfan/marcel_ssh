# 保活与 MCP 调用日志设计

日期：2026-11-29
状态：待批准

## 意图与为什么

文件日志已经落地，但两类关键后台行为在默认 Info 级别下不可见：

1. **自动保活**：任务启动、成功心跳、断开/换代退出都没有日志；只有 exec 失败回退时有一条
   `log::debug!`。默认 Info 下文件日志里什么都看不到。
2. **MCP 调用**：
   - 作为 **server** 接收外部 agent 调用时，stdio 只在 debug 记方法名（不记工具名/结果/耗时），
     HTTP 完全不记每次请求，`tools/call` 分发层也没有工具名与结果。
   - 作为 **client** 调外部 MCP server 时，`initialize` / `tools/list` / `tools/call`
     成功路径完全没有日志，只有 HTTP 出错时 warn。

目标是让默认 Info 级别的文件日志足以回答「保活有没有在跑」「谁调用了哪个 MCP 工具、
成功没有、花了多久」。

## 目标 / 非目标

- 目标：
  1. 保活任务：Info 记录启动、正常/异常退出；Debug 记录每次成功 tick 与实际使用的方式。
  2. MCP server：`tools/call` 用 Info 记录工具名、结果、耗时、错误码/文案；`initialize`
     与 `tools/list` 用 Debug；未知方法用 Warn。stdio 与 HTTP 行为一致。
  3. MCP client：`tools/call` 用 Info 记录 server 名、工具名、结果、耗时；`initialize`
     与 `tools/list` 用 Debug；失败一律 Warn。
  4. 尊重现有 `McpServerConfig::log_external_calls`（默认 true）开关。
- 非目标：
  - 不记录请求参数、命令正文、密码、文件内容、工具返回值正文。
  - 不改 MCP 协议、错误码、UI。
  - 不新增日志依赖或日志级别配置 UI。
  - 不给每个具体工具处理器逐个埋点（sftp_ops / external_executor 已有的日志保留）。

## 约束

- 参数与结果可能含凭据：`stdio_transport.rs:111-116` 已明确「只记方法名，绝不记请求体」。
  本次新增日志只能记元数据：方法名、工具名、server 名、耗时、成功/失败、错误码。
- 不把完整 URL 写进日志（URL query 可能带 token）；client 侧用 `server.name` / `server.id`。
- 默认文件日志级别是 Info，因此需要「默认可见」的事件必须用 Info/Warn；高频事件用 Debug。

## 方案

### 保活（`src-tauri/src/ssh/manager.rs`）

在 `spawn_keep_alive` 中：

- 任务启动：`log::info!("自动保活已启用：会话 {session_id}，间隔 {}s", KEEP_ALIVE_INTERVAL.as_secs())`。
- 因会话断开 / 重连换代退出：`log::info!("自动保活停止：会话 {session_id}（会话已断开或已换代）")`。
- 每次 heartbeat 成功：`log::debug!("自动保活成功：会话 {session_id}，方式=exec")`；走协议层回退时
  `方式=protocol`。
- exec 通道失败回退协议层：保留现有 Debug 文案，补上 session_id 与「本 tick 方式=protocol」。
- 两种方式都失败：`log::warn!("自动保活失败，停止心跳：会话 {session_id}，{err}")` 后退出。

不在任务里打印服务器地址/用户名；session_id 已足够定位。

### MCP server 侧（`src-tauri/src/mcp_server/mod.rs`）

把每个请求的日志集中到 `McpServer::handle_request`，stdio 与 HTTP 自动共用：

- 记录 `start = Instant::now()`，在返回前按结果打日志。
- `initialize`：Debug `"[MCP] initialize（客户端 {}）"`
  （只取 `params.clientInfo.name`，没有则省略；不再打印整个 params）。
- `tools/list`：Debug `"[MCP] tools/list → {n} tools ({ms}ms)"`。
- `tools/call`：
  - 成功：Info `"[MCP] tools/call {name} ok ({ms}ms)"`。
  - 失败：Info `"[MCP] tools/call {name} failed code={code} ({ms}ms)"`。
    **不记 `message`**：它可能夹带工具输出（例如命令超时的部分 stdout），完整错误仍返回给调用方。
  - 缺参数 / 缺 name：Warn，带错误码。
- 未知方法：Warn `"[MCP] 未知方法 {method}"`。
- 全部受 `self.config.log_external_calls` 控制（默认 true）；未知方法也受同一开关控制，
  避免关掉审计后仍有输出。
- `handle_notification` 的 `notifications/initialized` 从 Info 降为 Debug，与 initialize 对齐。
- 删除 `stdio_transport.rs:132-138` 的重复方法名日志（由 handle_request 统一记录）；
  stdio 的解析失败 warn 保留。
- HTTP `handle_mcp` 的 JSON 解析失败补一条 Warn（只记错误位置，不记原文）。

### MCP client 侧（`src-tauri/src/mcp/manager.rs`）

`McpManager::discover`：

- 需要 initialize 时计时并调用；成功 Debug `"[MCP client] initialize {server.name} ok ({ms}ms)"`，
  失败 Warn 后返回。
- `tools/list` 计时；成功 Debug `"[MCP client] tools/list {server.name} → {n} tools ({ms}ms)"`，
  失败 Warn 后返回。

`McpManager::call_tool`：

- 计时整个调用（含按需 initialize）。
- 成功 Info `"[MCP client] tools/call {server.name} / {tool_name} ok ({ms}ms)"`。
- 失败 Warn `"[MCP client] tools/call {server.name} / {tool_name} failed: {err} ({ms}ms)"`，
  其中 `{err}` 先经 `redact_urls` 把 `http(s)://…` 替换成 `<redacted-url>`——
  reqwest 的错误 Display 会带完整 URL，query 可能含 token。
- 不打印 `arguments` 与返回正文。

`McpClient` 现有的 HTTP 错误 warn 保留；client 侧不重复打成功日志。

## 测试与验证

- 现有保活单元测试（`keep_alive_should_stop`）保持通过；新增日志不改变控制流。
- 新增纯格式化测试（可选）：把 server/tool/outcome/耗时拼成日志文本的函数单测，
  保证「成功/失败」与毫秒格式稳定。
- MCP server 端到端：启动 `--mcp-server`，用脚本依次发送 initialize、notifications/initialized、
  tools/list、tools/call(list_connections)，然后检查当天日志文件包含：
  - `[MCP] initialize`
  - `[MCP] tools/list →`
  - `[MCP] tools/call list_connections ok`
- MCP client 侧：用现有 `SpyClient` 测试路径跑 `McpManager` 的 discover/call_tool，
  确认成功与失败分支不 panic；日志内容靠代码审查（无日志捕获基建，不为此引入新依赖）。
- `cargo test --lib logging::` 与 `cargo check` 通过；全量测试的已知 2 个无关失败单独说明。

## 风险与处理

- **日志量**：`tools/call` 是低频用户动作，Info 合适；initialize/list 放 Debug 避免启动/发现刷屏；
  保活 tick 放 Debug，只有启停/失败进 Info，避免每连接每天约 480 行。
- **敏感信息**：只记元数据；不记 params、arguments、结果正文、完整 URL。
  - client 侧错误文案可能含 URL：`redact_urls` 先脱敏再落日志。
  - server 侧 `McpError.message` 可能含工具输出：失败日志只记错误码。
  - `initialize` 的 `clientInfo.name` 是客户端可控字符串，只用于 Debug 日志。
- **重复日志**：删掉 stdio 原有的方法名 debug，避免与 handle_request 重复。
- **HTTP 与 stdio 漂移**：日志落在共享的 handle_request，两种 transport 天然一致。
