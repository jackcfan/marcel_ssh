# 标签页双击复制连接、禁用标题选中 实现计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 双击已连接的标签，按保存的连接再开一条并行会话；标签标题不可被鼠标选中/复制，重命名输入框不受影响。

**Architecture:** 复用 `createConnectFlow`（桌面/移动共用的连接判定树），只给标签加 `onDoubleClick` 与前置守卫；选中问题用 Tailwind 的 `select-none` / `select-text` 分工。

**Tech Stack:** React 18、Zustand、TypeScript、Vitest + jsdom、Tailwind。

**Spec:** `docs/superpowers/specs/2026-11-29-tab-duplicate-and-select-design.md`

## Global Constraints

- 只有 `status === 'connected'` 且 `configId` 能查到 `SavedConnection` 的标签允许双击复制；临时连接、调试会话、已断开标签一律无动作。
- 拖拽刚结束的合成双击、`button` / `input` 上的双击一律忽略。
- 不新增右键菜单项、不弹「新建连接」表单、不改移动端。
- 顺序/标题仍只存内存；不写后端或配置。
- 本项目约定：**不自动 git commit**，由用户自行提交。

## Review Focus

- 拖拽松手后的合成双击意外发起新连接 → `drag.shouldSuppressClick()` 守卫。
- 双击关闭/重连按钮、重命名输入框触发复制 → 事件目标 `closest('button, input')` 守卫。
- 临时连接 / 调试会话 / 已断开标签双击发起连接 → 状态与 `savedConnectionOf` 双重守卫。
- 复制连接没走完整判定树（丢密码复问 / 堡垒机 OTP / 主机密钥确认）→ 必须复用 `createConnectFlow`，并断言 `onConnected` 收到新会话。
- `select-none` 把重命名输入框的文字选择也禁掉 → 输入框加 `select-text`。

---

## File Structure

- Modify `src/components/terminal/TabBar.tsx` — 双击复制连接、选中样式。
- Modify `src/components/terminal/TabBar.test.tsx` — 双击与选中行为的测试。

---

### Task 1: 双击已连接标签复制会话

**Files:**
- Modify: `src/components/terminal/TabBar.tsx`
- Test: `src/components/terminal/TabBar.test.tsx`

**Interfaces:**
- Consumes: `createConnectFlow(deps).handleConnect(connection: SavedConnection): Promise<void>`（`src/lib/connectFlow.ts`）、`savedConnectionOf(sessionId): SavedConnection | undefined`、`useSessionLifecycle().onConnected(connectionId, sessionId)`、`useConnectWithPassword().prompt`、`useHostKeyMismatch().prompt`
- Produces: 标签外层 `onDoubleClick` 行为；无新导出。

- [ ] **Step 1: 扩充测试 mock，写失败测试**

在 `TabBar.test.tsx` 的 `mocks` 中补：

```ts
connect: vi.fn(),
connectWithSavedPassword: vi.fn(),
connectWithSavedPassphrase: vi.fn(),
connectBastion: vi.fn(),
hasPassword: vi.fn(),
onConnected: vi.fn(),
```

`vi.mock('@/lib/tauri', ...)` 增加 `hasPassword: mocks.hasPassword`。

`useSessionLifecycle` mock 改为：

```ts
useSessionLifecycle: () => ({
  onDisconnected: vi.fn(),
  onConnected: mocks.onConnected,
}),
```

`useSessionStore` mock 返回值补：

```ts
connect: mocks.connect,
connectWithSavedPassword: mocks.connectWithSavedPassword,
connectWithSavedPassphrase: mocks.connectWithSavedPassphrase,
connectBastion: mocks.connectBastion,
```

`beforeEach` 增加：

```ts
mocks.hasPassword.mockResolvedValue(true);
mocks.connectWithSavedPassword.mockResolvedValue('session-new');
```

追加测试：

```ts
const CONNECTED_SESSION: Session = { ...FAILED_SESSION, status: 'connected' };

function dblclick(el: Element) {
  el.dispatchEvent(new MouseEvent('dblclick', { bubbles: true }));
}

describe('双击复制连接', () => {
  it('双击已连接的保存连接，按保存配置再开一条会话', async () => {
    mocks.sessions = { s1: CONNECTED_SESSION };
    render();

    await act(async () => {
      dblclick(tabEl('s1')!);
    });
    await act(async () => {});

    expect(mocks.hasPassword).toHaveBeenCalledWith('c1');
    expect(mocks.connectWithSavedPassword).toHaveBeenCalledWith(
      'c1',
      'root@10.0.0.1:22',
    );
    expect(mocks.onConnected).toHaveBeenCalledWith('c1', 'session-new');
  });

  it('双击临时连接不动作', async () => {
    mocks.sessions = { s1: { ...CONNECTED_SESSION, configId: undefined } };
    render();

    await act(async () => {
      dblclick(tabEl('s1')!);
    });

    expect(mocks.connectWithSavedPassword).not.toHaveBeenCalled();
  });

  it('双击未连接的标签不动作', async () => {
    render(); // 默认 s1 是 error

    await act(async () => {
      dblclick(tabEl('s1')!);
    });

    expect(mocks.connectWithSavedPassword).not.toHaveBeenCalled();
  });

  it('双击关闭按钮或重命名输入框不触发', async () => {
    mocks.sessions = { s1: CONNECTED_SESSION };
    render();

    const close = tabEl('s1')!.querySelector('button[title="关闭会话"]')!;
    await act(async () => {
      dblclick(close);
    });
    expect(mocks.connectWithSavedPassword).not.toHaveBeenCalled();

    const input = await openRenameMenu('s1');
    await act(async () => {
      dblclick(input);
    });
    expect(mocks.connectWithSavedPassword).not.toHaveBeenCalled();
  });

  it('拖拽刚结束的合成双击不发起连接', async () => {
    mocks.sessions = { s1: CONNECTED_SESSION };
    render();
    tabEl('s1')!.getBoundingClientRect = () => rect(0, 100);

    await act(async () => {
      tabEl('s1')!.dispatchEvent(pointer('pointerdown', 10));
      window.dispatchEvent(pointer('pointermove', 60));
      window.dispatchEvent(pointer('pointerup', 60));
      dblclick(tabEl('s1')!);
    });

    expect(mocks.connectWithSavedPassword).not.toHaveBeenCalled();
  });
});
```

- [ ] **Step 2: 运行测试确认失败**

Run: `pnpm exec vitest run src/components/terminal/TabBar.test.tsx -t "双击"`
Expected: FAIL，`connectWithSavedPassword` 未被调用。

- [ ] **Step 3: 在 TabBar 接入 `createConnectFlow`**

`TabBar.tsx`：

- 引入：`import { createConnectFlow } from '@/lib/connectFlow';`
- 从 store 取四个 action：

```ts
const connect = useSessionStore((s) => s.connect);
const connectWithSavedPassword = useSessionStore((s) => s.connectWithSavedPassword);
const connectWithSavedPassphrase = useSessionStore((s) => s.connectWithSavedPassphrase);
const connectBastion = useSessionStore((s) => s.connectBastion);
```

- `useSessionLifecycle()` 改为同时取 `onConnected`：

```ts
const { onDisconnected, onConnected } = useSessionLifecycle();
```

- 在 `setReconnectNotice` 等 state 声明之后创建判定树（与 `ConnectionList.tsx` 同口径）：

```ts
const { handleConnect } = createConnectFlow({
  connect,
  connectWithSavedPassword,
  connectWithSavedPassphrase,
  connectBastion,
  promptPassword,
  promptMismatch: mismatch.prompt,
  onSessionEstablished: (connId, sessionId) => {
    if (connId) void onConnected(connId, sessionId);
  },
  setLocalError: setReconnectNotice,
  privacyMode,
  beforeAttempt: () => {},
  beforeSessionConnect: async () => {},
  afterAttempt: () => {},
  reportFailure: (err, site) => {
    switch (site) {
      case 'doConnect':
      case 'savedPasswordRetry':
      case 'savedPassphraseRetry':
        console.error('连接失败:', err);
        return;
      case 'savedPassword':
      case 'savedPassphrase':
      case 'keyConnect':
        console.warn('连接失败:', err);
        return;
      default:
        console.warn('检查已保存凭据失败:', err);
    }
  },
  onDebugConnect: () => {},
});
```

- 标签外层 div 增加：

```tsx
onDoubleClick={(e) => {
  if (drag.shouldSuppressClick()) return;
  if ((e.target as HTMLElement).closest('button, input')) return;
  if (session.status !== 'connected') return;
  const saved = savedConnectionOf(session.id);
  if (!saved) return;
  void handleConnect(saved);
}}
```

- [ ] **Step 4: 运行测试确认通过**

Run: `pnpm exec vitest run src/components/terminal/TabBar.test.tsx`
Expected: PASS，原有重连 / 拖拽 / 重命名用例全绿。

- [ ] **Step 5: 类型检查**

Run: `pnpm exec tsc --noEmit`
Expected: 无错误。

---

### Task 2: 禁用标签标题选中

**Files:**
- Modify: `src/components/terminal/TabBar.tsx`
- Test: `src/components/terminal/TabBar.test.tsx`

**Interfaces:**
- Consumes: Task 1 的标签外层 div 与重命名输入框。
- Produces: 无。

- [ ] **Step 1: 写失败测试**

追加：

```ts
describe('标签标题不可选中', () => {
  it('标签禁用文本选择，重命名输入框恢复可选', async () => {
    render();

    expect(tabEl('s1')!.className).toContain('select-none');

    const input = await openRenameMenu('s1');
    expect(input.className).toContain('select-text');
  });
});
```

- [ ] **Step 2: 运行测试确认失败**

Run: `pnpm exec vitest run src/components/terminal/TabBar.test.tsx -t "不可选中"`
Expected: FAIL，缺少 `select-none` / `select-text`。

- [ ] **Step 3: 加 Tailwind 类**

- 标签外层 className 加 `select-none`。
- 重命名输入框 className 加 `select-text`。

- [ ] **Step 4: 运行测试确认通过**

Run: `pnpm exec vitest run src/components/terminal/TabBar.test.tsx`
Expected: PASS。

- [ ] **Step 5: 类型检查**

Run: `pnpm exec tsc --noEmit`
Expected: 无错误。

---

## Final Verification

- [ ] `pnpm test`：本功能相关文件全绿；完整套件仍只有已知的 3 个无关失败（settingsCatalog / agentHosts / AgentTranscript）与 sync-zcode 的 0-test 文件。
- [ ] `pnpm exec tsc --noEmit`：无错误。
- [ ] 人工确认：双击已连接标签出现同一主机的新标签；临时连接双击无反应；标题拖不出蓝色选区；重命名时输入框文字仍可选中。
