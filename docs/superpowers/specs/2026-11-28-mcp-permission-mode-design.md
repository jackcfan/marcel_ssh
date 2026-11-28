# MCP 外部调用复用「安全与审批」权限

## 意图与为什么

当前 MCP server 对外暴露 SSH/SFTP 能力时，命令**完全不走风险评估、也不弹审批**——`ExternalExecutor::execute_command` 直接用 `CommandSource::ExternalMcp` 执行，原作者把这当成「是你把这个 Agent 接进来的」产品决策。这意味着 `rm -rf /`、写块设备这类**灾难性命令也会被外部 agent 静默执行**，风险缺口过大。

本次改动：去掉这条「完全不审批」规则，让 MCP 外部命令**复用设置页「安全与审批」里已有的权限判定**，并新增一个设置项让用户选「复用 Agent / Plan / Auto 哪个模式」的权限。

## 目标 / 非目标 / 反目标

- 目标：
  1. MCP 外部命令（`ssh_execute` 及 `agent_task` 内部命令）执行前，用选定模式的规则做风险评估。
  2. 危险命令（`Deny` 档）一律拒绝；在该模式下「需要人工审批」的命令，在无头 MCP 语境下**拦截**并返回明确错误（无审批弹窗通道）。
  3. SFTP 收发/删除按「受保护路径」拦截。
  4. 文案（设置页、工具 schema、文档）与真实行为一致。
- 非目标：
  - 不为 MCP 加 GUI 审批弹窗（保持无头，`AppHandle`/交互队列都不引入）。
  - 不改动内置 agent 的审批语义（只复用，不改 `tool_dispatcher` 核心逻辑）。
  - 不做「需要审批时转成异步等待用户」的队列机制。
- 反目标（做错就算失败）：
  - 灾难性命令（`Deny`）在任意模式下继续静默执行。
  - 「需要审批」的命令被静默放行。
  - 前端/后端默认值漂移（settings.json 解析、跨端同步行为不一致）。

## 约束

- MCP 无头：stdio 走 CLI（`run_mcp_server`），HTTP 可 GUI（`from_app_state`）或 CLI 启动，三者都不持有 `AppHandle`，**没有审批弹窗**。
- 「安全与审批」的判定是 `tool_dispatcher::decide_command`（风险评估+命令名单）与 `needs_human_confirmation`（模式×档位→要不要问人），二者都是 `pub(crate)`，同 crate 可直接复用，无需复制逻辑。
- 设置是 `JsonStore<AppSettings>`（共享、可 `Clone`），GUI 与 CLI 都能读到；字段增删受 `settings.rs` 里「前端/后端字段一致性」与「默认值一致性」测试约束，必须两端同步。

## 备选方案（已排除）

1. **保持现状，只改文案**——不满足「去掉不审批规则」，灾难命令仍裸跑，被否。
2. **MCP 命令一律拦截到 GUI 审批弹窗**——需要引入 `AppHandle` + 交互队列到无头路径，且 stdio/CLI 无 GUI 可用，改动大且不覆盖所有场景，被否。
3. **只拦 `Deny`、其余照跑（等价默认 Auto）**——比现状安全但没体现「复用 Agent 权限」的用户诉求（用户已选 Agent 为默认），作为 `mcpPermissionMode=auto` 的一个档位保留。

## 选定的做法

### 设置

新增 `AppSettings.mcpPermissionMode`（wire `mcpPermissionMode`），取值 `"agent" | "plan" | "auto"`，**默认 `"agent"`**（用户拍板，最严）。

- Rust：独立枚举 `McpPermissionMode { Agent, Plan, Auto }`，`#[serde(rename_all = "lowercase")]` 序列化；`Deserialize` 手写容错（未知值/类型异常 → 回落 `Agent`，不让 settings.json 解析失败），`Default = Agent`，提供 `to_agent_mode() -> AgentMode`。
- 前端：`types.ts` 加 `McpPermissionMode` 联合类型与 `AppSettings.mcpPermissionMode`；`settingsStore.ts` 的 `DEFAULT_SETTINGS` 加 `mcpPermissionMode: 'agent'`。

### 后端闸门（新模块 `mcp_server/approval_gate.rs`）

`McpApprovalGate` 持有 `JsonStore<AppSettings>`（共享、命令执行时现读现判，设置改动即时生效）。每次执行前：

- **命令**（`execute_command` 入口，覆盖 `ssh_execute`、`get_working_directory`、`test_connection`、`agent_task` 内部命令）：
  - `let decision = decide_command(cmd, &mode, &agent_settings, Some(&policy));`
  - `decision.disposition == Deny` → `Err`（拒绝，理由带规则名）。
  - 否则 `needs_human_confirmation(&mode, Some(&decision), decision.disposition, false, &agent_settings, false)` 为真 → `Err`（「需要人工审批，但 MCP 无审批通道」，指导外部 agent 改命令）。
  - 其余放行。
  - 其中 `mode = settings.mcp_permission_mode.to_agent_mode()`、`agent_settings = settings.agent_mode_settings.clone()`、`policy = SecurityPolicy::from_app_settings(&settings)`。Plan 折 Auto、`auto_mode_force_approval` 等细节由被复用的函数自动保持一致。
- **SFTP 受保护路径**（`sftp_upload`/`sftp_download`/`sftp_delete` 的 `remote_path`）：
  - `policy.is_protected_path(remote_path)` 时取 `level = policy.protected_path_level()`；
  - `level == Deny` → `Err`；
  - 否则 `needs_human_confirmation(&mode, None, level, false, &agent_settings, false)` 为真 → `Err`。

错误统一用 `AppError::Agent`（映射为 MCP 内部错误码，消息文本带原因与「MCP 无审批通道」提示）。不加专用错误码，v1 用消息文本即可。

### 装配

- `McpServer` 增字段 `settings: Option<JsonStore<AppSettings>>`。
- `from_app_state` 增参 `settings: JsonStore<AppSettings>`（`mcp_server_start_http` 传 `state.settings.clone()`）。
- CLI `run_mcp_server` 加载 `AppSettings::load_from_path(settings.json)` 并包进 `JsonStore` 赋给 `server.settings`。
- `build_registry` 把 `settings` 包成 `Arc<McpApprovalGate>`，通过新方法 `ExternalExecutor::with_approval_gate(...)` 注入。`ExternalExecutor::new(...)` 保持 `None`（现有测试/无设置场景不破坏）。

### 文案

- `ssh_execute_schema`、`agent_task_schema`：删掉「绕过风险评估 / 不弹审批」，改为「命令按设置里选定的权限模式做风险评估；需要审批或危险的操作会被拒绝（MCP 无审批弹窗）」。
- `agent_task::system_prompt`：把「没有审批闸门」改为「命令会被风险评估，需要审批/危险的会被拦下，你要自己掂量并改命令」。
- 桌面 `McpServerSection` / 手机 `MobileMcpServerSection`：
  - 「它能做什么」改成一个带模式选择器的设置行（`Select`/`SegmentedControl`，三档：Agent / Plan / Auto，默认 Agent，带一句各自含义）。
  - 琥珀色警告与描述改写：命令会按选定模式做风险评估；`Deny` 一律拒绝；需要审批的命令在 MCP 下被拦截（没有审批弹窗）。
- `docs/mcp-server.md`、`README.md` 的安全说明同步更新。

### 测试

- Rust：`settings.rs` 加枚举 wire 值/未知回落/默认值测试；`approval_gate.rs` 加纯函数级测试（Deny、Agent 下 sudo 拦、Auto 下放行、受保护路径）；既有 `external_executor`/`agent_task` 测试用无闸门构造，保持绿。
- 前端：跑现有字段一致性测试（会自动校验 `mcpPermissionMode` 两端存在且默认值一致）。

## 留给实现者的决定

- 桌面与手机各自选什么控件（`Select` 还是分段控件）与具体文案措辞，按现有组件风格定。
- 三档选项的说明文案（Agent/Plan/Auto 各一句）。
