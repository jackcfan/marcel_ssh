//! 审批弹窗的独立演示二进制：弹一个 Windows TaskDialog，打印用户的选择。
//!
//! 运行（在 `src-tauri` 目录下）：
//!   cargo run --bin approval_dialog_demo -- "rm -rf /var/log"
//! 不带参数时用一条示例命令。

#[cfg(windows)]
fn main() {
    let command = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "rm -rf /var/log".to_string());

    println!("弹出审批弹窗：{}", command);
    let choice =
        marcel_ssh::mcp_server::approval_dialog::ask_approval(&command, "演示：命中系统级命令规则");
    let result = match choice {
        Some(true) => "批准（执行）",
        Some(false) => "拒绝（拦截）",
        None => "无弹窗通道（拦截）",
    };
    println!("结果：{}", result);
}

#[cfg(not(windows))]
fn main() {
    eprintln!("审批弹窗演示仅支持 Windows。");
}
