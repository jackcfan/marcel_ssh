//! MCP 无头审批的 Web 通道（Windows）：loopback HTTP 服务 + 自包含审批页 + WebView 弹窗。
//!
//! 设计见 `docs/superpowers/specs/2026-11-29-mcp-approval-webview-design.md`：
//! 每进程一个惰性启动的审批服务，进程内审批串行展示；先开 WebView 窗口，
//! 起不来退系统浏览器，再起不来按「无审批通道」拦截。

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{Html, IntoResponse, Response},
    routing::get,
    Json, Router,
};
use parking_lot::Mutex;
use serde::Deserialize;
use tokio::sync::{oneshot, OnceCell};

use crate::mcp_server::approval_gate::{ApprovalPrompt, ApprovalRequest, PromptAnswer};
use crate::mcp_server::http_transport::generate_token;

/// 审批页（自包含：内联样式与脚本，不加载任何外部资源）。
pub(crate) const PAGE_HTML: &str = include_str!("page.html");

/// 一个已打开的审批窗口；`close` 让窗口线程退出（不算回答）。
pub(crate) trait OpenWindow: Send + Sync {
    fn close(&self);
}

/// 审批窗口的展示端：`open` 必须**立刻返回**（窗口在后台线程里跑）。
///
/// `on_closed` 只在**用户关窗**时调用一次（程序化 `close()` 不调用它）——
/// 关窗按「拒绝」处理，与旧 TaskDialog 语义一致。
pub(crate) trait ApprovalWindow: Send + Sync {
    fn open(&self, url: String, on_closed: Box<dyn FnOnce() + Send>)
        -> Option<Box<dyn OpenWindow>>;
}

mod window;

/// 一条待处理的审批。`answer` 是 `ask` 正在等的那条通道。
struct Pending {
    request: ApprovalRequest,
    answer: oneshot::Sender<PromptAnswer>,
}

struct Inner {
    pending: Mutex<HashMap<String, Pending>>,
    /// 服务端口；`OnceCell` 保证整个进程只起一次（惰性）。
    port: OnceCell<u16>,
}

/// 每进程一个的 loopback 审批服务。
///
/// **只绑 `127.0.0.1`**：审批端点本质是「批准危险命令」的能力，绝不能对局域网开放。
/// pending id 本身是一次性能力令牌（`generate_token`，64 hex），命令正文不进 URL。
#[derive(Clone)]
pub(crate) struct ApprovalServer {
    inner: Arc<Inner>,
}

impl ApprovalServer {
    pub(crate) fn new() -> Self {
        Self {
            inner: Arc::new(Inner {
                pending: Mutex::new(HashMap::new()),
                port: OnceCell::new(),
            }),
        }
    }

    /// 确保服务已启动，返回实际端口。失败由调用方按「无审批通道」处理。
    pub(crate) async fn ensure_started(&self) -> Result<u16, String> {
        let inner = self.inner.clone();
        let port = self
            .inner
            .port
            .get_or_try_init(|| async move {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                    .await
                    .map_err(|e| format!("无法在回环地址启动审批服务：{e}"))?;
                let port = listener
                    .local_addr()
                    .map_err(|e| format!("读取审批服务端口失败：{e}"))?
                    .port();

                let app = Router::new()
                    .route("/approve/{id}", get(get_page).post(post_answer))
                    .route("/approve/{id}/detail", get(get_detail))
                    .with_state(HttpState {
                        inner: inner.clone(),
                    });

                tokio::spawn(async move {
                    if let Err(e) = axum::serve(listener, app).await {
                        log::warn!("[MCP approval] 审批服务异常退出: {e}");
                    }
                });

                log::info!("[MCP approval] 审批服务已启动 127.0.0.1:{port}");
                Ok::<u16, String>(port)
            })
            .await?;
        Ok(*port)
    }

    /// 登记一条待审批项，返回 (一次性 id, 等待答案的通道)。
    pub(crate) fn register(
        &self,
        request: ApprovalRequest,
    ) -> (String, oneshot::Receiver<PromptAnswer>) {
        let id = generate_token();
        let (tx, rx) = oneshot::channel();
        self.inner
            .pending
            .lock()
            .insert(id.clone(), Pending { request, answer: tx });
        (id, rx)
    }

    /// 解析一条待审批项。幂等：已被处理 / 不存在返回 `false`，不会重复解同一通道。
    pub(crate) fn resolve(&self, id: &str, answer: PromptAnswer) -> bool {
        match self.inner.pending.lock().remove(id) {
            Some(pending) => {
                let _ = pending.answer.send(answer);
                true
            }
            None => false,
        }
    }

    pub(crate) fn page_url(port: u16, id: &str) -> String {
        format!("http://127.0.0.1:{port}/approve/{id}")
    }
}

/// 系统浏览器兜底：把同一 URL 交给默认浏览器（WebView 窗口起不来时用）。
pub(crate) trait BrowserOpener: Send + Sync {
    fn open(&self, url: &str) -> bool;
}

pub(crate) struct SystemBrowser;

impl BrowserOpener for SystemBrowser {
    fn open(&self, url: &str) -> bool {
        tauri_plugin_opener::open_url(url, None::<&str>).is_ok()
    }
}

/// MCP 审批的生产实现：loopback 服务 + WebView 窗口（主）+ 系统浏览器（兜底）。
pub(crate) struct WebApprovalPrompt {
    server: ApprovalServer,
    window: Arc<dyn ApprovalWindow>,
    browser: Arc<dyn BrowserOpener>,
    /// 进程内串行：同一时刻只展示一个审批，其余排队（与界面内审批同一原则）。
    serial: tokio::sync::Mutex<()>,
}

impl WebApprovalPrompt {
    pub(crate) fn new(
        server: ApprovalServer,
        window: Arc<dyn ApprovalWindow>,
        browser: Arc<dyn BrowserOpener>,
    ) -> Self {
        Self {
            server,
            window,
            browser,
            serial: tokio::sync::Mutex::new(()),
        }
    }

    /// Windows 生产装配：真窗口 + 系统浏览器。
    pub(crate) fn production() -> Self {
        Self::new(
            ApprovalServer::new(),
            Arc::new(window::WebViewWindow),
            Arc::new(SystemBrowser),
        )
    }
}

#[async_trait]
impl ApprovalPrompt for WebApprovalPrompt {
    async fn ask(&self, request: ApprovalRequest) -> PromptAnswer {
        // 串行：拿到这条通道一直到用户回答为止。
        let _guard = self.serial.lock().await;

        let port = match self.server.ensure_started().await {
            Ok(p) => p,
            Err(e) => {
                log::warn!("[MCP approval] {e}");
                return PromptAnswer::Unavailable;
            }
        };
        let (id, rx) = self.server.register(request);
        let url = ApprovalServer::page_url(port, &id);

        // 用户关窗 = 拒绝。`resolve` 幂等：已经答过时这里什么都不做。
        let server = self.server.clone();
        let close_id = id.clone();
        let on_closed = Box::new(move || {
            server.resolve(&close_id, PromptAnswer::Rejected(None));
        });

        let opened = match self.window.open(url.clone(), on_closed) {
            Some(handle) => Some(handle),
            None => {
                if self.browser.open(&url) {
                    None
                } else {
                    // 两条展示通道都打不开：撤掉 pending 并按「无审批通道」拦截，
                    // 绝不能因为弹不出窗口就静默放行。
                    self.server.resolve(&id, PromptAnswer::Unavailable);
                    return PromptAnswer::Unavailable;
                }
            }
        };

        let answer = match rx.await {
            Ok(a) => a,
            // 通道被丢（服务异常）：按无审批通道处理，宁可拦截。
            Err(_) => PromptAnswer::Unavailable,
        };
        if let Some(handle) = opened {
            handle.close();
        }
        answer
    }
}

#[derive(Clone)]
struct HttpState {
    inner: Arc<Inner>,
}

/// `GET /approve/{id}`：审批页。id 已被处理/不存在时 404（页面据此显示「已处理」）。
async fn get_page(State(state): State<HttpState>, Path(id): Path<String>) -> Response {
    if state.inner.pending.lock().contains_key(&id) {
        Html(PAGE_HTML).into_response()
    } else {
        gone()
    }
}

/// `GET /approve/{id}/detail`：命令与原因。正文只走这里，**从不进 URL**。
async fn get_detail(State(state): State<HttpState>, Path(id): Path<String>) -> Response {
    let pending = state.inner.pending.lock();
    match pending.get(&id) {
        Some(p) => Json(serde_json::json!({
            "command": p.request.command,
            "reason": p.request.reason,
            // 规则名与原因分开传：页面把「原因」和「规则：」分两行排版。
            "rule": p.request.rule_title,
            // `username@host`，不含端口；查不到连接时为 null。
            "target": p.request.target.as_ref().map(|t| t.label()),
            "purpose": p.request.purpose,
            // 逐条语句（`;` / 换行切分）；页面只在 >1 条时用它。
            "segments": crate::command_exec::segments::split_command_segments(&p.request.command),
        }))
        .into_response(),
        None => gone(),
    }
}

#[derive(Deserialize)]
struct AnswerBody {
    approved: bool,
    #[serde(default)]
    reason: Option<String>,
}

/// `POST /approve/{id}`：用户答案。第一次生效，之后 404（一次性）。
async fn post_answer(
    State(state): State<HttpState>,
    Path(id): Path<String>,
    Json(body): Json<AnswerBody>,
) -> Response {
    let answer = if body.approved {
        PromptAnswer::Approved
    } else {
        // 与 `ApprovalAnswer::rejected` 同口径：trim 后空串归一成「没填理由」。
        PromptAnswer::Rejected(
            body.reason
                .map(|r| r.trim().to_string())
                .filter(|r| !r.is_empty()),
        )
    };
    let server = ApprovalServer {
        inner: state.inner.clone(),
    };
    if server.resolve(&id, answer) {
        Json(serde_json::json!({ "ok": true })).into_response()
    } else {
        gone()
    }
}

fn gone() -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(serde_json::json!({ "error": "gone" })),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::{ApprovalServer, PAGE_HTML};
    use crate::mcp_server::approval_gate::{ApprovalRequest, ApprovalTarget, PromptAnswer};
    use std::sync::Arc;

    fn request(command: &str, reason: &str) -> ApprovalRequest {
        ApprovalRequest {
            command: command.into(),
            reason: reason.into(),
            rule_title: None,
            target: None,
            purpose: None,
        }
    }

    #[test]
    fn page_uses_detail_endpoint_and_text_content() {
        assert!(
            PAGE_HTML.contains("/detail"),
            "页面必须从 detail 端点取正文"
        );
        assert!(
            PAGE_HTML.contains("textContent"),
            "正文必须用 textContent 渲染"
        );
        assert!(
            !PAGE_HTML.contains("innerHTML"),
            "禁止 innerHTML（防命令正文注入）"
        );
        assert!(PAGE_HTML.contains(r#"id="approve""#), "缺少批准按钮");
        assert!(PAGE_HTML.contains(r#"id="reject""#), "缺少拒绝按钮");
        assert!(
            PAGE_HTML.contains(r#"id="reject-reason""#),
            "缺少拒绝理由输入框"
        );
        assert!(
            PAGE_HTML.contains("sendBeacon"),
            "关页时的放弃信号缺失（浏览器兜底路径会挂住）"
        );
        assert!(
            PAGE_HTML.contains(r#"id="segments""#),
            "缺少逐条编号列表容器"
        );
    }

    #[test]
    fn page_shows_target_purpose_and_rule() {
        for id in ["target", "purpose", "purpose-text", "rule-wrap", "rule-text"] {
            assert!(PAGE_HTML.contains(&format!(r#"id="{id}""#)), "缺少 #{id}");
        }
        assert!(PAGE_HTML.contains("max-height"), "命令框需要限高");
        assert!(PAGE_HTML.contains("overflow: auto"), "命令框需要自己滚动");
        assert!(!PAGE_HTML.contains("innerHTML"), "禁止 innerHTML");
    }

    #[test]
    fn page_loads_no_external_resources() {
        assert!(!PAGE_HTML.contains("<link"), "不得外链样式/字体");
        assert!(!PAGE_HTML.contains("<script src"), "不得外链脚本");
        assert!(
            !PAGE_HTML.contains("http://") && !PAGE_HTML.contains("https://"),
            "不得引用绝对地址"
        );
    }

    // ── 审批服务：pending 表 + 三个端点 ──

    async fn started() -> (ApprovalServer, u16) {
        let server = ApprovalServer::new();
        let port = server
            .ensure_started()
            .await
            .expect("审批服务要能起在回环地址上");
        (server, port)
    }

    #[tokio::test]
    async fn detail_returns_command_reason_and_segments() {
        let (server, port) = started().await;
        let (id, _rx) = server.register(ApprovalRequest {
            command: "echo a; echo b".into(),
            reason: "需要确认".into(),
            rule_title: Some("系统级命令".into()),
            target: Some(ApprovalTarget {
                username: "deploy".into(),
                host: "prod.example.com".into(),
            }),
            purpose: Some("验证拼接".into()),
        });
        let body: serde_json::Value =
            reqwest::get(format!("http://127.0.0.1:{port}/approve/{id}/detail"))
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
        assert_eq!(body["command"], "echo a; echo b");
        assert_eq!(body["reason"], "需要确认");
        assert_eq!(body["rule"], "系统级命令");
        assert_eq!(body["target"], "deploy@prod.example.com");
        assert_eq!(body["purpose"], "验证拼接");
        assert_eq!(body["segments"], serde_json::json!(["echo a", "echo b"]));
    }

    #[tokio::test]
    async fn post_approve_resolves_the_waiter() {
        let (server, port) = started().await;
        let (id, rx) = server.register(request("ls", "测试"));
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
        let (id, rx) = server.register(request("ls", "测试"));
        reqwest::Client::new()
            .post(format!("http://127.0.0.1:{port}/approve/{id}"))
            .json(&serde_json::json!({ "approved": false, "reason": " 先别动 " }))
            .send()
            .await
            .unwrap();
        assert_eq!(
            rx.await.unwrap(),
            PromptAnswer::Rejected(Some("先别动".into()))
        );
    }

    #[tokio::test]
    async fn second_post_and_unknown_id_are_404() {
        let (server, port) = started().await;
        let (id, rx) = server.register(request("ls", "测试"));
        let client = reqwest::Client::new();
        let url = format!("http://127.0.0.1:{port}/approve/{id}");
        assert_eq!(
            client
                .post(&url)
                .json(&serde_json::json!({ "approved": true }))
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
        let _ = rx.await;
        assert_eq!(
            client
                .post(&url)
                .json(&serde_json::json!({ "approved": true }))
                .send()
                .await
                .unwrap()
                .status(),
            404
        );
        assert_eq!(client.get(&url).send().await.unwrap().status(), 404);
        assert_eq!(
            client
                .get(format!("http://127.0.0.1:{port}/approve/nope"))
                .send()
                .await
                .unwrap()
                .status(),
            404
        );
    }

    // ── WebApprovalPrompt：串行 / 关窗即拒 / 浏览器兜底 ──

    use crate::mcp_server::approval_gate::ApprovalPrompt;
    use std::time::Duration;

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
            (
                Self(Arc::new(FakeInner {
                    opens: parking_lot::Mutex::new(Vec::new()),
                    tx,
                    open_ok,
                })),
                rx,
            )
        }

        fn count(&self) -> usize {
            self.0.opens.lock().len()
        }

        fn close_first(&self) {
            let cb = {
                let mut opens = self.0.opens.lock();
                opens.first_mut().and_then(|e| e.1.take())
            };
            if let Some(cb) = cb {
                cb();
            }
        }
    }

    impl super::ApprovalWindow for FakeWindow {
        fn open(
            &self,
            url: String,
            on_closed: Box<dyn FnOnce() + Send>,
        ) -> Option<Box<dyn super::OpenWindow>> {
            if !self.0.open_ok {
                return None;
            }
            self.0.opens.lock().push((url.clone(), Some(on_closed)));
            let _ = self.0.tx.send(url);
            Some(Box::new(NoopWindow))
        }
    }

    struct NoopWindow;
    impl super::OpenWindow for NoopWindow {
        fn close(&self) {}
    }

    struct FakeBrowser(Arc<parking_lot::Mutex<Option<String>>>);
    impl super::BrowserOpener for FakeBrowser {
        fn open(&self, url: &str) -> bool {
            *self.0.lock() = Some(url.to_string());
            true
        }
    }

    struct DeadBrowser;
    impl super::BrowserOpener for DeadBrowser {
        fn open(&self, _url: &str) -> bool {
            false
        }
    }

    fn prompt(
        window: Arc<dyn super::ApprovalWindow>,
        browser: Arc<dyn super::BrowserOpener>,
    ) -> Arc<super::WebApprovalPrompt> {
        Arc::new(super::WebApprovalPrompt::new(
            ApprovalServer::new(),
            window,
            browser,
        ))
    }

    async fn post_json(url: &str, body: serde_json::Value) {
        let resp = reqwest::Client::new()
            .post(url)
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200, "POST 审批答案失败: {url}");
    }

    #[tokio::test]
    async fn serializes_concurrent_asks() {
        let (fake, mut rx) = FakeWindow::new(true);
        let prompt = prompt(Arc::new(fake.clone()), Arc::new(DeadBrowser));

        let p1 = prompt.clone();
        let t1 = tokio::spawn(async move { p1.ask(request("cmd1", "r1")).await });
        let url1 = rx.recv().await.unwrap();

        let p2 = prompt.clone();
        let t2 = tokio::spawn(async move { p2.ask(request("cmd2", "r2")).await });
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(fake.count(), 1, "同一时刻只能有一个审批窗口");

        post_json(&url1, serde_json::json!({ "approved": true })).await;
        assert_eq!(t1.await.unwrap(), PromptAnswer::Approved);

        let url2 = rx.recv().await.unwrap();
        post_json(
            &url2,
            serde_json::json!({ "approved": false, "reason": "不了" }),
        )
        .await;
        assert!(matches!(t2.await.unwrap(), PromptAnswer::Rejected(Some(r)) if r == "不了"));
    }

    #[tokio::test]
    async fn closing_window_without_answer_rejects() {
        let (fake, mut rx) = FakeWindow::new(true);
        let prompt = prompt(Arc::new(fake.clone()), Arc::new(DeadBrowser));
        let p = prompt.clone();
        let t = tokio::spawn(async move { p.ask(request("cmd", "r")).await });
        let _url = rx.recv().await.unwrap();
        fake.close_first();
        assert!(matches!(t.await.unwrap(), PromptAnswer::Rejected(_)));
    }

    #[tokio::test]
    async fn window_failure_falls_back_to_browser_then_resolves() {
        let (fake, _rx) = FakeWindow::new(false);
        let opened = Arc::new(parking_lot::Mutex::new(None));
        let prompt = prompt(Arc::new(fake), Arc::new(FakeBrowser(opened.clone())));
        let p = prompt.clone();
        let t = tokio::spawn(async move { p.ask(request("cmd", "r")).await });
        let url = loop {
            if let Some(u) = opened.lock().clone() {
                break u;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        post_json(&url, serde_json::json!({ "approved": true })).await;
        assert_eq!(t.await.unwrap(), PromptAnswer::Approved);
    }

    #[tokio::test]
    async fn both_display_paths_failing_is_unavailable() {
        let (fake, _rx) = FakeWindow::new(false);
        let prompt = prompt(Arc::new(fake), Arc::new(DeadBrowser));
        assert_eq!(
            prompt.ask(request("cmd", "r")).await,
            PromptAnswer::Unavailable
        );
    }
}
