# GUI 标签页：拖拽排序、悬浮标签、右键重命名

## 意图与为什么

同时开着多个 SSH 会话时，标签顺序只能是连接先后，没法按自己的习惯整理；标签条上只显示连接名，连接上打的标签要回连接列表才看得到；想给某个标签起个临时备注（比如「这台在跑迁移」），又不能改已保存连接的名字。本次只改**当前标签页的交互**，不动连接定义。

## 目标 / 非目标 / 反目标

- 目标：
  1. 左键按住标签横向拖动，拖动时其余标签实时让位，松手后新顺序立即生效。
  2. 鼠标悬浮标签时显示该连接保存的**标签本身**（如 `生产、堡垒机`），不带 `标签：` 前缀；没有标签就不显示提示。
  3. 右键标签弹出菜单，仅一项「重命名」，原地编辑当前 tab 标题。
- 非目标：
  - 不改连接列表里的标签、分组和保存名称；不写后端或配置文件。
  - 不做持久化：顺序和自定义标题只存在于本次运行的内存里（会话表本身就不持久化）。
  - 不动移动端 UI。
- 反目标（做错就算失败）：
  - 拖拽与点击切换冲突——轻点必须只是切换，绝不能触发排序。
  - 自定义标题破坏现有的同名标签 `:0/:1` 编号逻辑。
  - 临时连接、调试会话或已删除连接记录悬浮出空前缀 / 空提示。

## 现状与约束

- `TabBar.tsx` 目前按 `sessions` 对象键的插入顺序渲染。连接成功时临时 id 被删、真实 id 重新插入，标签会**跳到末尾**。
- Windows 下 Tauri 在原生层截走 HTML5 拖放，必须用 pointer 事件自己实现（连接列表 `ConnectionList.tsx` 已是这套做法）。
- 右键菜单复用现成的 `components/ui/ContextMenu.tsx`。
- 标签数据来自 `session.configId → connections` 查找；调试会话、临时连接没有已保存连接。
- 隐私模式只涉及主机 / 端口；本提示只显示 tags，不需要额外脱敏。

## 备选方案（已排除）

1. **直接重排 `sessions` 对象键**：不新增字段、改动最小，但显示顺序隐式依赖键顺序，临时 id → 真实 id 以及以后任何增删键都可能再次打乱；排除。
2. **拖到目标标签上松手后只交换两者**：代码更少，但没有实时让位，手感明显差一截；排除。

## 选定的做法

### store（`src/stores/sessionStore.ts`、`src/lib/types.ts`）

- `Session` 增加 `title?: string`。
- `SessionState` 增加 `tabOrder: string[]`：
  - 新建会话（`connect` / `connectWithSavedPassword` / `connectWithSavedPassphrase` / `connectBastion` / `connectDebugServer`）把 tempId 追加到末尾；
  - 连接成功后 id 替换时，在 `tabOrder` 中**原地替换**（顺带修掉标签跳末尾的问题）；
  - `disconnect` 时移除。
- 新增纯函数 `orderedSessions(sessions, tabOrder)`：按 `tabOrder` 取存在的会话，再把未列出的会话按对象键顺序补到末尾。顺序表永不丢会话，也兼容旧状态和单测里只重置 `sessions` 的情况。
- 新增 actions：
  - `moveSession(dragId, beforeId: string | null)`：基于有效顺序移除 dragId，插到 `beforeId` 之前；`beforeId = null` 表示末尾。
  - `renameSession(id, title: string | null)`：trim 后写入 `Session.title`；空串 / null 删除该字段，恢复默认名。

### TabBar（`src/components/terminal/TabBar.tsx`）

- 渲染顺序改为 `orderedSessions(...)`。
- **悬浮**：标签外层 `title={tags.join('、')}`；无 tags 时为 `undefined`。
- **拖拽**：pointerdown 记录起点；水平位移超过约 4px 才进入拖拽，否则保持普通点击。进入拖拽时量一次各标签 rect 和滚动位置；移动中按指针相对各标签中线算落点，其余标签让位、被拖标签跟随指针；靠近标签栏左右边缘约 24px 自动滚动；pointerup 提交 `moveSession`，pointercancel 还原。拖拽结束后吞掉紧随其后的那一次 click，避免误切换。
- **右键**：`preventDefault`、选中该标签，在光标处打开 `ContextMenu`，仅「重命名」。
- **重命名**：该标签的 label 原地换成 input（预填当前显示名并全选），Enter / 失焦提交，Esc 取消；提交值 trim 为空则清除自定义名、恢复默认。重命名中的标签不响应拖拽和点击切换。
- **显示名**：`session.title?.trim() || 默认名`；现有同名连接的 `:0/:1` 编号只用于默认名，自定义名原样显示。

### 测试

- `sessionStore.test.ts`：连接中追加、成功后原地换 id、断开移除、`moveSession` 的前后移动、`renameSession` 的设置与清空。
- `TabBar.test.tsx`：有 / 无 tags 的 title；右键菜单 → 重命名输入 → 提交 / 取消 / 清空；拖拽提交顺序（pointer 事件 + mock rect），以及「轻点只切换不排序」。

## 留给实现者的裁定

- 关闭当前标签后激活哪一个：保持现有「最后一个会话」逻辑不变（移动端共用，本次不扩大范围）。
- 拖拽的抬起阴影、让位时长等视觉细节沿用连接列表的观感。
- 标签栏滚动条显隐沿用现状。
