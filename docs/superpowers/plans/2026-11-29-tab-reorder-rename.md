# 标签页拖拽排序 / 悬浮标签 / 右键重命名 实现计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让桌面端 SSH 标签页支持拖拽重排、悬浮显示连接标签、右键原地重命名当前标签。

**Architecture:** `sessionStore` 新增显式的 `tabOrder` 顺序表，并在会话生命周期各节点维护；`TabBar` 按有效顺序渲染，复用现有 `ContextMenu` 做右键菜单，拖拽用 pointer 事件封装在 `useTabDragReorder` hook 中（Tauri 在 Windows 上会截走 HTML5 拖放）。

**Tech Stack:** React 18、Zustand、TypeScript、Vitest + jsdom、Tailwind。

**Spec:** `docs/superpowers/specs/2026-11-29-tab-reorder-rename-design.md`

## Global Constraints

- 顺序和自定义标题**只存在于本次运行的内存**里；不写后端、不写配置文件、不修改 `SavedConnection`。
- 标签提示只显示 `tags`，用 `、` 连接，**不加 `标签：` 前缀**；没有标签就完全不挂提示。
- 自定义标题原样显示，不参与现有同名连接的 `:0/:1` 编号；提交空白则清除自定义名、恢复默认名。
- 拖拽**不得使用 HTML5 drag-and-drop**，必须用 pointer 事件；Windows 下 Tauri 会截走 HTML5 拖放。
- 不修改移动端 UI，也不改变「关闭当前标签后激活最后一个会话」的现有逻辑。
- 本项目约定：**不自动 git commit**，每个任务结束时保持可运行、测试通过，由用户自行提交。

## Review Focus

- 拖拽松手后浏览器补发的 click 导致意外切换标签 → 拖拽结束后必须吞掉紧接着的 click；轻点仍只切换。
- 连接中拖过的标签，在临时 id 换成真实 id 时丢失位置 → 换 id 必须原地替换。
- 重命名按 Esc 后失焦又把旧草稿提交 → Esc 必须取消且不再提交。
- 临时连接 / 调试会话 / 已删除连接记录悬浮出空提示或 `标签：` 前缀 → 无 tags 时不挂 title。
- 断开连接后 `tabOrder` 残留旧 id → 渲染前必须过滤，不能出现空标签或错位。

---

## File Structure

- Create `src/lib/sessionOrder.ts` — 纯函数：按 `tabOrder` 得出有效渲染顺序。
- Create `src/lib/sessionOrder.test.ts` — 该纯函数的单测。
- Modify `src/lib/types.ts` — `Session` 增加 `title?: string`。
- Modify `src/stores/sessionStore.ts` — `tabOrder` 状态、生命周期维护、`moveSession`、`renameSession`。
- Modify `src/stores/sessionStore.test.ts` — 顺序与 action 的单测。
- Create `src/components/terminal/useTabDragReorder.ts` — 横向 pointer 拖拽与让位计算。
- Modify `src/components/terminal/TabBar.tsx` — 有序渲染、tags 悬浮、右键菜单、原地重命名、接入拖拽。
- Modify `src/components/terminal/TabBar.test.tsx` — 上述交互的组件测试。

---

### Task 1: 会话顺序表与有效顺序

**Files:**
- Create: `src/lib/sessionOrder.ts`
- Create: `src/lib/sessionOrder.test.ts`
- Modify: `src/stores/sessionStore.ts:12-43`（interface）、`:113-115`（初始状态）、`:133-138`（debug 会话）、`:160-163` / `:211-214` / `:265-268` / `:315-318`（四条连接路径的首次 set）、`:168-177` / `:222-231` / `:276-285` / `:333-342`（成功后的 id 替换）、`:437-447`（disconnect）
- Test: `src/stores/sessionStore.test.ts`

**Interfaces:**
- Consumes: `Session`（`src/lib/types.ts`）
- Produces:
  - `orderedSessions(sessions: Record<string, Session>, tabOrder: string[]): Session[]`
  - `SessionState.tabOrder: string[]`（初始 `[]`）

- [ ] **Step 1: 写纯函数的失败测试**

创建 `src/lib/sessionOrder.test.ts`：

```ts
import { describe, expect, it } from 'vitest';
import { orderedSessions } from './sessionOrder';
import type { Session } from './types';

const s = (id: string): Session => ({
  id,
  connectionId: id,
  status: 'connected',
  createdAt: '2026-01-01T00:00:00Z',
});

describe('orderedSessions', () => {
  it('按 tabOrder 排序', () => {
    const sessions = { a: s('a'), b: s('b'), c: s('c') };
    expect(orderedSessions(sessions, ['c', 'a', 'b']).map((x) => x.id)).toEqual([
      'c',
      'a',
      'b',
    ]);
  });

  it('过滤 tabOrder 中已不存在的会话，并把漏掉的会话补到末尾', () => {
    const sessions = { a: s('a'), b: s('b') };
    expect(orderedSessions(sessions, ['ghost', 'b']).map((x) => x.id)).toEqual([
      'b',
      'a',
    ]);
  });

  it('tabOrder 为空时按对象键顺序返回', () => {
    const sessions = { b: s('b'), a: s('a') };
    expect(orderedSessions(sessions, []).map((x) => x.id)).toEqual(['b', 'a']);
  });
});
```

- [ ] **Step 2: 运行测试确认失败**

Run: `pnpm exec vitest run src/lib/sessionOrder.test.ts`
Expected: FAIL，报 `Failed to resolve import "./sessionOrder"`。

- [ ] **Step 3: 实现 `src/lib/sessionOrder.ts`**

```ts
import type { Session } from './types';

/**
 * 标签栏的渲染顺序：先按显式的 tabOrder，再把 tabOrder 里没有的会话
 * 按对象键顺序补到末尾。顺序表因此永远不会让会话从界面上消失。
 */
export function orderedSessions(
  sessions: Record<string, Session>,
  tabOrder: string[],
): Session[] {
  const result: Session[] = [];
  const seen = new Set<string>();
  for (const id of tabOrder) {
    const session = sessions[id];
    if (!session || seen.has(id)) continue;
    result.push(session);
    seen.add(id);
  }
  for (const session of Object.values(sessions)) {
    if (seen.has(session.id)) continue;
    result.push(session);
    seen.add(session.id);
  }
  return result;
}
```

- [ ] **Step 4: 运行测试确认通过**

Run: `pnpm exec vitest run src/lib/sessionOrder.test.ts`
Expected: PASS，3 个用例全绿。

- [ ] **Step 5: 写 store 维护顺序表的失败测试**

在 `src/stores/sessionStore.test.ts` 的 `beforeEach` 里补上 `tabOrder: []`：

```ts
useSessionStore.setState({
  sessions: {},
  activeSessionId: null,
  tabOrder: [],
});
```

在文件末尾追加（`deferred` helper 放在测试文件顶部即可）：

```ts
function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((res) => {
    resolve = res;
  });
  return { promise, resolve };
}

describe('tabOrder 维护', () => {
  it('新会话追加到末尾', async () => {
    sshConnect.mockResolvedValueOnce('session-a');
    vi.mocked(tauri.sshListSessions).mockResolvedValueOnce(['session-a']);

    await useSessionStore.getState().connect({ ...makeConfig(), connectionId: 'conn-a' });

    expect(useSessionStore.getState().tabOrder).toEqual(['session-a']);
  });

  it('临时 id 换成真实 id 时原地替换，不打乱位置', async () => {
    sshConnect.mockResolvedValueOnce('session-a');
    vi.mocked(tauri.sshListSessions).mockResolvedValueOnce(['session-a']);
    await useSessionStore.getState().connect({ ...makeConfig(), connectionId: 'conn-a' });

    const pending = deferred<string>();
    sshConnect.mockReturnValueOnce(pending.promise);
    const connecting = useSessionStore
      .getState()
      .connect({ ...makeConfig(), connectionId: 'conn-b' });
    const tempId = useSessionStore.getState().activeSessionId!;

    // 模拟用户在连接完成前把它拖到最前
    useSessionStore.setState({ tabOrder: [tempId, 'session-a'] });

    vi.mocked(tauri.sshListSessions).mockResolvedValueOnce(['session-b']);
    pending.resolve('session-b');
    await connecting;

    expect(useSessionStore.getState().tabOrder).toEqual(['session-b', 'session-a']);
  });

  it('失败槽位被复用时 tabOrder 不重复追加', async () => {
    sshConnect.mockRejectedValueOnce('第一次失败');
    const config = { ...makeConfig(), connectionId: 'conn-1' };
    await expect(useSessionStore.getState().connect(config)).rejects.toBe('第一次失败');
    expect(useSessionStore.getState().tabOrder).toHaveLength(1);

    sshConnect.mockRejectedValueOnce('第二次失败');
    await expect(useSessionStore.getState().connect(config)).rejects.toBe('第二次失败');
    expect(useSessionStore.getState().tabOrder).toHaveLength(1);
  });

  it('断开连接时从 tabOrder 移除', async () => {
    sshConnect.mockResolvedValueOnce('session-a');
    vi.mocked(tauri.sshListSessions).mockResolvedValueOnce(['session-a']);
    await useSessionStore.getState().connect({ ...makeConfig(), connectionId: 'conn-a' });

    sshConnect.mockResolvedValueOnce('session-b');
    vi.mocked(tauri.sshListSessions).mockResolvedValueOnce(['session-b']);
    await useSessionStore.getState().connect({ ...makeConfig(), connectionId: 'conn-b' });

    await useSessionStore.getState().disconnect('session-a');

    expect(useSessionStore.getState().tabOrder).toEqual(['session-b']);
  });

  it('调试会话也加入 tabOrder', () => {
    const id = useSessionStore.getState().connectDebugServer();
    expect(useSessionStore.getState().tabOrder).toEqual([id]);
  });
});
```

- [ ] **Step 6: 运行测试确认失败**

Run: `pnpm exec vitest run src/stores/sessionStore.test.ts`
Expected: FAIL，`tabOrder` 为 `undefined` 或数组为空。

- [ ] **Step 7: 在 `sessionStore.ts` 中实现顺序表维护**

在 `SessionState` 增加字段，并在 `create` 初始状态加 `tabOrder: []`：

```ts
interface SessionState {
  sessions: Record<string, Session>;
  activeSessionId: string | null;
  /** 标签栏顺序（只存内存）。渲染前用 orderedSessions 过滤失效项。 */
  tabOrder: string[];
  // ...
}
```

四条连接路径与调试会话在**首次写入会话**时追加（注意复用失败槽位时去重）：

```ts
tabOrder: state.tabOrder.includes(tempId)
  ? state.tabOrder
  : [...state.tabOrder, tempId],
```

连接成功、把 `tempId` 换成真实 `sessionId` 时，在同一个 `set` 里原地替换：

```ts
tabOrder: state.tabOrder.map((id) => (id === tempId ? sessionId : id)),
```

`disconnect` 的 `set` 里同步移除：

```ts
tabOrder: state.tabOrder.filter((id) => id !== sessionId),
```

`connectDebugServer` 创建新会话时追加它的 id；已有调试会话直接激活的分支不重复追加。

- [ ] **Step 8: 运行测试确认通过**

Run: `pnpm exec vitest run src/stores/sessionStore.test.ts src/lib/sessionOrder.test.ts`
Expected: PASS。

- [ ] **Step 9: 类型检查**

Run: `pnpm exec tsc --noEmit`
Expected: 无错误。

---

### Task 2: `moveSession` 与 `renameSession`

**Files:**
- Modify: `src/lib/types.ts:316-326`（`Session`）
- Modify: `src/stores/sessionStore.ts`（`SessionState` 与 actions）
- Test: `src/stores/sessionStore.test.ts`

**Interfaces:**
- Consumes: `orderedSessions`（Task 1）
- Produces:
  - `Session.title?: string`
  - `moveSession(dragId: string, beforeId: string | null): void` —— 把 `dragId` 移到 `beforeId` 之前；`beforeId = null` 表示末尾。
  - `renameSession(sessionId: string, title: string | null): void` —— trim 后写入；空串 / null 删除 `title`。

- [ ] **Step 1: 写失败测试**

在 `src/stores/sessionStore.test.ts` 追加：

```ts
const sessionOf = (id: string): Session => ({
  id,
  connectionId: id,
  status: 'connected',
  createdAt: '2026-01-01T00:00:00Z',
});

function seedOrder(ids: string[], tabOrder = ids) {
  useSessionStore.setState({
    sessions: Object.fromEntries(ids.map((id) => [id, sessionOf(id)])),
    tabOrder,
    activeSessionId: ids[0] ?? null,
  });
}

describe('moveSession', () => {
  it('把后面的会话往前挪', () => {
    seedOrder(['a', 'b', 'c']);
    useSessionStore.getState().moveSession('c', 'a');
    expect(useSessionStore.getState().tabOrder).toEqual(['c', 'a', 'b']);
  });

  it('把前面的会话往后挪到指定标签之前', () => {
    seedOrder(['a', 'b', 'c']);
    useSessionStore.getState().moveSession('a', 'c');
    expect(useSessionStore.getState().tabOrder).toEqual(['b', 'a', 'c']);
  });

  it('beforeId 为 null 时挪到末尾', () => {
    seedOrder(['a', 'b', 'c']);
    useSessionStore.getState().moveSession('a', null);
    expect(useSessionStore.getState().tabOrder).toEqual(['b', 'c', 'a']);
  });

  it('tabOrder 缺项时先补齐再移动', () => {
    seedOrder(['a', 'b'], ['b']);
    useSessionStore.getState().moveSession('a', 'b');
    expect(useSessionStore.getState().tabOrder).toEqual(['a', 'b']);
  });

  it('未知会话或 beforeId 等于自己时顺序不变', () => {
    seedOrder(['a', 'b']);
    useSessionStore.getState().moveSession('ghost', 'a');
    expect(useSessionStore.getState().tabOrder).toEqual(['a', 'b']);
    useSessionStore.getState().moveSession('a', 'a');
    expect(useSessionStore.getState().tabOrder).toEqual(['a', 'b']);
  });
});

describe('renameSession', () => {
  it('写入 trim 后的自定义标题', () => {
    seedOrder(['a']);
    useSessionStore.getState().renameSession('a', '  迁移机  ');
    expect(useSessionStore.getState().sessions.a.title).toBe('迁移机');
  });

  it('null 或空白清除自定义标题', () => {
    seedOrder(['a']);
    useSessionStore.getState().renameSession('a', '迁移机');
    useSessionStore.getState().renameSession('a', '   ');
    expect(useSessionStore.getState().sessions.a.title).toBeUndefined();
  });
});
```

顶部需要 `import type { ConnectionConfig, Session } from '@/lib/types';`（现有的 `ConnectionConfig` 导入保持不变，追加 `Session`）。

- [ ] **Step 2: 运行测试确认失败**

Run: `pnpm exec vitest run src/stores/sessionStore.test.ts`
Expected: FAIL，`moveSession is not a function` / `title` 类型不存在。

- [ ] **Step 3: 增加 `Session.title`**

```ts
export interface Session {
  // ...
  /** 用户在标签上自定义的标题；空 = 用连接名。只存内存。 */
  title?: string;
}
```

- [ ] **Step 4: 在 `sessionStore.ts` 中实现两个 action**

在 `SessionState` 增加签名：

```ts
moveSession: (dragId: string, beforeId: string | null) => void;
renameSession: (sessionId: string, title: string | null) => void;
```

实现要点：

- `moveSession`：
  1. `const order = orderedSessions(state.sessions, state.tabOrder).map((s) => s.id)`；
  2. 若 `!order.includes(dragId)` 或 `beforeId === dragId` → 原样返回；
  3. 从 `order` 移除 `dragId`；`beforeId` 存在时插到它的下标前，否则追加到末尾；
  4. 写回 `tabOrder: next`（顺带清理失效 id 和重复项）。
- `renameSession`：找不到会话直接返回；复制会话对象，`title?.trim()` 非空则写入，否则 `delete next.title`；替换 `sessions[sessionId]`。

- [ ] **Step 5: 运行测试确认通过**

Run: `pnpm exec vitest run src/stores/sessionStore.test.ts`
Expected: PASS。

- [ ] **Step 6: 类型检查**

Run: `pnpm exec tsc --noEmit`
Expected: 无错误。

---

### Task 3: TabBar 按顺序渲染 + 标签悬浮提示

**Files:**
- Modify: `src/components/terminal/TabBar.tsx`
- Test: `src/components/terminal/TabBar.test.tsx`

**Interfaces:**
- Consumes: `orderedSessions`（Task 1）、`Session.title`（Task 2）
- Produces: 每个标签外层带 `data-tab-id={session.id}`，供后续 task 的拖拽与测试定位。

- [ ] **Step 1: 扩充测试 mock，并写失败测试**

在 `TabBar.test.tsx` 的 `mocks` 里补：

```ts
tabOrder: [] as string[],
setActiveSession: vi.fn(),
moveSession: vi.fn(),
renameSession: vi.fn(),
```

`useSessionStore` 的 mock 返回值改为：

```ts
selector({
  sessions: mocks.sessions,
  tabOrder: mocks.tabOrder,
  activeSessionId: 's1',
  setActiveSession: mocks.setActiveSession,
  disconnect: vi.fn(),
  reconnect: mocks.reconnect,
  moveSession: mocks.moveSession,
  renameSession: mocks.renameSession,
})
```

`beforeEach` 增加：

```ts
mocks.tabOrder = ['s1'];
mocks.setActiveSession.mockClear();
```

追加测试与辅助函数：

```ts
const SECOND_SESSION: Session = {
  ...FAILED_SESSION,
  id: 's2',
  connectionId: 'deploy@10.0.0.2:22',
};

function tabEl(id: string): HTMLElement | null {
  return document.querySelector(`[data-tab-id="${id}"]`);
}

describe('标签顺序与悬浮提示', () => {
  it('按 tabOrder 渲染标签顺序', () => {
    mocks.sessions = { s1: FAILED_SESSION, s2: SECOND_SESSION };
    mocks.tabOrder = ['s2', 's1'];
    render();

    expect(
      [...document.querySelectorAll('[data-tab-id]')].map((el) =>
        el.getAttribute('data-tab-id'),
      ),
    ).toEqual(['s2', 's1']);
  });

  it('悬浮提示只显示标签本身，不带前缀', () => {
    mocks.connections = [{ ...PW_CONN, tags: ['生产', '堡垒机'] }];
    render();

    expect(tabEl('s1')!.getAttribute('title')).toBe('生产、堡垒机');
  });

  it('没有标签时不挂 title', () => {
    mocks.connections = [{ ...PW_CONN, tags: [] }];
    render();

    expect(tabEl('s1')!.getAttribute('title')).toBeNull();
  });

  it('没有已保存连接（临时 / 调试会话）时不挂 title', () => {
    mocks.connections = [];
    render();

    expect(tabEl('s1')!.getAttribute('title')).toBeNull();
  });

  it('自定义标题原样显示，不参与同名编号', () => {
    mocks.sessions = {
      s1: { ...FAILED_SESSION, title: '迁移机' },
      s2: SECOND_SESSION,
    };
    mocks.tabOrder = ['s1', 's2'];
    render();

    expect(tabEl('s1')!.querySelector('.truncate')?.textContent).toBe('迁移机');
    expect(tabEl('s2')!.querySelector('.truncate')?.textContent).toBe('生产机:1');
  });
});
```

- [ ] **Step 2: 运行测试确认失败**

Run: `pnpm exec vitest run src/components/terminal/TabBar.test.tsx`
Expected: FAIL，标签没有 `data-tab-id` / `title`，顺序也与预期不符。

- [ ] **Step 3: 实现有序渲染与 tags 提示**

`TabBar.tsx`：

- 引入 `orderedSessions`，把 `const sessionList = Object.values(sessions);` 改为：

```ts
const tabOrder = useSessionStore((s) => s.tabOrder);
const sessionList = orderedSessions(sessions, tabOrder);
```

- 在 map 里计算 tags（复用已有的 `savedConnectionOf`）：

```ts
const tags = (savedConnectionOf(session.id)?.tags ?? [])
  .map((tag) => tag.trim())
  .filter(Boolean);
```

- 标签外层 div 增加：

```tsx
data-tab-id={session.id}
title={tags.length > 0 ? tags.join('、') : undefined}
```

- 显示名改为：

```ts
const base = baseLabelOf(session);
const defaultLabel =
  labelCounts[base] > 1 ? `${base}:${dupIndex[session.id]}` : base;
const label = session.title?.trim() || defaultLabel;
```

注意：`labelCounts` / `dupIndex` 仍按 `baseLabelOf` 计算，自定义标题不参与编号。

- [ ] **Step 4: 运行测试确认通过**

Run: `pnpm exec vitest run src/components/terminal/TabBar.test.tsx`
Expected: PASS（原有重连用例也全绿）。

- [ ] **Step 5: 类型检查**

Run: `pnpm exec tsc --noEmit`
Expected: 无错误。

---

### Task 4: 右键菜单与原地重命名

**Files:**
- Modify: `src/components/terminal/TabBar.tsx`
- Test: `src/components/terminal/TabBar.test.tsx`

**Interfaces:**
- Consumes: `ContextMenu`（`@/components/ui/ContextMenu`）、`renameSession`（Task 2）
- Produces: 重命名输入框的稳定选择器 `input[aria-label="重命名标签页"]`。

- [ ] **Step 1: 写失败测试**

追加到 `TabBar.test.tsx`（`setNativeValue` 沿用项目里受控输入的原生 setter 写法）：

```ts
function setNativeValue(input: HTMLInputElement, value: string) {
  const setter = Object.getOwnPropertyDescriptor(
    HTMLInputElement.prototype,
    'value',
  )!.set!;
  setter.call(input, value);
  input.dispatchEvent(new Event('input', { bubbles: true }));
}

async function openContextMenu(id = 's1') {
  await act(async () => {
    tabEl(id)!.dispatchEvent(
      new MouseEvent('contextmenu', { bubbles: true, clientX: 40, clientY: 20 }),
    );
  });
}

function renameMenuItem(): HTMLButtonElement | null {
  return (
    [...document.querySelectorAll<HTMLButtonElement>('[role="menu"] button')]
      .find((button) => button.textContent === '重命名') ?? null
  );
}

async function clickRenameMenuItem() {
  const item = renameMenuItem();
  if (!item) throw new Error('找不到「重命名」菜单项');
  await act(async () => {
    item.click();
  });
  return document.querySelector<HTMLInputElement>(
    'input[aria-label="重命名标签页"]',
  )!;
}

async function openRenameMenu(id = 's1') {
  await openContextMenu(id);
  return clickRenameMenuItem();
}

describe('右键重命名', () => {
  it('菜单只有「重命名」，点开后预填当前显示名', async () => {
    render();
    await openContextMenu();

    expect(
      [...document.querySelectorAll('[role="menu"] button')].map(
        (button) => button.textContent,
      ),
    ).toEqual(['重命名']);

    const input = await clickRenameMenuItem();
    expect(input.value).toBe('生产机');
    expect(mocks.setActiveSession).toHaveBeenCalledWith('s1');
  });

  it('Enter 提交裁剪后的标题', async () => {
    render();
    const input = await openRenameMenu();
    setNativeValue(input, '  迁移机  ');
    await act(async () => {
      input.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }),
      );
    });

    expect(mocks.renameSession).toHaveBeenCalledTimes(1);
    expect(mocks.renameSession).toHaveBeenCalledWith('s1', '迁移机');
    expect(
      document.querySelector('input[aria-label="重命名标签页"]'),
    ).toBeNull();
  });

  it('Esc 取消，不提交', async () => {
    render();
    const input = await openRenameMenu();
    setNativeValue(input, '不要保存');
    await act(async () => {
      input.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }),
      );
    });

    expect(mocks.renameSession).not.toHaveBeenCalled();
    expect(
      document.querySelector('input[aria-label="重命名标签页"]'),
    ).toBeNull();
  });

  it('空白提交清除自定义标题', async () => {
    render();
    const input = await openRenameMenu();
    setNativeValue(input, '   ');
    await act(async () => {
      input.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }),
      );
    });

    expect(mocks.renameSession).toHaveBeenCalledWith('s1', null);
  });

  it('失焦提交', async () => {
    render();
    const input = await openRenameMenu();
    setNativeValue(input, '失焦名');
    await act(async () => {
      input.dispatchEvent(new FocusEvent('focusout', { bubbles: true }));
    });

    expect(mocks.renameSession).toHaveBeenCalledWith('s1', '失焦名');
  });
});
```

- [ ] **Step 2: 运行测试确认失败**

Run: `pnpm exec vitest run src/components/terminal/TabBar.test.tsx`
Expected: FAIL，没有 `[role="menu"]` / 重命名输入框。

- [ ] **Step 3: 实现右键菜单与原地编辑**

`TabBar.tsx`：

- 新增状态：

```ts
const [contextMenu, setContextMenu] = useState<{
  x: number;
  y: number;
  sessionId: string;
} | null>(null);
const [renamingId, setRenamingId] = useState<string | null>(null);
const [renameDraft, setRenameDraft] = useState('');
const renameCancelledRef = useRef(false);
const renameDoneRef = useRef(false);
```

- 标签外层增加：

```tsx
onContextMenu={(e) => {
  e.preventDefault();
  e.stopPropagation();
  setActiveSession(session.id);
  setContextMenu({ x: e.clientX, y: e.clientY, sessionId: session.id });
}}
```

- 组件尾部渲染菜单：

```tsx
{contextMenu && (
  <ContextMenu
    x={contextMenu.x}
    y={contextMenu.y}
    items={[
      {
        label: '重命名',
        onClick: () => {
          const session = sessionList.find(
            (s) => s.id === contextMenu.sessionId,
          );
          if (!session) return;
          renameCancelledRef.current = false;
          renameDoneRef.current = false;
          setRenameDraft(labelOf(session));
          setRenamingId(session.id);
        },
      },
    ]}
    onClose={() => setContextMenu(null)}
  />
)}
```

`renameDraft` 的预填值必须是**当前显示名**（默认名含 `:0/:1` 后缀）。实现时把当前 map 里算出的 `label` 提取成 `labelOf(session)` 函数，菜单项里用它预填。

- label 位置改为：

```tsx
{renamingId === session.id ? (
  <input
    aria-label="重命名标签页"
    value={renameDraft}
    autoFocus
    onChange={(e) => setRenameDraft(e.target.value)}
    onBlur={commitRename}
    onKeyDown={(e) => {
      if (e.key === 'Enter') commitRename();
      else if (e.key === 'Escape') cancelRename();
      e.stopPropagation();
    }}
    onClick={(e) => e.stopPropagation()}
    onMouseDown={(e) => e.stopPropagation()}
    className="min-w-0 flex-1 bg-transparent text-body text-fg outline-none"
  />
) : (
  <span className="truncate flex-1">{label}</span>
)}
```

- 提交 / 取消：

```ts
const commitRename = () => {
  if (renameCancelledRef.current || renameDoneRef.current || !renamingId) return;
  renameDoneRef.current = true;
  const next = renameDraft.trim();
  renameSession(renamingId, next ? next : null);
  setRenamingId(null);
  setRenameDraft('');
};

const cancelRename = () => {
  renameCancelledRef.current = true;
  setRenamingId(null);
  setRenameDraft('');
};
```

- 标签的 `onClick` 在重命名中直接返回：

```ts
onClick={() => {
  if (renamingId === session.id) return;
  setActiveSession(session.id);
}}
```

- 重命名中的标签不开始拖拽（Task 5 的 pointerdown 里检查 `renamingId` 或 `disabled`）。

- [ ] **Step 4: 运行测试确认通过**

Run: `pnpm exec vitest run src/components/terminal/TabBar.test.tsx`
Expected: PASS。

- [ ] **Step 5: 类型检查**

Run: `pnpm exec tsc --noEmit`
Expected: 无错误。

---

### Task 5: 指针拖拽排序

**Files:**
- Create: `src/components/terminal/useTabDragReorder.ts`
- Modify: `src/components/terminal/TabBar.tsx`
- Test: `src/components/terminal/TabBar.test.tsx`

**Interfaces:**
- Consumes: `moveSession`（Task 2）、`data-tab-id`（Task 3）
- Produces:

```ts
export interface TabDragView {
  dragId: string | null;
  dragDx: number;
  dropBeforeId: string | null;
  slotWidth: number;
  shiftOf: (id: string) => number;
  onTabPointerDown: (e: React.PointerEvent, id: string) => void;
  shouldSuppressClick: () => boolean;
}

export function useTabDragReorder(options: {
  scrollerRef: React.RefObject<HTMLElement | null>;
  ids: string[];
  disabled?: boolean;
  onReorder: (dragId: string, beforeId: string | null) => void;
}): TabDragView;
```

- [ ] **Step 1: 写失败测试**

追加到 `TabBar.test.tsx`：

```ts
function rect(left: number, width: number): DOMRect {
  return {
    left,
    right: left + width,
    top: 0,
    bottom: 28,
    width,
    height: 28,
    x: left,
    y: 0,
    toJSON: () => ({}),
  } as DOMRect;
}

function stubTabRects() {
  const width = 100;
  ['s1', 's2', 's3'].forEach((id, index) => {
    tabEl(id)!.getBoundingClientRect = () => rect(index * width, width);
  });
}

function pointer(type: string, clientX: number) {
  return new PointerEvent(type, { bubbles: true, button: 0, pointerId: 1, clientX });
}

const THIRD_SESSION: Session = { ...FAILED_SESSION, id: 's3' };

async function renderThreeTabs() {
  mocks.sessions = {
    s1: FAILED_SESSION,
    s2: SECOND_SESSION,
    s3: THIRD_SESSION,
  };
  mocks.tabOrder = ['s1', 's2', 's3'];
  render();
  stubTabRects();
}

describe('拖拽排序', () => {
  it('轻点只切换，不排序', async () => {
    await renderThreeTabs();
    await act(async () => {
      tabEl('s1')!.dispatchEvent(pointer('pointerdown', 10));
      window.dispatchEvent(pointer('pointermove', 12));
      window.dispatchEvent(pointer('pointerup', 12));
      tabEl('s1')!.click();
    });

    expect(mocks.setActiveSession).toHaveBeenCalledWith('s1');
    expect(mocks.moveSession).not.toHaveBeenCalled();
  });

  it('重命名进行中不开始拖拽', async () => {
    await renderThreeTabs();
    await openRenameMenu('s1');
    await act(async () => {
      tabEl('s2')!.dispatchEvent(pointer('pointerdown', 110));
      window.dispatchEvent(pointer('pointermove', 10));
      window.dispatchEvent(pointer('pointerup', 10));
    });

    expect(mocks.moveSession).not.toHaveBeenCalled();
  });

  it('拖到最右后松手，提交到末尾', async () => {
    await renderThreeTabs();
    await act(async () => {
      tabEl('s1')!.dispatchEvent(pointer('pointerdown', 10));
      window.dispatchEvent(pointer('pointermove', 260));
      window.dispatchEvent(pointer('pointerup', 260));
    });

    expect(mocks.moveSession).toHaveBeenCalledWith('s1', null);
  });

  it('把最后一个标签拖到最前，提交到第一个之前', async () => {
    await renderThreeTabs();
    await act(async () => {
      tabEl('s3')!.dispatchEvent(pointer('pointerdown', 210));
      window.dispatchEvent(pointer('pointermove', 10));
      window.dispatchEvent(pointer('pointerup', 10));
    });

    expect(mocks.moveSession).toHaveBeenCalledWith('s3', 's1');
  });

  it('拖拽后补发的 click 被吞掉，不切换标签', async () => {
    await renderThreeTabs();
    await act(async () => {
      tabEl('s1')!.dispatchEvent(pointer('pointerdown', 10));
      window.dispatchEvent(pointer('pointermove', 260));
      window.dispatchEvent(pointer('pointerup', 260));
      tabEl('s1')!.click();
    });

    expect(mocks.moveSession).toHaveBeenCalledWith('s1', null);
    expect(mocks.setActiveSession).not.toHaveBeenCalled();
  });
});
```

- [ ] **Step 2: 运行测试确认失败**

Run: `pnpm exec vitest run src/components/terminal/TabBar.test.tsx`
Expected: FAIL，pointer 事件后 `moveSession` 未被调用。

- [ ] **Step 3: 实现 `useTabDragReorder`**

文件内实现以下行为（算法由本任务钉死）：

- 状态 / refs：`dragId`、`dragDx`、`dropBeforeId`、`slotWidth` 用 `useState` 驱动渲染；`pendingRef`、`dragIdRef`、`dropBeforeRef`、`geometryRef`、`lastXRef`、`suppressUntilRef`、`rafRef`、`cleanupRef` 用 ref 保存。
- `onTabPointerDown(e, id)`：
  1. `disabled`、非左键、`(e.target as HTMLElement).closest('button, input')` → 直接返回；
  2. `pendingRef = { id, pointerId: e.pointerId, startX: e.clientX }`；
  3. 在 `window` 上挂 `pointermove` / `pointerup` / `pointercancel`，统一用一个 `cleanup` 移除。
- `pointermove`：
  1. 没有 `pendingRef` 返回；
  2. 尚未进入拖拽且 `Math.abs(clientX - startX) < 4` → 返回；
  3. 首次进入拖拽：`scrollerRef.current` 内查询所有 `[data-tab-id]`，记录各自 `getBoundingClientRect()`；`slotWidth = 被拖标签宽度 + 解析父容器 columnGap（解析失败用 2）`；记录当时的 `scrollLeft`；`setDragId(id)`；`document.body.style.userSelect = 'none'`；启动 `requestAnimationFrame` 自动滚动循环；
  4. 每次 move：`lastXRef.current = clientX`；`setDragDx(clientX - startX)`；把指针换算到测量时坐标系（`clientX + (scroller.scrollLeft - 测量时 scrollLeft)`），在**排除被拖标签后**的标签里找第一个中点大于指针 x 的标签，它的 id 就是 `dropBeforeId`；找不到则为 `null`（末尾）；落点没变就跳过 `setState`。
- `pointerup`：
  1. 若已进入拖拽：`onReorder(dragIdRef.current, dropBeforeRef.current)`，并设置 `suppressUntilRef.current = Date.now() + 250`；
  2. 无论是否拖拽，都执行 cleanup：移除 window 监听、取消 rAF、`document.body.style.userSelect = ''`、清空 pending / drag 状态。
- `pointercancel`：只 cleanup，不提交。
- 自动滚动循环：指针距 scroller 左右边缘 24px 内、且 `scrollWidth > clientWidth` 时，每帧把 `scrollLeft` 增减 12px；继续下一帧。
- `shouldSuppressClick()`：返回 `Date.now() < suppressUntilRef.current`。
- `shiftOf(id)`：拖拽中且 `id !== dragId` 时，按 `origin = ids.indexOf(dragId)`、`insert = dropBeforeId ? ids.indexOf(dropBeforeId) : ids.length`、`slotWidth` 计算让位位移：

```ts
let shift = 0;
if (index > origin) shift -= slotWidth;
if (index >= insert) shift += slotWidth;
return shift;
```

- 被拖标签自身返回 0（由 TabBar 用 `dragDx` 平移）。

- [ ] **Step 4: 在 TabBar 中接入**

- `const scrollerRef = useRef<HTMLDivElement>(null);`，把它挂到现有的横向滚动容器（`overflow-x-auto` 那一层）。
- 调用：

```ts
const drag = useTabDragReorder({
  scrollerRef,
  ids: sessionList.map((session) => session.id),
  disabled: renamingId !== null,
  onReorder: moveSession,
});
```

- 标签外层 div：

```tsx
onPointerDown={(e) => drag.onTabPointerDown(e, session.id)}
style={
  session.id === drag.dragId
    ? { transform: `translateX(${drag.dragDx}px)`, zIndex: 10 }
    : { transform: `translateX(${drag.shiftOf(session.id)}px)` }
}
```

- 非被拖标签在拖拽中加 `transition-transform duration-150`，被拖标签不加过渡并加 `cursor-grabbing`；拖拽结束后清掉 transform。
- `onClick` 第一行加：

```ts
if (drag.shouldSuppressClick()) return;
```

- 让位位移为 0 时不要写 transform（避免无意义的重绘）。

- [ ] **Step 5: 运行测试确认通过**

Run: `pnpm exec vitest run src/components/terminal/TabBar.test.tsx`
Expected: PASS，包含原有重连用例。

- [ ] **Step 6: 类型检查**

Run: `pnpm exec tsc --noEmit`
Expected: 无错误。

---

## Final Verification

- [ ] 跑完整测试：

Run: `pnpm test`
Expected: 全部通过。

- [ ] 跑类型检查：

Run: `pnpm exec tsc --noEmit`
Expected: 无错误。

- [ ] 人工确认（开发模式 `pnpm tauri dev`）：
  - 多开几个连接，拖动标签，松手后顺序保持，点击标签仍能切换。
  - 悬浮带标签的连接，提示为 `生产、堡垒机`，没有 `标签：` 前缀；无标签连接无提示。
  - 右键标签只有「重命名」，Enter / 失焦保存、Esc 取消、清空恢复默认名；重连后自定义名仍在，重启后消失。
