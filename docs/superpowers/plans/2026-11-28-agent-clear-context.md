# 智能助手「清空上下文」命令 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 在智能助手 `/` 命令面板新增「清空上下文」命令——清空当前会话全部消息（含压缩卡、tool 卡片、图片）并清掉 plan，但保留会话条目、标题与草稿，桌面与移动端都生效。

**Architecture:** 新增一条后端专用清空路径（不复用撤回的 `agent_truncate_conversation`），由后端 DB 层删消息+图片，命令层做 busy 守卫并清 plan/快照/内存 plans；前端加 store action 与命令菜单条目，桌面 `AgentPanel` 与移动端 `MobileAgentHost` 各自接一个 handler。

**Tech Stack:** Tauri 2 (Rust + rusqlite)、React 19 + TypeScript、Zustand、Vitest。

**Spec:** `docs/superpowers/specs/2026-11-28-agent-clear-context-design.md`

## Global Constraints

- **不自动 commit**：用户自行提交，本计划所有任务**不包含 commit 步骤**（用户既有偏好，覆盖默认流程）。
- 清空必须清 DB + 内存 + 图片 + plan + plan 快照，**保留**会话条目/标题/置顶/模型/思考档位记忆/草稿。
- 任务运行中或压缩中一律拒绝清空（与既有 `conversationIsBusy` / `conversation_subtree_is_busy` 同口径）。
- 消息删除**不加**同步捕获抑制（镜像 `delete_messages_from_timestamp`，让删除同步到其它设备；会话行仍在，不能像 `delete_conversation_cascade` 那样靠会话墓碑级联）。
- 文案：命令标签「清空上下文」；失败提示「清空失败：{原因}」；busy 拒绝「会话正在运行，请先停止任务再清空」。
- 前端 `clearConversation` 不触碰 `useAgentDraftStore`（保留草稿）。

## Review Focus

1. **清空后重载旧消息又回来**（只清了内存/只清了活跃窗口）—— `clear_conversation_messages` 整表按 `conversation_id` 删，前端 store 同时清内存。→ Task 1、Task 3 各自钉住。
2. **图片文件残留成孤儿**——清空后整会话图片目录被删。→ Task 1 图片测试。
3. **任务运行中仍能触发清空**——命令层 busy 守卫 + 前端 store 守卫。→ Task 2（复用既有 `conversation_subtree_is_busy` 测试）、Task 3 守卫测试。
4. **清空后 plan/todo 列表还在**——后端清 `plans`+`plan_snapshots`+内存 `AppState.plans`，前端清 `taskStore` plans 与 `turnFoldStore`。→ Task 3 store 测试断言。
5. **压缩过的会话清空后 `has_readable_history` 缓存仍为真**——`clear_conversation_messages` 调 `invalidate_readable_history`。→ Task 1 压缩卡测试。

---

### Task 1: 后端 DB 方法 `clear_conversation_messages`

**Files:**
- Modify: `src-tauri/src/agent/conversation/messages.rs`（`impl ConversationDb` 内，`delete_messages_from_timestamp` 附近）
- Test: `src-tauri/src/agent/conversation/messages.rs`（既有 `#[cfg(test)] mod tests`，复用 `create_test_db` / `save_message` / `load_messages` / `save_message_with_images` 等 helper）

**Interfaces:**
- Produces: `pub fn clear_conversation_messages(&self, conversation_id: &str) -> RusqliteResult<usize>`（返回删除条数）。

- [ ] **Step 1: 写失败测试** —— 在 messages.rs 测试模块加两个测试：

```rust
#[test]
fn clear_conversation_messages_deletes_all_messages() {
    let db = create_test_db();
    let conv = db.create_conversation("conn_1", "Clear").unwrap();
    db.save_message(&conv.id, "user", "u1", "2026-01-01T00:00:00Z", None, None).unwrap();
    db.save_message(&conv.id, "assistant", "a1", "2026-01-01T00:00:01Z", None, None).unwrap();
    db.save_message(&conv.id, "tool", "t1", "2026-01-01T00:00:02Z", None, None).unwrap();

    let deleted = db.clear_conversation_messages(&conv.id).unwrap();
    assert_eq!(deleted, 3);
    assert_eq!(db.load_messages(&conv.id).unwrap().len(), 0);
}

#[test]
fn clear_conversation_messages_deletes_images() {
    use crate::agent::image_store;
    use tempfile::tempdir;
    let _guard = image_store::test_lock();
    let dir = tempdir().unwrap();
    image_store::init(dir.path());
    let db = create_test_db();
    let conv = db.create_conversation("conn_1", "ClearImg").unwrap();
    let path = image_store::save_image_bytes(&conv.id, "m0", 0, b"bytes").unwrap();
    db.save_message_with_images(&conv.id, "user", "with img", "2026-01-01T00:00:00Z", None, None,
        Some(&format!(r#"["{}"]"#, path))).unwrap();

    db.clear_conversation_messages(&conv.id).unwrap();
    assert!(!image_store::absolute_path(&path).map(|p| p.exists()).unwrap_or(false));
}
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cd src-tauri && cargo test clear_conversation_messages`
Expected: 编译错误（`clear_conversation_messages` 不存在）。

- [ ] **Step 3: 实现 `clear_conversation_messages`** —— 在 `impl ConversationDb` 里（`delete_messages_from_timestamp` 之后）：

  1. 事务内 `DELETE FROM messages WHERE conversation_id = ?1`，再 `Self::touch_at(&tx, conversation_id, &Utc::now().to_rfc3339())?`，提交；返回删除条数。
  2. 提交后 `crate::agent::image_store::delete_conversation_images(conversation_id)`。
  3. `self.invalidate_readable_history(conversation_id)`（压缩卡已删，缓存失效重查）。
  4. **不加** `suppress_capture`（见 Global Constraints）。

- [ ] **Step 4: 运行测试确认通过**

Run: `cd src-tauri && cargo test clear_conversation_messages`
Expected: PASS（2 个测试）。

- [ ] **Step 5: 补可读历史失效测试**（Review Focus #5）—— 复用既有 `commit_compaction`（参考 `test_load_active_and_earlier_messages_with_compaction`）：

```rust
#[test]
fn clear_conversation_messages_invalidates_readable_history() {
    let db = create_test_db();
    let conv = db.create_conversation("conn_1", "ClearCompact").unwrap();
    db.save_message(&conv.id, "user", "u1", "2026-01-01T00:00:00Z", None, None).unwrap();
    db.save_message(&conv.id, "tool", "t1", "2026-01-01T00:00:01Z", None, None).unwrap();
    let rows = db.load_messages(&conv.id).unwrap();
    let span_end = rows[1].clone();
    db.commit_compaction(&conv.id, &[], "【上下文已压缩】summary", &span_end.created_at.to_rfc3339(), &span_end.timestamp).unwrap();
    assert!(db.has_readable_history(&conv.id).unwrap());

    db.clear_conversation_messages(&conv.id).unwrap();
    assert!(!db.has_readable_history(&conv.id).unwrap());
}
```

Run: `cd src-tauri && cargo test clear_conversation_messages_invalidates_readable_history` → PASS。

---

### Task 2: 后端命令 `agent_clear_conversation` + 注册

**Files:**
- Modify: `src-tauri/src/commands/agent_conversation.rs`（`agent_truncate_conversation` 之后）
- Modify: `src-tauri/src/lib.rs`（invoke_handler 列表，`agent_truncate_conversation` 附近，约 line 1270）

**Interfaces:**
- Consumes: `clear_conversation_messages`（Task 1）、既有 `clear_conversation_plans(&AppState, &str, &HashSet<String>)`（本文件私有 fn）、`delete_plan_snapshots_from`（plans.rs）、`conversation_subtree_is_busy`（本文件私有 fn）。
- Produces: `#[tauri::command] pub async fn agent_clear_conversation(state: State<'_, AppState>, conversation_id: String) -> Result<usize, AppError>`。

- [ ] **Step 1: 实现命令** —— 函数体按序：

  1. busy 守卫：`let tasks = state.agent_tasks.read();` → `conversation_subtree_is_busy(&tasks, &state.compactions, &[conversation_id.clone()])` 为真则 `return Err(AppError::Agent("会话正在运行，请先停止任务再清空".to_string()));`；随后 `drop(tasks)`。
  2. `let deleted = state.conversation_db.clear_conversation_messages(&conversation_id).map_err(|e| AppError::Agent(format!("Failed to clear conversation: {e}")))?;`
  3. 收集该会话 task id：`list_plan_task_ids(&conversation_id)` 并集 + 遍历 `state.agent_tasks` 里 `task.conversation_id == conversation_id` 的 task id（与 `agent_truncate_conversation` 第 900–913 行同款逻辑）。
  4. `clear_conversation_plans(&state, &conversation_id, &task_ids_to_clear);`
  5. 清全部 plan 快照：`let _ = state.conversation_db.delete_plan_snapshots_from(&conversation_id, "1970-01-01T00:00:00Z");`
  6. `log::info!("Cleared conversation: {} (deleted={})", conversation_id, deleted); Ok(deleted)`

- [ ] **Step 2: 注册命令** —— 在 `lib.rs` invoke_handler 列表 `agent_truncate_conversation` 一行后加 `commands::agent_conversation::agent_clear_conversation,`。

- [ ] **Step 3: 编译 + 后端测试全绿**

Run: `cd src-tauri && cargo test`
Expected: 编译通过、既有测试 + Task 1 新测试全 PASS（命令的 busy 守卫已由既有 `conversation_subtree_is_busy` 测试覆盖，无需新增 AppState 集成测试）。

---

### Task 3: 前端 tauri 包装 + store `clearConversation`

**Files:**
- Modify: `src/lib/tauri.ts`（`agentTruncateConversation` 附近，约 line 676）
- Modify: `src/stores/conversationStore.ts`（`ConversationState` 接口 + 实现）
- Test: `src/stores/conversationStore.test.ts`（扩展现有 mock 列表）

**Interfaces:**
- Consumes: `useTaskStore.getState().clearPlansByConversation(id)`、`useTurnFoldStore.getState().clearConversation(id)`、`conversationIsBusy(id)`。
- Produces:
  - `tauri.ts`: `export async function agentClearConversation(conversationId: string): Promise<number>`（`invoke<number>("agent_clear_conversation", { conversationId })`）。
  - store: `clearConversation: (conversationId: string) => Promise<void>;`

- [ ] **Step 1: 写失败测试** —— 在 `conversationStore.test.ts`：把 `agentClearConversation` 加进 `vi.hoisted` 返回对象、顶部解构与 `vi.mock('@/lib/tauri', ...)` 三处（各一行 `agentClearConversation: vi.fn()`）。加一个测试：

```ts
it('clearConversation 清空消息与 plan、保留会话条目与草稿', async () => {
  const conv: AgentConversation = { id: 'c1', connectionId: 'conn', title: '标题', createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-01T00:00:00Z' };
  useConversationStore.setState({
    conversations: { c1: conv },
    messages: { c1: [{ id: 'm1', role: 'user', content: 'hi', timestamp: '2026-01-01T00:00:00Z' }] },
    hasEarlierMessages: { c1: true },
    activeConversationId: 'c1',
  });
  agentClearConversation.mockResolvedValue(1);

  await useConversationStore.getState().clearConversation('c1');

  expect(agentClearConversation).toHaveBeenCalledWith('c1');
  expect(useConversationStore.getState().messages.c1).toEqual([]);
  expect(useConversationStore.getState().hasEarlierMessages.c1).toBe(false);
  expect(useConversationStore.getState().conversations.c1).toEqual(conv);
});
```

（另加一个断言 plan 已清：测试前 `useTaskStore` 塞一条该会话的 plan，断言 `useTaskStore.getState().clearPlansByConversation` 的效果——通过 `vi.spyOn(useTaskStore.getState(), 'clearPlansByConversation')` 或直接检查 store 内 plans 为空；turnFold 同理。）

- [ ] **Step 2: 运行测试确认失败**

Run: `npx vitest run src/stores/conversationStore.test.ts -t "clearConversation"`
Expected: FAIL（`clearConversation is not a function` / `agentClearConversation` 未定义）。

- [ ] **Step 3: 实现 `clearConversation`** —— `tauri.ts` 加包装；`conversationStore.ts`：

```ts
clearConversation: async (conversationId: string) => {
  if (conversationIsBusy(conversationId)) {
    throw new Error('会话正在运行，请先停止任务再清空');
  }
  await tauri.agentClearConversation(conversationId);
  set((state) => ({
    messages: { ...state.messages, [conversationId]: [] },
    hasEarlierMessages: { ...state.hasEarlierMessages, [conversationId]: false },
  }));
  useTaskStore.getState().clearPlansByConversation(conversationId);
  useTurnFoldStore.getState().clearConversation(conversationId);
},
```

（接口里同步加 `clearConversation: (conversationId: string) => Promise<void>;`。**不**调 `useAgentDraftStore.discard`。）

- [ ] **Step 4: 运行测试确认通过**

Run: `npx vitest run src/stores/conversationStore.test.ts`
Expected: PASS（含新增用例）。

---

### Task 4: 命令菜单条目 + `onClear` prop

**Files:**
- Modify: `src/components/agent/agentCommandEntries.ts`
- Modify: `src/components/agent/AgentCommandMenu.tsx`
- Test: `src/components/agent/AgentCommandMenu.test.ts`

**Interfaces:**
- Consumes: 无。
- Produces:
  - `MenuEntry` command 联合的 `id` 加 `'clear'`。
  - `AgentCommandMenuProps` 加 `onClear: () => void;`。

- [ ] **Step 1: 改既有测试期望** —— `AgentCommandMenu.test.ts` line 35 的 `expect(commands).toEqual(['toggle-mode', 'compact', 'fork'])` 改为 `['toggle-mode', 'compact', 'fork', 'clear']`；新增一个过滤用例：

```ts
it('filters clear command by keyword', () => {
  const entries = buildAgentCommandEntries({ modeSubmenu: false, query: '清空', skills, currentModeLabel: 'AGENT' });
  expect(entries.filter((e) => e.kind === 'command').map((e) => e.kind === 'command' ? e.id : '')).toEqual(['clear']);
});
```

Run: `npx vitest run src/components/agent/AgentCommandMenu.test.ts` → 期望 FAIL（现有断言不匹配）。

- [ ] **Step 2: 实现条目** —— `agentCommandEntries.ts`：

  1. `MenuEntry` 的 command `id` 联合加 `'clear'`。
  2. `buildAgentCommandEntries` 里 `fork` 条目之后加：

```ts
if (matchesCommand('清空上下文', ['清空', 'clear', 'context', '上下文', '重置'], q)) {
  commandEntries.push({ kind: 'command', id: 'clear', label: '清空上下文',
    keywords: ['清空', 'clear', 'context', '上下文', '重置'] });
}
```

- [ ] **Step 3: 实现 `onClear`** —— `AgentCommandMenu.tsx`：

  1. props 加 `onClear: () => void;`（解构处同步）。
  2. `executeEntry` 的 command 分支：`onClose();` 后改为三分支 `if (entry.id === 'fork') onFork(); else if (entry.id === 'clear') onClear(); else onCompact();`。

- [ ] **Step 4: 运行测试确认通过**

Run: `npx vitest run src/components/agent/AgentCommandMenu.test.ts`
Expected: PASS。

---

### Task 5: 接线桌面 + 移动端

**Files:**
- Modify: `src/components/agent/panel/AgentComposer.tsx`（props 加 `onClear`，透传给 `AgentCommandMenu`）
- Modify: `src/components/agent/AgentPanel.tsx`（加 `handleClear`，传 `onClear={handleClear}` 给 `AgentComposer`）
- Modify: `src/mobile/MobileAgentHost.tsx`（加 `handleClear`，传 `onClear={handleClear}` 给 `AgentCommandMenu`）

**Interfaces:**
- Consumes: `useConversationStore.getState().clearConversation(id)`、`getErrorMessage`（桌面用 `showNotice`，移动端用 `showRollbackHint`）。
- Produces: 无对外接口（纯接线）。

- [ ] **Step 1: `AgentComposer.tsx`** —— 接口与解构加 `onClear: () => void;`，`<AgentCommandMenu ...>` 加 `onClear={onClear}`。

- [ ] **Step 2: `AgentPanel.tsx`** —— 在 `handleForkWhole` 之后加：

```ts
const handleClear = () => {
  if (!activeConversationId) return;
  useConversationStore
    .getState()
    .clearConversation(activeConversationId)
    .catch((err) => {
      console.error('Failed to clear conversation:', err);
      showNotice(`清空失败：${getErrorMessage(err)}`, true);
    });
};
```

`<AgentComposer ...>` 加 `onClear={handleClear}`。

- [ ] **Step 3: `MobileAgentHost.tsx`** —— 在 `handleForkWhole` 之后加同款 `handleClear`（失败提示用 `showRollbackHint(\`清空失败：${getErrorMessage(err)}\`)`），`<AgentCommandMenu ...>`（约 line 1042）加 `onClear={handleClear}`。

- [ ] **Step 4: 类型检查 + 相关测试**

Run: `npx tsc --noEmit` 与 `npx vitest run src/components/agent/AgentCommandMenu.test.ts src/stores/conversationStore.test.ts`
Expected: 类型通过、测试 PASS。

---

## Self-Review 备注

- 覆盖检查：spec 的「后端清消息/图片、命令 busy+清 plan/快照、前端 store、菜单条目、双端接线」均有对应任务。
- 未加 commit 步骤：用户自行提交（Global Constraints）。
- `clearConversation` 保留草稿：Task 3 实现里显式不调 `discard`。
- `delete_plan_snapshots_from(conv, "1970-01-01T00:00:00Z")` 用 epoch 哨兵清全部快照——与设计文档一致；如需更干净可另加 `delete_plan_snapshots_by_conversation`，但当前复用已有方法、改动最小。
