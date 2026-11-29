//! Windows 上的审批窗口：tao 事件循环 + wry WebView，跑在独立线程里。
//!
//! 无头进程没有 Tauri 的 AppHandle / 窗口管理，所以这里自己起一条线程：
//! 建 tao 事件循环（`with_any_thread`）→ 建窗口 → 把 wry WebView 挂成子窗口 →
//! `run_return` 跑到「用户关窗」或「答案已回、主流程要求关闭」为止。
//!
//! 线程模型：`open` 只在「窗口与 WebView 建好/失败」时阻塞（最多 [`OPEN_TIMEOUT`]），
//! 之后立刻返回；窗口的整个生命周期都在那条线程上，跨线程只通过 channel 与
//! `EventLoopProxy` 通信。

use std::sync::mpsc;
use std::time::Duration;

use tao::dpi::{LogicalSize, PhysicalPosition};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::platform::run_return::EventLoopExtRunReturn;
use tao::platform::windows::EventLoopBuilderExtWindows;
use tao::window::WindowBuilder;
use wry::WebViewBuilder;

use super::{ApprovalWindow, OpenWindow};

/// 窗口创建与会话建立的超时：超过就按「打不开」处理，交给浏览器兜底。
const OPEN_TIMEOUT: Duration = Duration::from_secs(5);

/// 审批窗口宿主。同一时刻只有一个窗口——串行由 `WebApprovalPrompt` 保证。
pub(crate) struct WebViewWindow;

impl ApprovalWindow for WebViewWindow {
    fn open(
        &self,
        url: String,
        on_closed: Box<dyn FnOnce() + Send>,
    ) -> Option<Box<dyn OpenWindow>> {
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();
        let (close_tx, close_rx) = mpsc::channel::<()>();

        std::thread::spawn(move || {
            // tao 允许在非主线程建事件循环；wry/tao 各自会做 COM 初始化（STA）。
            let mut builder = EventLoopBuilder::new();
            builder.with_any_thread(true);
            let mut event_loop = builder.build();
            let proxy = event_loop.create_proxy();

            let window = match WindowBuilder::new()
                // 标题栏保留：告诉用户这个窗口来自 Marcel SSH，也用来拖动。
                .with_title("Marcel SSH · MCP 操作需要批准")
                .with_inner_size(LogicalSize::new(560.0_f64, 480.0_f64))
                .with_resizable(false)
                .with_always_on_top(true)
                .build(&event_loop)
            {
                Ok(w) => w,
                Err(e) => {
                    let _ = ready_tx.send(Err(e.to_string()));
                    return;
                }
            };
            // 标题栏留着，但三个系统按钮去掉：审批只由「批准 / 拒绝」作答。
            strip_caption_buttons(&window);
            center_on_monitor(&window);
            window.set_focus();

            // 必须显式给 WebView 客户区尺寸：`build_as_child` 的默认 bounds 是 0x0，
            // 而 tao 窗口在 WebView 创建之前就已经定好大小、之后不会再收到 WM_SIZE，
            // 结果是 WebView 停在一个很小的默认区块里（页面被挤成小框 + 双滚动条）。
            let inner = window.inner_size();
            let scale = window.scale_factor();
            let bounds = wry::Rect {
                position: wry::dpi::LogicalPosition::new(0.0, 0.0).into(),
                size: wry::dpi::LogicalSize::new(
                    inner.width as f64 / scale,
                    inner.height as f64 / scale,
                )
                .into(),
            };

            let webview = match WebViewBuilder::new()
                .with_url(url)
                .with_bounds(bounds)
                // 与页面深色底同色，避免加载完成前闪一下白。
                .with_background_color((9, 9, 11, 255))
                .build_as_child(&window)
            {
                Ok(v) => v,
                Err(e) => {
                    let _ = ready_tx.send(Err(e.to_string()));
                    return;
                }
            };
            let _ = ready_tx.send(Ok(()));

            // 主流程要求关闭（答案已回）→ 唤醒事件循环退出。
            std::thread::spawn(move || {
                let _ = close_rx.recv();
                let _ = proxy.send_event(());
            });

            // WebView / Window 必须活到事件循环结束：下面 `run_return` 之后再显式
            // 使用它们，编译期就会把它们保活到那一刻；释放顺序是先 WebView 后 Window。
            let mut on_closed = Some(on_closed);

            event_loop.run_return(|event, _, control_flow| {
                *control_flow = ControlFlow::Wait;
                match event {
                    // 用户点 X：按「拒绝」处理（只在这里回调；程序化 close 不回调）。
                    Event::WindowEvent {
                        event: WindowEvent::CloseRequested,
                        ..
                    } => {
                        if let Some(cb) = on_closed.take() {
                            cb();
                        }
                        *control_flow = ControlFlow::Exit;
                    }
                    Event::UserEvent(()) => {
                        *control_flow = ControlFlow::Exit;
                    }
                    _ => {}
                }
            });

            drop(webview);
            drop(window);
        });

        match ready_rx.recv_timeout(OPEN_TIMEOUT) {
            Ok(Ok(())) => Some(Box::new(ThreadWindow { close_tx })),
            Ok(Err(e)) => {
                log::warn!("[MCP approval] 审批窗口创建失败：{e}");
                None
            }
            Err(_) => {
                log::warn!("[MCP approval] 审批窗口创建超时");
                None
            }
        }
    }
}

/// 去掉标题栏上的最小化 / 最大化 / 关闭按钮，同时保留标题文字与拖动。
///
/// `WS_SYSMENU` 一并拿掉：它才是关闭按钮与系统菜单的来源。放弃这次审批仍然可用
/// Alt+F4（`DefWindowProc` 不依赖 `WS_SYSMENU`，照样发 `WM_CLOSE` → 按拒绝处理）。
fn strip_caption_buttons(window: &tao::window::Window) {
    use tao::platform::windows::WindowExtWindows;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongW, SetWindowLongW, SetWindowPos, GWL_STYLE, SWP_FRAMECHANGED, SWP_NOMOVE,
        SWP_NOZORDER, SWP_NOSIZE, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_SYSMENU,
    };

    let hwnd = window.hwnd();
    // SAFETY: hwnd 来自本线程上仍然存活的 tao 窗口，样式位与 SetWindowPos 都是常规调用。
    unsafe {
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        let style = style & !(WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_SYSMENU);
        SetWindowLongW(hwnd, GWL_STYLE, style as i32);
        SetWindowPos(
            hwnd,
            0,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
        );
    }
}

/// 把窗口摆到主显示器中央（外侧尺寸，物理像素）。
fn center_on_monitor(window: &tao::window::Window) {
    let Some(monitor) = window.current_monitor() else {
        return;
    };
    let screen = monitor.size();
    let size = window.outer_size();
    let x = screen.width.saturating_sub(size.width) / 2;
    let y = screen.height.saturating_sub(size.height) / 2;
    window.set_outer_position(PhysicalPosition::new(x as i32, y as i32));
}

/// 一个已打开的窗口；`close` 通过 channel 唤醒窗口线程退出。
struct ThreadWindow {
    close_tx: mpsc::Sender<()>,
}

impl OpenWindow for ThreadWindow {
    fn close(&self) {
        let _ = self.close_tx.send(());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp_server::approval_gate::{ApprovalRequest, PromptAnswer};
    use crate::mcp_server::approval_web::ApprovalServer;
    use std::time::Duration;

    fn request(command: &str, reason: &str) -> ApprovalRequest {
        ApprovalRequest {
            command: command.into(),
            reason: reason.into(),
            rule_title: None,
            target: None,
            purpose: None,
        }
    }

    /// 手动验证：`cargo test -- --ignored --nocapture window_opens_and_answers`
    /// 会弹一个窗口；点「批准」后断言通道拿到 Approved（点「拒绝」/点 X 关窗则 Rejected）。
    #[tokio::test]
    #[ignore = "需要桌面会话，手动运行"]
    async fn window_opens_and_answers() {
        let server = ApprovalServer::new();
        let port = server.ensure_started().await.unwrap();
        let (id, rx) = server.register(request("echo hello", "手动验证"));
        let url = ApprovalServer::page_url(port, &id);
        let handle = WebViewWindow.open(url, Box::new(|| {}));
        assert!(handle.is_some(), "窗口没开起来");
        let answer = rx.await.unwrap();
        assert_eq!(answer, PromptAnswer::Approved);
    }

    /// 自动验证窗口链路：开窗 → 等页面加载 → 自己 POST 批准 → 通道拿到 Approved。
    /// 不需要人点按钮，但同样只在有桌面会话的机器上跑。
    #[tokio::test]
    #[ignore = "需要桌面会话，按需运行"]
    async fn window_opens_and_auto_answers() {
        let server = ApprovalServer::new();
        let port = server.ensure_started().await.unwrap();
        let (id, rx) = server.register(request("echo hello", "自动验证窗口链路"));
        let url = ApprovalServer::page_url(port, &id);
        let handle = WebViewWindow.open(url.clone(), Box::new(|| {}));
        assert!(handle.is_some(), "窗口没开起来");
        tokio::time::sleep(Duration::from_secs(2)).await;
        let resp = reqwest::Client::new()
            .post(&url)
            .json(&serde_json::json!({ "approved": true }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
        assert_eq!(rx.await.unwrap(), PromptAnswer::Approved);
        if let Some(h) = handle {
            h.close();
        }
    }
}
