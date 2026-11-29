// 外部 MCP 调用的命令/文件权限闸门。
//
// 复用「安全与审批」里已有的判定（`tool_dispatcher::decide_command` + `needs_human_confirmation`），
// 不另写一套风险评估。档位分三档：
//   - `Deny`：灾难性命令，任何模式下直接拒绝（不弹窗）。
//   - `NeedsApproval`：需要人工确认，交给 `ApprovalPrompt` 弹窗问人（Windows 上开
//     WebView 审批窗口，起不来退系统浏览器；两条都打不开按「无审批通道」拦截）。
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

/// 一条命令 / 受保护路径操作的处置结论。
#[derive(Debug)]
pub(crate) enum Verdict {
    /// 直接放行。
    Allow,
    /// 灾难性操作：一律拒绝，不弹窗。
    Deny(String),
    /// 需要人工确认：走审批弹窗。
    NeedsApproval(ApprovalReason),
}

/// 审批弹窗的返回：批准 / 用户拒绝（可带理由）/ 当前环境没有弹窗通道。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PromptAnswer {
    Approved,
    /// 用户拒绝。`Some` 是用户填写的理由，会原样转达给调用方。
    Rejected(Option<String>),
    Unavailable,
}

/// 审批弹窗的抽象：生产 Windows 走 WebView 审批窗口，非 Windows 与测试走「无弹窗」。
#[async_trait]
pub(crate) trait ApprovalPrompt: Send + Sync {
    async fn ask(&self, request: ApprovalRequest) -> PromptAnswer;
}

/// 没有弹窗通道的环境（非 Windows）：一律「无弹窗」。
#[cfg(not(windows))]
struct NoPrompt;

#[cfg(not(windows))]
#[async_trait]
impl ApprovalPrompt for NoPrompt {
    async fn ask(&self, _request: ApprovalRequest) -> PromptAnswer {
        PromptAnswer::Unavailable
    }
}

/// 生产默认弹窗：Windows 用 WebView 审批窗口（起不来退系统浏览器），其余平台没有弹窗。
fn default_prompt() -> Arc<dyn ApprovalPrompt> {
    #[cfg(windows)]
    {
        Arc::new(crate::mcp_server::approval_web::WebApprovalPrompt::production())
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
    pub async fn check_command(
        &self,
        command: &str,
        target: Option<&ApprovalTarget>,
        purpose: Option<&str>,
    ) -> Result<(), AppError> {
        let settings = self.settings.read().await;
        let policy = SecurityPolicy::from_app_settings(&settings);
        let mode = settings.mcp_permission_mode.to_agent_mode();
        let agent_settings = settings.agent_mode_settings.clone();
        match command_verdict(command, &mode, &agent_settings, &policy) {
            Verdict::Allow => Ok(()),
            Verdict::Deny(reason) => Err(AppError::Agent(reason)),
            Verdict::NeedsApproval(why) => {
                let request = ApprovalRequest {
                    command: command.to_string(),
                    reason: why.reason.clone(),
                    rule_title: why.rule_title.clone(),
                    target: target.cloned(),
                    purpose: purpose.map(str::to_string),
                };
                match self.prompt.ask(request).await {
                    PromptAnswer::Approved => Ok(()),
                    PromptAnswer::Rejected(user_reason) => Err(AppError::Agent(format!(
                        "命令被用户拒绝：{}{}",
                        why.reason,
                        user_reason
                            .map(|r| format!("；用户说明：{r}"))
                            .unwrap_or_default()
                    ))),
                    PromptAnswer::Unavailable => Err(AppError::Agent(format!(
                        "命令需要人工审批，但当前环境无法弹出审批窗口（复用 {} 模式的权限）：{}。请改用更保守的命令，或由用户在 Marcel SSH 界面里手动执行。",
                        mode_label(&mode),
                        why.reason
                    ))),
                }
            }
        }
    }

    /// SFTP 远端路径检查：命中受保护路径时按选定模式拦截或弹窗。
    pub async fn check_remote_path(
        &self,
        remote_path: &str,
        target: Option<&ApprovalTarget>,
    ) -> Result<(), AppError> {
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
            Verdict::NeedsApproval(why) => {
                let request = ApprovalRequest {
                    command: remote_path.to_string(),
                    reason: why.reason.clone(),
                    rule_title: why.rule_title.clone(),
                    target: target.cloned(),
                    purpose: None,
                };
                match self.prompt.ask(request).await {
                    PromptAnswer::Approved => Ok(()),
                    PromptAnswer::Rejected(user_reason) => Err(AppError::Agent(format!(
                        "操作被用户拒绝：{}{}",
                        why.reason,
                        user_reason
                            .map(|r| format!("；用户说明：{r}"))
                            .unwrap_or_default()
                    ))),
                    PromptAnswer::Unavailable => Err(AppError::Agent(format!(
                        "操作会改动受保护路径，需要人工审批，但当前环境无法弹出审批窗口（复用 {} 模式的权限）。",
                        mode_label(&mode)
                    ))),
                }
            }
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
        return Verdict::NeedsApproval(ApprovalReason {
            reason: decision.reason.clone(),
            rule_title: decision.rule_title.clone(),
        });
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
        return Verdict::NeedsApproval(ApprovalReason {
            reason: "操作会改动受保护路径".to_string(),
            rule_title: Some("受保护路径".to_string()),
        });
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
    #[derive(Clone)]
    struct ScriptedPrompt(PromptAnswer);

    #[async_trait]
    impl ApprovalPrompt for ScriptedPrompt {
        async fn ask(&self, _request: ApprovalRequest) -> PromptAnswer {
            self.0.clone()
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
        let gate = gate_with(PromptAnswer::Rejected(None)).await;
        assert!(gate.check_command("ls -la", None, None).await.is_ok());
    }

    #[tokio::test]
    async fn check_command_rejects_deny_without_asking() {
        // Deny 即便审批器会同意也直接拒绝，绝不弹窗
        let gate = gate_with(PromptAnswer::Approved).await;
        let err = gate
            .check_command("rm -rf /etc", None, None)
            .await
            .expect_err("Deny 必须拒绝");
        assert!(err.to_string().contains("拒绝"), "{}", err);
    }

    #[tokio::test]
    async fn check_command_proceeds_when_user_approves() {
        let gate = gate_with(PromptAnswer::Approved).await;
        assert!(gate
            .check_command("systemctl restart nginx", None, None)
            .await
            .is_ok());
    }

    #[tokio::test]
    async fn check_command_rejects_when_user_rejects() {
        let gate = gate_with(PromptAnswer::Rejected(None)).await;
        let err = gate
            .check_command("systemctl restart nginx", None, None)
            .await
            .expect_err("用户拒绝必须拦截");
        assert!(err.to_string().contains("拒绝"), "{}", err);
    }

    #[tokio::test]
    async fn reject_reason_is_forwarded_in_error() {
        let gate = gate_with(PromptAnswer::Rejected(Some("先别动 nginx".into()))).await;
        let err = gate
            .check_command("systemctl restart nginx", None, None)
            .await
            .expect_err("用户拒绝必须拦截");
        assert!(
            err.to_string().contains("先别动 nginx"),
            "拒绝理由要回传给调用方: {}",
            err
        );
    }

    #[tokio::test]
    async fn check_command_rejects_when_no_prompt_available() {
        let gate = gate_with(PromptAnswer::Unavailable).await;
        let err = gate
            .check_command("systemctl restart nginx", None, None)
            .await
            .expect_err("无弹窗必须拦截");
        assert!(err.to_string().contains("无法弹出审批窗口"), "{}", err);
    }

    // ── 结构化审批请求：目标 / 目的 / 规则名分开携带 ──

    #[derive(Clone)]
    struct CapturingPrompt {
        seen: Arc<std::sync::Mutex<Vec<ApprovalRequest>>>,
        answer: PromptAnswer,
    }

    impl CapturingPrompt {
        fn new(answer: PromptAnswer) -> Self {
            Self {
                seen: Arc::new(std::sync::Mutex::new(Vec::new())),
                answer,
            }
        }

        fn last(&self) -> ApprovalRequest {
            self.seen
                .lock()
                .unwrap()
                .last()
                .cloned()
                .expect("应记录一次审批请求")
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
        let target = ApprovalTarget {
            username: "deploy".into(),
            host: "prod.example.com".into(),
        };
        assert_eq!(target.label(), "deploy@prod.example.com");
    }

    #[tokio::test]
    async fn approval_request_carries_target_rule_and_purpose() {
        let prompt = Arc::new(CapturingPrompt::new(PromptAnswer::Approved));
        let dir = std::env::temp_dir().join(format!("marcel-gate-test-{}", uuid::Uuid::new_v4()));
        let mut app_settings = AppSettings::default();
        app_settings.agent_mode_settings.confirm_each_command = false;
        let gate =
            McpApprovalGate::with_prompt(JsonStore::new(&dir, app_settings, None), prompt.clone());
        let target = ApprovalTarget {
            username: "deploy".into(),
            host: "prod.example.com".into(),
        };

        gate.check_command(
            "systemctl restart nginx",
            Some(&target),
            Some("重启 nginx 以加载新配置"),
        )
        .await
        .expect("批准后应放行");

        let req = prompt.last();
        assert!(req.reason.contains("系统级命令"));
        assert!(!req.reason.contains("（规则："), "规则名应单独传，不拼进原因");
        assert_eq!(req.rule_title.as_deref(), Some("系统级命令"));
        assert_eq!(
            req.target.as_ref().unwrap().label(),
            "deploy@prod.example.com"
        );
        assert_eq!(req.purpose.as_deref(), Some("重启 nginx 以加载新配置"));
    }

    #[test]
    fn protected_path_verdict_carries_rule_title() {
        let Verdict::NeedsApproval(why) = protected_path_verdict(
            Disposition::ForceApproval,
            &AgentMode::Agent,
            &agent_settings(),
        ) else {
            panic!("ForceApproval 在 Agent 模式下应需审批");
        };
        assert_eq!(why.rule_title.as_deref(), Some("受保护路径"));
    }
}
