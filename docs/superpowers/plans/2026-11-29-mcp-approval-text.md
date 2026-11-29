# MCP 审批弹窗文本对齐 GUI Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让 MCP 无头审批弹窗显示目标机器、命令目的与规则名，并让命令框自己滚动，文本观感向 GUI 审批弹窗靠拢。

**Architecture:** 在 `ApprovalPrompt` 抽象上引入结构化 `ApprovalRequest`（命令、原因、规则名、目标、目的），由 `ExternalExecutor` 按 `connection_id` 反查 `username@host` 后传入；loopback 审批服务把字段加到 `/detail` JSON，`page.html` 按「目标行 → 命令框 → 自述 → 原因 → 规则」排版。`ssh_execute` 增加可选 `description` 参数作为命令目的。

**Tech Stack:** Rust（axum / async-trait / serde_json）、原生 HTML/CSS/JS（`include_str!` 页面）。

**Spec:** `docs/superpowers/specs/2026-11-29-mcp-approval-text-design.md`

## Global Constraints

- **不要自动 commit**：用户自己提交。本计划所有任务都不含 `git commit` 步骤。
- 目标机器显示为 `username@host`，**不含端口**；查不到连接时整行省略，且不影响放行 / 拦截。
- `ssh_execute.description` 是**可选**参数，不得因缺失而报错。
- 页面仍不得使用 `innerHTML`，所有模型 / 连接来源文本一律 `textContent`。
- 非 Windows 的 `NoPrompt` 行为不变。
- 不改风险评估、档位判定、串行队列、WebView / 浏览器路由。

## Review Focus

- **连接查不到**：目标行应省略，审批仍照常进行——不能因为反查失败而拦截或放行。
- **`description` 缺失**：旧客户端不传也要正常执行；审批页不显示「Agent 自述」行。
- **模型提供的文本注入**：命令、目的、原因都来自外部，页面必须只走 `textContent`。
- **超长命令**：滚动条只出现在命令框内，不把底部批准 / 拒绝按钮顶走。
- **规则 / 原因为空**：对应行整行隐藏，不造空块。

---

### Task 1: 后端审批请求携带目标、目的与规则名

**Files:**
- Modify: `src-tauri/src/mcp_server/approval_gate.rs`
- Modify: `src-tauri/src/mcp_server/external_executor.rs`
- Modify: `src-tauri/src/mcp_server/tools.rs`
- Modify: `src-tauri/src/mcp_server/approval_web/mod.rs`
- Modify: `docs/mcp-server.md`

**Interfaces:**
- Produces:
  - `pub(crate) struct ApprovalTarget { pub username: String, pub host: String }`，`impl ApprovalTarget { pub(crate) fn label(&self) -> String }` 返回 `username@host`。
  - `pub(crate) struct ApprovalRequest { pub command: String, pub reason: String, pub rule_title: Option<String>, pub target: Option<ApprovalTarget>, pub purpose: Option<String> }`（`#[derive(Debug, Clone)]`）。
  - `pub(crate) struct ApprovalReason { pub reason: String, pub rule_title: Option<String> }`。
  - `Verdict::NeedsApproval(ApprovalReason)`（保持元组变体，既有 `NeedsApproval(_)` 匹配不破）。
  - `ApprovalPrompt::ask(&self, request: ApprovalRequest) -> PromptAnswer`。
  - `McpApprovalGate::check_command(&self, command: &str, target: Option<&ApprovalTarget>, purpose: Option<&str>)`
  - `McpApprovalGate::check_remote_path(&self, remote_path: &str, target: Option<&ApprovalTarget>)`
  - `ExternalExecutor::check_command(&self, connection_id: &str, command: &str, purpose: Option<&str>)`
  - `ExternalExecutor::check_remote_path(&self, connection_id: &str, remote_path: &str)`（私有）
  - `ApprovalServer::register(&self, request: ApprovalRequest) -> (String, oneshot::Receiver<PromptAnswer>)`
  - `/approve/{id}/detail` 返回 `{ command, reason, rule, target, purpose, segments }`，其中 `rule` / `target` / `purpose` 可为 `null`。

- [ ] **Step 1: 在 `approval_gate.rs` 写失败测试**

在 `#[cfg(test)] mod tests` 里加 `CapturingPrompt` 与三个测试：

```rust
#[derive(Clone)]
struct CapturingPrompt {
    seen: Arc<std::sync::Mutex<Vec<ApprovalRequest>>>,
    answer: PromptAnswer,
}

impl CapturingPrompt {
    fn new(answer: PromptAnswer) -> Self {
        Self { seen: Arc::new(std::sync::Mutex::new(Vec::new())), answer }
    }
    fn last(&self) -> ApprovalRequest {
        self.seen.lock().unwrap().last().cloned().expect("应记录一次审批请求")
    }
}

#[async_trait]
impl ApprovalPrompt for CapturingPrompt {
    async fn ask(&self, request: ApprovalRequest) -> PromptAnswer {
        self.seen.lock().unwrap().push(request);
        self.answer.clone()
    }
}

#[test]
fn approval_target_label_omits_port() {
    let target = ApprovalTarget { username: "deploy".into(), host: "prod.example.com".into() };
    assert_eq!(target.label(), "deploy@prod.example.com");
}

#[tokio::test]
async fn approval_request_carries_target_rule_and_purpose() {
    let prompt = Arc::new(CapturingPrompt::new(PromptAnswer::Approved));
    let dir = std::env::temp_dir().join(format!("marcel-gate-test-{}", uuid::Uuid::new_v4()));
    let mut app_settings = AppSettings::default();
    app_settings.agent_mode_settings.confirm_each_command = false;
    let gate = McpApprovalGate::with_prompt(JsonStore::new(&dir, app_settings, None), prompt.clone());
    let target = ApprovalTarget { username: "deploy".into(), host: "prod.example.com".into() };

    gate.check_command("systemctl restart nginx", Some(&target), Some("重启 nginx 以加载新配置"))
        .await
        .expect("批准后应放行");

    let req = prompt.last();
    assert!(req.reason.contains("系统级命令"));
    assert!(!req.reason.contains("（规则："), "规则名应单独传，不拼进原因");
    assert_eq!(req.rule_title.as_deref(), Some("系统级命令"));
    assert_eq!(req.target.as_ref().unwrap().label(), "deploy@prod.example.com");
    assert_eq!(req.purpose.as_deref(), Some("重启 nginx 以加载新配置"));
}

#[test]
fn protected_path_verdict_carries_rule_title() {
    let Verdict::NeedsApproval(why) =
        protected_path_verdict(Disposition::ForceApproval, &AgentMode::Agent, &agent_settings())
    else {
        panic!("ForceApproval 在 Agent 模式下应需审批");
    };
    assert_eq!(why.rule_title.as_deref(), Some("受保护路径"));
}
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cd src-tauri && cargo test --lib approval_gate::tests`
Expected: 编译失败（`ApprovalTarget` / `ApprovalRequest` 不存在，`ask` 参数不匹配）。

- [ ] **Step 3: 在 `approval_gate.rs` 实现数据模型与 trait**

替换 `Verdict` / `PromptAnswer` 之后的相关定义：

```rust
/// 审批时展示的执行目标（不含端口）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ApprovalTarget {
    pub username: String,
    pub host: String,
}

impl ApprovalTarget {
    /// `username@host`，刻意不含端口。
    pub(crate) fn label(&self) -> String {
        format!("{}@{}", self.username, self.host)
    }
}

/// 一次审批要展示的全部信息。
#[derive(Debug, Clone)]
pub(crate) struct ApprovalRequest {
    pub command: String,
    pub reason: String,
    pub rule_title: Option<String>,
    pub target: Option<ApprovalTarget>,
    pub purpose: Option<String>,
}

/// `NeedsApproval` 的理由与规则名分开携带：页面把原因和「规则：」分两行排版。
#[derive(Debug)]
pub(crate) struct ApprovalReason {
    pub reason: String,
    pub rule_title: Option<String>,
}

pub(crate) enum Verdict {
    Allow,
    Deny(String),
    NeedsApproval(ApprovalReason),
}

#[async_trait]
pub(crate) trait ApprovalPrompt: Send + Sync {
    async fn ask(&self, request: ApprovalRequest) -> PromptAnswer;
}
```

`command_verdict` 的 `NeedsApproval` 分支改为：

```rust
Verdict::NeedsApproval(ApprovalReason {
    reason: decision.reason.clone(),
    rule_title: decision.rule_title.clone(),
})
```

`protected_path_verdict` 的 `NeedsApproval` 分支改为：

```rust
Verdict::NeedsApproval(ApprovalReason {
    reason: "操作会改动受保护路径".to_string(),
    rule_title: Some("受保护路径".to_string()),
})
```

`McpApprovalGate::check_command` / `check_remote_path` 改为接收 `target`（和 `purpose`），构造 `ApprovalRequest` 后调用 `self.prompt.ask(request).await`；拒绝 / 不可用的错误文案仍用 `why.reason`。

同步改测试里的既有实现：`ScriptedPrompt::ask` 的参数改为 `_request: ApprovalRequest`；所有 `gate.check_command("…")` 调用补上 `None, None`（`check_remote_path` 补 `None`）。

- [ ] **Step 4: 在 `external_executor.rs` 写失败测试**

在 `mod tests` 加一个记录型 prompt 与两个测试（`external_executor.rs` 顶部没有 `async_trait`，用全路径宏）：

```rust
use crate::mcp_server::approval_gate::{ApprovalPrompt, ApprovalRequest, PromptAnswer};

struct RecordingPrompt(Arc<std::sync::Mutex<Vec<ApprovalRequest>>>);

#[async_trait::async_trait]
impl ApprovalPrompt for RecordingPrompt {
    async fn ask(&self, request: ApprovalRequest) -> PromptAnswer {
        self.0.lock().unwrap().push(request);
        PromptAnswer::Approved
    }
}

async fn executor_with_recording_gate() -> (ExternalExecutor, String, Arc<std::sync::Mutex<Vec<ApprovalRequest>>>) {
    let ssh = crate::SshManager::new();
    let dir = std::env::temp_dir().join(format!("marcel-exec-gate-{}", uuid::Uuid::new_v4()));
    let exec_mgr = Arc::new(
        CommandExecutionManager::new(ssh.clone(), dir.join("jobs_temp"), dir.join("ledger.jsonl")).await,
    );
    let store = JsonStore::new(&dir, ConnectionStore::new(), None);
    let executor = ExternalExecutor::new(store, exec_mgr, Arc::new(ssh));
    let id = executor
        .create_connection("prod", "prod.example.com", 2222, "deploy", "password", Some("pw"), None, None)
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
```

- [ ] **Step 5: 运行测试确认失败**

Run: `cd src-tauri && cargo test --lib external_executor::tests`
Expected: 编译失败（`check_command` 仍是旧签名）。

- [ ] **Step 6: 实现 `external_executor.rs` 的目标反查与透传**

加私有辅助：

```rust
/// 按连接反查审批要展示的目标（best-effort：查不到返回 `None`，不影响审批）。
async fn approval_target(&self, connection_id: &str) -> Option<ApprovalTarget> {
    self.saved_connection(connection_id)
        .await
        .ok()
        .map(|conn| ApprovalTarget { username: conn.username, host: conn.host })
}
```

把 `pub async fn check_command(&self, command: &str)` 改为：

```rust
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
```

新增私有：

```rust
async fn check_remote_path(&self, connection_id: &str, remote_path: &str) -> Result<(), AppError> {
    if let Some(gate) = &self.approval_gate {
        let target = self.approval_target(connection_id).await;
        gate.check_remote_path(remote_path, target.as_ref()).await?;
    }
    Ok(())
}
```

把 `sftp_upload` / `sftp_download` / `sftp_delete` 里的 `gate.check_remote_path(remote_path).await?` 三处替换为 `self.check_remote_path(connection_id, remote_path).await?`。

- [ ] **Step 7: 在 `tools.rs` 写失败测试并加参数**

在 `mod tests` 加：

```rust
#[test]
fn ssh_execute_description_is_optional() {
    let schema = ToolRegistry::ssh_execute_schema();
    assert!(schema["inputSchema"]["properties"]["description"].is_object());
    let required = schema["inputSchema"]["required"].as_array().unwrap();
    assert!(!required.contains(&json!("description")), "description 必须可选");
}
```

Run: `cd src-tauri && cargo test --lib tools::tests::ssh_execute_description_is_optional`
Expected: FAIL（`properties.description` 为 null）。

在 `ssh_execute_schema()` 的 `properties` 里、`timeout_ms` 之后加：

```json
"description": {
    "type": "string",
    "description": "可选。一句话说明这条命令要做什么、为什么（会显示在审批窗口的「Agent 自述」里，帮你向用户交代目的）"
}
```

`call_ssh_execute` 在读完 `command` 后加：

```rust
let description = arguments.get("description").and_then(|v| v.as_str());
```

并把闸门调用改为：

```rust
self.executor
    .check_command(connection_id, command, description)
    .await
    .map_err(map_app_error)?;
```

- [ ] **Step 8: 更新 `approval_web/mod.rs`**

- `use crate::mcp_server::approval_gate::{ApprovalPrompt, ApprovalRequest, PromptAnswer};`
- `Pending { request: ApprovalRequest, answer: oneshot::Sender<PromptAnswer> }`
- `register(&self, request: ApprovalRequest)` 把整个 `request` 存进 `Pending`。
- `get_detail` 返回：

```rust
Json(serde_json::json!({
    "command": p.request.command,
    "reason": p.request.reason,
    "rule": p.request.rule_title,
    "target": p.request.target.as_ref().map(|t| t.label()),
    "purpose": p.request.purpose,
    "segments": crate::command_exec::segments::split_command_segments(&p.request.command),
}))
```

- `WebApprovalPrompt::ask(&self, request: ApprovalRequest)`：删掉 `register(command, reason)` 的旧调用，改为 `self.server.register(request)`。

- 测试模块加导入与辅助，并更新所有 `register(...)` / `ask(...)` 调用：

```rust
use crate::mcp_server::approval_gate::{ApprovalRequest, ApprovalTarget};

fn request(command: &str, reason: &str) -> ApprovalRequest {
    ApprovalRequest {
        command: command.into(),
        reason: reason.into(),
        rule_title: None,
        target: None,
        purpose: None,
    }
}
```

`detail_returns_command_reason_and_segments` 改为登记一条带全部字段的请求，并断言：

```rust
assert_eq!(body["rule"], "系统级命令");
assert_eq!(body["target"], "deploy@prod.example.com");
assert_eq!(body["purpose"], "验证拼接");
```

- [ ] **Step 9: 运行 Rust 测试**

Run: `cd src-tauri && cargo test --lib mcp_server`
Expected: PASS（含 `approval_gate`、`external_executor`、`tools`、`approval_web` 的新测试）。

- [ ] **Step 10: 更新 `docs/mcp-server.md`**

在 `ssh_execute` 参数表 `timeout_ms` 之后加一行：

```markdown
| `description` | string | | 命令目的（一句话，会显示在审批窗口的「Agent 自述」里） |
```

---

### Task 2: 审批页排版与命令框内滚动

**Files:**
- Modify: `src-tauri/src/mcp_server/approval_web/page.html`
- Modify: `src-tauri/src/mcp_server/approval_web/mod.rs`（页面静态断言）

**Interfaces:**
- Consumes: `/detail` 的 `target` / `purpose` / `rule` 字段（Task 1 产出）。
- Produces: 页面元素 `#target`、`#purpose`、`#purpose-text`、`#reason-wrap`、`#reason`、`#rule-wrap`、`#rule-text`；命令框 `.cmd` 自己滚动。

- [ ] **Step 1: 在 `approval_web/mod.rs` 写失败断言**

在 `page_uses_detail_endpoint_and_text_content` 后追加：

```rust
#[test]
fn page_shows_target_purpose_and_rule() {
    for id in ["target", "purpose", "purpose-text", "rule-wrap", "rule-text"] {
        assert!(PAGE_HTML.contains(&format!(r#"id="{id}""#)), "缺少 #{id}");
    }
    assert!(PAGE_HTML.contains("max-height"), "命令框需要限高");
    assert!(PAGE_HTML.contains("overflow: auto"), "命令框需要自己滚动");
    assert!(!PAGE_HTML.contains("innerHTML"), "禁止 innerHTML");
}
```

Run: `cd src-tauri && cargo test --lib approval_web::tests::page_shows_target_purpose_and_rule`
Expected: FAIL（缺少 `#target` 等）。

- [ ] **Step 2: 改 `page.html` 的结构**

把 `.body` 内容改为（保留原有 `.cmd` 内部结构、`#status`、页脚不变）：

```html
<div class="body">
  <div id="target" class="target" hidden></div>

  <div class="cmd">…原有 $ / segments 内容…</div>

  <div id="purpose" class="meta" hidden>
    <span class="meta-key">Agent 自述：</span><span id="purpose-text"></span>
  </div>

  <div id="reason-wrap" class="meta reason-line" hidden>
    <span class="meta-icon" aria-hidden="true">⚠</span><span id="reason" class="reason"></span>
  </div>

  <div id="rule-wrap" class="meta rule-line" hidden>
    <span class="meta-key">规则：</span><span id="rule-text"></span>
  </div>

  <div id="status" class="status" role="status" aria-live="polite"></div>
</div>
```

- [ ] **Step 3: 改 CSS**

`.body` 改为限高、不整窗滚：

```css
.body {
  flex: 1;
  min-height: 0;
  overflow: hidden;
  padding: 16px 20px;
  display: flex;
  flex-direction: column;
  gap: 12px;
}
```

`.cmd` 加限高与内滚（保留原有背景 / 边框 / 圆角）：

```css
.cmd {
  flex: 0 1 auto;
  max-height: 45vh;
  overflow: auto;
  padding: 10px 12px;
  background: var(--sunken);
  border: 1px solid var(--edge);
  border-radius: 8px;
}
```

新增（可删除不再使用的 `.label`）：

```css
.target { color: var(--fg-2); font-size: 12px; line-height: 18px; }
.target strong { color: #fbbf24; font-weight: 600; }
.meta { display: flex; align-items: flex-start; gap: 6px; font-size: 12px; line-height: 18px; }
.meta-key { flex-shrink: 0; color: var(--fg-3); }
.meta-icon { flex-shrink: 0; color: #fbbf24; }
.reason-line { color: var(--fg); }
.rule-line { color: var(--fg-2); }
```

- [ ] **Step 4: 改 JS `load()`**

把原来的 `$('#reason').textContent = detail.reason || '（无）';` 替换为：

```js
var target = (detail.target || '').trim();
var targetEl = $('#target');
if (target) {
  targetEl.textContent = '';
  targetEl.append('在 ');
  var host = document.createElement('strong');
  host.textContent = target;
  targetEl.append(host);
  targetEl.append(' 上执行');
  targetEl.hidden = false;
} else {
  targetEl.hidden = true;
}

var purpose = (detail.purpose || '').trim();
$('#purpose-text').textContent = purpose;
$('#purpose').hidden = !purpose;

var reason = (detail.reason || '').trim();
$('#reason').textContent = reason;
$('#reason-wrap').hidden = !reason;

var rule = (detail.rule || '').trim();
$('#rule-text').textContent = rule;
$('#rule-wrap').hidden = !rule;
```

- [ ] **Step 5: 运行页面测试**

Run: `cd src-tauri && cargo test --lib approval_web::tests`
Expected: PASS。

- [ ] **Step 6: 跑完整后端测试**

Run: `cd src-tauri && cargo test --lib`
Expected: PASS，无新增失败。

- [ ] **Step 7: 人工确认页面（有桌面会话时）**

启动 MCP server 后触发一次需审批命令，确认：目标行无端口；长命令只在命令框内滚；下方依次是「Agent 自述」「原因」「规则」。

---

## Self-Review

- **Spec coverage:** 目标行无端口 → Task 1 `ApprovalTarget::label` + Task 2 `#target`；命令框内滚 → Task 2 CSS；`description` 可选 → Task 1 schema / 调用 / 文档；下方「自述 + 原因 + 规则」→ Task 1 detail 字段 + Task 2 DOM。SFTP 目标 → Task 1 `check_remote_path`。
- **Step scan:** 每个测试步骤给出断言；每个实现步骤给出签名与关键片段；无「TBD / 处理边界」空话。
- **Type consistency:** `ApprovalRequest` / `ApprovalTarget` / `ApprovalReason` / `check_command` / `check_remote_path` / `register` 在任务间名称与签名一致。
- **Review Focus:** 连接查不到有 `unknown_connection_still_asks_without_target`；`description` 缺失有 schema 可选测试；注入由「禁止 innerHTML」断言覆盖；超长命令由 `max-height` + `overflow:auto` 断言覆盖；空行隐藏由 JS 分支覆盖。
- **Proportion:** 计划只列签名、断言与关键 DOM/CSS，不转录函数体。
