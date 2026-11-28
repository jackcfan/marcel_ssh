# MCP 外部调用复用「安全与审批」权限 — 实现计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 去掉 MCP 外部命令「不审批」规则，复用「安全与审批」的权限判定，并新增 `mcpPermissionMode`（agent/plan/auto，默认 agent）设置。

**Architecture:** 新增 `McpApprovalGate`（持 `JsonStore<AppSettings>`，命令执行时现读现判），复用 `tool_dispatcher::decide_command` + `needs_human_confirmation`；`Deny` 一律拒绝，「需要审批」在无头 MCP 下拦截。闸门挂进 `ExternalExecutor`（命令 + SFTP 受保护路径）。

**Tech Stack:** Rust（Tauri 后端）+ React/TS（桌面/手机设置页），vitest + cargo test。

**Spec:** `docs/superpowers/specs/2026-11-28-mcp-permission-mode-design.md`

## Global Constraints

- 复用判定，不复制：一律走 `decide_command` / `needs_human_confirmation`（`pub(crate)`，同 crate 可用）。
- MCP 无头：`Deny` 拒绝、「需要审批」拦截，返回 `AppError::Agent`（文本带原因与「MCP 无审批弹窗」）。
- 默认值 `agent`，且 Rust `Default` 与 `#[serde(default)]` 与前端 `DEFAULT_SETTINGS` 三处一致（`serde_defaults_match_default_impl` / `frontend_default_values_match_backend_defaults` 会盯）。
- 前端/后端字段同步：`frontend_settings_fields_must_exist_in_backend` 会盯，两端都要加 `mcpPermissionMode`。
- 现有 `ExternalExecutor::new(...)` 保持无闸门（测试/无设置场景不破坏），闸门经 `with_approval_gate` 注入。

## Review Focus

- 灾难命令 `rm -rf /etc`：任意模式都必须拒绝，不能静默执行。
- `sudo systemctl restart nginx`（ForceApproval）：Agent 下拦截、Auto（未开强制审批）下放行。
- `sudo tail`（Approval）：Agent 下拦截、Auto 下放行。
- Plan 折 Auto：选 `plan` 且未开 `planModeRequiresApproval` 时等同 Auto（不拦 ForceApproval/Approval）。
- 受保护路径：`sftp_upload`/`sftp_download`/`sftp_delete` 的 `remote_path` 命中 `/etc` 等在 Agent 下拦截。
- 未知 `mcpPermissionMode` 值（更高版本写入）→ 回落 `agent`，不炸 settings.json。

---

### Task 1: 设置枚举与字段

**Files:**
- Modify: `src-tauri/src/config/settings.rs`（`AgentModeSettings` 定义后、`AppSettings` 字段区、`Default` impl、`mod tests`）

**Interfaces:**
- Produces: `pub enum McpPermissionMode { Agent, Plan, Auto }` + `impl Default`（`Agent`）+ `as_str(&self) -> &'static str` + `to_agent_mode(&self) -> crate::agent::task::AgentMode`；`AppSettings.mcp_permission_mode: McpPermissionMode`（`#[serde(default)]`）。

- [ ] **Step 1: 写失败测试** — 在 `settings.rs` 的 `mod tests` 里加：`mcp_permission_mode_wire_values_are_stable`（`serde_json::to_string(McpPermissionMode::Agent/Plan/Auto)` == `"agent"/"plan"/"auto"`）、`mcp_permission_mode_defaults_to_agent`（`McpPermissionMode::default()` == `Agent`，`AppSettings::default().mcp_permission_mode` == `Agent`）、`unknown_mcp_permission_mode_degrades_to_agent`（`from_str::<AppSettings>(r#"{"mcpPermissionMode":"superauto"}"#)` 的字段 == `Agent`）、`mcp_permission_mode_maps_to_agent_mode`（`to_agent_mode` 三映射）。

- [ ] **Step 2: 跑测试确认失败** — `cd src-tauri && cargo test mcp_permission_mode` 预期编译失败（类型不存在）。

- [ ] **Step 3: 实现** — 仿 `CommandApprovalEngine`/`UpdateMode`：枚举 `#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]` + `#[serde(rename_all = "lowercase")]`；手写 `Deserialize`（`Value` → `from_wire`，未知/类型异常 → `Agent` 并 `log::warn!`）；`impl Default` = `Agent`；`as_str`；`to_agent_mode`。`AppSettings` 加 `#[serde(default)] pub mcp_permission_mode: McpPermissionMode`，`Default::default()` 加 `mcp_permission_mode: McpPermissionMode::default()`。

- [ ] **Step 4: 跑测试确认通过** — `cargo test mcp_permission_mode` 绿；再 `cargo test serde_defaults_match_default_impl` 绿。

- [ ] **Step 5: 提交** — `git add src-tauri/src/config/settings.rs && git commit -m "feat: 新增 mcpPermissionMode 设置（agent/plan/auto，默认 agent）"`

---

### Task 2: 审批闸门模块

**Files:**
- Create: `src-tauri/src/mcp_server/approval_gate.rs`
- Modify: `src-tauri/src/mcp_server/mod.rs`（`pub mod approval_gate;`）

**Interfaces:**
- Consumes: `McpPermissionMode`、`AppSettings`、`SecurityPolicy::from_app_settings`、`decide_command`、`needs_human_confirmation`、`Disposition`、`AgentMode`、`JsonStore<AppSettings>`。
- Produces: `pub struct McpApprovalGate { settings: crate::data::JsonStore<AppSettings> }` + `new(settings)` + `async fn check_command(&self, command: &str) -> Result<(), AppError>` + `async fn check_remote_path(&self, remote_path: &str) -> Result<(), AppError>`；两个纯函数 `pub(crate) fn command_verdict(...)` 与 `protected_path_verdict(...)`（供单测）。

- [ ] **Step 1: 写失败测试** — 加 `mod tests`：`deny_is_rejected_in_every_mode`（`rm -rf /etc` 在 agent/plan/auto 下都 `Err` 且含「拒绝」）、`force_approval_blocked_in_agent_allowed_in_auto`（`systemctl restart nginx`：agent `Err`、auto `Ok`）、`approval_blocked_in_agent_allowed_in_auto`（`sudo -n tail ...`：agent `Err`、auto `Ok`）、`plan_folds_to_auto`（`plan` + 未开 `planModeRequiresApproval` → `systemctl restart nginx` 为 `Ok`）、`protected_path_force_approval_in_agent`（`protected_path_verdict(ForceApproval, agent, ..)` == `Err`）。

- [ ] **Step 2: 跑测试确认失败** — `cargo test approval_gate` 预期编译失败。

- [ ] **Step 3: 实现** — `command_verdict(cmd, mode, agent_settings, policy)`：`decide_command` → `Deny` 则 `Err("命令被风险评估拒绝：{reason}")`；否则 `needs_human_confirmation(mode, Some(&decision), decision.disposition, false, agent_settings, false)` 为真则 `Err("命令需要人工审批，但 MCP 无审批弹窗（当前复用 {mode} 模式权限）：{reason}")`。`protected_path_verdict(level, mode, agent_settings)`：`Deny` 或 `needs_human_confirmation(mode, None, level, false, agent_settings, false)` 为真则 `Err`。`check_command`/`check_remote_path` 读 `settings.read().await` → 组 `policy`/`mode`/`agent_settings` → 调纯函数。加 `mode_label(&AgentMode) -> &'static str` 小助手。

- [ ] **Step 4: 跑测试确认通过** — `cargo test approval_gate` 绿。

- [ ] **Step 5: 提交** — `git add src-tauri/src/mcp_server/approval_gate.rs src-tauri/src/mcp_server/mod.rs && git commit -m "feat: MCP 命令/受保护路径审批闸门"`

---

### Task 3: 挂进 ExternalExecutor

**Files:**
- Modify: `src-tauri/src/mcp_server/external_executor.rs`

**Interfaces:**
- Consumes: `Arc<McpApprovalGate>`。
- Produces: `pub fn with_approval_gate(mut self, gate: Arc<McpApprovalGate>) -> Self`；`execute_command`/`sftp_upload`/`sftp_download`/`sftp_delete` 执行前调闸门。

- [ ] **Step 1: 实现** — 加字段 `approval_gate: Option<Arc<McpApprovalGate>>`（`new` 置 `None`），加 `with_approval_gate`。`execute_command` 在 `ensure_session` 前 `if let Some(g)=&self.approval_gate { g.check_command(command).await?; }`；`sftp_upload`/`sftp_download`/`sftp_delete` 在 `ensure_session` 前 `g.check_remote_path(remote_path).await?`。

- [ ] **Step 2: 跑既有测试确认不破坏** — `cargo test external_executor` 绿（无闸门路径不变）。

- [ ] **Step 3: 提交** — `git add src-tauri/src/mcp_server/external_executor.rs && git commit -m "feat: 外部执行器接入审批闸门"`

---

### Task 4: 装配 settings → McpServer / CLI / command

**Files:**
- Modify: `src-tauri/src/mcp_server/mod.rs`、`src-tauri/src/commands/mcp_server.rs`、`src-tauri/src/mcp_server/cli.rs`

**Interfaces:**
- Consumes: `JsonStore<AppSettings>`、`McpApprovalGate`。
- Produces: `McpServer { settings: Option<JsonStore<AppSettings>> }`；`from_app_state(..., settings: JsonStore<AppSettings>)`；`build_registry` 有 settings 时构造 `Arc<McpApprovalGate>` 并 `with_approval_gate` 注入。

- [ ] **Step 1: 实现** — `McpServer` 加 `settings: Option<JsonStore<AppSettings>>`（`new`/`from_app_state` 分别处理）；`build_registry` 里 `if let Some(s)=&self.settings { executor = executor.with_approval_gate(Arc::new(McpApprovalGate::new(s.clone()))) }`。`mcp_server_start_http` 传 `state.settings.clone()`。CLI `run_mcp_server` 加载 `AppSettings::load_from_path(&config_dir.join(AppSettings 默认文件名))` 包进 `JsonStore::new(&config_dir, settings, None)` 赋给 `server.settings`（加载失败回落 `AppSettings::default()` 并 `eprintln!` 警告）。

- [ ] **Step 2: 编译验证** — `cargo build` 通过；`cargo test mcp_server` 绿（`mod.rs` 既有测试仍用 `new`，无 settings）。

- [ ] **Step 3: 提交** — `git add -A src-tauri/src/mcp_server src-tauri/src/commands/mcp_server.rs && git commit -m "feat: MCP 服务注入审批设置"`

---

### Task 5: 工具 schema 与 agent_task 文案

**Files:**
- Modify: `src-tauri/src/mcp_server/tools.rs`、`src-tauri/src/mcp_server/agent_task.rs`

- [ ] **Step 1: 实现** — `ssh_execute_schema` 描述末尾的「注意：此工具绕过 Marcel SSH 的命令风险评估…」改为「命令会按设置里选定的权限模式做风险评估：危险命令一律拒绝，需要审批的命令在 MCP 下会被拦截（MCP 无审批弹窗）」；`agent_task_schema` 的「安全提示：此工具执行的命令不经过…不弹审批」改为「任务里的命令会按设置里选定的权限模式做风险评估；危险命令一律拒绝，需要审批的命令会被拦截（MCP 无审批弹窗）」；`agent_task::system_prompt` 的「**没有审批闸门。**…」改为「**命令会被风险评估。** 危险命令会被直接拒绝，需要人工审批的命令在无头环境下会被拦下（不会有人来批）。所以破坏性操作…自己先确认…」（保留测试断言的 `没有人能回答你的问题`/`sudo 不会弹密码框`/`不要把密码写进命令`/`全新的 shell`）。

- [ ] **Step 2: 跑测试** — `cargo test agent_task`、`cargo test tools` 绿（现有 schema/提示词断言不涉及被删句）。

- [ ] **Step 3: 提交** — `git add src-tauri/src/mcp_server/tools.rs src-tauri/src/mcp_server/agent_task.rs && git commit -m "docs: MCP 工具与 agent_task 提示词反映新的权限语义"`

---

### Task 6: 前端类型与默认值

**Files:**
- Modify: `src/lib/types.ts`、`src/stores/settingsStore.ts`

- [ ] **Step 1: 实现** — `types.ts` 加 `export type McpPermissionMode = 'agent' | 'plan' | 'auto';`，`AppSettings` 加 `mcpPermissionMode: McpPermissionMode;`；`settingsStore.ts` `DEFAULT_SETTINGS` 加 `mcpPermissionMode: 'agent',`。

- [ ] **Step 2: 跑测试** — `npm test -- src/stores/settingsStore.test.ts` 绿；后端 `cargo test frontend_settings_fields_must_exist_in_backend` 与 `frontend_default_values_match_backend_defaults` 绿。

- [ ] **Step 3: 提交** — `git add src/lib/types.ts src/stores/settingsStore.ts && git commit -m "feat: 前端接入 mcpPermissionMode 类型与默认值"`

---

### Task 7: 桌面 MCP 设置页

**Files:**
- Modify: `src/components/settings/McpServerSection.tsx`

- [ ] **Step 1: 实现** — 引入 `useSettingsActions`；把「它能做什么」`SettingItem`（id `mcp-external-agent-trust`）改成「命令权限沿用」：读 `settings.mcpPermissionMode`，用 `Select`（`@/components/ui/Select`）三档 `agent`→"Agent（最严）"/`plan`→"Plan"/`auto`→"Auto（最宽松）"，`onChange` 写 `update({ mcpPermissionMode: v })`；描述与琥珀警告改为：「外部 Agent 的命令与文件操作按所选模式走『安全与审批』的规则；MCP 无人值守——危险命令一律拒绝，需要审批的操作直接拦截、不弹窗。只接你信任的 Agent。」（`keywords` 增补 `mcpPermissionMode`、`审批`、`agent`、`plan`、`auto`）。

- [ ] **Step 2: 跑测试** — `npm test -- src/components/settings/settingsNavigation.test.tsx`（若涉及搜索）与类型检查 `npx tsc --noEmit`。

- [ ] **Step 3: 提交** — `git add src/components/settings/McpServerSection.tsx && git commit -m "feat: 桌面 MCP 页新增权限模式选择"`

---

### Task 8: 手机 MCP 设置页

**Files:**
- Modify: `src/mobile/settings/MobileMcpServerSection.tsx`

- [ ] **Step 1: 实现** — 加一个 `MobileSettingRow`「命令权限沿用」，三档分段控件（复用现有 `ScopeButton` 式三列网格）写 `update({ mcpPermissionMode: v })`；更新底部琥珀提示文案同桌面语义。

- [ ] **Step 2: 跑测试** — `npx tsc --noEmit` 通过。

- [ ] **Step 3: 提交** — `git add src/mobile/settings/MobileMcpServerSection.tsx && git commit -m "feat: 手机 MCP 页新增权限模式选择"`

---

### Task 9: 文档

**Files:**
- Modify: `docs/mcp-server.md`、`README.md`

- [ ] **Step 1: 实现** — 把「命令不经过风险评估/不弹审批」改为「命令按设置里选定的权限模式（agent/plan/auto，默认 agent）做风险评估；危险命令一律拒绝，需要审批的命令在 MCP 下被拦截」。

- [ ] **Step 2: 提交** — `git add docs/mcp-server.md README.md && git commit -m "docs: 更新 MCP 安全说明"`

---

### Task 10: 全量验证

- [ ] **Step 1:** `cd src-tauri && cargo test` 全绿；`cd .. && npm test` 全绿。
- [ ] **Step 2:** 自检 Review Focus 六条是否都有测试覆盖（Task 1/2/3）。
