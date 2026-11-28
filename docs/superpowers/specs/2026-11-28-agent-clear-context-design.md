# 智能助手命令面板新增「清空上下文」

## 意图与为什么

智能助手的 `/` 命令面板现在只有「切换 Agent 模式」「压缩上下文」「分叉会话」三条命令。用户想再加一条「清空上下文」：把**当前会话的全部消息**清掉、让 AI 忘掉之前所有对话、从头开始，但**保留会话本身和标题**（不新开会话、不改变历史列表条目）。这是「压缩上下文」的彻底版——压缩是摘要后保留摘要卡，清空是整段抹掉。

用户已明确：**不需要确认弹窗**（该操作不可逆，但用户要求直接执行）。

## 目标 / 非目标 / 反目标

- 目标：
  1. `/` 面板新增「清空上下文」命令，桌面与移动端都可用（共用同一菜单组件）。
  2. 执行后当前会话消息（含压缩卡、tool 卡片、图片）全部清除，DB 与内存一致；plan 与 plan 快照一并清除。
  3. 会话条目、标题、置顶/模型/思考档位记忆、未发送草稿**保留**。
- 非目标：
  - 不新开会话、不删会话条目、不触碰归档列表。
  - 不做撤销（用户已明确不要弹窗、不做回滚）。
  - 不改「压缩上下文」「分叉会话」的既有语义。
- 反目标（做错就算失败）：
  - 消息在内存里清了、DB 里还留着（重载后旧消息回来）。
  - 图片文件残留成孤儿（清空不彻底）。
  - 任务运行中 / 压缩中仍能触发清空（与既有 busy 守卫冲突，导致消息被吞）。

## 约束

- 消息表（`messages`）单表存「活跃窗口 + 归档/压缩前历史」两层，清空必须整表按 `conversation_id` 删。
- 跨设备同步按行捕获变更：整会话删消息**不加** `suppress_capture`（镜像 `delete_messages_from_timestamp`），让逐条墓碑同步到其它设备——会话行仍在，不能像 `delete_conversation_cascade` 那样靠会话墓碑级联；`messages` 表 `mass_delete_limit=0`，无大量删除闸、不会刷爆同步面板。
- 图片目录在库外（`image_store` 分桶），删库内行后要单独删 `image_store::delete_conversation_images(id)`。
- plan 存两张表（`plans` + `plan_snapshots`）+ 内存 `AppState.plans`，三者都要清。

## 备选方案（已排除）

1. **复用 `agent_truncate_conversation(conv, "1970-01-01T00:00:00Z")`**：`delete_messages_from_timestamp` 会**保留第一条 user 消息的图片**（撤回语义，清空会留孤儿文件）、需要魔数时间戳、plan 恢复是「部分撤回」专用逻辑。语义对不上「清空」，被否。
2. **删会话再新建（等价左上角 `+`）**：会留下一个新历史条目、丢掉原会话标题，不是用户要的「清空当前会话」，被否。
3. **前端-only 的 `clearMessages`**：只清内存不清 DB，重载即回，被否。

## 选定的做法

### 后端

- `messages.rs` 新增 `clear_conversation_messages(conversation_id) -> RusqliteResult<usize>`：
  1. 事务内 `DELETE FROM messages WHERE conversation_id = ?`（**不加** `suppress_capture`）+ `touch_at` 更新会话 `updated_at`；
  2. 提交后 `image_store::delete_conversation_images(conversation_id)` 回收整会话图片；
  3. 失效 `has_readable_history` 缓存；返回删除条数。
- `agent_conversation.rs` 新增 `#[tauri::command] agent_clear_conversation(conversation_id)`：
  1. busy 守卫（`conversation_subtree_is_busy` 同口径：任务在跑 / 压缩中 → `Err`）；
  2. 调 `clear_conversation_messages`；
  3. 清 plan：`delete_plans_by_conversation` + `delete_plan_snapshots_from(conv, "1970-01-01T00:00:00Z")`（清全部快照）+ 从 `AppState.plans` 移除该会话的 task。
- `lib.rs` 注册 `agent_clear_conversation`。

### 前端

- `tauri.ts` 加 `agentClearConversation(conversationId)`。
- `conversationStore.ts` 加 `clearConversation(conversationId)`：busy 守卫（visible 错误）→ `await agentClearConversation` → 清 `messages[convId] = []`、`hasEarlierMessages[convId] = false`、`useTaskStore.clearPlansByConversation(convId)`、`useTurnFoldStore.clearConversation(convId)`；**保留**会话条目、标题、草稿。
- `agentCommandEntries.ts`：`MenuEntry` command 联合加 `'clear'`，新增「清空上下文」条目（keywords：清空/clear/context/上下文/重置）。
- `AgentCommandMenu.tsx`：加 `onClear` prop，`executeEntry` 里 `clear` → 关面板后 `onClear()`。
- `AgentPanel.tsx` / `MobileAgentHost.tsx`：各加 `handleClear`（`useConversationStore.getState().clearConversation(activeConversationId)`），传给 `AgentCommandMenu` 的 `onClear`。

## 留给实现者的裁定

- 清空是否顺带把会话 `updatedAt` 置为「当前」或「空」——建议 `touch_at`（同 truncate），列表排序按最近操作上浮，符合直觉。
- `clearConversation` 失败提示复用输入区上方既有提示位（`showNotice`，同分叉失败），文案「清空失败：{原因}」。
- 是否需要把标题「新会话」重置——不需要，保留标题是用户明确要求。
