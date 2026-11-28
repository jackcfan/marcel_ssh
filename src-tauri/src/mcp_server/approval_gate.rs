// 外部 MCP 调用的命令/文件权限闸门。
//
// 复用「安全与审批」里已有的判定（`tool_dispatcher::decide_command` + `needs_human_confirmation`），
// 不另写一套风险评估。档位分三档：
//   - `Deny`：灾难性命令，任何模式下直接拒绝（不弹窗）。
//   - `NeedsApproval`：需要人工确认，交给 `ApprovalPrompt` 弹窗问人（Windows 上弹原生
//     TaskDialog；无弹窗的环境按「无审批通道」拦截）。
//   - `Allow`：放行。
//
// 纯函数 `command_verdict` / `protected_path_verdict` 单独成函数，方便离线单测；
// `check_command` / `check_remote_path` 读设置、按档位路由到弹窗或直接放行/拒绝。

use std::sync::Arc;

use async_trait::async_trait;

use crate::agent::risk::{Disposition, SecurityPolicy};
use crate::agent::task::AgentMode;
use crate::agent::tool_dispatcher::{decide_command, needs_human_confirmation};
use crate::config::settings::{AgentModeSettings, AppSettings};
use crate::data::JsonStore;
use crate::error::AppError;

/// 一条命令 / 受保护路径操作的处置结论。
#[derive(Debug)]
pub(crate) enum Verdict {
    /// 直接放行。
    Allow,
    /// 灾难性操作：一律拒绝，不弹窗。
    Deny(String),
    /// 需要人工确认：走审批弹窗。
    NeedsApproval(String),
}

/// 审批弹窗的返回：批准 / 用户拒绝 / 当前环境没有弹窗通道。
#[derive(Debug, Clone, Copy)]
pub(crate) enum PromptAnswer {
    Approved,
    Rejected,
    Unavailable,
}

/// 审批弹窗的抽象：生产 Windows 走原生 TaskDialog，非 Windows 与测试走「无弹窗」。
#[async_trait]
pub(crate) trait ApprovalPrompt: Send + Sync {
    async fn ask(&self, command: &str, reason: &str) -> PromptAnswer;
}

/// Windows 原生 TaskDialog。对话框是模态阻塞的，放到 `spawn_blocking` 里跑，不占 tokio 工作线程。
#[cfg(windows)]
struct WindowsDialogPrompt;

#[cfg(windows)]
#[async_trait]
impl ApprovalPrompt for WindowsDialogPrompt {
    async fn ask(&self, command: &str, reason: &str) -> PromptAnswer {
        let command = command.to_string();
        let reason = reason.to_string();
        match tokio::task::spawn_blocking(move || {
            crate::mcp_server::approval_dialog::ask_approval(&command, &reason)
        })
        .await
        {
            Ok(Some(true)) => PromptAnswer::Approved,
            Ok(Some(false)) => PromptAnswer::Rejected,
            // 弹窗失败（无桌面会话）：无从询问。
            Ok(None) => PromptAnswer::Unavailable,
            // 线程 panic / join 失败：按拒绝处理（宁可拦错，不可放行）。
            Err(_) => PromptAnswer::Rejected,
        }
    }
}

/// 没有弹窗通道的环境（非 Windows）：一律「无弹窗」。
#[cfg(not(windows))]
struct NoPrompt;

#[cfg(not(windows))]
#[async_trait]
impl ApprovalPrompt for NoPrompt {
    async fn ask(&self, _command: &str, _reason: &str) -> PromptAnswer {
        PromptAnswer::Unavailable
    }
}

/// 生产默认弹窗：Windows 用 TaskDialog，其余平台没有弹窗。
fn default_prompt() -> Arc<dyn ApprovalPrompt> {
    #[cfg(windows)]
    {
        Arc::new(WindowsDialogPrompt)
    }
    #[cfg(not(windows))]
    {
        Arc::new(NoPrompt)
    }
}

/// MCP 外部调用的审批闸门：持有共享设置，命令执行时现读现判。
pub struct McpApprovalGate {
    settings: JsonStore<AppSettings>,
    prompt: Arc<dyn ApprovalPrompt>,
}

impl McpApprovalGate {
    pub fn new(settings: JsonStore<AppSettings>) -> Self {
        Self {
            settings,
            prompt: default_prompt(),
        }
    }

    /// 测试专用：注入脚本化审批器，避免在单测里弹真实对话框。
    #[cfg(test)]
    pub(crate) fn with_prompt(
        settings: JsonStore<AppSettings>,
        prompt: Arc<dyn ApprovalPrompt>,
    ) -> Self {
        Self { settings, prompt }
    }

    /// 命令执行前的风险/审批检查。返回 `Err` 表示这条命令不该执行。
    pub async fn check_command(&self, command: &str) -> Result<(), AppError> {
        let settings = self.settings.read().await;
        let policy = SecurityPolicy::from_app_settings(&settings);
        let mode = settings.mcp_permission_mode.to_agent_mode();
        let agent_settings = settings.agent_mode_settings.clone();
        match command_verdict(command, &mode, &agent_settings, &policy) {
            Verdict::Allow => Ok(()),
            Verdict::Deny(reason) => Err(AppError::Agent(reason)),
            Verdict::NeedsApproval(reason) => match self.prompt.ask(command, &reason).await {
                PromptAnswer::Approved => Ok(()),
                PromptAnswer::Rejected => {
                    Err(AppError::Agent(format!("命令被用户拒绝：{reason}")))
                }
                PromptAnswer::Unavailable => Err(AppError::Agent(format!(
                    "命令需要人工审批，但当前平台无审批弹窗（复用 {} 模式的权限）：{reason}。请改用更保守的命令，或由用户在 Marcel SSH 界面里手动执行。",
                    mode_label(&mode)
                ))),
            },
        }
    }

    /// SFTP 远端路径检查：命中受保护路径时按选定模式拦截或弹窗。
    pub async fn check_remote_path(&self, remote_path: &str) -> Result<(), AppError> {
        let settings = self.settings.read().await;
        let policy = SecurityPolicy::from_app_settings(&settings);
        if !policy.is_protected_path(remote_path) {
            return Ok(());
        }
        let level = policy.protected_path_level();
        let mode = settings.mcp_permission_mode.to_agent_mode();
        let agent_settings = settings.agent_mode_settings.clone();
        match protected_path_verdict(level, &mode, &agent_settings) {
            Verdict::Allow => Ok(()),
            Verdict::Deny(reason) => Err(AppError::Agent(reason)),
            Verdict::NeedsApproval(reason) => match self.prompt.ask(remote_path, &reason).await {
                PromptAnswer::Approved => Ok(()),
                PromptAnswer::Rejected => Err(AppError::Agent(format!("操作被用户拒绝：{reason}"))),
                PromptAnswer::Unavailable => Err(AppError::Agent(format!(
                    "操作会改动受保护路径，需要人工审批，但当前平台无审批弹窗（复用 {} 模式的权限）。",
                    mode_label(&mode)
                ))),
            },
        }
    }
}

fn mode_label(mode: &AgentMode) -> &'static str {
    match mode {
        AgentMode::Agent => "Agent",
        AgentMode::Plan => "Plan",
        AgentMode::Auto => "Auto",
    }
}

/// 一条命令在选定模式下的处置结论。`Deny`/`NeedsApproval` 携带面向人的理由。
pub(crate) fn command_verdict(
    cmd: &str,
    mode: &AgentMode,
    agent_settings: &AgentModeSettings,
    policy: &SecurityPolicy,
) -> Verdict {
    let decision = decide_command(cmd, mode, agent_settings, Some(policy));
    if decision.disposition == Disposition::Deny {
        return Verdict::Deny(format!("命令被风险评估拒绝：{}", decision.reason_with_rule()));
    }
    let needs_confirm = needs_human_confirmation(
        mode,
        Some(&decision),
        decision.disposition,
        false,
        agent_settings,
        false,
    );
    if needs_confirm {
        return Verdict::NeedsApproval(decision.reason_with_rule());
    }
    Verdict::Allow
}

/// 受保护路径命中后的处置结论。`level` 来自 `SecurityPolicy::protected_path_level()`。
pub(crate) fn protected_path_verdict(
    level: Disposition,
    mode: &AgentMode,
    agent_settings: &AgentModeSettings,
) -> Verdict {
    if level == Disposition::Deny {
        return Verdict::Deny("操作会改动受保护路径，被风险评估拒绝".to_string());
    }
    let needs_confirm = needs_human_confirmation(mode, None, level, false, agent_settings, false);
    if needs_confirm {
        return Verdict::NeedsApproval("操作会改动受保护路径".to_string());
    }
    Verdict::Allow
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;

    /// 与 `tool_dispatcher` 测试同一口径：关掉「每条都确认」，只测模式本身的语义。
    fn agent_settings() -> AgentModeSettings {
        let mut s = AgentModeSettings::default();
        s.confirm_each_command = false;
        s
    }

    fn policy() -> SecurityPolicy {
        SecurityPolicy::default()
    }

    // ── 纯函数：把「放行 / 拒绝 / 需审批」三档分清楚 ──

    #[test]
    fn deny_is_rejected_in_every_mode() {
        for mode in [AgentMode::Agent, AgentMode::Plan, AgentMode::Auto] {
            match command_verdict("rm -rf /etc", &mode, &agent_settings(), &policy()) {
                Verdict::Deny(reason) => {
                    assert!(reason.contains("拒绝"), "理由应说明是拒绝：{reason}");
                    assert!(reason.contains("/etc"), "理由应点名踩到的路径：{reason}");
                }
                other => panic!("灾难命令任何模式下都必须 Deny，得到 {other:?}"),
            }
        }
    }

    #[test]
    fn force_approval_needs_approval_in_agent_allowed_in_auto() {
        assert!(matches!(
            command_verdict(
                "systemctl restart nginx",
                &AgentMode::Agent,
                &agent_settings(),
                &policy()
            ),
            Verdict::NeedsApproval(_)
        ));
        assert!(matches!(
            command_verdict(
                "systemctl restart nginx",
                &AgentMode::Auto,
                &agent_settings(),
                &policy()
            ),
            Verdict::Allow
        ));
    }

    #[test]
    fn sudo_wrapped_needs_approval_in_agent_allowed_in_auto() {
        assert!(matches!(
            command_verdict(
                "sudo -n tail -n 20 /var/log/nginx/access.log",
                &AgentMode::Agent,
                &agent_settings(),
                &policy()
            ),
            Verdict::NeedsApproval(_)
        ));
        assert!(matches!(
            command_verdict(
                "sudo -n tail -n 20 /var/log/nginx/access.log",
                &AgentMode::Auto,
                &agent_settings(),
                &policy()
            ),
            Verdict::Allow
        ));
    }

    #[test]
    fn ordinary_command_is_allowed() {
        assert!(matches!(
            command_verdict("ls -la", &AgentMode::Agent, &agent_settings(), &policy()),
            Verdict::Allow
        ));
    }

    #[test]
    fn plan_folds_to_auto_by_default() {
        assert!(matches!(
            command_verdict(
                "systemctl restart nginx",
                &AgentMode::Plan,
                &agent_settings(),
                &policy()
            ),
            Verdict::Allow
        ));
    }

    #[test]
    fn protected_path_verdict_distinguishes_levels() {
        assert!(matches!(
            protected_path_verdict(Disposition::ForceApproval, &AgentMode::Agent, &agent_settings()),
            Verdict::NeedsApproval(_)
        ));
        assert!(matches!(
            protected_path_verdict(Disposition::ForceApproval, &AgentMode::Auto, &agent_settings()),
            Verdict::Allow
        ));
        assert!(matches!(
            protected_path_verdict(Disposition::Allow, &AgentMode::Agent, &agent_settings()),
            Verdict::Allow
        ));
        assert!(matches!(
            protected_path_verdict(Disposition::Deny, &AgentMode::Agent, &agent_settings()),
            Verdict::Deny(_)
        ));
    }

    // ── 闸门路由：按 Verdict 决定放行 / 拒绝 / 问人 ──

    /// 脚本化审批器：不弹真窗口，直接回预设答案。
    #[derive(Clone, Copy)]
    struct ScriptedPrompt(PromptAnswer);

    #[async_trait]
    impl ApprovalPrompt for ScriptedPrompt {
        async fn ask(&self, _command: &str, _reason: &str) -> PromptAnswer {
            self.0
        }
    }

    async fn gate_with(answer: PromptAnswer) -> McpApprovalGate {
        let dir = std::env::temp_dir().join(format!("marcel-gate-test-{}", uuid::Uuid::new_v4()));
        // 关掉「每条都确认」，只测档位本身的路由（与纯函数测试同一口径）。
        let mut app_settings = AppSettings::default();
        app_settings.agent_mode_settings.confirm_each_command = false;
        let settings = JsonStore::new(&dir, app_settings, None);
        McpApprovalGate::with_prompt(settings, Arc::new(ScriptedPrompt(answer)))
    }

    #[tokio::test]
    async fn check_command_allows_ordinary_command_without_asking() {
        // 普通命令即便审批器会拒绝也不该问人
        let gate = gate_with(PromptAnswer::Rejected).await;
        assert!(gate.check_command("ls -la").await.is_ok());
    }

    #[tokio::test]
    async fn check_command_rejects_deny_without_asking() {
        // Deny 即便审批器会同意也直接拒绝，绝不弹窗
        let gate = gate_with(PromptAnswer::Approved).await;
        let err = gate
            .check_command("rm -rf /etc")
            .await
            .expect_err("Deny 必须拒绝");
        assert!(err.to_string().contains("拒绝"), "{}", err);
    }

    #[tokio::test]
    async fn check_command_proceeds_when_user_approves() {
        let gate = gate_with(PromptAnswer::Approved).await;
        assert!(gate.check_command("systemctl restart nginx").await.is_ok());
    }

    #[tokio::test]
    async fn check_command_rejects_when_user_rejects() {
        let gate = gate_with(PromptAnswer::Rejected).await;
        let err = gate
            .check_command("systemctl restart nginx")
            .await
            .expect_err("用户拒绝必须拦截");
        assert!(err.to_string().contains("拒绝"), "{}", err);
    }

    #[tokio::test]
    async fn check_command_rejects_when_no_prompt_available() {
        let gate = gate_with(PromptAnswer::Unavailable).await;
        let err = gate
            .check_command("systemctl restart nginx")
            .await
            .expect_err("无弹窗必须拦截");
        assert!(err.to_string().contains("无审批弹窗"), "{}", err);
    }
}
