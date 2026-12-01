# 连接级「自动保活」开关

## 意图与为什么

堡垒机会在空闲一段时间后主动断开 SSH（具体阈值未知，按约 3 分钟估算）。现有的 SSH 协议层
keepalive 是每条连接固定每 30 秒发一次（`src-tauri/src/ssh/manager.rs:236`），对这类按
「一段时间没有命令活动」踢人的堡垒机不生效——协议层心跳不重置对方的空闲计时。

用户要在新建 / 编辑连接对话框里加一个「自动保活」开关（默认关），开启后由后台每 3 分钟对这条
连接的所有已打开 SSH 会话发一次真实请求，避免被服务端强制断开。不区分连接类型（普通 SSH、
跳板机、堡垒机都支持），桌面端与移动端都要有该开关。

## 目标 / 非目标 / 反目标

- 目标：
  1. `SavedConnection` 增加 `keepAlive`（默认 false，旧数据读出来就是 false）。
  2. 桌面 `ConnectionForm`「标签」下方、移动 `MobileConnectionForm`「分组」下方各加一个开关。
  3. 开启后，该连接建立的**每一个在线 SSH 会话**（普通 / 跳板机 / 堡垒机、桌面 / 移动、
     有头 / 无头）后台每 3 分钟发一次保活请求，直到会话断开或重连换代。
  4. 重连时自动沿用保存的开关值（`ssh_reconnect` 从已保存连接装配配置）。
- 非目标：
  - 不做全局开关，也不做可配置间隔的 UI；间隔固定 3 分钟（用户明确要求的节奏）。
  - 不改动现有的 30 秒协议层 keepalive 与 10 分钟 `inactivity_timeout`。
  - 切换开关**不会**立即作用于已打开的会话，从下一次连接 / 重连开始生效。
- 反目标（做错就算失败）：
  - 保活请求往用户的交互式 shell 里注入输入（回车、空格、NUL 等）——会污染正在敲的命令、
    `cat > file` 或编辑器内容。
  - 保活任务在会话断开 / 重连后继续跑，对已死连接发请求或泄漏任务。
  - 把开关值写丢：编辑连接后保存回 false，或重连后丢失。

## 约束

- 已有 `build_saved_connection_config` 是「已保存连接 → 运行时配置」的唯一入口
  （`src-tauri/src/commands/ssh.rs:592`），普通与堡垒机两个分支都要带上 `keep_alive`。
- 前端 `connect()` 直接传完整 `ConnectionConfig`（`ssh_connect`），所以初始连接要在
  `connectFlow.ts` 里把 `conn.keepAlive` 带过去；重连走 `ssh_reconnect(connectionId)`，
  由后端自己读保存的连接，无需前端补。
- 后端会话生命周期：`SshManager.connections` 按 session_id 登记，重连会递增 `generation`
  （`manager.rs:356`）。保活任务用 generation 判定自己是否已过期。
- russh `Handle` 支持另开 exec 通道（`channel_open_session` + `exec`）和
  `send_keepalive(true)`；交互式频道由终端驱动独占，保活任务不碰它。

## 备选方案（已排除）

1. **只发 SSH 协议层 keepalive**：现成的 30 秒心跳已经在做，叠加一分钟一次没有增量，排除。
2. **前端 `setInterval` 调 IPC**：窗口关闭 / 移动端切后台即失效，且要为每个会话维护定时器
   与清理，排除。
3. **往交互 shell 注入 NUL / 空格 / 回车**：最像「人工输入」，但会在 `cat > file`、编辑器、
   半截命令行里留下痕迹，反目标，排除。
4. **缩短全局 keepalive 间隔**：对「按命令活动踢人」的堡垒机同样无效，且影响所有连接，排除。

## 选定的做法

### 数据与装配

- TS `SavedConnection.keepAlive?: boolean`、Rust `SavedConnection.keep_alive: bool`
  （`#[serde(default)]`，旧数据 = false）。
- TS `ConnectionConfig.keepAlive?: boolean`、Rust `ConnectionConfig.keep_alive: bool`
  （`#[serde(default)]`）。
- `connectionFormModel.ts` 的 `ConnectionFormDraft` 增加 `keepAlive`；`buildSavedConnection`
  在两个分支都落盘（`true` 才写，未开启时省略字段，保持旧连接形状不变）。
- `build_saved_connection_config` 与 `build_bastion_connection_config` 传给
  `ConnectionConfig.keep_alive`。
- `connectFlow.ts` 所有从 `SavedConnection` 组装 `ConnectionConfig` 的地方补
  `keepAlive: conn.keepAlive`。

### 后端保活任务（`src-tauri/src/ssh/manager.rs`）

- 常量 `KEEP_ALIVE_INTERVAL = 180s`（3 分钟）。
- `connect_inner` 成功登记连接后、终端驱动 spawn 前（保证无头会话也能拿到），若
  `config.keep_alive` 为真，spawn 一个后台任务并传入 `session_id`、共享 `handle`、
  `connections`、`generation`。
- 任务每 180 秒（跳过 interval 的立即首跳）执行一次：
  1. 读 `connections`，确认该 session_id 仍在线且 generation 一致；否则退出。
  2. 锁住 `handle`，`channel_open_session()` 开独立通道，`exec(true, b"echo")` 执行一条
     无副作用命令，随后关闭通道。`echo` 在 POSIX / cmd / PowerShell 下都不会出错；
     输出直接丢弃，不进任何终端事件。
  3. exec 不成功（例如堡垒机拒绝 exec 通道）时回退 `handle.send_keepalive(true)`，
     并打一次 `log::debug!`，避免日志刷屏。
  4. 两种方式都失败 → 记录并退出任务（连接已不可用，等重连换代时重建）。
- 任务不持有连接别的资源；会话断开 / 重连换代后最多多跑一个 tick 就自行退出。

### UI

- 桌面 `ConnectionForm.tsx`：`TagInput` 之后、跳板机开关之前，加一行开关（复用跳板机开关的
  样式）：
  - 标题「自动保活」
  - 说明「每 3 分钟在后台发送一次保活请求，避免堡垒机或服务器因空闲断开连接。」
- 移动 `MobileConnectionForm.tsx`：`分组` 字段之后加同样的一行开关（复用移动端跳板机开关
  样式），两个平台都默认关。
- 编辑连接时用 `connection?.keepAlive ?? false` 初始化。

### 测试

- `connectionFormModel.test.ts`：未开启时落盘不含 `keepAlive`（或为 undefined）；开启时
  落盘为 true；编辑保存能保真。
- Rust `config/connections.rs`：旧 JSON（无 `keepAlive` 字段）反序列化为 false。
- `cargo check` / `npm test` / `npm run build` 全绿。

## 留给实现者的裁定

- 保活命令的具体字符串（`echo` / `true`）以实现时实测为准；唯一要求是无副作用、不向交互
  终端输出。
- exec 失败时是否还要在 UI 上提示：不做。这是后台优化，失败不应打扰用户；日志可查即可。
- 是否需要给任务起名前缀（如 `marcel-keepalive-{session}`）方便排查：实现时定。

## 验证方式

- 单元测试覆盖开关的存取与旧数据兼容。
- 手工验证：对一条开启保活的堡垒机连接，静置超过 6 分钟（覆盖至少两次心跳）确认不再被踢；
  关闭开关时按原行为对照。若堡垒机拒绝 exec 通道导致仍未保活，再评估改用其他「命令活动」形式。

## 后续修订（2026-12-01）：交互式会话改用 window-change

实测推翻「exec 通道能保活堡垒机」的前提：koko 的空闲计时只在终端 bridge 收到
**目标输出 / 用户输入 / 窗口变化** 时刷新，独立 exec 通道与协议层 keepalive 都不算。
日志证据：会话启用保活后仍于连接后 61 分钟被远端关闭，正好是 60 分钟空闲阈值。

因此交互式会话的保活改为：后台任务每 3 分钟向 driver 发 `SessionCommand::KeepAlive`，
由 driver 在**交互式 PTY 通道**上用当前尺寸再发一次 `window-change`。它不写任何字节到
shell；同尺寸不会改动目标 PTY（Linux `TIOCSWINSZ` 仅在尺寸真正变化时发 SIGWINCH），
对正在输入的命令 / 编辑器零影响。无头会话（无 PTY）仍保留 exec 通道与协议层回退。

手工验证改为静置超过 60 分钟；若仍被踢，说明该堡垒机不把 window-change 计为活动，
此时只能调整服务端「会话安全 → 连接最大空闲时间」，或接受策略做断线重连。
