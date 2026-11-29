# MCP 无头审批弹窗（Windows 首期）实现计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 在 Windows 上给 MCP 无头模式换掉 Win32 TaskDialog，改用「tao/wry WebView 窗口 + 系统浏览器兜底」的审批弹窗，统一回调一个每进程一个的 loopback HTTP 审批服务。

**Architecture:** `ApprovalServer`（axum，`127.0.0.1:0`，惰性启动）持有 `id → (command, reason, oneshot)` 的 pending 表并暴露三个端点；`WebApprovalPrompt` 实现现有 `ApprovalPrompt`，串行地展示审批（`tokio::sync::Mutex`），先开 WebView 窗口、失败退浏览器、再失败返回 `Unavailable`（拦截）。

**Tech Stack:** Rust、axum 0.8、tokio、tao 0.34、wry 0.54、tauri-plugin-opener（均已在 `Cargo.lock` 里）。

**Spec:** `docs/superpowers/specs/2026-11-29-mcp-approval-webview-design.md`

## Global Constraints

- **仅 Windows**（本期）。非 Windows 维持 `NoPrompt`；`approval_web` 模块整体 `#[cfg(windows)]`。
- 审批服务**只绑 `127.0.0.1`**，端口由系统分配（bind `127.0.0.1:0`）。
- pending id 是一次性能力令牌：直接用 `http_transport::generate_token()`（两个 UUIDv4 拼接，64 hex）。
- **命令 / 原因正文绝不出现在 URL、日志**；只经 `GET /approve/{id}/detail` 返回。
- **无超时**：一直等用户回答；关窗 / 通道丢弃按拒绝处理。
- 进程内**同一时刻只展示一个**审批窗口，其余排队。
- 服务**惰性启动**：从不审批的进程不占端口。
- 审批页**不加载任何外部资源**（无 CDN、无外链字体、无 `<script src>`），只用系统字体栈。
- 每进程独立，不做跨进程共享；MCP transport 端口（8765）与审批端口互不相干。
- **提交由用户手动执行**：各任务末尾的 `git commit` 步骤只列出要提交的内容，执行者不要自动 commit。

## Review Focus

1. 同一进程两个 agent 并发要审批 → 一次只弹一个，第二个排队且最终拿到**自己的**答案（顺序不能串）。
2. 用户直接关窗不回答 → 必须按**拒绝**处理，既不能放行也不能永久挂住。
3. WebView 与浏览器都打不开（无桌面会话等）→ 必须 `Unavailable` 被拦截，**绝不静默放行**。
4. 同一个 id 被 POST 两次 / 猜一个 id → 第一次生效，之后 404，不能重复解同一通道。
5. 命令正文里带 HTML / `<script>` → 页面必须原样显示、**不执行**（只用 `textContent`）。

---

### Task 1: `PromptAnswer::Rejected` 携带拒绝理由

**Files:**
- Modify: `src-tauri/src/mcp_server/approval_gate.rs`（`PromptAnswer`、`WindowsDialogPrompt` 映射、`check_command` / `check_remote_path` 的错误文案、`ScriptedPrompt`、测试）

**Interfaces:**
- Produces: `pub(crate) enum PromptAnswer { Approved, Rejected(Option<String>), Unavailable }`，派生 `Debug, Clone, PartialEq, Eq`（**去掉 `Copy`**）。`None` = 用户没说理由。
- Produces: 拒绝时的 `AppError::Agent` 文案含用户理由（若给了）。

- [ ] **Step 1: 写失败测试**

在 `approval_gate.rs` 的 `mod tests` 里新增：

```rust
#[tokio::test]
async fn reject_reason_is_forwarded_in_error() {
    let gate = gate_with(PromptAnswer::Rejected(Some("先别动 nginx".into()))).await;
    let err = gate
        .check_command("systemctl restart nginx")
        .await
        .expect_err("用户拒绝必须拦截");
    assert!(
        err.to_string().contains("先别动 nginx"),
        "拒绝理由要回传给调用方: {}",
        err
    );
}
```

同时把既有测试里的 `PromptAnswer::Rejected` 改成 `PromptAnswer::Rejected(None)`（`gate_with` 调用处共两处）。

- [ ] **Step 2: 跑测试确认失败**

Run: `cd src-tauri && cargo test --locked reject_reason_is_forwarded_in_error`
Expected: 编译失败（`Rejected` 不接受参数 / `PromptAnswer` 不可 Copy）。

- [ ] **Step 3: 改枚举与映射**

- `PromptAnswer` 去 `Copy`、加 `Clone`，`Rejected` 变 `Rejected(Option<String>)`。
- `WindowsDialogPrompt::ask`（此时仍存在）：`Ok(Some(false)) => Rejected(None)`、`Err(_) => Rejected(None)`。
- `ScriptedPrompt` 的 `#[derive(Clone, Copy)]` 改 `#[derive(Clone)]`，`ask` 返回 `self.0.clone()`。
- `check_command`：`PromptAnswer::Rejected(user_reason)` 分支把理由拼进错误：
  `format!("命令被用户拒绝：{reason}{}", user_reason.map(|r| format!("；用户说明：{r}")).unwrap_or_default())`。
- `check_remote_path` 同构处理。
- `Unavailable` 文案从「当前平台无审批弹窗」改为「当前环境无法弹出审批窗口（例如没有桌面会话）」，并把 `check_command_rejects_when_no_prompt_available` 的断言改为 `contains("无法弹出审批窗口")`。

- [ ] **Step 4: 跑测试确认通过**

Run: `cd src-tauri && cargo test --locked mcp_server::approval_gate`
Expected: 全绿。

- [ ] **Step 5: 提交**

```bash
git add src-tauri/src/mcp_server/approval_gate.rs
git commit -m "feat: MCP 审批拒绝理由回传给调用方"
```

---

### Task 2: 审批页（自包含 HTML）

**Files:**
- Create: `src-tauri/src/mcp_server/approval_web/page.html`
- Create: `src-tauri/src/mcp_server/approval_web/mod.rs`（本期只有 `PAGE_HTML` 常量与测试）
- Modify: `src-tauri/src/mcp_server/mod.rs`（注册 `#[cfg(windows)] pub mod approval_web;`）

**Interfaces:**
- Produces: `pub(crate) const PAGE_HTML: &str = include_str!("page.html");`（Task 3 的路由消费；Task 2 阶段标 `#[allow(dead_code)]`）。

**页面契约**（与 `src/components/agent/ApprovalDialog.tsx` 观感对齐）：
- 结构：标题「需要操作批准」、`$` 命令块（`<pre id="command">`）、原因（`<div id="reason">`）、底部一行：拒绝理由输入（`<input id="reject-reason">`）+ `拒绝`（`<button id="reject">`）+ `批准`（`<button id="approve">`）。
- 令牌：从 `src/styles/globals.css` 抄同值——zinc 面 4 层、`--color-fg*`、indigo 主色 `#6c78e6`、`--font-sans` 同一字体栈、`--shadow-overlay`、字号 11/12/13/14/16px；玻璃面板用 `background: color-mix(in oklab, #27272a 84%, transparent)` + `backdrop-filter` + 顶部 1px 高光。默认深色，`@media (prefers-color-scheme: light)` 给浅色覆盖（字段底改实色）。
- 行为：`location.pathname` 取 id；`fetch('/approve/' + id + '/detail')` → 用 `textContent` 填充；`批准` → `POST {approved:true}`；`拒绝` → `POST {approved:false, reason}`；提交后把正文换成「已批准 / 已拒绝，可关闭窗口」并禁用按钮；`404` 时显示「该审批已处理」。
- 键盘：`Enter` = 批准（输入框内 Enter = 拒绝并提交理由）；**不绑定 Esc**（关窗 = 拒绝，避免一按 Esc 就误拒）。
- **禁止** `<link>`、`<script src>`、任何 `http(s)://` 外链。

- [ ] **Step 1: 写失败测试**

在 `approval_web/mod.rs`：

```rust
#[cfg(test)]
mod tests {
    use super::PAGE_HTML;

    #[test]
    fn page_uses_detail_endpoint_and_text_content() {
        assert!(PAGE_HTML.contains("/detail"), "页面必须从 detail 端点取正文");
        assert!(PAGE_HTML.contains("textContent"), "正文必须用 textContent 渲染");
        assert!(!PAGE_HTML.contains("innerHTML"), "禁止 innerHTML（防命令正文注入）");
        assert!(PAGE_HTML.contains(r#"id="approve""#), "缺少批准按钮");
        assert!(PAGE_HTML.contains(r#"id="reject""#), "缺少拒绝按钮");
        assert!(PAGE_HTML.contains(r#"id="reject-reason""#), "缺少拒绝理由输入框");
    }

    #[test]
    fn page_loads_no_external_resources() {
        assert!(!PAGE_HTML.contains("<link"), "不得外链样式/字体");
        assert!(!PAGE_HTML.contains("<script src"), "不得外链脚本");
        assert!(!PAGE_HTML.contains("http://") && !PAGE_HTML.contains("https://"), "不得引用绝对地址");
    }
}
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cd src-tauri && cargo test --locked approval_web::tests`
Expected: 失败（文件不存在 / 模块未注册）。

- [ ] **Step 3: 写页面并注册模块**

按上面的页面契约写 `page.html`，`mod.rs` 里 `pub(crate) const PAGE_HTML: &str = include_str!("page.html");`（加 `#[allow(dead_code)]` 与注释「Task 3 起由路由消费」），`mcp_server/mod.rs` 加 `#[cfg(windows)] pub mod approval_web;`。

- [ ] **Step 4: 跑测试确认通过**

Run: `cd src-tauri && cargo test --locked approval_web::tests`
Expected: PASS。

- [ ] **Step 5: 提交**

```bash
git add src-tauri/src/mcp_server/approval_web src-tauri/src/mcp_server/mod.rs
git commit -m "feat: MCP 审批页（与界面内审批同款样式）"
```

---

### Task 3: `ApprovalServer`（pending 表 + 三个端点）

**Files:**
- Modify: `src-tauri/src/mcp_server/approval_web/mod.rs`

**Interfaces:**
- Consumes: `crate::mcp_server::approval_gate::PromptAnswer`、`crate::mcp_server::http_transport::generate_token`。
- Produces:
  - `pub(crate) struct ApprovalServer`（`Clone`，内部 `Arc`）
  - `pub(crate) fn new() -> Self`
  - `pub(crate) async fn ensure_started(&self) -> Result<u16, String>`（首次调用 bind `127.0.0.1:0` 并 `tokio::spawn` axum；`tokio::sync::OnceCell<u16>` 保证只起一次）
  - `pub(crate) fn register(&self, command: &str, reason: &str) -> (String, tokio::sync::oneshot::Receiver<PromptAnswer>)`
  - `pub(crate) fn resolve(&self, id: &str, answer: PromptAnswer) -> bool`（幂等：取走即返回 `true`，已处理/不存在返回 `false`）
  - `pub(crate) fn page_url(port: u16, id: &str) -> String`（`http://127.0.0.1:{port}/approve/{id}`）

- 路由（axum 0.8 路径语法 `{id}`）：
  - `GET /approve/{id}` → `PAGE_HTML`；id 不在表里 → 404 JSON `{"error":"gone"}`。
  - `GET /approve/{id}/detail` → `{"command": .., "reason": ..}`；不在表里 → 404。
  - `POST /approve/{id}`（`Json<{approved: bool, reason: Option<String>}>`）→ `resolve`；成功 200 `{"ok":true}`，不在表里 404。
- 服务日志只记 `[MCP approval] 已启动 127.0.0.1:{port}` / 解析结果，**不记命令正文与 id**。

> 页面对已处理 id 的 GET 返回 404 是设计如此：页面会在提交后自己切到「已处理」，不依赖重载。

- [ ] **Step 1: 写失败测试**

在 `approval_web/mod.rs` 的 `mod tests` 追加（`reqwest` 是桌面依赖，已可用）：

```rust
async fn started() -> (ApprovalServer, u16) {
    let server = ApprovalServer::new();
    let port = server.ensure_started().await.expect("审批服务要能起在回环地址上");
    (server, port)
}

#[tokio::test]
async fn detail_returns_command_and_reason() {
    let (server, port) = started().await;
    let (id, _rx) = server.register("rm -rf /tmp/x", "命中规则：递归删除");
    let body: serde_json::Value = reqwest::get(format!(
        "http://127.0.0.1:{port}/approve/{id}/detail"
    ))
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(body["command"], "rm -rf /tmp/x");
    assert_eq!(body["reason"], "命中规则：递归删除");
}

#[tokio::test]
async fn post_approve_resolves_the_waiter() {
    let (server, port) = started().await;
    let (id, rx) = server.register("ls", "测试");
    let resp = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/approve/{id}"))
        .json(&serde_json::json!({ "approved": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(rx.await.unwrap(), PromptAnswer::Approved);
}

#[tokio::test]
async fn post_reject_carries_reason() {
    let (server, port) = started().await;
    let (id, rx) = server.register("ls", "测试");
    reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/approve/{id}"))
        .json(&serde_json::json!({ "approved": false, "reason": " 先别动 " }))
        .send()
        .await
        .unwrap();
    assert_eq!(rx.await.unwrap(), PromptAnswer::Rejected(Some("先别动".into())));
}

#[tokio::test]
async fn second_post_and_unknown_id_are_404() {
    let (server, port) = started().await;
    let (id, rx) = server.register("ls", "测试");
    let client = reqwest::Client::new();
    let url = format!("http://127.0.0.1:{port}/approve/{id}");
    assert_eq!(client.post(&url).json(&serde_json::json!({"approved": true})).send().await.unwrap().status(), 200);
    let _ = rx.await;
    assert_eq!(client.post(&url).json(&serde_json::json!({"approved": true})).send().await.unwrap().status(), 404);
    assert_eq!(client.get(&url).send().await.unwrap().status(), 404);
    assert_eq!(client.get(format!("http://127.0.0.1:{port}/approve/nope")).send().await.unwrap().status(), 404);
}
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cd src-tauri && cargo test --locked approval_web::tests`
Expected: 编译失败（`ApprovalServer` 不存在）。

- [ ] **Step 3: 实现服务**

`Pending { command, reason, answer: oneshot::Sender<PromptAnswer> }`；`Inner { pending: parking_lot::Mutex<HashMap<String, Pending>>, port: tokio::sync::OnceCell<u16> }`。
`resolve` 在锁内 `remove` 再 `send`（不持锁 `await`）。`register` 用 `generate_token()` 生成 id。
axum 路由按上面契约接，state 用 `#[derive(Clone)] struct HttpState { inner: Arc<Inner> }`。
POST 的 `reason` 入口 `trim`，空白归一为 `None`（与 `ApprovalAnswer::rejected` 同口径）。

- [ ] **Step 4: 跑测试确认通过**

Run: `cd src-tauri && cargo test --locked approval_web::tests`
Expected: 全绿。

- [ ] **Step 5: 提交**

```bash
git add src-tauri/src/mcp_server/approval_web/mod.rs
git commit -m "feat: MCP 审批 loopback HTTP 服务与端点"
```

---

### Task 4: WebView 窗口（tao + wry）

**Files:**
- Create: `src-tauri/src/mcp_server/approval_web/window.rs`
- Modify: `src-tauri/src/mcp_server/approval_web/mod.rs`（加 `mod window;`、两个 trait）
- Modify: `src-tauri/Cargo.toml`（`[target.'cfg(windows)'.dependencies]` 加 `tao = "0.34"`、`wry = "0.54"`）

**Interfaces:**
- Produces:
  - `pub(crate) trait OpenWindow: Send + Sync { fn close(&self); }`
  - `pub(crate) trait ApprovalWindow: Send + Sync { fn open(&self, url: String, on_closed: Box<dyn FnOnce() + Send>) -> Option<Box<dyn OpenWindow>>; }`
  - `pub(crate) struct WebViewWindow;`（impl `ApprovalWindow`；`open` 立刻返回，窗口在独立线程里）

**实现要点**（Windows 上 tao 允许任意线程建事件循环；wry/tao 各自会做 COM 初始化，无需手工调用）：
- `open` 里 `std::thread::spawn`：`EventLoopBuilder::new()` + `EventLoopBuilderExtWindows::with_any_thread(true)` + `build()`。
- `WindowBuilder::new().with_title("Marcel SSH").with_inner_size([560.0, 480.0]).with_resizable(false).with_always_on_top(true).build(&event_loop)`；居中到主显示器；`window.set_focus()`。
- `WebViewBuilder::new().with_url(url).with_background_color((24, 24, 27, 255)).build_as_child(&window)`。
- 创建成功/失败经 `std::sync::mpsc` 回传给 `open`（阻塞最多 5 秒）：失败返回 `None`，成功返回 `Some(Box::new(ThreadWindow { close_tx }))`。
- 线程内再起一个转发线程：等 `close_rx` 收到关闭信号 → `event_loop.create_proxy().send_event(())`。
- `run_return`：`WindowEvent::CloseRequested` → 调用 `on_closed`（`Option<FnOnce>` 取走，只调一次）并 `ControlFlow::Exit`；`Event::UserEvent(())` → `Exit`；其余 `ControlFlow::Wait`。
- 退出后先 drop webview 再 drop window。

- [ ] **Step 1: 加依赖**

`Cargo.toml` 的 `[target.'cfg(windows)'.dependencies]` 段追加两行（wry/tao 已在 `Cargo.lock`，用默认 feature；`--locked` 要求锁文件同步，见 Step 4）。

- [ ] **Step 2: 写手动验证测试（`#[ignore]`）**

`window.rs` 末尾：

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp_server::approval_web::ApprovalServer;

    /// 手动：`cargo test --locked -- --ignored --nocapture window_opens_and_answers`
    /// 会弹一个窗口；点「批准」后断言通道拿到 Approved。
    #[tokio::test]
    #[ignore = "需要桌面会话，手动运行"]
    async fn window_opens_and_answers() {
        let server = ApprovalServer::new();
        let port = server.ensure_started().await.unwrap();
        let (id, rx) = server.register("echo hello", "手动验证");
        let url = ApprovalServer::page_url(port, id);
        let handle = WebViewWindow.open(url, Box::new(|| {}));
        assert!(handle.is_some(), "窗口没开起来");
        let answer = rx.await.unwrap();
        assert_eq!(answer, crate::mcp_server::approval_gate::PromptAnswer::Approved);
    }
}
```

- [ ] **Step 3: 编译**

Run: `cd src-tauri && cargo build --locked`
Expected: 编译通过。

- [ ] **Step 4: 手动验证**

Run: `cd src-tauri && cargo test --locked -- --ignored --nocapture window_opens_and_answers`
Expected: 弹出窗口显示命令与原因；点「批准」→ 测试通过；再跑一次点「拒绝」/ 点 X 关窗 → 分别得到 Rejected。

- [ ] **Step 5: 提交**

```bash
git add src-tauri/Cargo.toml src-tauri/Cargo.lock src-tauri/src/mcp_server/approval_web
git commit -m "feat: MCP 审批 WebView 窗口（tao + wry）"
```

---

### Task 5: `WebApprovalPrompt`（串行 + 兜底 + 接线，删 TaskDialog）

**Files:**
- Modify: `src-tauri/src/mcp_server/approval_web/mod.rs`
- Modify: `src-tauri/src/mcp_server/approval_gate.rs`（`default_prompt`）
- Modify: `src-tauri/src/mcp_server/mod.rs`（去掉 `approval_dialog`）
- Delete: `src-tauri/src/mcp_server/approval_dialog.rs`
- Modify: `src-tauri/Cargo.toml`（删掉 `windows = { ... }` 依赖，它只服务 TaskDialog）

**Interfaces:**
- Produces: `pub(crate) trait BrowserOpener: Send + Sync { fn open(&self, url: &str) -> bool; }`
- Produces: `pub(crate) struct WebApprovalPrompt`，`pub(crate) fn new(server: ApprovalServer, window: Arc<dyn ApprovalWindow>, browser: Arc<dyn BrowserOpener>) -> Self`、`pub(crate) fn production() -> Self`。
- Produces: `SystemBrowser`（`BrowserOpener`），用 `tauri_plugin_opener::open_url(url, None::<&str>).is_ok()`。
- `impl ApprovalPrompt for WebApprovalPrompt`：`ask` 的流程为
  1. `self.serial.lock().await`（串行，持到回答为止）；
  2. `ensure_started()` 失败 → `Unavailable`；
  3. `register()`；`on_closed` 闭包里 `server.resolve(id, Rejected(None))`（幂等，已答过就无副作用）；
  4. `window.open(url, on_closed)`：`Some(h)` 记下 h；`None` → `browser.open(&url)` 为真则无 handle，否则 `resolve(id, Unavailable)` 并返回 `Unavailable`；
  5. `rx.await`（通道异常 → `Unavailable`）；有 handle 时 `h.close()`；
  6. 返回答案。

- [ ] **Step 1: 写失败测试（假窗口 / 假浏览器）**

在 `approval_web/mod.rs` 的测试模块追加：

```rust
struct FakeInner {
    opens: parking_lot::Mutex<Vec<(String, Option<Box<dyn FnOnce() + Send>>)>>,
    tx: tokio::sync::mpsc::UnboundedSender<String>,
    open_ok: bool,
}

#[derive(Clone)]
struct FakeWindow(Arc<FakeInner>);

impl FakeWindow {
    fn new(open_ok: bool) -> (Self, tokio::sync::mpsc::UnboundedReceiver<String>) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        (Self(Arc::new(FakeInner { opens: Default::default(), tx, open_ok })), rx)
    }
    fn count(&self) -> usize { self.0.opens.lock().len() }
    fn close_first(&self) {
        if let Some((_, Some(cb))) = self.0.opens.lock().first_mut().map(|e| (e.0.clone(), e.1.take())) {
            cb();
        }
    }
}

impl ApprovalWindow for FakeWindow {
    fn open(&self, url: String, on_closed: Box<dyn FnOnce() + Send>) -> Option<Box<dyn OpenWindow>> {
        if !self.0.open_ok { return None; }
        self.0.opens.lock().push((url.clone(), Some(on_closed)));
        let _ = self.0.tx.send(url);
        Some(Box::new(NoopWindow))
    }
}
struct NoopWindow;
impl OpenWindow for NoopWindow { fn close(&self) {} }

struct FakeBrowser(Arc<parking_lot::Mutex<Option<String>>>);
impl BrowserOpener for FakeBrowser {
    fn open(&self, url: &str) -> bool { *self.0.lock() = Some(url.to_string()); true }
}
struct DeadBrowser;
impl BrowserOpener for DeadBrowser { fn open(&self, _url: &str) -> bool { false } }

fn prompt(window: Arc<dyn ApprovalWindow>, browser: Arc<dyn BrowserOpener>) -> Arc<WebApprovalPrompt> {
    Arc::new(WebApprovalPrompt::new(ApprovalServer::new(), window, browser))
}

#[tokio::test]
async fn serializes_concurrent_asks() {
    let (fake, mut rx) = FakeWindow::new(true);
    let prompt = prompt(Arc::new(fake.clone()), Arc::new(DeadBrowser));
    let p1 = prompt.clone();
    let t1 = tokio::spawn(async move { p1.ask("cmd1", "r1").await });
    let url1 = rx.recv().await.unwrap();
    let p2 = prompt.clone();
    let t2 = tokio::spawn(async move { p2.ask("cmd2", "r2").await });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(fake.count(), 1, "同一时刻只能有一个审批窗口");
    post_json(&url1, serde_json::json!({"approved": true})).await;
    assert_eq!(t1.await.unwrap(), PromptAnswer::Approved);
    let url2 = rx.recv().await.unwrap();
    post_json(&url2, serde_json::json!({"approved": false, "reason": "不了"})).await;
    assert!(matches!(t2.await.unwrap(), PromptAnswer::Rejected(Some(r)) if r == "不了"));
}

#[tokio::test]
async fn closing_window_without_answer_rejects() {
    let (fake, mut rx) = FakeWindow::new(true);
    let prompt = prompt(Arc::new(fake.clone()), Arc::new(DeadBrowser));
    let p = prompt.clone();
    let t = tokio::spawn(async move { p.ask("cmd", "r").await });
    let _url = rx.recv().await.unwrap();
    fake.close_first();
    assert!(matches!(t.await.unwrap(), PromptAnswer::Rejected(_)));
}

#[tokio::test]
async fn window_failure_falls_back_to_browser_then_resolves() {
    let (fake, _rx) = FakeWindow::new(false);
    let opened = Arc::new(parking_lot::Mutex::new(None));
    let browser = Arc::new(FakeBrowser(opened.clone()));
    let prompt = prompt(Arc::new(fake), browser);
    let p = prompt.clone();
    let t = tokio::spawn(async move { p.ask("cmd", "r").await });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let url = opened.lock().clone().expect("窗口失败时必须退到浏览器");
    post_json(&url, serde_json::json!({"approved": true})).await;
    assert_eq!(t.await.unwrap(), PromptAnswer::Approved);
}

#[tokio::test]
async fn both_display_paths_failing_is_unavailable() {
    let (fake, _rx) = FakeWindow::new(false);
    let prompt = prompt(Arc::new(fake), Arc::new(DeadBrowser));
    assert_eq!(prompt.ask("cmd", "r").await, PromptAnswer::Unavailable);
}
```

`post_json` 是测试内的小工具：从 `url` 里取出 `http://127.0.0.1:{port}` 直接 POST（与 Task 3 的请求写法一致）。

- [ ] **Step 2: 跑测试确认失败**

Run: `cd src-tauri && cargo test --locked approval_web::tests`
Expected: 编译失败（`WebApprovalPrompt`、trait 不存在）。

- [ ] **Step 3: 实现并接线**

实现 `WebApprovalPrompt`（按 Interfaces 的 6 步流程）与 `SystemBrowser`。
`approval_gate.rs` 的 `default_prompt()` 在 `#[cfg(windows)]` 分支改返回 `Arc::new(crate::mcp_server::approval_web::WebApprovalPrompt::production())`；非 Windows 分支不动。
删除 `approval_dialog.rs` 与 `mod.rs` 里的注册；`Cargo.toml` 删掉 `windows` 依赖。

- [ ] **Step 4: 跑测试确认通过**

Run: `cd src-tauri && cargo test --locked`
Expected: 全绿（含既有 gate 测试）。

- [ ] **Step 5: 提交**

```bash
git add -A src-tauri
git commit -m "feat: MCP 审批改为 WebView 弹窗 + 浏览器兜底，移除 TaskDialog"
```

---

### Task 6: 文案与文档同步

**Files:**
- Modify: `src-tauri/src/mcp_server/approval_gate.rs`（模块头注释：「Windows 上弹原生 TaskDialog」→「Windows 上开 WebView 审批窗口」）
- Modify: `src-tauri/src/mcp_server/tools.rs`（两处工具描述）
- Modify: `src-tauri/src/mcp_server/agent_task.rs`（`system_prompt` 里「不会有人来批」）
- Modify: `src-tauri/src/config/settings.rs`（两处 `mcp_permission_mode` 文档注释）
- Modify: `src/components/settings/McpServerSection.tsx`（两处）
- Modify: `docs/mcp-server.md`、`README.md`

**统一口径（Windows）：** 危险命令一律拒绝；需要审批的命令**会弹出审批窗口**请用户确认；当前环境弹不出窗口时（例如没有桌面会话）直接拦截。

具体替换：
- `tools.rs:170`：「需要审批的命令在 MCP 下会被拦截（MCP 无审批弹窗）」→「需要审批的命令会弹出审批窗口由用户确认，弹不出窗口时被拦截」。
- `tools.rs:441`：同上句式。
- `agent_task.rs:450`：「需要人工审批的命令在无头环境下会被拦下（不会有人来批）」→「需要人工审批的命令会弹出审批窗口请人确认；弹不出窗口时会被拦下」。
- `settings.rs` 两处注释：「在无头 MCP 下被拦截」→「在无头 MCP 下弹窗审批，无法弹窗时被拦截」。
- `McpServerSection.tsx:137`：`description` 改为「外部 Agent 的命令与文件操作，按这里选的模式走「安全与审批」的规则。危险命令一律拒绝；需要审批的操作会弹出审批窗口，弹不出来时直接拦截。」
- `McpServerSection.tsx:159`：改为「需要你审批的操作会弹出审批窗口（与界面内审批同款）；当前环境无法弹窗时会被**直接拦截**」。
- `docs/mcp-server.md`「安全模型」段、`README.md:62`：同口径改写。
- **手机端 `MobileMcpServerSection.tsx` 不改**（Android 本期无审批窗口，现文案仍准确）。

- [ ] **Step 1: 逐处替换**

按上面清单改。

- [ ] **Step 2: 验证没有遗留**

Run: `grep -rn "无审批弹窗" src-tauri/src src docs README.md`
Expected: 无输出。

- [ ] **Step 3: 跑测试**

Run: `cd src-tauri && cargo test --locked` 与 `pnpm test`
Expected: 全绿（前端字段一致性测试不受影响）。

- [ ] **Step 4: 提交**

```bash
git add src-tauri/src src docs README.md
git commit -m "docs: MCP 审批弹窗上线后的文案与文档同步"
```

---

## 自检记录

- **Spec 覆盖**：设计文档的「每进程一个惰性服务」→ Task 3；「WebView 主 + 浏览器兜底 + 串行」→ Task 4/5；「拒绝理由回传」→ Task 1；「删除 TaskDialog、非 Windows 不动」→ Task 5；「文案与真实行为一致」→ Task 6。
- **类型一致性**：`PromptAnswer::Rejected(Option<String>)` 在 Task 1 定稿，Task 3/5 的测试与实现按此写；`ApprovalServer::page_url` 是关联函数（Task 3 定义、Task 4 使用）。
- **Review Focus 落点**：1→`serializes_concurrent_asks`；2→`closing_window_without_answer_rejects`；3→`both_display_paths_failing_is_unavailable`；4→`second_post_and_unknown_id_are_404`；5→`page_uses_detail_endpoint_and_text_content`。
