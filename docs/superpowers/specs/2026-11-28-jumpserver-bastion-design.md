# JumpServer 堡垒机登录 — 设计文档

日期：2026-11-28
状态：待审批

## 意图（为什么做）

Marcel 的用户大量通过 JumpServer 堡垒机访问服务器。当前 Marcel 只支持直连和 ProxyJump（direct-tcpip），而 JumpServer **不是 ProxyJump**——它是菜单式交互、带 OTP 双因子，且拒绝 `direct-tcpip` 隧道。目标：让用户在 Marcel 里像连普通服务器一样，一键通过堡垒机直达目标机，终端、SFTP、Agent、MCP 全部可用。

## 目标 / 非目标 / 反目标

**目标**

- 新增「堡垒机」连接类型，认证 = 密码 + OTP（keyboard-interactive）。
- OTP 种子可选：有 → 客户端自动算 TOTP 码；无 → 弹窗手输。
- 目标 IP + 账号可选：填了 → 直达目标机（免菜单）；没填 → 停在堡垒机菜单。
- 堡垒机连接上终端、SFTP、Agent、MCP 全部可用，复用现有能力。

**非目标（本期不做）**

- 手动输入型账号（`@INPUT`）：直达登录会拒绝它，先记为已知限制。
- 堡垒机私钥认证：先只做密码 + OTP。
- JumpServer API / Access Key 令牌路径。
- 堡垒机上的端口转发 / 与 ProxyJump 组合。

**反目标**

- 不引入任何额外权限要求（不依赖「查看资产/账号」这类 API 权限）。
- 不把密码或 OTP 种子暴露给前端 / 模型。
- 不解析 JumpServer 菜单（不写脆弱的 expect 逻辑）。

## 约束（实测确认）

- JumpServer 拒绝 `direct-tcpip`（不是 ProxyJump），Marcel 现成跳板机逻辑不可复用。
- 直达资产登录格式：SSH 用户名 = `堡垒机用户@账号@资产地址`，认证 = 密码 + OTP。
- 已在本环境（JumpServer v4.10.22，koko `10.11.0.3:7850`）实测通过：直达登录、`exec` 跑命令、非零退出码（`exit 42` → ssh 退出 42）、SFTP 均正常。
- 客户端始终只有**一条**到 koko 的 SSH 连接，koko 把 shell / exec / SFTP 子系统桥接到目标机。

## 方案（已选）

**主案：SSH 直达资产（direct asset login）。**

曾考虑、已弃用的其它方案：

| 方案 | 弃用原因 |
|---|---|
| API 连接令牌（Access Key → `JMS-<id>`） | 签名/令牌接口可用，但普通运维账号无「查看资产/账号」API 权限，无法 IP→UUID、用户名→账号 |
| 菜单 + PTY 驱动执行 | 通用但脆弱、需新写执行器；保留为未来 `@INPUT` 账号的兜底，本期不做 |
| ProxyJump | JumpServer 不支持 direct-tcpip |

## 如何做（已定）

### 连接模型

`SavedConnection` 增加 `connection_type`（`normal` | `bastion`）与堡垒机字段（全部 `#[serde(default)]`，老数据兼容）：

- `bastion_host` / `bastion_port` / `bastion_username`（堡垒机，如 `10.11.0.3:7850` / `gang.wu`）
- 认证：密码走密钥链；`otp_seed`（可选，走密钥链）
- `target_address`（可选，目标机 IP，如 `10.11.6.27`）、`target_account`（可选，目标账号，如 `gitlab-runner`）

### SSH 认证与用户名组合

- 有 target：SSH 登录名 = `bastion_username@target_account@target_address`（如 `gang.wu@gitlab-runner@10.11.6.27`），认证后直达目标机。
- 无 target：SSH 登录名 = `bastion_username`，落到堡垒机菜单，后续由用户手动操作。
- 认证流程：`password` 认证成功后，服务器返回 partial success，需再走 keyboard-interactive 回答 OTP 提示（`Please Enter MFA Code.`）。复用现有 `authenticate_keyboard_interactive`，但答案换成 **TOTP**（而不是密码）。
- TOTP：RFC 6238，SHA-1，6 位，30 秒窗口；种子 base32 解码。新增一个小依赖（`totp-rs` 或 `data-encoding`+`sha1`）。
- 无种子时：连接前通过交互系统向用户弹窗索取一次 OTP（不落盘），用于本次认证。

### 逻辑身份 vs SSH 端点（关键点）

- **SSH 端点**（真正连的地方）：堡垒机 host:port + 组合用户名。
- **逻辑身份**（Agent/MCP/列表显示用「我在哪台机器」）：有 target 时是 target（`target_address` / `target_account`），无 target 时退回堡垒机。

`SshConnection` 现有的 `host` / `username` 元数据应存**逻辑身份**（目标机），否则 Agent 会误以为自己在堡垒机上。`ConnectionConfig` 需同时携带「连接端点」与「逻辑目标」，`connect_inner` 用端点建连、把逻辑目标写进会话元数据。

### 密钥链

- 新增 `SecretSlot::BastionPassword(connection_id)` 与 `SecretSlot::BastionOtpSeed(connection_id)`（或复用 `SshPassword` + 新 `OtpSeed`）。
- 密码 / 种子只在 Rust 侧读取，绝不进 WebView。

### SFTP / Agent / MCP

- **不改**：SFTP 子系统、exec 通道均由 koko 桥接，复用现有 `open_sftp` / `command_exec`。前端 SFTP 文件管理照常显示。

### 前端

- 连接表单加「堡垒机」类型与上述字段；连接列表按类型展示；OTP 弹窗（无种子时）。

## 留给实现者的决定

- russh 多因子认证的具体 API 落地（password 成功后接 keyboard-interactive OTP 的精确调用序列）——按 russh 0.60 实测，用回环测试 + 一次真实连接验证。
- TOTP 依赖选型（`totp-rs` vs 自实现 base32 + hmac-sha1）。
- OTP 弹窗复用 `agent_interaction` 还是新建轻量 prompt。
- 密钥链槽位命名与向前兼容（新字段全默认值，老连接不受影响）。
