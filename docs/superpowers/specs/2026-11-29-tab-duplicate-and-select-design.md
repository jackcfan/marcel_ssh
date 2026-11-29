# 标签页双击复制连接、禁用标题选中

## 意图与为什么

已经开着的连接，想再开一条到同一台机器的并行会话，目前得回连接列表再点一次；标签标题又可以被鼠标选中、复制，误拖时会留下一片蓝色选区。本次让已连接的标签双击直接再开一条同样的会话，并让标题不可选中。

## 目标 / 非目标 / 反目标

- 目标：
  1. 双击**已连接**且有关联已保存连接的标签：按保存的连接再开一条并行 SSH 会话，必要时追问密码 / 私钥密码 / 堡垒机 OTP、确认主机密钥；新标签追加到末尾并激活。
  2. 标签标题不可被鼠标选中 / 复制；重命名输入框仍可正常选中文字。
- 非目标：
  - 不新增右键菜单项，不弹「新建连接」表单。
  - 不为临时连接、调试会话凭空生成保存记录。
  - 不改移动端。
- 反目标（做错就算失败）：
  - 临时连接 / 调试会话 / 已断开标签双击打开会话。
  - 拖拽结束的合成双击、关闭/重连按钮上的双击、重命名输入框上的双击触发复制连接。
  - `select-none` 把重命名输入框的文字选择也禁掉。

## 约束

- 连接发起的完整判定树已在 `src/lib/connectFlow.ts`（`createConnectFlow` / `handleConnect`），桌面连接列表和移动端共用；它负责已存凭据、堡垒机 OTP、主机密钥确认。
- 标签栏已有 `useConnectWithPassword` 的密码框和 `useHostKeyMismatch` 的主机密钥弹窗，可直接作为该判定树的注入项。
- 只有 `session.configId` 能查到 `SavedConnection`；临时连接、调试会话、已删除记录都查不到。
- 连接会经 `sessionStore` 正常分配新会话槽位（已连接的同配置会话不会被复用），新标签由既有的 `tabOrder` 追加逻辑排到末尾。
- 本项目不自动 git commit。

## 备选方案（已排除）

1. **直接调 `connectWithSavedPassword` / `connectWithSavedPassphrase`**：少一层复用，但会丢掉堡垒机 OTP、主机密钥确认、存过的凭据被拒后的复问；排除。
2. **`mousedown` 时 `preventDefault` 阻止选中**：会连带影响点击、拖拽和输入框聚焦，太钝；用 `select-none` / `select-text` 分工更精确。

## 选定的做法

### 双击复制连接（`src/components/terminal/TabBar.tsx`）

- 复用 `createConnectFlow`，注入 TabBar 已有的 `connect` / `connectWithSavedPassword` / `connectWithSavedPassphrase` / `connectBastion` / `promptPassword` / `mismatch.prompt` / `onConnected` / `privacyMode`；`beforeAttempt` / `beforeSessionConnect` / `afterAttempt` 为空，失败按连接列表同样口径写 console，`setLocalError` 复用标签栏现有的红条状态。
- 标签外层加 `onDoubleClick`：
  1. `drag.shouldSuppressClick()` 为真 → 忽略（拖拽后的合成双击）；
  2. 事件目标在 `button` / `input` 内 → 忽略；
  3. `session.status !== 'connected'` → 忽略；
  4. 用 `savedConnectionOf(session.id)` 找保存连接，找不到（临时 / 调试 / 已删除）→ 忽略；
  5. `void handleConnect(saved)`。
- 双击不阻止单次 click 的激活行为；新会话由 connect 流程自己追加并激活。

### 禁用标题选中（`src/components/terminal/TabBar.tsx`）

- 标签外层 className 加 `select-none`。
- 重命名输入框 className 加 `select-text`。

### 测试（`TabBar.test.tsx`）

- 已连接 + 有保存连接：双击后 `connectWithSavedPassword` 收到保存连接的 id 与 `user@host:port`，`onConnected` 收到同一 configId 和新 sessionId；`hasPassword` 为假时走密码追问（可只测已存密码路径）。
- 临时连接（无 `configId`）、错误/断开状态、按钮/输入框上的双击：不发起连接。
- 标签有 `select-none`，重命名输入框有 `select-text`（jsdom 不加载 Tailwind 样式，只能钉类名）。

## 留给实现者的裁定

- 双击失败后的提示沿用标签栏现有红条（`reconnectNotice`），文案由 `connectFlow` 决定；不新增第二套错误面。
- 双击调试服务器标签：没有常规 `SavedConnection` 记录时自然无动作，不额外分支。
- 是否给右键菜单加「新开连接」：本次不做，用户只要双击。
