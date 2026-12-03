# 会话标签栏下拉切换 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 去掉桌面端会话标签栏的横向滚动条，在右端常驻一个下拉按钮，展开可搜索的全部会话列表。

**Architecture:** 新增一个受控浮层组件 `SessionSwitcherMenu`（portal + fixed 定位，实色底），标签栏外层拆成「可滚动标签区（隐藏滚动条）+ 固定下拉按钮」，并在切换会话时把对应标签滚进视野。

**Tech Stack:** React 18 + TypeScript、Tailwind CSS v4、vitest + jsdom、lucide-react。

**Spec:** `docs/superpowers/specs/2026-12-02-session-tab-dropdown-design.md`

## Global Constraints

- **禁止**自动执行 `git add` / `git commit` / `git push`（CLAUDE.md 强制约束）；本计划不包含提交步骤。
- 注释以中文为主，重点写「为什么」。
- 桌面专属改动；不要改移动端 `src/mobile/`。
- 测试与源码同目录；需要 DOM 的测试首行加 `// @vitest-environment jsdom`。
- 浮层下方是持续重绘的 xterm canvas，必须用实色底（`bg-surface-overlay border border-edge-subtle shadow-overlay`），不要用 `surface-glass`。

## Review Focus

按最可能咬人的顺序：

1. 浮层打开期间会话被关闭 / 新开 → 行数与搜索高亮索引变化，不能崩、不能选中已不存在的会话。
2. 搜索框里输入法组合中按 Enter / Esc → 不能误触「选中会话 / 关闭浮层」。
3. 没有任何会话时 → `TabBar` 仍应返回 `null`，不出现孤立的下拉按钮。
4. 窗口很窄时 → 浮层不能超出视口左右或底部。
5. 当前会话的标签在滚动区外时 → 切换后必须滚进视野。

每一条都在下方任务里对应一个测试。

---

### Task 1: `SessionSwitcherMenu` 组件

**Files:**
- Create: `src/components/terminal/SessionSwitcherMenu.tsx`
- Test: `src/components/terminal/SessionSwitcherMenu.test.tsx`

**Interfaces:**
- Consumes: `StatusDot`（`{ status: SessionStatus; unread?: boolean }`）、`useAnimatedPresence(open)`（返回 `{ mounted, phase, onAnimationEnd }`）、`dropdown-enter` / `dropdown-exit` CSS 类。
- Produces:
  ```ts
  export interface SessionSwitcherItem {
    id: string;
    label: string;
    /** 仅用于搜索匹配，不显示。 */
    searchText?: string;
    status: SessionStatus;
    unread: boolean;
    active: boolean;
  }

  interface SessionSwitcherMenuProps {
    anchorRef: RefObject<HTMLElement | null>;
    open: boolean;
    items: SessionSwitcherItem[];
    onSelect: (id: string) => void;
    onCloseSession: (id: string) => void;
    onRequestClose: () => void;
  }
  ```

- [ ] **Step 1: 写失败测试**

新建 `src/components/terminal/SessionSwitcherMenu.test.tsx`：

```tsx
// @vitest-environment jsdom
import { describe, expect, it, vi, beforeEach, afterEach } from 'vitest';
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import type { RefObject } from 'react';
import SessionSwitcherMenu, { type SessionSwitcherItem } from './SessionSwitcherMenu';

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

const ITEMS: SessionSwitcherItem[] = [
  { id: 's1', label: '生产机', searchText: 'root@10.0.0.1:22', status: 'connected', unread: false, active: true },
  { id: 's2', label: '预发机', searchText: 'deploy@10.0.0.2:22', status: 'disconnected', unread: true, active: false },
  { id: 's3', label: '数据库', searchText: 'dba@10.0.0.3:22', status: 'connected', unread: false, active: false },
];

let container: HTMLDivElement;
let root: Root | null = null;
let anchor: HTMLButtonElement;

function rect(right: number): DOMRect {
  return { left: right - 32, right, top: 0, bottom: 32, width: 32, height: 32, x: right - 32, y: 0, toJSON: () => ({}) } as DOMRect;
}

function renderMenu(overrides: Partial<Parameters<typeof SessionSwitcherMenu>[0]> = {}) {
  container = document.createElement('div');
  document.body.appendChild(container);
  anchor = document.createElement('button');
  document.body.appendChild(anchor);
  anchor.getBoundingClientRect = () => rect(900);
  const props = {
    anchorRef: { current: anchor } as RefObject<HTMLElement | null>,
    open: true,
    items: ITEMS,
    onSelect: vi.fn(),
    onCloseSession: vi.fn(),
    onRequestClose: vi.fn(),
    ...overrides,
  };
  root = createRoot(container);
  act(() => root!.render(<SessionSwitcherMenu {...props} />));
  return props;
}

function rows(): HTMLElement[] {
  return [...document.querySelectorAll<HTMLElement>('[data-session-row]')];
}

function searchInput(): HTMLInputElement {
  return document.querySelector<HTMLInputElement>('input[aria-label="搜索会话"]')!;
}

function setNativeValue(input: HTMLInputElement, value: string) {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!;
  setter.call(input, value);
  input.dispatchEvent(new Event('input', { bubbles: true }));
}

async function typeQuery(value: string) {
  await act(async () => setNativeValue(searchInput(), value));
}

beforeEach(() => {
  vi.clearAllMocks();
});

afterEach(() => {
  if (root) {
    const mounted = root;
    act(() => mounted.unmount());
    root = null;
  }
  container?.remove();
  document.body.innerHTML = '';
});

describe('SessionSwitcherMenu', () => {
  it('按传入顺序渲染全部会话，当前会话带 data-active', () => {
    renderMenu();
    expect(rows().map((row) => row.textContent)).toEqual(['生产机', '预发机', '数据库']);
    expect(rows()[0].getAttribute('data-active')).toBe('true');
    expect(rows()[1].getAttribute('data-active')).toBeNull();
  });

  it('多个关键字同时命中才显示，无匹配显示空态', async () => {
    renderMenu();
    await typeQuery('deploy 10.0.0.2');
    expect(rows().map((row) => row.textContent)).toEqual(['预发机']);

    await typeQuery('不存在');
    expect(rows()).toHaveLength(0);
    expect(document.body.textContent).toContain('没有匹配的会话');
  });

  it('点行触发 onSelect', async () => {
    const props = renderMenu();
    await act(async () => rows()[1].click());
    expect(props.onSelect).toHaveBeenCalledWith('s2');
  });

  it('点行内 × 只触发 onCloseSession，不触发 onSelect', async () => {
    const props = renderMenu();
    const close = rows()[1].querySelector<HTMLButtonElement>('button[title="关闭会话"]')!;
    await act(async () => close.click());
    expect(props.onCloseSession).toHaveBeenCalledWith('s2');
    expect(props.onSelect).not.toHaveBeenCalled();
  });

  it('方向键移动高亮，Enter 选中高亮行', async () => {
    const props = renderMenu();
    const input = searchInput();
    await act(async () => input.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true })));
    expect(rows()[1].getAttribute('data-highlighted')).toBe('true');
    await act(async () => input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })));
    expect(props.onSelect).toHaveBeenCalledWith('s2');
  });

  it('过滤为空后按 Enter 不选中任何会话', async () => {
    const props = renderMenu();
    await typeQuery('不存在');
    await act(async () => searchInput().dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })));
    expect(props.onSelect).not.toHaveBeenCalled();
  });

  it('输入法组合中的 Enter / Esc 不触发动作', async () => {
    const props = renderMenu();
    const input = searchInput();
    const enter = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true });
    Object.defineProperty(enter, 'isComposing', { value: true });
    await act(async () => input.dispatchEvent(enter));
    expect(props.onSelect).not.toHaveBeenCalled();

    const esc = new KeyboardEvent('keydown', { key: 'Escape', bubbles: true });
    Object.defineProperty(esc, 'isComposing', { value: true });
    await act(async () => input.dispatchEvent(esc));
    expect(props.onRequestClose).not.toHaveBeenCalled();
  });

  it('Esc 请求关闭，外部 pointerdown 请求关闭，浮层内部 pointerdown 不关', async () => {
    const props = renderMenu();
    await act(async () => searchInput().dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })));
    expect(props.onRequestClose).toHaveBeenCalledTimes(1);

    const inside = document.querySelector('[role="listbox"]')!;
    await act(async () => inside.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true })));
    expect(props.onRequestClose).toHaveBeenCalledTimes(1);

    await act(async () => document.body.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true })));
    expect(props.onRequestClose).toHaveBeenCalledTimes(2);

    await act(async () => anchor.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true })));
    expect(props.onRequestClose).toHaveBeenCalledTimes(2);
  });

  it('窄窗口下浮层宽度不超出视口', () => {
    const original = window.innerWidth;
    Object.defineProperty(window, 'innerWidth', { configurable: true, value: 400 });
    try {
      renderMenu();
      const menu = document.querySelector<HTMLElement>('[role="listbox"]')!;
      const style = menu.getAttribute('style') ?? '';
      const match = /width:\s*([\d.]+)px/.exec(style);
      expect(match).not.toBeNull();
      expect(Number(match![1])).toBeLessThanOrEqual(400 - 16);
    } finally {
      Object.defineProperty(window, 'innerWidth', { configurable: true, value: original });
    }
  });
});
```

- [ ] **Step 2: 跑测试确认失败**

Run: `pnpm vitest run src/components/terminal/SessionSwitcherMenu.test.tsx`
Expected: FAIL，报找不到模块 `./SessionSwitcherMenu`。

- [ ] **Step 3: 实现组件**

新建 `src/components/terminal/SessionSwitcherMenu.tsx`，要点：

- 导出上述 `SessionSwitcherItem` 与默认组件；`import type { RefObject } from 'react'`。
- 用 `useAnimatedPresence(open)`；`!presence.mounted` 时 `return null`；`createPortal(..., document.body)`。
- 定位：`useLayoutEffect` 在 `open` 时调 `place()`：读 `anchorRef.current.getBoundingClientRect()`，`width = Math.min(320, window.innerWidth - 16)`，`left = clamp(r.right - width, 8, innerWidth - width - 8)`，`top = r.bottom + 4`，`maxHeight = Math.max(120, innerHeight - top - 8)`；监听 `resize` 重算；初始 `visibility: 'hidden'`，算完放开。
- 根节点：`role="listbox"`、`aria-label="全部会话"`、`data-z`、`onAnimationEnd={presence.onAnimationEnd}`、`onKeyDown` 处理键盘；`className` 实色底 + `rounded-xl p-1 flex flex-col overflow-hidden` + 按 `presence.phase` 加 `dropdown-enter` / `dropdown-exit pointer-events-none`；`style={{ zIndex: 200, ...menuStyle }}`。
- 搜索框：`Search` 图标 + 受控 `<input aria-label="搜索会话" placeholder="搜索会话..." autoFocus>`；`onChange` 里同时 `setFocusIdx(0)`。
- 过滤：`query.toLowerCase().split(/\s+/).filter(Boolean)`，每个词都要命中 `` `${label}\n${searchText ?? ''}`.toLowerCase() ``。
- 高亮：`focusIdx` state，`activeIdx = visible.length === 0 ? -1 : Math.min(focusIdx, visible.length - 1)`；行 `data-highlighted={idx === activeIdx ? 'true' : undefined}`；鼠标 `onPointerEnter` 同步高亮；高亮行滚动 `row.scrollIntoView?.({ block: 'nearest' })`。
- 键盘（挂在根节点 `onKeyDown`）：先判 `e.nativeEvent.isComposing` 直接 return；Esc → `onRequestClose()`；ArrowDown / ArrowUp → `preventDefault` 后夹紧移动；Enter → `visible[activeIdx]` 存在才 `onSelect(item.id)`。
- 行：`data-session-row`、`data-active={item.active ? 'true' : undefined}`、`onClick={() => onSelect(item.id)}`；内容 `StatusDot` + 截断名称 + 关闭按钮（`title="关闭会话"`，`onClick` 里 `stopPropagation` 后 `onCloseSession(item.id)`）。
- 空态：`没有匹配的会话`。
- 外部关闭：`document` 上监听 `pointerdown`，目标不在浮层、也不在 `anchorRef.current` 内时 `onRequestClose()`。

- [ ] **Step 4: 跑测试确认通过**

Run: `pnpm vitest run src/components/terminal/SessionSwitcherMenu.test.tsx`
Expected: 全部 PASS。

- [ ] **Step 5: 类型检查**

Run: `pnpm exec tsc --noEmit`
Expected: 无新增错误。

---

### Task 2: 接入标签栏（隐藏滚动条 + 下拉按钮 + 自动滚入视野）

**Files:**
- Modify: `src/components/terminal/TabBar.tsx`
- Modify: `src/styles/globals.css`（在 `::-webkit-scrollbar` 一段附近追加 `.scrollbar-none`）
- Test: `src/components/terminal/TabBar.test.tsx`

**Interfaces:**
- Consumes: Task 1 的 `SessionSwitcherMenu` / `SessionSwitcherItem`。
- Produces: 无对外接口；`data-tab-scroller` 属性供测试定位滚动区。

- [ ] **Step 1: 写失败测试**

先改 `TabBar.test.tsx` 的 mock：`mocks.hoisted` 里加 `disconnect: vi.fn()`，store mock 里 `disconnect: mocks.disconnect`；`beforeEach` 加 `mocks.disconnect.mockResolvedValue(undefined)`。

再追加：

```tsx
describe('全部会话下拉', () => {
  function switcherButton() {
    return document.querySelector<HTMLButtonElement>('button[title="全部会话"]');
  }
  async function click(el: Element) {
    await act(async () => (el as HTMLElement).click());
  }

  it('没有会话时整条标签栏（含下拉按钮）不渲染', () => {
    mocks.sessions = {};
    mocks.tabOrder = [];
    render();
    expect(switcherButton()).toBeNull();
  });

  it('标签滚动区隐藏滚动条但保留横向滚动', () => {
    render();
    const scroller = document.querySelector('[data-tab-scroller]')!;
    expect(scroller.className).toContain('overflow-x-auto');
    expect(scroller.className).toContain('scrollbar-none');
  });

  it('点按钮展开全部会话，按标签顺序排列', async () => {
    mocks.sessions = { s1: FAILED_SESSION, s2: { ...SECOND_SESSION, title: '备用机' } };
    mocks.tabOrder = ['s2', 's1'];
    render();
    await click(switcherButton()!);
    expect(switcherButton()!.getAttribute('aria-expanded')).toBe('true');
    expect(
      [...document.querySelectorAll('[data-session-row]')].map((row) => row.textContent),
    ).toEqual(['备用机', '生产机']);
  });

  it('点会话切换并收起浮层', async () => {
    mocks.sessions = { s1: FAILED_SESSION, s2: SECOND_SESSION };
    mocks.tabOrder = ['s1', 's2'];
    render();
    await click(switcherButton()!);
    await click(document.querySelectorAll('[data-session-row]')[1]);
    expect(mocks.setActiveSession).toHaveBeenCalledWith('s2');
    expect(switcherButton()!.getAttribute('aria-expanded')).toBe('false');
  });

  it('行内关闭按钮断开该会话，浮层保持展开', async () => {
    mocks.sessions = { s1: FAILED_SESSION, s2: SECOND_SESSION };
    mocks.tabOrder = ['s1', 's2'];
    render();
    await click(switcherButton()!);
    const row = document.querySelectorAll('[data-session-row]')[1];
    await click(row.querySelector('button[title="关闭会话"]')!);
    expect(mocks.disconnect).toHaveBeenCalledWith('s2');
    expect(mocks.setActiveSession).not.toHaveBeenCalled();
    expect(switcherButton()!.getAttribute('aria-expanded')).toBe('true');
  });

  it('切换会话时把对应标签滚进视野', async () => {
    mocks.sessions = { s1: FAILED_SESSION, s2: SECOND_SESSION };
    mocks.tabOrder = ['s1', 's2'];
    mocks.activeSessionId = 's1';
    render();
    const spy = vi.fn();
    tabEl('s2')!.scrollIntoView = spy;
    mocks.activeSessionId = 's2';
    await act(async () => {
      root!.render(<TabBar />);
    });
    expect(spy).toHaveBeenCalledWith({ block: 'nearest', inline: 'nearest' });
  });
});
```

- [ ] **Step 2: 跑测试确认失败**

Run: `pnpm vitest run src/components/terminal/TabBar.test.tsx`
Expected: 新增用例 FAIL（找不到按钮、没有 `data-tab-scroller`、`scrollIntoView` 未调用）。

- [ ] **Step 3: 实现**

`src/components/terminal/TabBar.tsx`：

- import `ChevronDown` 与 `SessionSwitcherMenu` / `SessionSwitcherItem`。
- 加 state `switcherOpen`、ref `switcherButtonRef`。
- 抽一个 `closeSession(sessionId)`：查 `configId`，`disconnect(sessionId).then(() => configId && onDisconnected(configId, sessionId))`；标签上的 × 与浮层行内 × 共用。
- 抽 `switcherItems: SessionSwitcherItem[]`（放在 `return` 之前、`labelOf` 可用之后）：`{ id, label: labelOf(session), searchText: session.connectionId, status, unread: session.id !== activeSessionId && unreadSessionIds[session.id] === true, active: session.id === activeSessionId }`。
- 加 effect（必须在 `if (sessionList.length === 0) return null;` 之前）：
  ```ts
  useEffect(() => {
    const scroller = scrollerRef.current;
    if (!scroller || !activeSessionId) return;
    const tab = [...scroller.querySelectorAll<HTMLElement>('[data-tab-id]')].find(
      (node) => node.dataset.tabId === activeSessionId,
    );
    tab?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
  }, [activeSessionId, sessionList.length]);
  ```
- JSX：外层 `div` 只保留 `flex h-8 items-center bg-surface border-b border-edge-subtle`；`ref={scrollerRef}`、`data-tab-scroller`、`overflow-x-auto`、`scrollbar-none`、`flex-1 min-w-0 px-1` 移到左侧滚动区；右侧固定按钮 `h-7 w-7`、`title="全部会话"`、`aria-label="全部会话"`、`aria-haspopup="listbox"`、`aria-expanded={switcherOpen}`、点击切换 `switcherOpen`。
- 末尾挂 `<SessionSwitcherMenu anchorRef={switcherButtonRef} open={switcherOpen} items={switcherItems} onSelect={(id) => { setActiveSession(id); setSwitcherOpen(false); }} onCloseSession={closeSession} onRequestClose={() => setSwitcherOpen(false)} />`。

`src/styles/globals.css` 追加：

```css
/* 隐藏滚动条但保留滚动能力（标签栏横向滚动用）：滚轮 / 拖拽自动滚动照常，
   只是不再在 8px 的顶条里画一条横杠。 */
.scrollbar-none {
  scrollbar-width: none;
}

.scrollbar-none::-webkit-scrollbar {
  display: none;
}
```

- [ ] **Step 4: 跑测试确认通过**

Run: `pnpm vitest run src/components/terminal/TabBar.test.tsx src/components/terminal/SessionSwitcherMenu.test.tsx`
Expected: 全部 PASS。

- [ ] **Step 5: 全量校验**

Run:
```bash
pnpm exec tsc --noEmit
pnpm exec eslint src --quiet
pnpm vitest run src/components/terminal
```
Expected: 类型检查无错误；eslint 无 error；`src/components/terminal` 下测试全部 PASS。
