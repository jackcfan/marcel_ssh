# 终端右键菜单与终端辅助功能设计

日期：2026-11-30
状态：待批准
范围：Windows 桌面端

## 目标与动机

用户从 XShell 迁移过来，习惯 XShell 的终端右键菜单。当前 Marcel SSH 在终端里点右键会**直接粘贴剪贴板内容**，既容易误操作（多行内容会弹确认框），也无法使用复制、查找、清屏等常用操作。

本期让终端右键弹出多级菜单，并复刻 XShell 的一组常用项：

- 日志 ▸ 启动 / 停止 / 暂停 / 继续 / 打开日志文件夹
- 复制（仅选中文本时可用）
- 粘贴（快捷键仅保留 `Shift+Insert`，多行仍弹现有告警）
- 全选、选择屏幕、查找
- 发送 Break（等价于 `Ctrl+C` / `0x03`）
- 清屏

同时屏蔽右键自动粘贴，并确保浏览器原生粘贴（`Ctrl+V` 等）不再偷偷把内容送进终端。

## 非目标

- 不做日志自动启动、按天切分、自动命名、保留期清理、上传；日志内容固定为“剥掉控制码的纯文本，无时间戳、无额外内容”。
- 不做查找历史下拉、全词匹配、匹配计数、正则帮助；不做跨会话全局查找。
- 不改变移动端终端交互，不改后端 SSH 输出事件协议。
- 不给内置的 `msfakeserver` 虚拟调试会话（`isDebugSession`，stdin 本来就是禁用的）加右键菜单——它现在就没有右键粘贴，本期保持原样。普通 SSH 会话、开发模式下的真实会话不受影响。
- 不做菜单键盘导航（方向键 / 首字母跳转），与现有 `ContextMenu` 的交互保持一致（仅鼠标 + Esc 关闭）。
- 不自动提交代码。

## 约束

- Tauri v2 + WebView2，xterm 5.5，`allowProposedApi` 已开启。
- 终端输出都经过 `TerminalInstanceManager.deliver()`；订阅挂在容器上，终端休眠期间仍会收到并排队。
- `ContextMenu` 已被多个界面使用，新增能力必须带默认值，不能改变现有调用方的行为。
- Tauri 能力当前只允许读文件，**没有写文件权限**；从前端写日志需要新增受限能力（见“日志”一节）。
- 界面文案一律中文，视觉沿用现有设计 token（`surface-glass`、`border-edge-subtle`、`focus-ring` 等）。

## 方案选择（已确认）

1. **日志落盘放前端**（选它）而不是在 Rust 的 `drive_session` 里再抄一份输出。
   - 前端已经拿到全部输出，且休眠排队不丢；无需新增命令、状态同步和 Rust 侧 ANSI 剥离。
   - 代价：应用异常退出时最多丢约 200ms 缓冲；正常停止/会话关闭都会 flush。
2. **扩展公共 `ContextMenu`**（选它）而不是做专用菜单。
   - 禁用态、右侧快捷键提示、二级菜单都是通用能力；复制定位/裁切逻辑的 bug 修复只做一处。
3. **使用 `@xterm/addon-search@0.15.0`**（选它）而不是自研扫缓冲。
   - `caseSensitive` / `regex` / `decorations` / `clearDecorations` 现成，宽字符、折行、回滚缓冲都由官方处理。

## 详细设计

### 1. 右键与剪贴板

#### 1.1 右键菜单请求

`TerminalInstanceManager` 里现有的 `contextmenu` 监听（`TerminalInstanceManager.ts:185`）**不再读剪贴板**，改为：

```
e.preventDefault();
contextMenuCallback?.({
  sessionId: instance.id,
  x: e.clientX,
  y: e.clientY,
  hasSelection: terminal?.hasSelection() ?? false,
});
```

- 新增 `setContextMenuCallback(cb | null)`，与现有 `setCopyCallback` / `onPasteConfirmChange` 的注册风格一致。
- 监听仍挂在容器上（`domListeners`），休眠唤醒后不用重装。
- 菜单打开状态由 `Terminal.tsx` 持有；菜单关闭不需要回调 manager。
- 同一处右键会先触发窗口捕获阶段“关旧菜单”，再由容器监听发出新请求，最终只显示新菜单（`ContextMenu` 现有机制）。

#### 1.2 粘贴统一入口

新增 `terminalInstanceManager.pasteFromClipboard(sessionId)`：

- `readText()` 读剪贴板；空内容直接返回。
- 含 `\n` 或 `\r` → 走现有 `setPasteConfirm({ text, sessionId })`，由 `PasteConfirmDialog` 确认后 `sshSendInput`。
- 否则直接 `sshSendInput(sessionId, text)`。
- 语义与现在的右键粘贴完全一致，菜单「粘贴」和 `Shift+Insert` 共用。

#### 1.3 只保留 Shift+Insert

- 在 `attachCustomKeyEventHandler` 中识别 `keydown` + `Shift+Insert`（无 Ctrl/Alt/Meta）：`event.preventDefault()`、`pasteFromClipboard(sessionId)`、返回 `false`。
- 在容器上挂捕获阶段的原生 `paste` 监听：`preventDefault()` + `stopPropagation()`，**所有**原生粘贴事件都被挡在 xterm 之外。
  - 目的：`Ctrl+V` 在 WebView2 里默认会粘贴并绕过多行确认；拦截后 xterm 的 keydown 仍会发 `0x16`（`^V`）给远端，符合终端惯例。
  - 该监听属于容器级 `domListeners`，休眠唤醒后仍生效。
- `Shift+Insert` 的 keydown 被 preventDefault 后不会产生原生 paste 事件，不会双重粘贴。

### 2. 右键菜单

#### 2.1 `ContextMenu` 扩展

`ContextMenuItem` 新增三个可选字段，默认值保持现有渲染：

- `disabled?: boolean`：灰显、`cursor-not-allowed`、无 hover 高亮；用原生 `disabled` 属性，点击不触发 `onClick`，也不关闭菜单。
- `shortcut?: string`：label 左侧、快捷键右侧对齐的次要文字（如 `Shift+Insert`）。
- `children?: ContextMenuItem[]`：二级菜单。带 children 的项右侧显示箭头，悬停或点击展开；叶子项行为不变。

二级菜单交互：

- 独立 portal，紧贴父项右侧、顶部对齐，项间距与根菜单一致；复用 `useMenuViewportFit`。
- 右侧放不下时翻转到父菜单左侧；纵向按现有 hook 收进窗口，超出时内部滚动。
- 子菜单容器 `onClick` / `onContextmenu` `stopPropagation`，不注册自己的全局关闭监听，关闭由根菜单统一负责；根菜单关闭时子菜单一并卸载。
- 悬停到根菜单其他项时收起当前子菜单；从父项移到子菜单的间隙不收起（子菜单与父菜单之间不留空隙）。
- 新增测试覆盖：禁用项不触发、快捷键渲染、含 children 时点击不关闭根菜单、子菜单点击不冒泡关闭根菜单。

#### 2.2 菜单内容与启用条件

| 菜单项 | 启用条件 | 动作 |
|---|---|---|
| 日志 ▸ | 始终可展开 | 见 2.3 |
| ─── | | |
| 复制 | 右键时终端有选区 | `copyCallback`（现有复制逻辑：写剪贴板 + 清选区） |
| 粘贴　`Shift+Insert` | 始终 | `pasteFromClipboard` |
| ─── | | |
| 全选 | 始终 | `terminal.selectAll()` |
| 选择屏幕 | 始终 | `terminal.selectLines(buffer.viewportY, buffer.viewportY + terminal.rows - 1)`（含回滚坐标，只选当前可见屏） |
| 查找 | 始终 | 打开查找浮层（见 3） |
| ─── | | |
| 发送 Break | 始终 | `sshSendInput(sessionId, '\x03')` |
| 清屏 | 始终 | 先弹确认框（说明会发送 `Ctrl+C`，正在运行的命令会被中断）；确认后本地 `terminal.write('\x1b[3J\x1b[2J\x1b[H')`（ED 3 清回滚 + ED 2 清可见屏 + 光标归位），再 `scrollToBottom()`；普通屏幕下随后发送 `Ctrl+C`（`0x03`）丢弃远端未提交的整行并触发新提示符 |

补充：

- 所有动作执行后把焦点还给该终端（菜单点击会把焦点带走）。
- 「清屏」**先弹确认框**，再**彻底清空可见屏和回滚缓冲**（ED 3 + ED 2 + 光标归位），随后在普通屏幕、非调试会话里发送 `Ctrl+C`：本地清屏不会清掉远端 shell 里未提交的输入，下次回车会把它执行掉；`Ctrl+C` 丢弃整行并让 shell 重新打印提示符，不执行任何命令。备用屏幕（vim/htop 等）和内置调试会话只做本地清屏，避免 Ctrl+C 误退出程序。远端能否检测“命令正在运行”取决于 shell integration，本期不依赖它；确认框把“可能中断命令”的选择交给用户。代价：若当时有命令正在运行，确认后 Ctrl+C 会中断它（标准终端语义）。远端光标位置可能暂时与本地不一致，直到远端重绘。
- 「发送 Break」在 SSH 下按用户确认的语义发 `Ctrl+C`（`0x03`）；真正 SSH break 扩展服务端普遍忽略，不再实现。
- 菜单项顺序与分隔线按上表；「日志」子菜单顺序：启动、停止、暂停、继续、──、打开日志文件夹。

#### 2.3 日志子菜单的启用状态

日志状态按会话独立保存：`idle` / `logging` / `paused`。

| 项 | idle | logging | paused |
|---|---|---|---|
| 启动 | 可点 | 禁用 | 禁用 |
| 停止 | 禁用 | 可点 | 可点 |
| 暂停 | 禁用 | 可点 | 禁用 |
| 继续 | 禁用 | 禁用 | 可点 |
| 打开日志文件夹 | 有日志路径时可点 | 可点 | 可点 |

- 「打开日志文件夹」在**停止后仍可点**，直到会话销毁；只要本次会话启动过日志就有路径。这是让用户停止后还能找到文件的有意选择。
- 菜单打开时从日志服务快照状态生成禁用态；动作执行后菜单关闭。

### 3. 查找

#### 3.1 依赖与 addon

- `package.json` 新增 `@xterm/addon-search`，固定 `0.15.0`（peer 兼容 xterm 5，API 含 `clearDecorations`）。
- `TerminalInstance` 新增 `searchAddon`；`mountTerminal` 里 `new SearchAddon({ highlightLimit: 1000 })` 并 `loadAddon`；休眠释放终端时随 `terminal.dispose()` 一起释放，字段置空。
- `TerminalInstanceManager` 增加：
  - `findNext(sessionId, term, options): boolean`
  - `findPrevious(sessionId, term, options): boolean`
  - `clearSearch(sessionId): void`（调 `clearDecorations()`）
  - 终端不存在 / 休眠 / addon 缺失时安全 no-op（返回 false）。

#### 3.2 界面

`Terminal.tsx` 渲染一个**非模态浮层**：通过 `createPortal` 挂到 `document.body`、`position: fixed`，因此不受终端区域 `overflow: hidden` 裁切；`z-20`（右键菜单 `z-50` 在其上），无遮罩，终端仍可交互。标题行可拖动，面板可自由放在应用窗口内（拖动时按视口收边），窗口缩小也会重新收进视口。静态文字（标题、方向、选项等）`select-none` 禁止选中/复制；输入框保留 `select-text` 以便编辑。打开时聚焦输入框，关闭后焦点还给终端。

```
┌─ 查找 ─────────────────────────── × ┐
│ 查找内容  [ meta                 ]   │
│                                     │
│ 方向              选项              │
│ (•) 向下          [ ] 区分大小写    │
│ ( ) 向上          [ ] 正则表达式    │
│                                     │
│            [ 查找下一个 ]  [ 取消 ]  │
└─────────────────────────────────────┘
```

- 方向默认「向下」；单选项。
- 「查找下一个」按钮/回车：按所选方向查找；`Shift+回车` 反向查找。
- 关键词为空：清掉高亮，按钮禁用。
- 正则选项勾选时先用 `new RegExp(term, caseSensitive ? '' : 'i')` 校验；非法则输入框下方提示「正则表达式无效」并停止查找，不抛到控制台。
- 选项与关键词在同一次应用运行内保留（关闭再打开仍是上次的值）；不做历史下拉。
- Esc / 取消 / 右上角 × 关闭；关闭时 `clearDecorations()`（同时清掉搜索留下的选区）。
- 切换活动会话时关闭浮层，并清掉原会话的高亮；不把旧关键词继续套到新会话。
- 查找范围包含回滚缓冲，由 addon 负责；最多高亮 1000 处。

#### 3.3 高亮颜色

- 全部命中与当前命中用不同背景色，并随终端主题明暗切换。
- 由 `terminalColors.background` 的亮度判断明暗：
  - 深色底：命中 `#5c4a12`，当前 `#a3740a`。
  - 浅色底：命中 `#ffe9a0`，当前 `#ffc247`。
- API 只接受 `#RRGGBB`，不使用透明度；具体色值可在实现时按实际可读性微调（列为 builder 决定项）。
- 高亮行为跟随查找选项：不勾「区分大小写」时搜索和高亮都不区分；勾选时两者都区分（用户已确认）。

### 4. 会话日志

#### 4.1 服务与状态

新增 `src/components/terminal/terminalSessionLog.ts`，单例 + 纯函数拆分：

```
type Status = 'idle' | 'logging' | 'paused';
interface State { status: Status; path: string | null; lastError: string | null }

start(sessionId, suggestedName): Promise<boolean>
stop(sessionId): Promise<void>
pause(sessionId): void
resume(sessionId): void
append(sessionId, text): void        // 由 deliver() 调用
dispose(sessionId): Promise<void>    // 会话销毁时 flush + 清理
getState(sessionId): State
subscribe(listener): () => void
```

- `path` 在停止后保留（供“打开日志文件夹”），会话销毁时清除。
- 状态在内存中，不持久化；应用重启后回到 idle。

#### 4.2 启动 / 停止 / 暂停 / 继续

- **启动**：用 `save()`（`@tauri-apps/plugin-dialog`）弹保存框，标题「启动日志」，`filters: [{ name: '日志文件', extensions: ['log'] }]`，默认文件名 `${会话标题或连接名}_${yyyyMMdd_HHmmss}.log`（会话标题优先，非法路径字符替换为 `_`）。取消则状态不变。
  - 保存框返回路径后检查文件是否已存在：
    - **已存在**：说明用户刚在系统“是否覆盖”提示里点了确认，按覆盖处理——用空内容覆盖一次（`writeTextFile(path, '', { append: false })`），之后本会话一律追加。
    - **不存在**：直接创建，之后追加。
  - Windows 保存框点“否”不会返回路径（保存框继续停留，用户可改名或取消），因此不存在“拒绝覆盖但仍写同一文件”的分支；唯一追加场景是新建文件/换新名字。
  - 创建/覆盖失败弹原生消息框「无法写入日志文件」并回到 idle。
- **暂停**：先把缓冲 flush 掉，再切 `paused`；暂停期间的输出**丢弃不补**，剥码器状态重置（避免半截转义序列跨暂停拼接）。
- **继续**：切回 `logging`，从当下继续写。
- **停止**：flush 后切 `idle`，保留 `path`；再次「启动」重新弹保存框。
- 会话销毁（`destroy` / `destroyAll`）调用 `dispose`：flush、清理缓冲与状态。应用退出时在 `beforeunload` 做一次 best-effort flush；异常退出最多丢约 200ms 缓冲。

#### 4.3 写入与剥离

- `deliver()` 和 `writeLocal()` 里都调用 `append(instance.id, text)`：前者是远端输出，后者是目前唯一的本地文本（断线 / 连接失败横幅）。调用点放在更新 `lastActivityAt` 之后、写入或排队终端之前，因此休眠终端照常记日志；横幅里的颜色控制码由剥码器一并去掉。
- 每个会话一个 `AnsiStripper`（新文件 `src/lib/ansiStrip.ts`），流式处理跨 chunk 的转义序列：
  - 去掉 CSI、OSC、DCS/SOS/PM/APC 和两字节 ESC 序列；
  - 去掉 C0 控制字符（保留 `\t`、`\n`、`\r`）和 C1 控制字符；
  - 未完成的前缀留在内部，等下一段；`flush()` 时丢弃未完成前缀（它不是可读文本）；
  - 超长未完成序列（> 8 KiB）整体丢弃并复位，避免内存被异常流撑大。
- 剥码后的文本进内存缓冲，满足任一条件即入队写盘：
  - 距首段 200ms 的定时器到期；
  - 缓冲达到 32 KiB。
- 写盘通过 `writeTextFile(path, chunk, { append: true })`，按会话串行 promise 链执行，保证追加顺序。
- 写失败：停止该会话日志、弹一次原生消息框「日志写入失败：…」，保留 `path` 供定位；不重试、不阻塞终端。

#### 4.4 权限

`src-tauri/capabilities/default.json` 新增：

```json
{ "identifier": "fs:allow-write-text-file", "allow": [{ "path": "**" }] }
```

- 路径由用户通过原生保存框选择，静态作用域只能放宽到 `**`；这会把前端写文本文件的能力扩到任意路径，**已由用户确认接受**（2026-11-30）。
- 现有 `dialog:allow-save`、`fs:allow-read`、`opener:default` 已满足保存框、读取与定位需求。
- 「打开日志文件夹」复用 `revealLocalPath(path)`（资源管理器中选中该文件）。

### 5. 交互与焦点细节

- 右键打开菜单时不清除现有的终端选区；「复制」的禁用态在右键瞬间按 `hasSelection()` 快照。
- 菜单项动作统一在 `Terminal.tsx` 里执行，避免把日志/查找/对话框状态塞进 `TerminalInstanceManager` 的 DOM 层。
- 右键菜单、查找浮层、多行粘贴确认可同时存在，层级：`PasteConfirmDialog`（z-50 遮罩）> `ContextMenu`（z-50）> 查找浮层（z-20）。

### 6. 涉及文件

- `src/components/ui/ContextMenu.tsx`（扩展 + 测试）
- `src/components/terminal/TerminalInstanceManager.ts`（右键请求、粘贴、按键/原生 paste 拦截、search addon、日志 append、destroy flush + 测试）
- `src/components/terminal/Terminal.tsx`（渲染菜单、查找浮层、动作接线）
- `src/components/terminal/TerminalContextMenu.tsx`（新增：按会话生成菜单项）
- `src/components/terminal/TerminalFindPanel.tsx`（新增：查找浮层 + 测试）
- `src/components/terminal/ClearScreenConfirmDialog.tsx`（新增：清屏确认框 + 测试）
- `src/components/terminal/terminalSessionLog.ts`（新增 + 测试）
- `src/lib/ansiStrip.ts`（新增 + 测试）
- `src-tauri/capabilities/default.json`（写文件权限）
- `package.json` / `pnpm-lock.yaml`（`@xterm/addon-search@0.15.0`）

### 7. 测试

单元测试：

- `ansiStrip`：颜色/光标序列、OSC 标题、8-bit CSI、跨 chunk 切断、`\t\n\r` 保留、其他控制字符去掉、CJK 不破坏、`flush` 丢弃半截序列。
- `terminalSessionLog`：状态迁移（start/stop/pause/resume）、暂停丢弃、缓冲与刷新顺序、写失败停止并报错、dispose flush；fs/dialog 用 mock。
- `ContextMenu`：禁用项不触发且不关闭、快捷键右对齐、children 项点击不关根菜单、子菜单点击不冒泡。
- `TerminalFindPanel`：空词、非法正则、方向与 Shift+回车、关闭清高亮、切换会话关闭；拖动标题行会更新位置，`clampFindPosition` 收进视口，静态文字不可选中、输入框可编辑。
- `ClearScreenConfirmDialog`：文案包含 `Ctrl+C` 与“中断”，取消/继续分别回调。
- `TerminalInstanceManager`：右键 preventDefault 并回调坐标/选区、`Shift+Insert` 走粘贴、原生 paste 被拦截、`deliver` 与 `writeLocal` 都写入日志、`clearAll` 写入 ED 3 + ED 2 + 光标归位并滚到底、普通屏幕发 `0x03`、备用屏幕与调试会话不发、destroy 触发日志 dispose。

手工验证（Windows）：

- 右键只弹菜单、不粘贴；`Shift+Insert` 粘贴单行与多行确认；`Ctrl+V` 发出 `^V` 而不是粘贴。
- 日志：启动 → 选文件 → `cat`/颜色输出后文件为纯文本且无控制码；暂停/继续/停止；休眠标签页后输出仍写入；关闭会话后文件完整；打开文件夹能定位。
- 查找：上下方向、正则、区分大小写、全部高亮、关闭后高亮消失；切换会话浮层关闭；标题行拖动后位置保持，静态文字不可选中。
- vim/htop 等备用屏幕下右键菜单可用；清屏后可见屏和回滚都被清空。
- 禁用态与分隔线符合表格。

## 我自行拍板的点（供检查）

1. 暂停期间的输出丢弃、不补写。
2. 「打开日志文件夹」在停止后仍可用，直到会话销毁。
3. 日志启动按保存框结果处理：文件已存在（用户确认了系统覆盖提示）则先清空再追加；新文件则创建后追加。本会话内始终追加。
4. `Ctrl+V` 回到发送 `^V`；所有原生粘贴事件被拦截。
5. 查找选项只在本次运行内记忆，不做历史下拉。
6. 切换活动会话时关闭查找并清除旧会话高亮。
7. 清屏前先弹确认框；确认后彻底清空可见屏与回滚缓冲，并在普通屏幕发送 `Ctrl+C` 丢弃远端未提交的整行（备用屏幕/调试会话只本地清屏）。
8. 内置 `msfakeserver` 虚拟调试会话不新增右键菜单（普通 SSH 会话照常）。
9. 日志写失败：停止日志 + 原生消息框，不重试。
10. 日志内容剥掉控制码后原样写入，不处理 `\r` 覆盖效果、不加时间戳。
11. 新增 `fs:allow-write-text-file` 的 `**` 作用域（安全面扩大，**已确认接受**）。
12. 日志同时记录远端输出与客户端断线横幅（横幅剥掉颜色后写入）。

## 留给 builder 的决定

- 菜单/子菜单/查找浮层的具体间距、圆角、阴影与动画，按现有设计 token 对齐。
- 查找高亮的最终色值（在给定明暗两组里按可读性微调）。
- `AnsiStripper` 状态机的内部结构与转义序列覆盖顺序。
- 日志刷新定时器、缓冲阈值的具体实现形式（满足 200ms / 32 KiB 语义即可）。
