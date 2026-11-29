# MCP 审批弹窗文本与信息对齐 GUI（小改动）

## 意图与为什么

MCP 无头模式的审批页（`src-tauri/src/mcp_server/approval_web/page.html`）目前只有
「`$ 命令` + 审批原因 + 批准 / 拒绝」。和 GUI 的 `ApprovalDialog` 比，它缺两样用户判断
时最需要的信息：**这条命令打在哪台机器上**、**Agent 说它想干什么**；而且命令一长，
`body` 整块滚动，命令框和底栏一起被滚走。

本次只调文本 / 布局与几个透传字段，**不动风险评估和审批判定**。

## 目标 / 非目标 / 反目标

- 目标：
  1. 命令展示框上方显示目标机器：「在 `username@host` 上执行」，**不带端口**；连接
     信息查不到时整行省略。
  2. 滚动条只出现在命令展示框内（命令框自己 `max-height + overflow:auto`），不再让
     整个窗口滚动。
  3. `ssh_execute` 增加**可选**参数 `description`（命令目的），由 MCP 客户端提供，
     透传到审批页。
  4. 命令展示框下方依次显示：`Agent 自述：{description}`、人话原因（小字、带警示
     图标）、`规则：{rule_title}`（命中规则时才显示）。
- 非目标：
  - 不改风险评估、档位判定、审批串行队列、WebView / 浏览器路由。
  - 不改 GUI `ApprovalDialog` 与手机审批面板。
  - 不把端口、`connection_id` 展示给用户。
- 反目标（做错即算失败）：
  - 目标机器查不到时**不能**因此拦截或放行命令——它只是展示信息。
  - `description` 不得进入审批判定，不得改变放行 / 拦截结果。
  - 仍不得用 `innerHTML` 渲染任何模型或连接来源的文本。

## 约束

- 无头进程没有前端 settings store；目标信息由后端按 `connection_id` 从
  `ConnectionStore` 反查（best-effort）。
- `ApprovalPrompt` 是跨平台抽象，非 Windows 仍走 `NoPrompt`。
- `page.html` 自包含、无外链；现有测试断言 `textContent` / 无 `innerHTML` / 无绝对地址。

## 备选方案（已排除）

1. 只改前端、后端仍只传 `command` / `reason`——拿不到目标和目的，排除。
2. 把目标 / 目的拼进 `reason` 字符串——污染审批原因、无法分别排版，排除。
3. `description` 设为必填——与已有 MCP 客户端不兼容；用户选择**非必填**。

## 选定的做法

- `ApprovalPrompt::ask` 改为接收结构化请求：
  `ApprovalRequest { command, reason, rule_title, target, purpose }`。
- `Verdict::NeedsApproval` 从 `String` 改为携带 `{ reason, rule_title }`；`reason` 不再
  带「（规则：…）」后缀，规则名单独走 `rule_title`。
- `ExternalExecutor::check_command(connection_id, command, purpose)` 先用 `connection_id`
  反查连接，得到 `ApprovalTarget { username, host }` 再传给 gate；SFTP 的
  `check_remote_path` 同样带目标。查不到连接时目标为 `None`，不报错。
- `ssh_execute` schema 增加可选 `description`；`call_ssh_execute` 读取后透传。
- `Pending` 与 `GET /approve/{id}/detail` 增加 `target`（`username@host`）、`purpose`、
  `rule`；页面按「目标行 → 命令框 → 自述 → 原因 → 规则」排版。
- SFTP 受保护路径的 `rule_title` 用「受保护路径」。

## 留给实现者的决定

- 具体 CSS 高度与断点：保证 560×480 窗口内命令框可滚、下方自述 / 原因 / 规则不被顶走即可。
- `target` / `purpose` / `rule` 为空时整行隐藏。
