//! Windows 原生审批弹窗（MCP 无头路径用）。
//!
//! stdio 无头进程（`--mcp-server`）没有 Tauri 的 `AppHandle` / WebView，所以不能走
//! `tauri-plugin-dialog`；这里直接用 Win32 的 **TaskDialog**（comctl32，Vista+）弹一个
//! 模态框：显示待执行命令与审批原因，外加「执行 / 拒绝」两个自定义按钮。
//!
//! 这是**阻塞**调用：一直等到用户点按钮、关窗或弹窗失败才返回（与内置 agent 的审批一致，
//! 无超时）。返回值的三态语义见 [`ask_approval`]。

use windows::core::{HSTRING, HRESULT, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::Controls::{
    TaskDialogIndirect, TASKDIALOGCONFIG, TASKDIALOG_BUTTON, TASKDIALOG_NOTIFICATIONS,
    TDF_ALLOW_DIALOG_CANCELLATION, TDN_DIALOG_CONSTRUCTED, TD_WARNING_ICON,
};
use windows::Win32::UI::WindowsAndMessaging::{
    SetForegroundWindow, SetWindowPos, HWND_TOPMOST, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW,
};

/// 自定义按钮 ID（TaskDialog 用返回值区分点了哪个按钮）。
const BTN_APPROVE: i32 = 1001;
const BTN_REJECT: i32 = 1002;

/// TaskDialog 回调：对话框构造完成时把它顶到最上层、并尝试抢前台。
///
/// 无父窗口的后台进程弹 TaskDialog，Windows 默认只响铃、不把它带到前台（防抢焦点），
/// 结果就是「有提示音但看不到窗」。这里手动置顶兜底。
unsafe extern "system" fn task_dialog_callback(
    hwnd: HWND,
    msg: TASKDIALOG_NOTIFICATIONS,
    _wparam: WPARAM,
    _lparam: LPARAM,
    _lprefdata: isize,
) -> HRESULT {
    if msg.0 == TDN_DIALOG_CONSTRUCTED.0 {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
        );
        let _ = SetForegroundWindow(hwnd);
    }
    HRESULT(0)
}

/// 弹审批框，阻塞直到用户点按钮或关闭窗口。`command` 是待执行命令，`reason` 是
/// 触发审批的原因（命中规则 / sudo 提权等），展示给用户看。
///
/// 返回 `Some(true)` = 批准执行；`Some(false)` = 拒绝 / 关闭窗口 / Esc；`None` =
/// 弹不出来（比如没有桌面会话），由调用方按「无审批通道」处理。
pub fn ask_approval(command: &str, reason: &str) -> Option<bool> {
    // 文案与内容顺序对齐桌面 GUI 的 `ApprovalDialog`：
    // 标题「需要操作批准」、命令用 `$` 提示符、原因放在命令下面。
    let title = HSTRING::from("Marcel SSH");
    let instruction = HSTRING::from("需要操作批准");
    let content = HSTRING::from(format!(
        "外部 Agent 通过 MCP 请求执行命令\n\n$ {}\n\n审批原因：{}",
        command, reason
    ));
    // 按钮文案要单独持有 HSTRING：`TASKDIALOG_BUTTON.pszButtonText` 是裸指针，
    // 必须比 `TaskDialogIndirect` 的调用活得久。
    let approve_text = HSTRING::from("批准");
    let reject_text = HSTRING::from("拒绝");

    let buttons = [
        TASKDIALOG_BUTTON {
            nButtonID: BTN_APPROVE,
            pszButtonText: PCWSTR(approve_text.as_ptr()),
        },
        TASKDIALOG_BUTTON {
            nButtonID: BTN_REJECT,
            pszButtonText: PCWSTR(reject_text.as_ptr()),
        },
    ];

    let mut config = TASKDIALOGCONFIG::default();
    config.cbSize = std::mem::size_of::<TASKDIALOGCONFIG>() as u32;
    config.hwndParent = HWND::default(); // 无父窗口
    config.dwFlags = TDF_ALLOW_DIALOG_CANCELLATION;
    config.pszWindowTitle = PCWSTR(title.as_ptr());
    config.Anonymous1.pszMainIcon = TD_WARNING_ICON;
    config.pszMainInstruction = PCWSTR(instruction.as_ptr());
    config.pszContent = PCWSTR(content.as_ptr());
    config.cButtons = buttons.len() as u32;
    config.pButtons = buttons.as_ptr();
    config.nDefaultButton = BTN_REJECT; // 默认焦点落在「拒绝」上，更安全
    config.pfCallback = Some(task_dialog_callback);

    let mut clicked: i32 = 0;
    // SAFETY: config 与 buttons/各 HSTRING 都存活到调用返回；`clicked` 由系统写回。
    let hr = unsafe { TaskDialogIndirect(&config, Some(&mut clicked), None, None) };
    // 弹窗失败（比如没有桌面会话）：无从询问，返回 None 交给调用方按「无审批通道」处理。
    if hr.is_err() {
        return None;
    }
    Some(clicked == BTN_APPROVE)
}
