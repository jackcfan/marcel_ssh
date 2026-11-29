# MCP 无头审批弹窗（Windows 首期）：WebView 主通道 + 浏览器兜底

## 意图与为什么

MCP 无头模式（stdio / HTTP）的审批目前只有 Windows 原生 `TaskDialog`（`approval_dialog.rs`），非 Windows 一律走「无审批通道」拦截。TaskDialog 是系统样式，与 GUI 的 `ApprovalDialog`（`surface-glass` 等 design token）观感不一致——用户看到的是两种截然不同的审批框。

本次把 **Windows** 的审批弹窗换成与 GUI 观感一致的实现：**WebView 窗口为主通道、系统浏览器兜底**，两者统一回调一个 loopback HTTP 审批服务。其他平台本期不动（继续走 `NoPrompt` 拦截），但 `ApprovalPrompt` 抽象与新实现按跨平台设计，后续补平台不再改判定逻辑。

这是一次对 `2026-11-28-mcp-permission-mode-design.md` 里「非目标：不为 MCP 加 GUI 审批弹窗」的明确反转：`ApprovalPrompt` trait 与闸门路由（`NeedsApproval → ask`）都已就位，本次只换 Windows 上 `ApprovalPrompt` 的**实现**，不动判定逻辑。

## 目标 / 非目标 / 反目标

- 目标：
  1. Windows 新增 `WebApprovalPrompt`，替换 `WindowsDialogPrompt`；删除 `approval_dialog.rs`（TaskDialog）。
  2. 弹窗观感与 GUI `ApprovalDialog` 一致：标题「需要操作批准」、`$` 命令块、审批原因、拒绝理由输入、批准 / 拒绝按钮，同一套 design token。
  3. 每进程一个惰性 loopback HTTP 审批服务（`127.0.0.1:0`），进程内所有审批共用；同一时刻最多一个待处理弹窗（**串行**，与 GUI `AgentInteractionManager`「全局最多 1 个」一致）。
  4. 安全边界：审批端点本质是「批准危险命令」的能力——只绑 loopback、每请求一次性随机 token、命令正文不进 URL。
- 非目标：
  - **非 Windows 平台本期不做**（继续 `NoPrompt`；macOS/ Linux 的窗口方案留待后续）。
  - 不改内置 agent 的审批（GUI 交互队列、`AgentInteractionManager` 不动）。
  - 不改 `approval_gate.rs` 的判定（继续复用 `decide_command` / `needs_human_confirmation`）。
  - 不做跨进程共享的审批中心（每进程独立，见下）。
  - 不把完整 GUI（Tauri `run()`）拉进无头模式。
- 反目标（做错即算失败）：
  - 审批服务绑到非 loopback、或鉴权缺失，让局域网内进程能替用户批准。
  - 需要审批的命令在弹窗显示失败时被**静默放行**（必须回退到「无审批通道」拦截）。
  - 命令正文泄漏进 URL / 日志 / 浏览器历史。

## 约束

- 无头进程不持有 `AppHandle`、不跑 Tauri event loop；`main.rs` 的 `--mcp-server` 分支用 `runtime.block_on(run_mcp_server())` 占住主线程。
- `wry 0.54.4` / `tao 0.34.8` 已在 `Cargo.lock`（Tauri 传递依赖），可加为直接依赖。Windows 上 WRY 用 WebView2（Tauri 已在用，机器上已装）。
- `ApprovalPrompt` trait 已存在：`ask(command, reason) -> PromptAnswer{Approved|Rejected|Unavailable}`，无超时、阻塞到回答，`spawn_blocking` 不占 tokio 工作线程。
- Windows 上 tao 事件循环可跑在独立线程（非主线程），不需要把 MCP server 挪走。

## 备选方案（已排除）

1. **浏览器 tab 为主（无 WebView 窗口）**——最快但无真弹窗质感、切窗到浏览器；降级为兜底保留。
2. **原生弹窗（纯 Win32 自定义绘制 / egui / iced）**——能开且无 WebView，但观感要另起一套复刻 GUI 的 design token，两套 UI 会漂移；已与用户确认放弃。
3. **复用 Tauri 起极简窗口**——观感 100% 一致，但要把整个 GUI 拉进无头模式，与「无头」设计冲突，最重；排除。
4. **跨进程共享审批中心 daemon**——stdio 下各进程独立、生命周期对不上，纯增复杂度零收益；排除。

## 选定的做法

### 架构总览

```
每进程一个 ApprovalServer（axum, 127.0.0.1:0, 惰性启动）
  pending 表：id → (command, reason, oneshot::Sender)
  + 串行队列（一次只展示一个）
两个展示端共用它：
  主通道：WRY/tao WebView 窗口  加载 …/approve/<id>
  兜底：  系统浏览器打开同一 URL（WebView 失败时）
```

### 端点

- `GET  /approve/<id>` —— 自包含 HTML 页面（`include_str!` 模板，内联同款 design token）。
- `GET  /approve/<id>/detail` —— `{command, reason}`（命令/原因不进 URL）。
- `POST /approve/<id>` —— `{approved: bool, reason?: string}`，解对应 oneshot。

### 审批流（`WebApprovalPrompt::ask`）

1. 确保 server 已起；登记 pending（id = 随机 128-bit token），入串行队列。
2. 轮到队头：开 WebView 窗口指向 `…/approve/<id>`；失败（无桌面 / 无 WebView / 异常）→ 退回浏览器打开同 URL；再失败 → `Unavailable`。
3. await oneshot：答案 → `Approved` / `Rejected(reason)`；窗口关闭、通道 drop → `Rejected`（与 TaskDialog「关闭 = 拒绝」一致，避免永久悬挂；无超时）。
4. 出队、推进下一条。

### 替换点

- `approval_gate.rs` 的 `default_prompt()` 在 `#[cfg(windows)]` 分支返回 `Arc<WebApprovalPrompt>`；`#[cfg(not(windows))]` 仍返回 `NoPrompt`（本期不动）。
- Windows 删除 `approval_dialog.rs` 与 `WindowsDialogPrompt`。
- `PromptAnswer::Rejected` 升级携带可选 `reason`（去掉 `Copy`）；`check_command` / `check_remote_path` 的拒绝错误信息带上它，与 GUI「拒绝理由回传调用方」一致。

### 观感

- 页面样式与 `ApprovalDialog.tsx` 同一套 token（`surface-glass` / `surface-raised` / `text-fg`、圆角、字体、`$` 命令块、拒绝理由输入、批准/拒绝按钮）。
- MCP 的审批 payload 只有 `command` + `reason`（无 diff 视图 / 子 agent 指令），故「一致」= 观感一致，非功能对等。
- 中文字体复用 `public/fonts`（或同源字体），保证渲染一致。

### 测试

- 单元：pending 表增删、串行队列（并发 `ask` 只展示一个）、端点鉴权（随机 token 错误/缺失拒绝）、channel drop = 拒绝、`Rejected` 带 reason 的文案。
- `check_command` / `check_remote_path` 用脚本化 prompt 的既有测试保持绿（`with_prompt` 注入路径不变）。
- 环境相关（WebView 窗口 / 浏览器打开）单测用「注入假 display 函数」覆盖路由逻辑，不做真窗口。

## 留给实现者的决定

- WRY/tao 窗口的具体构造与事件循环线程安排（Windows 独立线程跑 tao event loop）。
- HTML 页面的具体 DOM/样式细节：对齐 `ApprovalDialog.tsx` 观感即可，不追求逐像素。
- 串行队列用 FIFO（`VecDeque` + `Notify`）还是 `tokio::sync::Mutex`——低并发下皆可。
