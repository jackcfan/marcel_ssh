# 会话标签栏：隐藏横向滚动条 + 全部会话下拉

日期：2026-12-02
状态：已批准

## 意图

桌面端会话标签栏（`src/components/terminal/TabBar.tsx`）在会话较多时会出现一条
8px 的横向滚动条，既挤占标签高度，也不好看。参考 dbx 的做法：去掉可见滚动条，
在标签栏最右侧常驻一个下拉按钮，点开列出全部会话，可搜索、切换、逐个关闭。

## 非目标

- 不改移动端（移动端一次只显示一个会话，走 `MobileTabBar`，没有这套标签栏）。
- 不改标签的拖拽排序、右键重命名、双击复制连接等既有交互。
- 不做「关闭全部 / 关闭其它」这类批量操作。

## 方案

### 1. 顶部条拆成「可滚动标签区 + 固定下拉按钮」

```
┌ uat-utg 2 × │ prd-utg 1 × │ prd-crm × │ …（滚轮可滚，无滚动条） [⌄] ┐
                                                      ┌────────────────────┐
                                                      │ 🔍 搜索会话...      │
                                                      │ ● uat-mysql      × │
                                                      │ ● prd-mysql      × │
                                                      └────────────────────┘
```

- 外层仍是 `h-8`、`bg-surface`、`border-b` 的那一条，左侧标签容器改为
  `flex-1 min-w-0 overflow-x-auto`，并加一个 `.scrollbar-none` 工具类
  （`scrollbar-width: none` + `::-webkit-scrollbar { display: none }`）：
  **保留滚动能力**（滚轮、拖拽边缘自动滚动都依赖滚动容器），只把滚动条藏掉。
  普通鼠标的竖向滚轮也映射为横向滚动（触控板的横向滚动不拦截；Shift+滚轮
  仍按浏览器原生行为工作）。
- 外层右侧固定一个 `h-7 w-7` 的 `ChevronDown` 按钮，常驻显示（与 dbx 一致，
  不根据是否溢出切换显隐），`title="全部会话"`，不参与横向滚动。

### 2. 下拉浮层（新组件 `SessionSwitcherMenu`）

- 用 `createPortal` 挂到 `document.body`，`fixed` 定位在按钮正下方、右缘对齐按钮；
  宽度 320px，最大高度按视口剩余空间收敛。浮层底用 **实色**（
  `bg-surface-overlay border border-edge-subtle shadow-overlay`）而不是玻璃：
  浮层下方是持续重绘的 xterm canvas，玻璃的 backdrop 采样会丢高亮背景
  （与 `ContextMenu` 的 `material="solid"` 同一原因）。
- 顶部搜索框自动聚焦，支持空格分词（每个词都要命中，大小写不敏感），
  匹配标签显示名与连接地址（`connectionId`）。
- 列表按**标签顺序**（`orderedSessions` 的结果）排列，每行：
  `StatusDot`（未读黄点复用现有 `unread` 语义）+ 显示名 + 关闭 `×`。
  当前会话高亮（`bg-fill`）；无匹配时显示「没有匹配的会话」。
- 交互：
  - 点行 → `setActiveSession(id)` 并关闭浮层。
  - 点行内 `×` → 走现有 `disconnect` + `onDisconnected` 逻辑，**浮层不关**，
    方便连续关多个。
  - 点浮层外部、按 Esc、再点一次按钮 → 收起。
  - `ArrowUp` / `ArrowDown` 移动高亮，`Enter` 切换；鼠标悬停同步高亮。
  - 进出场复用 `useAnimatedPresence` 与 `dropdown-enter` / `dropdown-exit`。

### 3. 当前标签自动滚进视野

新增 effect：`activeSessionId` 变化（或会话数量变化）时，把
`[data-tab-id="${activeSessionId}"]` 以 `scrollIntoView({ block: 'nearest',
inline: 'nearest' })` 滚进标签区。隐藏滚动条后，从下拉切换、快捷键切换、关闭
当前标签落到别的标签时，不能让当前标签停在看不见的位置。jsdom 没有
`scrollIntoView`，调用处用可选链兜底。

## 测试

- `SessionSwitcherMenu`（组件测试）：
  - 按传入顺序渲染全部会话；当前会话带高亮。
  - 多个关键字同时命中才显示；无匹配显示空态。
  - 点行触发 `onSelect`；点行内 `×` 触发 `onCloseSession` 且不触发 `onSelect`。
  - 键盘上下移动高亮、Enter 选中、Esc 请求关闭；外部 pointerdown 请求关闭。
- `TabBar`：
  - 渲染「全部会话」按钮，点击展开浮层并列出全部会话。
  - 标签滚动容器带 `scrollbar-none`（滚动条隐藏）。
  - 切换会话时对对应标签调用 `scrollIntoView`。

## 风险与取舍

- 标签区仍可能横向滚动（滚轮 / 拖拽时），只是看不到滚动条；下拉浮层是发现
  隐藏标签的主要入口，所以按钮常驻，不只在溢出时出现。
- 浮层宽度固定 320px，窄窗口下按 `calc(100vw - 16px)` 收缩；会话名过长时截断。
- 行内关闭按钮常显而非悬停显：浮层本身就是批量管理入口，常显更易点中。
