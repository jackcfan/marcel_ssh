# 保活与 MCP 调用日志实现计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让默认 Info 文件日志能回答「保活有没有在跑」「谁调用了哪个 MCP 工具、成功没有、花了多久」。

**Architecture:** 保活日志直接加在 `spawn_keep_alive`；MCP server 日志收敛到 `McpServer::handle_request`（stdio/HTTP 共用）；MCP client 日志收敛到 `McpManager::discover` / `call_tool`。日志只记元数据，不记参数、结果正文或完整 URL。

**Tech Stack:** Rust、`log` crate、Tauri 2、tokio。

**Spec:** `docs/superpowers/specs/2026-11-29-mcp-keepalive-logging-design.md`

## Global Constraints

- **不要执行 `git commit`。** 用户自行提交；任务结束只保留工作区改动。
- 默认日志级别 Info：需要默认可见的事件用 Info/Warn；高频事件用 Debug。
- 只记元数据：方法名、工具名、server 名、耗时、成功/失败、错误码。**不记请求参数、arguments、命令正文、密码、结果正文、完整 URL。**
- MCP server 侧日志必须受 `self.config.log_external_calls`（默认 true）控制。
- stdio 与 HTTP 行为一致：日志只能落在共享的 `handle_request` / `handle_notification`。
- 删除 `stdio_transport.rs` 原有的方法名 debug，避免与 `handle_request` 重复。
- 不改变 MCP 协议、错误码、工具返回值或控制流。

## Review Focus

1. **日志泄露敏感信息**：请求参数/工具 arguments/命令正文/完整 URL 不得出现在任何新增日志里。
2. **`log_external_calls=false`**：server 侧所有新增请求日志必须被抑制。
3. **tools/call 失败**：返回的 JSON-RPC 错误与原来一致，同时日志包含工具名、错误码、耗时。
4. **stdio 与 HTTP 一致性**：两种 transport 都经过同一份 `handle_request` 日志；HTTP 解析失败补 warn。
5. **重复日志**：stdio 不再单独打方法名；client 侧成功调用只打一条。

---

### Task 1: 保活任务日志

**Files:**
- Modify: `src-tauri/src/ssh/manager.rs:1225-1270`
- Test: `src-tauri/src/ssh/manager.rs` 内 `mod keep_alive_tests`

**Interfaces:**
- Produces（模块私有）：
  - `enum KeepAliveTransport { Exec, ProtocolFallback }`
  - `fn keep_alive_tick_message(session_id: &str, transport: KeepAliveTransport) -> String`

- [ ] **Step 1: 写失败测试**

在现有 `mod keep_alive_tests`（`manager.rs:1377`）里追加：

```rust
#[test]
fn keep_alive_tick_message_names_the_transport() {
    assert_eq!(
        keep_alive_tick_message("sess-1", KeepAliveTransport::Exec),
        "自动保活成功：会话 sess-1，方式=exec"
    );
    assert_eq!(
        keep_alive_tick_message("sess-1", KeepAliveTransport::ProtocolFallback),
        "自动保活成功：会话 sess-1，方式=protocol"
    );
}
```

- [ ] **Step 2: 运行测试确认失败**

Run（工作目录 `src-tauri`）：`cargo test --lib ssh::manager::keep_alive_tests`

Expected: 编译失败，提示 `cannot find type 'KeepAliveTransport'` / `cannot find function 'keep_alive_tick_message'`。

- [ ] **Step 3: 实现日志**

在 `KEEP_ALIVE_INTERVAL` / `keep_alive_should_stop` 附近加：

```rust
#[derive(Debug, Clone, Copy)]
enum KeepAliveTransport {
    Exec,
    ProtocolFallback,
}

fn keep_alive_tick_message(session_id: &str, transport: KeepAliveTransport) -> String {
    let method = match transport {
        KeepAliveTransport::Exec => "exec",
        KeepAliveTransport::ProtocolFallback => "protocol",
    };
    format!("自动保活成功：会话 {session_id}，方式={method}")
}
```

在 `spawn_keep_alive` 的 async block 内按以下位置加日志：

1. `ticker.set_missed_tick_behavior(...)` 之后：
   ```rust
   log::info!(
       "自动保活已启用：会话 {}，间隔 {}s",
       session_id,
       KEEP_ALIVE_INTERVAL.as_secs()
   );
   ```
2. `if keep_alive_should_stop(current, generation)` 分支里、`break` 之前：
   ```rust
   log::info!("自动保活停止：会话 {}（会话已断开或已换代）", session_id);
   ```
3. exec 成功后：
   ```rust
   log::debug!("{}", keep_alive_tick_message(&session_id, KeepAliveTransport::Exec));
   ```
4. exec 失败回退时，把现有 `log::debug!` 改为：
   ```rust
   log::debug!(
       "自动保活 exec 通道失败（{err}），会话 {} 本 tick 改用协议层",
       session_id
   );
   ```
5. `send_keepalive(true)` 成功后：
   ```rust
   log::debug!(
       "{}",
       keep_alive_tick_message(&session_id, KeepAliveTransport::ProtocolFallback)
   );
   ```
6. `send_keepalive(true)` 失败时，把现有 `log::debug!` 改为 `log::warn!`：
   ```rust
   log::warn!("自动保活失败，停止心跳：会话 {}，{err}", session_id);
   ```

- [ ] **Step 4: 运行测试确认通过**

Run：`cargo test --lib ssh::manager::keep_alive_tests`

Expected: 原有 1 个 + 新增 1 个测试 PASS。

- [ ] **Step 5: 编译检查**

Run：`cargo check`

Expected: 通过。

---

### Task 2: MCP server 调用日志

**Files:**
- Modify: `src-tauri/src/mcp_server/mod.rs:194-253`
- Modify: `src-tauri/src/mcp_server/stdio_transport.rs:111-138`（删除重复方法名日志）
- Modify: `src-tauri/src/mcp_server/http_transport.rs:367-378`（解析失败 warn）
- Test: `src-tauri/src/mcp_server/mod.rs` 内 `mod tests`

**Interfaces:**
- Produces（模块私有）：
  - `fn describe_tool_call(name: &str, outcome: Result<(), (i32, &str)>, elapsed_ms: u128) -> String`

- [ ] **Step 1: 写失败测试**

在 `mcp_server/mod.rs` 的 `mod tests`（`mod.rs:256`）里追加：

```rust
#[test]
fn tool_call_log_line_marks_ok_and_failure() {
    assert_eq!(
        describe_tool_call("list_connections", Ok(()), 12),
        "[MCP] tools/call list_connections ok (12ms)"
    );
    assert_eq!(
        describe_tool_call(
            "ssh_execute",
            Err((-32602, "Missing 'connection_id'")),
            3
        ),
        "[MCP] tools/call ssh_execute failed code=-32602 Missing 'connection_id' (3ms)"
    );
}
```

- [ ] **Step 2: 运行测试确认失败**

Run：`cargo test --lib mcp_server::tests::tool_call_log_line_marks_ok_and_failure`

Expected: 编译失败，提示 `cannot find function 'describe_tool_call'`。

- [ ] **Step 3: 实现 `describe_tool_call` 与请求日志**

在 `mcp_server/mod.rs` 的 `impl McpServer` 之前加：

```rust
/// 工具调用审计日志的固定格式：只含工具名、结果与耗时，不含参数/结果正文。
fn describe_tool_call(name: &str, outcome: Result<(), (i32, &str)>, elapsed_ms: u128) -> String {
    match outcome {
        Ok(()) => format!("[MCP] tools/call {name} ok ({elapsed_ms}ms)"),
        Err((code, message)) => {
            format!("[MCP] tools/call {name} failed code={code} {message} ({elapsed_ms}ms)")
        }
    }
}
```

改造 `handle_request`：

1. 函数开头取 `let log_calls = self.config.log_external_calls;`
2. `initialize` 分支：把现有 `log::info!("[MCP] 客户端初始化: {:?}", req.params);` 改成
   ```rust
   if log_calls {
       let client = req
           .params
           .as_ref()
           .and_then(|p| p.get("clientInfo"))
           .and_then(|c| c.get("name"))
           .and_then(|n| n.as_str())
           .unwrap_or("unknown");
       log::debug!("[MCP] initialize（客户端 {client}）");
   }
   ```
3. `tools/list` 分支：先取 `let tools = registry.list_tools();`，成功返回前
   ```rust
   if log_calls {
       log::debug!("[MCP] tools/list → {} tools", tools.len());
   }
   ```
4. `tools/call` 分支：
   - 缺 `params` / 缺 `name` 时，在返回错误前
     `if log_calls { log::warn!("[MCP] tools/call 参数不合法 (code=-32602)"); }`
   - 在 `registry.call_tool` 前取 `let started = std::time::Instant::now();`
   - 成功分支、构造响应前：
     ```rust
     if log_calls {
         log::info!(
             "{}",
             describe_tool_call(name, Ok(()), started.elapsed().as_millis())
         );
     }
     ```
   - 失败分支、构造响应前：
     ```rust
     if log_calls {
         log::info!(
             "{}",
             describe_tool_call(
                 name,
                 Err((err.code, &err.message)),
                 started.elapsed().as_millis()
             )
         );
     }
     ```
5. `_` 未知方法分支：
   ```rust
   if log_calls {
       log::warn!("[MCP] 未知方法 {}", req.method);
   }
   ```
   （`req.params` 在 `tools/call` 分支被部分移动不影响 `_` 分支使用 `req.method`；
   错误响应仍用 `McpError::method_not_found(&req.method)`。）

`handle_notification`：把 `notifications/initialized` 的 `log::info!` 降为 `log::debug!`。

- [ ] **Step 4: 删除 stdio 重复日志**

删除 `stdio_transport.rs:111-138` 中的审计注释块与 `if server.config.log_external_calls { ... }` 块
（保留解析失败的 `log::warn!`）。在 `handle_request` 的 `log_calls` 说明处补一句注释：
「参数不入日志，见 stdio_transport 的凭据说明」。

- [ ] **Step 5: HTTP 解析失败补 warn**

在 `http_transport.rs` 的 `serde_json::from_str` 错误分支里、构造错误响应前加：

```rust
log::warn!("[MCP HTTP] 收到无法解析的消息: {e}");
```

（不记原文。）

- [ ] **Step 6: 运行测试确认通过**

Run：`cargo test --lib mcp_server::`

Expected: 全部 PASS，含新增的 `tool_call_log_line_marks_ok_and_failure`。

- [ ] **Step 7: 端到端验证日志内容与参数脱敏**

Run（工作目录 `src-tauri`，Bash）：

```bash
cargo build
rm -rf target/debug/log
printf '%s\n' \
 '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"e2e","version":"0"}}}' \
 '{"jsonrpc":"2.0","method":"notifications/initialized"}' \
 '{"jsonrpc":"2.0","id":2,"method":"tools/list"}' \
 '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"list_connections","arguments":{"sentinel":"DO-NOT-LOG"}}}' \
 | RUST_LOG=debug ./target/debug/marcel-ssh.exe --mcp-server >/tmp/mcp-e2e.out 2>/tmp/mcp-e2e.err
f="target/debug/log/marcel-ssh_$(date +%F).log"
grep -q '\[MCP\] initialize（客户端 e2e）' "$f"
grep -q '\[MCP\] tools/list →' "$f"
grep -q '\[MCP\] tools/call list_connections ok' "$f"
! grep -q 'DO-NOT-LOG' "$f"
echo "e2e ok"
```

Expected: 输出 `e2e ok`。若 `cargo build` 因运行中的 `marcel-ssh.exe` 占用而失败，先请用户关闭该实例，
或用独立 `CARGO_TARGET_DIR` 构建；不得直接杀用户进程。

---

### Task 3: MCP client 调用日志

**Files:**
- Modify: `src-tauri/src/mcp/manager.rs:114-129, 206-220`
- Test: `src-tauri/src/mcp/manager.rs` 内 `mod tests`

**Interfaces:**
- Consumes: 无。
- Produces（模块私有）：
  - `fn describe_client_tool_call(server: &str, tool: &str, outcome: Result<(), &str>, elapsed_ms: u128) -> String`

- [ ] **Step 1: 写失败测试**

在 `mcp/manager.rs` 的 `mod tests` 里追加：

```rust
#[test]
fn client_tool_call_log_line_marks_ok_and_failure() {
    assert_eq!(
        describe_client_tool_call("filesystem", "read_file", Ok(()), 24),
        "[MCP client] tools/call filesystem / read_file ok (24ms)"
    );
    assert_eq!(
        describe_client_tool_call("filesystem", "read_file", Err("boom"), 7),
        "[MCP client] tools/call filesystem / read_file failed: boom (7ms)"
    );
}
```

- [ ] **Step 2: 运行测试确认失败**

Run：`cargo test --lib mcp::manager::tests::client_tool_call_log_line_marks_ok_and_failure`

Expected: 编译失败，提示 `cannot find function 'describe_client_tool_call'`。

- [ ] **Step 3: 实现格式化函数与 `discover` 日志**

在 `mcp/manager.rs` 顶部 `use std::time::Duration;` 改为 `use std::time::{Duration, Instant};`，并加：

```rust
fn describe_client_tool_call(
    server: &str,
    tool: &str,
    outcome: Result<(), &str>,
    elapsed_ms: u128,
) -> String {
    match outcome {
        Ok(()) => format!("[MCP client] tools/call {server} / {tool} ok ({elapsed_ms}ms)"),
        Err(err) => {
            format!("[MCP client] tools/call {server} / {tool} failed: {err} ({elapsed_ms}ms)")
        }
    }
}
```

`discover`：

- initialize 调用前取 `let started = Instant::now();`，成功 `log::debug!("[MCP client] initialize {} ok ({}ms)", server.name, started.elapsed().as_millis())`；失败 `log::warn!(... failed: {err} ({}ms))` 后 `return Err(err)`。
- list_tools 调用前取 `let started = Instant::now();`，成功 Debug `"[MCP client] tools/list {} → {} tools ({}ms)"`（server.name、tools.len()、耗时）；失败 Warn `"[MCP client] tools/list {} failed: {err} ({}ms)"` 后 `return Err(err)`。

- [ ] **Step 4: 实现 `call_tool` 日志**

`call_tool`：

- 开头 `let started = Instant::now();`
- 按需 initialize 时同样 Debug 成功 / Warn 失败（失败直接 `return Err`）。
- 最终 client 调用：
  - 成功：`log::info!("{}", describe_client_tool_call(&server.name, tool_name, Ok(()), started.elapsed().as_millis()));`
  - 失败：`log::warn!("{}", describe_client_tool_call(&server.name, tool_name, Err(&err.to_string()), started.elapsed().as_millis()));` 后 `Err(err)`
- 不打印 `arguments` 与返回值正文。

- [ ] **Step 5: 运行测试确认通过**

Run：`cargo test --lib mcp::manager::`

Expected: 全部 PASS，含新增的 `client_tool_call_log_line_marks_ok_and_failure`。

- [ ] **Step 6: 编译检查**

Run：`cargo check`

Expected: 通过。

---

### Task 4: 收尾验证

**Files:** 无新增；只跑验证。

- [ ] **Step 1: 跑日志与 MCP 相关测试**

Run：
```bash
cargo test --lib logging::
cargo test --lib mcp_server::
cargo test --lib mcp::manager::
cargo test --lib ssh::manager::keep_alive_tests
```

Expected: 全部 PASS。

- [ ] **Step 2: 检查没有把参数/凭据写进日志**

Run：
```bash
grep -rn "arguments\|params\|password\|passphrase" src-tauri/src/mcp/manager.rs src-tauri/src/mcp_server/mod.rs | grep "log::"
```

Expected: 无匹配（日志格式化函数与调用不引用这些字段）。

- [ ] **Step 3: 结束，不提交**

向用户汇报测试与 e2e 结果；改动留在工作区，由用户自行提交。
