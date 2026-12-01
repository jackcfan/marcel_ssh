# 导航栏按钮切换侧栏收缩/展开 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 点击 NavRail 上的「会话 / Skill / MCP」等侧栏类按钮时，也能切换左侧栏的收缩与展开。

**Architecture:** 把「这次点击该做什么」抽成纯函数 `resolveNavRailClick`（`src/lib/navRailClick.ts`），
`App.tsx` 的 `handleNavChange` 按返回值切换视图或翻转 `workspaceLayout.sidebarOpen`。
侧栏状态的唯一真相仍是 `sidebarOpen`，不新增状态。

**Tech Stack:** React 18 + TypeScript、Vitest、Tauri v2。

**Spec:** `docs/superpowers/specs/2026-12-01-nav-rail-toggle-sidebar-design.md`

## Global Constraints

- 只有 `mount === 'sidebar' && !exclusive` 的导航项才涉及侧栏。
- 收起/展开必须走 `persistWorkspaceLayout({ sidebarOpen: !sidebarOpen })`，复用现有补间与落盘。
- 界面文案保持中文；不改变标题栏按钮、dock 切换、移动端行为。
- 不提交代码（用户未要求）。
- 包管理用 `npm`（仓库已有脚本 `npm test`）。

## Review Focus

- 唯一视图（`exclusive`，如设置/调试）激活时再点自身：不得翻转侧栏，应为无操作。
- 侧栏收起时点当前项：必须展开，而不是被 `id === activeId` 的早退吞掉。
- 非 sidebar 挂载的导航项（如 center 插件视图）：点自身不得误切侧栏。
- 侧栏展开时点其它 sidebar 项：保持展开，只切视图。
- 插件 sidebar 视图（`pluginId !== 'builtin'`, `mount === 'sidebar'`）：与内置侧栏视图同规则。

---

### Task 1: 新增纯判断函数 `resolveNavRailClick` 及单测

**Files:**
- Create: `src/lib/navRailClick.ts`
- Test: `src/lib/navRailClick.test.ts`

**Interfaces:**
- Consumes: `ViewProvider`（`src/lib/types.ts`，字段 `mount: MountPoint`、`exclusive?: boolean`）。
- Produces:
  ```ts
  export type NavRailClickAction =
    | { kind: 'toggle-sidebar' }
    | { kind: 'switch'; openSidebar: boolean }
    | { kind: 'none' };

  export function resolveNavRailClick(params: {
    id: string;
    activeId: string;
    sidebarOpen: boolean;
    provider: ViewProvider | undefined;
  }): NavRailClickAction;
  ```

- [ ] **Step 1: Write the failing test**

`src/lib/navRailClick.test.ts`，用最小 provider 工厂（只需 `id/mount/exclusive` 相关字段，其余用
`as ViewProvider` 补齐或构造完整对象）：

```ts
import { describe, expect, it } from 'vitest';
import { resolveNavRailClick } from './navRailClick';
import type { ViewProvider } from './types';

const provider = (patch: Partial<ViewProvider>): ViewProvider => ({
  id: 'x',
  pluginId: 'builtin',
  mount: 'sidebar',
  title: 'x',
  icon: { kind: 'react', node: null },
  order: 10,
  component: async () => ({ default: () => null }),
  ...patch,
});

describe('resolveNavRailClick', () => {
  it('collapses the sidebar when clicking the active sidebar item while open', () => {
    expect(
      resolveNavRailClick({ id: 'a', activeId: 'a', sidebarOpen: true, provider: provider({ id: 'a' }) }),
    ).toEqual({ kind: 'toggle-sidebar' });
  });

  it('expands the sidebar when clicking the active sidebar item while closed', () => {
    expect(
      resolveNavRailClick({ id: 'a', activeId: 'a', sidebarOpen: false, provider: provider({ id: 'a' }) }),
    ).toEqual({ kind: 'toggle-sidebar' });
  });

  it('switches and keeps the sidebar open when clicking another sidebar item', () => {
    expect(
      resolveNavRailClick({ id: 'b', activeId: 'a', sidebarOpen: true, provider: provider({ id: 'b' }) }),
    ).toEqual({ kind: 'switch', openSidebar: false });
  });

  it('switches and opens the sidebar when clicking another sidebar item while closed', () => {
    expect(
      resolveNavRailClick({ id: 'b', activeId: 'a', sidebarOpen: false, provider: provider({ id: 'b' }) }),
    ).toEqual({ kind: 'switch', openSidebar: true });
  });

  it('does nothing when clicking the active exclusive view', () => {
    expect(
      resolveNavRailClick({
        id: 'builtin.settings',
        activeId: 'builtin.settings',
        sidebarOpen: true,
        provider: provider({ id: 'builtin.settings', mount: 'center', exclusive: true }),
      }),
    ).toEqual({ kind: 'none' });
  });

  it('does not toggle the sidebar for an active non-sidebar view', () => {
    expect(
      resolveNavRailClick({
        id: 'plugin.center',
        activeId: 'plugin.center',
        sidebarOpen: true,
        provider: provider({ id: 'plugin.center', pluginId: 'p', mount: 'center' }),
      }),
    ).toEqual({ kind: 'none' });
  });

  it('treats a plugin sidebar view like a builtin sidebar view', () => {
    expect(
      resolveNavRailClick({
        id: 'plugin.sidebar',
        activeId: 'plugin.sidebar',
        sidebarOpen: true,
        provider: provider({ id: 'plugin.sidebar', pluginId: 'p', mount: 'sidebar' }),
      }),
    ).toEqual({ kind: 'toggle-sidebar' });
  });

  it('does not open the sidebar for a non-sidebar view that is not active', () => {
    expect(
      resolveNavRailClick({
        id: 'plugin.center',
        activeId: 'a',
        sidebarOpen: false,
        provider: provider({ id: 'plugin.center', pluginId: 'p', mount: 'center' }),
      }),
    ).toEqual({ kind: 'switch', openSidebar: false });
  });

  it('treats an unknown provider as non-sidebar', () => {
    expect(
      resolveNavRailClick({ id: 'missing', activeId: 'missing', sidebarOpen: true, provider: undefined }),
    ).toEqual({ kind: 'none' });
  });
});
```

- [ ] **Step 2: Run test to verify it fails**

Run: `npx vitest run src/lib/navRailClick.test.ts`
Expected: FAIL，`Failed to resolve import "./navRailClick"`（文件还不存在）。

- [ ] **Step 3: Implement `resolveNavRailClick` in `src/lib/navRailClick.ts`**

```ts
import type { ViewProvider } from './types';

export type NavRailClickAction =
  | { kind: 'toggle-sidebar' }
  | { kind: 'switch'; openSidebar: boolean }
  | { kind: 'none' };

/**
 * 点击 NavRail 项时的决定：只有挂在侧栏且非独占的视图才涉及左侧栏。
 * 点当前项 = 翻转侧栏；点其它项 = 切视图（侧栏收起时顺带展开）。
 */
export function resolveNavRailClick(params: {
  id: string;
  activeId: string;
  sidebarOpen: boolean;
  provider: ViewProvider | undefined;
}): NavRailClickAction {
  const { id, activeId, sidebarOpen, provider } = params;
  const isSidebarView = provider?.mount === 'sidebar' && !provider.exclusive;
  if (id === activeId) {
    return isSidebarView ? { kind: 'toggle-sidebar' } : { kind: 'none' };
  }
  return { kind: 'switch', openSidebar: isSidebarView && !sidebarOpen };
}
```

- [ ] **Step 4: Run test to verify it passes**

Run: `npx vitest run src/lib/navRailClick.test.ts`
Expected: PASS，9 个用例全绿。

---

### Task 2: 接入 `App.tsx` 的 `handleNavChange`

**Files:**
- Modify: `src/App.tsx:848-857`（`handleNavChange`）
- Test: 无新增单测；由 Task 1 的纯函数覆盖判断逻辑，本任务靠类型检查与全量测试回归。

**Interfaces:**
- Consumes: Task 1 的 `resolveNavRailClick`、`NavRailClickAction`。
- Produces: 无对外接口；仅改变 `handleNavChange` 行为。

- [ ] **Step 1: 替换 `handleNavChange`**

在 import 区加入 `import { resolveNavRailClick } from '@/lib/navRailClick';`，然后把现有实现改为：

```ts
const handleNavChange = (id: string) => {
  const p = providers.find((x) => x.id === id);
  const action = resolveNavRailClick({ id, activeId, sidebarOpen, provider: p });
  if (action.kind === 'none') return;
  if (action.kind === 'toggle-sidebar') {
    persistWorkspaceLayout({ sidebarOpen: !sidebarOpen });
    return;
  }
  setActiveId(id);
  notifyNavChange(activeId, id);
  if (action.openSidebar) {
    persistWorkspaceLayout({ sidebarOpen: true });
  }
};
```

保留原有注释时按新行为更新；不改变 `notifyNavChange` 的调用时机（仅在视图真正切换时发）。

- [ ] **Step 2: 跑类型检查**

Run: `npx tsc --noEmit`
Expected: 无输出、退出码 0。

- [ ] **Step 3: 跑全量测试**

Run: `npm test`
Expected: 全部通过（含新增 9 个用例）。

- [ ] **Step 4: 手工验证（Windows 桌面端）**

启动 `npm run dev` 后确认：
1. 侧栏展开，点「会话」→ 收起；再点「会话」→ 展开。
2. 侧栏展开，点「Skill」→ 切到 Skill，侧栏保持展开。
3. 侧栏收起，点「MCP」→ 展开并切到 MCP。
4. 点「设置」进入设置页；再点「设置」无反应；返回「会话」时侧栏按进入前的状态恢复。
5. 标题栏 `PanelLeft` 按钮行为不变。
