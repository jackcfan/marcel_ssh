# 终端右键菜单与终端辅助功能实现计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让终端右键弹出 XShell 风格的多级菜单（日志、复制、粘贴、全选、选择屏幕、查找、发送 Break、清屏），并屏蔽右键自动粘贴，只保留 `Shift+Insert` 粘贴。

**Architecture:** 右键事件仍由 `TerminalInstanceManager` 捕获，但只把坐标/选区回调给 `Terminal.tsx`，由 React 渲染菜单；日志在 `deliver()` / `writeLocal()` 旁路一份到新的会话日志服务，剥码后缓冲追加写盘；查找基于 `@xterm/addon-search`，界面是非模态浮层。

**Tech Stack:** React 18、TypeScript、zustand、xterm 5.5、`@xterm/addon-search@0.15.0`、Tauri v2（plugin-dialog / plugin-fs / plugin-opener）、Vitest（jsdom）。

**Spec:** `docs/superpowers/specs/2026-11-30-terminal-context-menu-design.md`

## Global Constraints

- 仅考虑 Windows 桌面端；不改移动端、不改 SSH 输出事件协议。
- 日志内容：纯文本、剥掉控制码、不加时间戳、不加任何额外内容；同时记录远端输出与断线横幅。
- 不自动提交：**所有任务都不含 `git commit` 步骤**；实现完成后由用户检查并自行提交。
- `@xterm/addon-search` 固定 `0.15.0`（peer 兼容 xterm 5.5）。
- 新增能力：`fs:allow-write-text-file`，作用域 `**`（用户已确认）。
- 文案一律中文；视觉沿用现有 token（`surface-glass`、`border-edge-subtle`、`focus-ring`、`text-meta` 等）。
- 运行单个测试：`pnpm exec vitest run <path>`；全量：`pnpm test`。
- 日志启动时：保存框返回的路径已存在 → 先清空再追加；不存在 → 创建后追加；本会话内始终追加。

## Review Focus

- **转义序列跨输出块被切断**：日志不能漏出 `[31m` 之类的残片，也不能吞掉正文；由 Task 1 的跨 chunk 测试钉住。
- **大流量输出（`cat` 大文件）**：缓冲、写盘顺序、暂停/停止时的 flush 不能丢字或乱序；Task 3 的顺序与阈值测试钉住。
- **休眠 / 切标签 / 会话销毁**：日志仍要收到输出并在销毁时 flush；查找高亮不能留在旧会话；Task 5、Task 10 钉住。
- **剪贴板边界**：空剪贴板、含 `\r\n` 的多行文本、`Ctrl+V` 必须发 `^V` 而不是粘贴；Task 4 钉住。
- **备用屏幕（vim/htop）与清屏**：右键菜单仍可用；清屏只清可见屏、保留回滚；手工验证清单钉住。

---

### Task 1: 流式 ANSI 剥离器

**Files:**
- Create: `src/lib/ansiStrip.ts`
- Test: `src/lib/ansiStrip.test.ts`

**Interfaces:**
- Produces: `class AnsiStripper { push(chunk: string): string; flush(): void }`
  - `push` 返回该段中可读的纯文本；未完成的转义序列留在内部。
  - `flush` 丢弃未完成前缀并复位状态。

- [ ] **Step 1: 写失败测试**

创建 `src/lib/ansiStrip.test.ts`：

```ts
import { describe, expect, it } from 'vitest';
import { AnsiStripper } from './ansiStrip';

describe('AnsiStripper', () => {
  it('去掉 SGR 颜色并保留正文', () => {
    const s = new AnsiStripper();
    expect(s.push('\x1b[31mred\x1b[0m')).toBe('red');
  });

  it('保留 \\t \\n \\r，去掉其他 C0 控制字符', () => {
    const s = new AnsiStripper();
    expect(s.push('a\x00b\x08c\td\ne\rf')).toBe('abc\td\ne\rf');
  });

  it('去掉 OSC（BEL 与 ST 两种结尾）及 DCS', () => {
    const s = new AnsiStripper();
    expect(s.push('\x1b]0;title\x07hello')).toBe('hello');
    expect(s.push('\x1b]8;;http://x\x1b\\link\x1b]8;;\x1b\\')).toBe('link');
    expect(s.push('\x1bP1;2|data\x1b\\after')).toBe('after');
  });

  it('跨 chunk 的 CSI 不泄漏残片', () => {
    const s = new AnsiStripper();
    expect(s.push('\x1b[3')).toBe('');
    expect(s.push('1mred')).toBe('red');
  });

  it('跨 chunk 的 OSC 不泄漏残片', () => {
    const s = new AnsiStripper();
    expect(s.push('\x1b]0;ti')).toBe('');
    expect(s.push('tle\x07ok')).toBe('ok');
  });

  it('识别 8-bit CSI 引入符', () => {
    const s = new AnsiStripper();
    expect(s.push('\x9b31mred')).toBe('red');
  });

  it('不破坏 CJK 文本', () => {
    const s = new AnsiStripper();
    expect(s.push('中文\x1b[32m绿色\x1b[0m')).toBe('中文绿色');
  });

  it('flush 丢弃未完成的转义前缀', () => {
    const s = new AnsiStripper();
    expect(s.push('\x1b[3')).toBe('');
    s.flush();
    expect(s.push('done')).toBe('done');
  });

  it('去掉两字节 ESC 序列（如保存光标 ESC 7）', () => {
    const s = new AnsiStripper();
    expect(s.push('\x1b7save')).toBe('save');
  });
});
```

- [ ] **Step 2: 运行测试确认失败**

Run: `pnpm exec vitest run src/lib/ansiStrip.test.ts`
Expected: FAIL，`AnsiStripper` 不存在。

- [ ] **Step 3: 实现状态机**

在 `src/lib/ansiStrip.ts` 实现 `AnsiStripper`：

- 状态：`normal`、`esc`（刚读到 ESC）、`csi`、`osc`、`oscEsc`（OSC 中读到 ESC，等待 `\`）、`string`（DCS/SOS/PM/APC）、`stringEsc`、`escIntermediate`。
- 常量：`MAX_PENDING = 8192`；内部 `pending` 记录当前序列已消耗长度，超过即复位丢弃。
- `normal`：
  - `\x1b` → `esc`；
  - U+009B → `csi`；U+009D → `osc`；U+0090/U+0098/U+009E/U+009F → `string`；
  - `\t`、`\n`、`\r` 保留；`\x00`–`\x1f`、U+0080–U+009F 去掉；其余原样输出。
- `esc`：`[` → `csi`；`]` → `osc`；`P/X/^/_` → `string`；`0x20`–`0x2f` → `escIntermediate`；`0x30`–`0x7e` → 丢弃并回 `normal`。
- `csi`：读到 `0x40`–`0x7e` 结束回 `normal`，其余丢弃。
- `osc`：`\x07` 回 `normal`；`\x1b` → `oscEsc`；其余丢弃。
- `oscEsc`：`\\` → `normal`；否则按 OSC 内容继续（回 `osc`）。
- `string`：`\x1b` → `stringEsc`；其余丢弃。`stringEsc`：`\\` → `normal`；否则回 `string`。
- `flush()`：所有状态回 `normal`，清零 `pending`，不输出任何内容。

- [ ] **Step 4: 运行测试确认通过**

Run: `pnpm exec vitest run src/lib/ansiStrip.test.ts`
Expected: PASS（9 个用例）。

---

### Task 2: ContextMenu 支持禁用、快捷键与二级菜单

**Files:**
- Modify: `src/components/ui/ContextMenu.tsx`
- Test: `src/components/ui/ContextMenu.test.tsx`

**Interfaces:**
- Produces: 扩展后的 `ContextMenuItem`
  ```ts
  export interface ContextMenuItem {
    label: string;
    description?: string;
    onClick: () => void;
    variant?: 'default' | 'danger';
    divider?: boolean;
    disabled?: boolean;
    shortcut?: string;
    children?: ContextMenuItem[];
  }
  ```
- 行为：`disabled` 项用原生 `disabled`，点击不触发 `onClick`、不关闭菜单；`children` 项点击/悬停展开二级菜单，点击不关闭根菜单；二级菜单项点击后执行并关闭根菜单。

- [ ] **Step 1: 写失败测试**

在 `src/components/ui/ContextMenu.test.tsx` 追加：

```ts
describe('ContextMenu 扩展项', () => {
  it('禁用项不触发 onClick，也不关闭菜单', async () => {
    const onClick = vi.fn();
    const onClose = vi.fn();
    await render({ onClose, items: [{ label: '复制', onClick, disabled: true }] });
    const button = buttons()[0];
    expect(button.disabled).toBe(true);
    button.click();
    expect(onClick).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
  });

  it('渲染右侧快捷键提示', async () => {
    await render({ items: [{ label: '粘贴', shortcut: 'Shift+Insert', onClick: vi.fn() }] });
    expect(buttons()[0].textContent).toContain('Shift+Insert');
  });

  it('带 children 的项点击不关闭根菜单，而是展开二级菜单', async () => {
    const onClose = vi.fn();
    const childClick = vi.fn();
    await render({
      onClose,
      items: [{
        label: '日志',
        onClick: vi.fn(),
        children: [{ label: '启动', onClick: childClick }],
      }],
    });
    buttons()[0].click();
    expect(onClose).not.toHaveBeenCalled();
    const menus = document.body.querySelectorAll('[role="menu"]');
    expect(menus.length).toBe(2);
    const child = Array.from(menus[1].querySelectorAll('button')).find((b) => b.textContent?.includes('启动'))!;
    child.click();
    expect(childClick).toHaveBeenCalledTimes(1);
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});
```

- [ ] **Step 2: 运行测试确认失败**

Run: `pnpm exec vitest run src/components/ui/ContextMenu.test.tsx`
Expected: FAIL（禁用项仍触发、无二级菜单）。

- [ ] **Step 3: 实现扩展项与二级菜单**

在 `ContextMenu.tsx`：

1. 扩展 `ContextMenuItem` 类型（见上）。
2. 根组件新增 `openSubmenu` 状态：`{ index: number; rect: DOMRect } | null`。
3. 抽出 `renderItems(items, { onClose, onOpenSubmenu? })`：
   - divider 不变。
   - 普通项：`disabled={item.disabled}`、`aria-disabled`、禁用样式 `text-fg-disabled cursor-not-allowed`、去掉 hover 类；label 与 `shortcut` 用 `flex w-full items-center justify-between gap-4` 包起来，description 仍在下面。
   - `children` 项：`aria-haspopup="menu"`、`aria-expanded`、右侧 `›` 箭头；`onMouseEnter` 设置 `openSubmenu`；`onClick` 设置 `openSubmenu` 且**不**调用 `onClose`。
   - 非 children 项 `onMouseEnter` 清空 `openSubmenu`。
4. 新增内部 `SubMenu({ anchor, items, onClose })`：
   - `createPortal` 到 `document.body`，`role="menu"`，样式与根菜单一致（`context-menu-enter fixed z-50 surface-glass rounded-xl overflow-hidden min-w-32 p-1`），`onClick` / `onContextmenu` 都 `stopPropagation`。
   - `useLayoutEffect` 自行定位：优先 `left = anchor.right + 2`；若 `left + width > innerWidth - MENU_EDGE_GAP` 则 `left = anchor.left - width - 2`；`top = anchor.top - 4`，超出下缘上移；最后左右/上下都夹到 `MENU_EDGE_GAP` 内。用 `offsetWidth/offsetHeight` 量尺寸。
   - 内容复用 `renderItems(items, { onClose })`（本期只支持一层子菜单）。
5. 根菜单关闭时（`onClose` 调用处）一并清空 `openSubmenu`。

- [ ] **Step 4: 运行测试确认通过**

Run: `pnpm exec vitest run src/components/ui/ContextMenu.test.tsx`
Expected: PASS（原有用例 + 新增 3 个）。

---

### Task 3: 会话日志服务

**Files:**
- Create: `src/components/terminal/terminalSessionLog.ts`
- Test: `src/components/terminal/terminalSessionLog.test.ts`
- Modify: `src-tauri/capabilities/default.json`

**Interfaces:**
- Produces:
  ```ts
  export type TerminalLogStatus = 'idle' | 'logging' | 'paused';
  export interface TerminalLogState { status: TerminalLogStatus; path: string | null; lastError: string | null }
  export interface TerminalSessionLogService {
    start(sessionId: string, suggestedName: string): Promise<boolean>;
    stop(sessionId: string): Promise<void>;
    pause(sessionId: string): void;
    resume(sessionId: string): void;
    append(sessionId: string, text: string): void;
    dispose(sessionId: string): Promise<void>;
    flushAll(): Promise<void>;
    getState(sessionId: string): TerminalLogState;
    subscribe(listener: (sessionId: string, state: TerminalLogState) => void): () => void;
  }
  export function createTerminalSessionLog(): TerminalSessionLogService;
  export const terminalSessionLog: TerminalSessionLogService;
  export function buildLogFileName(title: string, now: Date): string;
  ```
- 常量：flush 延迟 200ms，缓冲阈值 32 KiB。

- [ ] **Step 1: 写失败测试**

创建 `src/components/terminal/terminalSessionLog.test.ts`：

```ts
// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const mocks = vi.hoisted(() => ({
  save: vi.fn<(options: unknown) => Promise<string | null>>(),
  message: vi.fn(async (..._args: unknown[]) => {}),
  exists: vi.fn(async (_path: string) => false),
  writeTextFile: vi.fn(async (_path: string, _text: string, _options?: { append?: boolean }) => {}),
}));

vi.mock('@tauri-apps/plugin-dialog', () => ({ save: mocks.save, message: mocks.message }));
vi.mock('@tauri-apps/plugin-fs', () => ({ exists: mocks.exists, writeTextFile: mocks.writeTextFile }));

import { buildLogFileName, createTerminalSessionLog } from './terminalSessionLog';

beforeEach(() => {
  vi.useFakeTimers();
  vi.clearAllMocks();
  mocks.save.mockReset();
  mocks.exists.mockReset().mockResolvedValue(false);
  mocks.writeTextFile.mockReset().mockResolvedValue(undefined);
});
afterEach(() => vi.useRealTimers());

describe('buildLogFileName', () => {
  it('生成 标题_yyyyMMdd_HHmmss.log 并替换非法字符', () => {
    const name = buildLogFileName(' my/server:1 ', new Date(2026, 10, 30, 9, 5, 7));
    expect(name).toBe('my_server_1_20261130_090507.log');
  });
});

describe('terminalSessionLog', () => {
  it('取消保存框不改变状态', async () => {
    mocks.save.mockResolvedValue(null);
    const log = createTerminalSessionLog();
    expect(await log.start('s1', 'a.log')).toBe(false);
    expect(log.getState('s1').status).toBe('idle');
  });

  it('已存在文件先清空，新文件创建', async () => {
    mocks.save.mockResolvedValue('C:/logs/a.log');
    mocks.exists.mockResolvedValue(true);
    const log = createTerminalSessionLog();
    await log.start('s1', 'a.log');
    expect(mocks.writeTextFile).toHaveBeenCalledWith('C:/logs/a.log', '', { append: false });

    mocks.writeTextFile.mockClear();
    mocks.exists.mockResolvedValue(false);
    await log.start('s2', 'b.log');
    expect(mocks.writeTextFile).toHaveBeenCalledWith('C:/logs/b.log', '', { append: true });
  });

  it('启动写入失败时保持 idle 并提示', async () => {
    mocks.save.mockResolvedValue('C:/logs/a.log');
    mocks.writeTextFile.mockRejectedValueOnce(new Error('denied'));
    const log = createTerminalSessionLog();
    expect(await log.start('s1', 'a.log')).toBe(false);
    expect(log.getState('s1').status).toBe('idle');
    expect(mocks.message).toHaveBeenCalledTimes(1);
  });

  it('剥码后按 200ms 缓冲追加，暂停期间丢弃，停止时 flush', async () => {
    mocks.save.mockResolvedValue('C:/logs/a.log');
    const log = createTerminalSessionLog();
    await log.start('s1', 'a.log');
    mocks.writeTextFile.mockClear();

    log.append('s1', '\x1b[31mhello\x1b[0m');
    expect(mocks.writeTextFile).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(200);
    expect(mocks.writeTextFile).toHaveBeenCalledWith('C:/logs/a.log', 'hello', { append: true });

    mocks.writeTextFile.mockClear();
    log.pause('s1');
    log.append('s1', 'dropped');
    await vi.advanceTimersByTimeAsync(200);
    expect(mocks.writeTextFile).not.toHaveBeenCalled();

    log.resume('s1');
    log.append('s1', 'again');
    await log.stop('s1');
    expect(mocks.writeTextFile).toHaveBeenCalledWith('C:/logs/a.log', 'again', { append: true });
    expect(log.getState('s1')).toMatchObject({ status: 'idle', path: 'C:/logs/a.log' });
  });

  it('缓冲达到 32 KiB 立即写盘', async () => {
    mocks.save.mockResolvedValue('C:/logs/a.log');
    const log = createTerminalSessionLog();
    await log.start('s1', 'a.log');
    mocks.writeTextFile.mockClear();
    log.append('s1', 'x'.repeat(32768));
    expect(mocks.writeTextFile).toHaveBeenCalledTimes(1);
  });

  it('多次刷新按到达顺序追加', async () => {
    mocks.save.mockResolvedValue('C:/logs/a.log');
    const log = createTerminalSessionLog();
    await log.start('s1', 'a.log');
    mocks.writeTextFile.mockClear();
    log.append('s1', 'a');
    await vi.advanceTimersByTimeAsync(200);
    log.append('s1', 'b');
    await log.stop('s1');
    expect(mocks.writeTextFile.mock.calls.map((c) => c[1])).toEqual(['a', 'b']);
  });

  it('写失败停止日志并弹一次消息框', async () => {
    mocks.save.mockResolvedValue('C:/logs/a.log');
    mocks.writeTextFile.mockRejectedValueOnce(new Error('disk full'));
    const log = createTerminalSessionLog();
    await log.start('s1', 'a.log');
    mocks.writeTextFile.mockClear();
    log.append('s1', 'hello');
    await vi.advanceTimersByTimeAsync(200);
    await Promise.resolve();
    expect(log.getState('s1').status).toBe('idle');
    expect(mocks.message).toHaveBeenCalledTimes(1);
  });

  it('dispose 后状态被清掉', async () => {
    mocks.save.mockResolvedValue('C:/logs/a.log');
    const log = createTerminalSessionLog();
    await log.start('s1', 'a.log');
    await log.dispose('s1');
    expect(log.getState('s1')).toEqual({ status: 'idle', path: null, lastError: null });
  });
});
```

- [ ] **Step 2: 运行测试确认失败**

Run: `pnpm exec vitest run src/components/terminal/terminalSessionLog.test.ts`
Expected: FAIL，模块不存在。

- [ ] **Step 3: 实现日志服务**

在 `src/components/terminal/terminalSessionLog.ts`：

1. 常量 `FLUSH_DELAY_MS = 200`、`FLUSH_BYTES = 32 * 1024`。
2. `buildLogFileName(title, now)`：标题 `trim()`，把 `[\\/:*?"<>|]`、控制字符替换为 `_`，连续 `_` 合并、去首尾 `_`；为空则 `session`；拼 `${safe}_${yyyyMMdd_HHmmss}.log`（本地时间，补零）。
3. 每个会话内部记录：`status`、`path`、`lastError`、`stripper`、`buffer`、`timer`、`chain: Promise<void>`。
4. `start`：
   - 状态不是 idle → `false`。
   - `save({ title: '启动日志', defaultPath: suggestedName, filters: [{ name: '日志文件', extensions: ['log'] }] })`；空 → `false`。
   - `exists(path)` 判断；`writeTextFile(path, '', { append: !existsBefore })`。
   - 成功：新记录、`status='logging'`、`path`、清空缓冲、新 `AnsiStripper`、`chain=Promise.resolve()`，通知。
   - 失败：`message('无法写入日志文件：' + err, { title: '日志' })`，状态回到 idle（`path` 置 null），返回 `false`。
5. `append`：仅 `logging` 时；`stripper.push(text)` 为空则返回；并入 `buffer`；`buffer.length >= FLUSH_BYTES` 立即 `flushNow`，否则若无 timer 则设 200ms 定时器。
6. `flushNow`：清 timer，取走 buffer，为空返回；把 `writeTextFile(path, chunk, { append: true })` 挂到 `chain`；`catch` 走 `handleWriteError`。
7. `handleWriteError`：若已记录过错误则忽略；清 timer/缓冲，`status='idle'`、`lastError=String(err)`，通知，`void message('日志写入失败：' + err, { title: '日志' }).catch(() => {})`。
8. `pause`：`logging` 时先 `flushNow`，`stripper.flush()`，`status='paused'`，通知。`resume`：`paused` → `logging`，通知。
9. `stop`：非 idle 时 `flushNow`；无论状态如何都 `await chain`；`stripper.flush()`，清缓冲，`status='idle'`，**保留 path**，通知。
10. `dispose`：`await stop`，删除记录。`flushAll`：对所有记录 `flushNow` 并 `Promise.all(chain)`。
11. `subscribe` / `getState`：无记录时返回 `{ status: 'idle', path: null, lastError: null }`；通知时传快照副本。
12. 导出单例 `terminalSessionLog = createTerminalSessionLog()`。

- [ ] **Step 4: 增加写文件能力**

在 `src-tauri/capabilities/default.json` 的 `permissions` 数组加入：

```json
{ "identifier": "fs:allow-write-text-file", "allow": [{ "path": "**" }] }
```

- [ ] **Step 5: 运行测试确认通过**

Run: `pnpm exec vitest run src/components/terminal/terminalSessionLog.test.ts`
Expected: PASS（6 个用例）。

---

### Task 4: 右键回调、Shift+Insert 与原生粘贴拦截

**Files:**
- Modify: `src/components/terminal/TerminalInstanceManager.ts`
- Test: `src/components/terminal/TerminalInstanceManager.test.ts`

**Interfaces:**
- Produces:
  ```ts
  export interface TerminalContextMenuRequest {
    sessionId: string;
    x: number;
    y: number;
    hasSelection: boolean;
  }
  // TerminalInstanceManager 新增：
  setContextMenuCallback(cb: ((request: TerminalContextMenuRequest) => void) | null): void;
  pasteFromClipboard(sessionId: string): Promise<void>;
  ```
- 行为：右键 `preventDefault` 并回调；不再读剪贴板；`Shift+Insert` 走粘贴；所有原生 `paste` 事件被拦截。

- [ ] **Step 1: 扩展测试替身并写失败测试**

在 `TerminalInstanceManager.test.ts` 的 `FakeTerminal` 中：

```ts
keyHandlers: Array<(e: KeyboardEvent) => boolean> = [];
attachCustomKeyEventHandler(fn: (e: KeyboardEvent) => boolean) {
  this.keyHandlers.push(fn);
}
```

在文件末尾追加：

```ts
describe('右键与粘贴', () => {
  it('右键只回调坐标与选区，不直接粘贴', async () => {
    const inst = mgr.create('ctx');
    mgr.attach('ctx', document.body.appendChild(document.createElement('div')));
    (inst.terminal as unknown as InstanceType<typeof FakeTerminal>).selection = true;
    const cb = vi.fn();
    mgr.setContextMenuCallback(cb);
    const event = new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 12, clientY: 34 });
    inst.container.dispatchEvent(event);
    expect(event.defaultPrevented).toBe(true);
    expect(cb).toHaveBeenCalledWith({ sessionId: 'ctx', x: 12, y: 34, hasSelection: true });
    mgr.setContextMenuCallback(null);
  });

  it('单行剪贴板直接发送，多行进入确认', async () => {
    mgr.create('paste');
    const confirm = vi.fn();
    mgr.onPasteConfirmChange(confirm);
    const { readText } = await import('@tauri-apps/plugin-clipboard-manager');
    vi.mocked(readText).mockResolvedValueOnce('ls');
    await mgr.pasteFromClipboard('paste');
    const { sshSendInput } = await import('@/lib/tauri');
    expect(sshSendInput).toHaveBeenCalledWith('paste', 'ls');

    vi.mocked(readText).mockResolvedValueOnce('a\nb');
    await mgr.pasteFromClipboard('paste');
    expect(confirm).toHaveBeenLastCalledWith({ text: 'a\nb', sessionId: 'paste' });
    mgr.setPasteConfirm(null);
  });

  it('空剪贴板不发送', async () => {
    mgr.create('empty');
    const { readText } = await import('@tauri-apps/plugin-clipboard-manager');
    const { sshSendInput } = await import('@/lib/tauri');
    vi.mocked(sshSendInput).mockClear();
    vi.mocked(readText).mockResolvedValueOnce('');
    await mgr.pasteFromClipboard('empty');
    expect(sshSendInput).not.toHaveBeenCalled();
  });

  it('Shift+Insert 触发粘贴并 preventDefault', async () => {
    mgr.create('keys');
    const { readText } = await import('@tauri-apps/plugin-clipboard-manager');
    vi.mocked(readText).mockResolvedValueOnce('pwd');
    const event = {
      type: 'keydown', key: 'Insert', shiftKey: true, ctrlKey: false, altKey: false, metaKey: false,
      preventDefault: vi.fn(),
    } as unknown as KeyboardEvent;
    expect(lastTerm().keyHandlers[0](event)).toBe(false);
    expect(event.preventDefault).toHaveBeenCalled();
    await settle();
    const { sshSendInput } = await import('@/lib/tauri');
    expect(sshSendInput).toHaveBeenCalledWith('keys', 'pwd');
  });

  it('Ctrl+V 不被自定义按键处理拦截，保持 xterm 的 ^V 语义', () => {
    mgr.create('ctrl-v');
    const event = {
      type: 'keydown', key: 'v', shiftKey: false, ctrlKey: true, altKey: false, metaKey: false,
      preventDefault: vi.fn(),
    } as unknown as KeyboardEvent;
    expect(lastTerm().keyHandlers[0](event)).toBe(true);
    expect(event.preventDefault).not.toHaveBeenCalled();
  });

  it('原生 paste 事件被拦截', () => {
    const inst = mgr.create('native');
    const event = new Event('paste', { bubbles: true, cancelable: true });
    inst.container.dispatchEvent(event);
    expect(event.defaultPrevented).toBe(true);
  });
});
```

- [ ] **Step 2: 运行测试确认失败**

Run: `pnpm exec vitest run src/components/terminal/TerminalInstanceManager.test.ts`
Expected: FAIL（无回调、原生 paste 未拦截、Shift+Insert 无效）。

- [ ] **Step 3: 实现**

在 `TerminalInstanceManager.ts`：

1. 定义并导出 `TerminalContextMenuRequest`；类字段 `contextMenuCallback` 与 `setContextMenuCallback`。
2. `create()` 中把 `handleContextMenu` 改成：
   ```ts
   const handleContextMenu = (e: MouseEvent) => {
     e.preventDefault();
     this.contextMenuCallback?.({
       sessionId,
       x: e.clientX,
       y: e.clientY,
       hasSelection: instance.terminal?.hasSelection() ?? false,
     });
   };
   ```
3. 在 `create()` 里（真实会话路径）追加容器级拦截，并登记到 `domListeners`：
   ```ts
   const blockNativePaste = (e: ClipboardEvent) => {
     e.preventDefault();
     e.stopPropagation();
   };
   container.addEventListener('paste', blockNativePaste, true);
   instance.domListeners.push(() =>
     container.removeEventListener('paste', blockNativePaste, true),
   );
   ```
4. 新增 `pasteFromClipboard(sessionId)`：把原右键处理里的 `readText()` 逻辑整体搬过来（空文本 no-op；含 `\n`/`\r` → `setPasteConfirm`；否则 `sshSendInput`；错误 `console.error('Failed to paste from clipboard:', err)`）。
5. 在 `attachCustomKeyEventHandler` 中，Ctrl+C 分支之前加入：
   ```ts
   if (
     event.type === 'keydown' &&
     event.shiftKey &&
     !event.ctrlKey &&
     !event.altKey &&
     !event.metaKey &&
     event.key === 'Insert'
   ) {
     event.preventDefault();
     void this.pasteFromClipboard(sessionId);
     return false;
   }
   ```

- [ ] **Step 4: 运行测试确认通过**

Run: `pnpm exec vitest run src/components/terminal/TerminalInstanceManager.test.ts`
Expected: PASS（原有用例 + 新增 4 个）。

---

### Task 5: 日志挂到输出与本地写入，销毁时收尾

**Files:**
- Modify: `src/components/terminal/TerminalInstanceManager.ts`
- Test: `src/components/terminal/TerminalInstanceManager.test.ts`

**Interfaces:**
- Consumes: `terminalSessionLog.append(sessionId, text)`、`terminalSessionLog.dispose(sessionId)`。
- 行为：远端输出与本地横幅都进日志；会话销毁时 flush 并清理。

- [ ] **Step 1: 写失败测试**

在 `TerminalInstanceManager.test.ts` 顶部加入 mock：

```ts
const logMocks = vi.hoisted(() => ({ append: vi.fn(), dispose: vi.fn(async () => {}) }));
vi.mock('./terminalSessionLog', () => ({
  terminalSessionLog: { append: logMocks.append, dispose: logMocks.dispose },
}));
```

在 `beforeEach` 中清空 `logMocks.append` / `logMocks.dispose`。追加：

```ts
describe('会话日志挂钩', () => {
  it('远端输出经过 append', async () => {
    mgr.create('log-s');
    emit('log-s', 'remote');
    expect(logMocks.append).toHaveBeenCalledWith('log-s', 'remote');
  });

  it('断线横幅也经过 append', () => {
    mgr.create('log-b');
    mgr.showDisconnectBanner('log-b', 'manual', 'done');
    expect(logMocks.append).toHaveBeenCalledWith('log-b', expect.stringContaining('--- 已断开连接 ---'));
  });

  it('销毁会话调用 dispose', () => {
    mgr.create('log-d');
    mgr.destroy('log-d');
    expect(logMocks.dispose).toHaveBeenCalledWith('log-d');
  });

  it('休眠期间输出仍进日志', async () => {
    await backgroundSession('log-h', 'seed');
    logMocks.append.mockClear();
    await mgr.hibernate('log-h');
    emit('log-h', 'sleeping');
    expect(logMocks.append).toHaveBeenCalledWith('log-h', 'sleeping');
  });
});
```

- [ ] **Step 2: 运行测试确认失败**

Run: `pnpm exec vitest run src/components/terminal/TerminalInstanceManager.test.ts`
Expected: FAIL（`append` / `dispose` 未被调用）。

- [ ] **Step 3: 实现**

在 `TerminalInstanceManager.ts`：

1. `import { terminalSessionLog } from './terminalSessionLog';`
2. `deliver()` 在 `instance.lastActivityAt = Date.now();` 之后立即 `terminalSessionLog.append(instance.id, text);`（休眠与醒着都记录）。
3. `writeLocal()` 在 `instance.lastActivityAt = Date.now();` 之后同样 `terminalSessionLog.append(sessionId, text);`。
4. `destroy()` 在删除实例前 `void terminalSessionLog.dispose(sessionId);`。

- [ ] **Step 4: 运行测试确认通过**

Run: `pnpm exec vitest run src/components/terminal/TerminalInstanceManager.test.ts`
Expected: PASS。

---

### Task 6: 接入 xterm search addon

**Files:**
- Modify: `package.json`、`pnpm-lock.yaml`（`pnpm add @xterm/addon-search@0.15.0`）
- Modify: `src/components/terminal/TerminalInstanceManager.ts`
- Test: `src/components/terminal/TerminalInstanceManager.test.ts`

**Interfaces:**
- Produces:
  ```ts
  export interface TerminalFindOptions {
    caseSensitive: boolean;
    regex: boolean;
    matchBackground: string;
    activeMatchBackground: string;
  }
  // TerminalInstanceManager 新增：
  findNext(sessionId: string, term: string, options: TerminalFindOptions): boolean;
  findPrevious(sessionId: string, term: string, options: TerminalFindOptions): boolean;
  clearSearch(sessionId: string): void;
  ```
- `TerminalInstance` 新增 `searchAddon: SearchAddon | null`。

- [ ] **Step 1: 安装依赖**

Run: `pnpm add --save-exact @xterm/addon-search@0.15.0`
Expected: `package.json` 出现精确版本 `0.15.0`；lockfile 更新。

- [ ] **Step 2: 写失败测试**

在 `TerminalInstanceManager.test.ts` 的 hoisted 区加入 `FakeSearch`：

```ts
class FakeSearch {
  static all: FakeSearch[] = [];
  term: FakeTerminal | null = null;
  findNext = vi.fn(() => true);
  findPrevious = vi.fn(() => true);
  clearDecorations = vi.fn();
  constructor() { FakeSearch.all.push(this); }
  activate(t: FakeTerminal) { this.term = t; }
  dispose() {}
}
```
返回对象加入 `FakeSearch`；再加 `vi.mock('@xterm/addon-search', () => ({ SearchAddon: h.FakeSearch }));`。追加：

```ts
const lastSearch = () => h.FakeSearch.all[h.FakeSearch.all.length - 1];

describe('查找 addon', () => {
  it('findNext / findPrevious 透传并映射高亮参数', () => {
    mgr.create('find');
    const opts = { caseSensitive: true, regex: false, matchBackground: '#123456', activeMatchBackground: '#654321' };
    expect(mgr.findNext('find', 'meta', opts)).toBe(true);
    expect(lastSearch().findNext).toHaveBeenLastCalledWith('meta', {
      caseSensitive: true,
      regex: false,
      decorations: {
        matchBackground: '#123456',
        activeMatchBackground: '#654321',
        matchOverviewRuler: '#123456',
        activeMatchColorOverviewRuler: '#654321',
      },
    });
    expect(mgr.findPrevious('find', 'meta', opts)).toBe(true);
    mgr.clearSearch('find');
    expect(lastSearch().clearDecorations).toHaveBeenCalled();
  });

  it('终端不存在时安全返回 false', () => {
    expect(mgr.findNext('missing', 'x', { caseSensitive: false, regex: false, matchBackground: '#000000', activeMatchBackground: '#111111' })).toBe(false);
  });
});
```

- [ ] **Step 3: 运行测试确认失败**

Run: `pnpm exec vitest run src/components/terminal/TerminalInstanceManager.test.ts`
Expected: FAIL（`findNext` 不存在）。

- [ ] **Step 4: 实现**

在 `TerminalInstanceManager.ts`：

1. `import { SearchAddon } from '@xterm/addon-search';`
2. `TerminalInstance` 增加 `searchAddon: SearchAddon | null`；`create()` 初始化为 `null`。
3. `mountTerminal` 在 `loadAddon(serializeAddon)` 之后：
   ```ts
   const searchAddon = new SearchAddon();
   terminal.loadAddon(searchAddon);
   instance.searchAddon = searchAddon;
   ```
4. `unmountTerminal` 里 `instance.searchAddon = null;`（随 `terminal.dispose()` 释放）。
5. 新增方法：
   ```ts
   findNext(sessionId, term, options) { return this.runFind(sessionId, term, options, 'next'); }
   findPrevious(sessionId, term, options) { return this.runFind(sessionId, term, options, 'previous'); }
   private runFind(sessionId: string, term: string, options: TerminalFindOptions, mode: 'next' | 'previous'): boolean {
     const addon = this.instances.get(sessionId)?.searchAddon;
     const terminal = this.instances.get(sessionId)?.terminal;
     if (!addon || !terminal) return false;
     const searchOptions = {
       caseSensitive: options.caseSensitive,
       regex: options.regex,
       decorations: {
         matchBackground: options.matchBackground,
         activeMatchBackground: options.activeMatchBackground,
         matchOverviewRuler: options.matchBackground,
         activeMatchColorOverviewRuler: options.activeMatchBackground,
       },
     };
     return mode === 'next' ? addon.findNext(term, searchOptions) : addon.findPrevious(term, searchOptions);
   }
   clearSearch(sessionId) { this.instances.get(sessionId)?.searchAddon?.clearDecorations(); }
   ```

- [ ] **Step 5: 运行测试确认通过**

Run: `pnpm exec vitest run src/components/terminal/TerminalInstanceManager.test.ts`
Expected: PASS。

---

### Task 7: 查找浮层组件

**Files:**
- Create: `src/components/terminal/TerminalFindPanel.tsx`
- Test: `src/components/terminal/TerminalFindPanel.test.tsx`

**Interfaces:**
- Produces:
  ```ts
  export interface FindDecorationColors { matchBackground: string; activeMatchBackground: string }
  export function findDecorationColors(background: string): FindDecorationColors;
  export type FindDirection = 'down' | 'up';
  export interface TerminalFindPanelProps {
    term: string;
    direction: FindDirection;
    caseSensitive: boolean;
    regex: boolean;
    error: string | null;
    onTermChange(value: string): void;
    onDirectionChange(value: FindDirection): void;
    onCaseSensitiveChange(value: boolean): void;
    onRegexChange(value: boolean): void;
    onFind(direction: FindDirection): void;
    onClose(): void;
  }
  export default function TerminalFindPanel(props: TerminalFindPanelProps): JSX.Element;
  ```
- 非模态浮层，右上角定位由组件自身 `absolute right-3 top-3 z-20 w-80` 负责；Esc / 取消 / × 关闭；回车按所选方向、Shift+回车反向。

- [ ] **Step 1: 写失败测试**

创建 `src/components/terminal/TerminalFindPanel.test.tsx`：

```tsx
// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import TerminalFindPanel, { findDecorationColors } from './TerminalFindPanel';

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

let host: HTMLDivElement;
let root: Root;
beforeEach(() => { host = document.createElement('div'); document.body.append(host); root = createRoot(host); });
afterEach(async () => { await act(async () => root.unmount()); host.remove(); });

const baseProps = () => ({
  term: 'meta',
  direction: 'down' as const,
  caseSensitive: false,
  regex: false,
  error: null,
  onTermChange: vi.fn(),
  onDirectionChange: vi.fn(),
  onCaseSensitiveChange: vi.fn(),
  onRegexChange: vi.fn(),
  onFind: vi.fn(),
  onClose: vi.fn(),
});

async function render(props = baseProps()) {
  await act(async () => root.render(<TerminalFindPanel {...props} />));
  return props;
}

describe('findDecorationColors', () => {
  it('深色底用深色高亮，浅色底用浅色高亮', () => {
    expect(findDecorationColors('#000000')).toEqual({ matchBackground: '#5c4a12', activeMatchBackground: '#a3740a' });
    expect(findDecorationColors('#ffffff')).toEqual({ matchBackground: '#ffe9a0', activeMatchBackground: '#ffc247' });
    expect(findDecorationColors('not-a-color')).toEqual({ matchBackground: '#5c4a12', activeMatchBackground: '#a3740a' });
  });
});

describe('TerminalFindPanel', () => {
  it('回车按当前方向，Shift+回车反向', async () => {
    const props = await render();
    const input = host.querySelector('input')!;
    await act(async () => {
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
    });
    expect(props.onFind).toHaveBeenLastCalledWith('down');
    await act(async () => {
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', shiftKey: true, bubbles: true }));
    });
    expect(props.onFind).toHaveBeenLastCalledWith('up');
  });

  it('取消与 Esc 都关闭', async () => {
    const props = await render();
    const cancel = Array.from(host.querySelectorAll('button')).find((b) => b.textContent === '取消')!;
    await act(async () => cancel.click());
    expect(props.onClose).toHaveBeenCalledTimes(1);
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }));
    });
    expect(props.onClose).toHaveBeenCalledTimes(2);
  });

  it('展示正则错误', async () => {
    await render({ ...baseProps(), error: '正则表达式无效' });
    expect(host.textContent).toContain('正则表达式无效');
  });

  it('关键词为空时禁用查找按钮', async () => {
    await render({ ...baseProps(), term: '' });
    const next = Array.from(host.querySelectorAll('button')).find((b) => b.textContent === '查找下一个')!;
    expect(next.disabled).toBe(true);
  });
});
```

- [ ] **Step 2: 运行测试确认失败**

Run: `pnpm exec vitest run src/components/terminal/TerminalFindPanel.test.tsx`
Expected: FAIL，组件不存在。

- [ ] **Step 3: 实现组件**

创建 `TerminalFindPanel.tsx`：

1. `findDecorationColors(background)`：解析 `#RRGGBB`；`0.2126r + 0.7152g + 0.0722b > 0.5` 判浅色；解析失败按深色。返回两组常量（深色 `#5c4a12`/`#a3740a`，浅色 `#ffe9a0`/`#ffc247`）。
2. 组件结构：
   - 外层 `div`：`absolute right-3 top-3 z-20 w-80 rounded-xl surface-glass border border-edge-subtle shadow-2xl p-3`，`role="dialog"`、`aria-label="查找"`。
   - 标题行「查找」+ × 按钮（`aria-label="关闭"`）。
   - 「查找内容」输入框：受控 `value={term}`；`onKeyDown` 处理 Enter（`shiftKey` → `onFind('up')`，否则按 `direction`）；`autoFocus`；输入变化清掉错误由父层处理。
   - 「方向」两个 radio（向下 / 向上，name 唯一）。
   - 「选项」两个 checkbox（区分大小写、正则表达式）。
   - `error` 非空时显示 `<p className="text-meta text-red-400">{error}</p>`。
   - 底部 `Button`：「查找下一个」触发 `onFind(direction)`，`disabled={term.trim() === ''}`；「取消」触发 `onClose`。
   - `useEffect` 挂 `window` 的 `keydown` 捕获监听：Escape → `preventDefault()`、`stopPropagation()`、`onClose()`；卸载时移除。

- [ ] **Step 4: 运行测试确认通过**

Run: `pnpm exec vitest run src/components/terminal/TerminalFindPanel.test.tsx`
Expected: PASS。

---

### Task 8: 终端右键菜单组件

**Files:**
- Create: `src/components/terminal/TerminalContextMenu.tsx`
- Test: `src/components/terminal/TerminalContextMenu.test.tsx`

**Interfaces:**
- Consumes: `ContextMenu`、`TerminalContextMenuRequest`、`TerminalLogState`。
- Produces:
  ```ts
  export interface TerminalContextMenuProps {
    request: TerminalContextMenuRequest;
    logState: TerminalLogState;
    onClose(): void;
    onCopy(): void;
    onPaste(): void;
    onSelectAll(): void;
    onSelectScreen(): void;
    onFind(): void;
    onSendBreak(): void;
    onClearScreen(): void;
    onLogStart(): void;
    onLogStop(): void;
    onLogPause(): void;
    onLogResume(): void;
    onOpenLogFolder(): void;
  }
  export default function TerminalContextMenu(props: TerminalContextMenuProps): JSX.Element;
  ```
- 菜单项顺序：日志 ▸ / ─── / 复制 / 粘贴（Shift+Insert）/ ─── / 全选 / 选择屏幕 / 查找 / ─── / 发送 Break / 清屏。

- [ ] **Step 1: 写失败测试**

创建 `src/components/terminal/TerminalContextMenu.test.tsx`：

```tsx
// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import TerminalContextMenu from './TerminalContextMenu';

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

let host: HTMLDivElement;
let root: Root;
beforeEach(() => { host = document.createElement('div'); document.body.append(host); root = createRoot(host); });
afterEach(async () => { await act(async () => root.unmount()); host.remove(); });

const noop = vi.fn();
const props = (over: Partial<React.ComponentProps<typeof TerminalContextMenu>> = {}) => ({
  request: { sessionId: 's1', x: 10, y: 20, hasSelection: false },
  logState: { status: 'idle' as const, path: null, lastError: null },
  onClose: noop, onCopy: noop, onPaste: noop, onSelectAll: noop, onSelectScreen: noop,
  onFind: noop, onSendBreak: noop, onClearScreen: noop, onLogStart: noop, onLogStop: noop,
  onLogPause: noop, onLogResume: noop, onOpenLogFolder: noop, ...over,
});
const buttons = () => Array.from(document.body.querySelectorAll<HTMLButtonElement>('[role="menu"] button'));
const byText = (text: string, scope: Document | HTMLElement = document) =>
  Array.from(scope.querySelectorAll<HTMLButtonElement>('button')).find((b) => b.textContent?.includes(text))!;

async function render(over = {}) {
  await act(async () => root.render(<TerminalContextMenu {...props(over)} />));
}

describe('TerminalContextMenu', () => {
  it('无选区时复制禁用；其它项存在', async () => {
    await render();
    expect(byText('复制').disabled).toBe(true);
    expect(byText('粘贴').textContent).toContain('Shift+Insert');
  });

  it('idle 时只有启动可用', async () => {
    await render();
    byText('日志').click();
    const sub = document.body.querySelectorAll('[role="menu"]')[1] as HTMLElement;
    expect(byText('启动', sub).disabled).toBe(false);
    expect(byText('停止', sub).disabled).toBe(true);
    expect(byText('暂停', sub).disabled).toBe(true);
    expect(byText('继续', sub).disabled).toBe(true);
    expect(byText('打开日志文件夹', sub).disabled).toBe(true);
  });

  it('logging 时可停止/暂停，继续禁用；paused 时相反', async () => {
    await render({ logState: { status: 'logging', path: 'C:/a.log', lastError: null } });
    byText('日志').click();
    let sub = document.body.querySelectorAll('[role="menu"]')[1] as HTMLElement;
    expect(byText('停止', sub).disabled).toBe(false);
    expect(byText('暂停', sub).disabled).toBe(false);
    expect(byText('继续', sub).disabled).toBe(true);
    expect(byText('打开日志文件夹', sub).disabled).toBe(false);

    await render({ logState: { status: 'paused', path: 'C:/a.log', lastError: null } });
    byText('日志').click();
    sub = document.body.querySelectorAll('[role="menu"]')[1] as HTMLElement;
    expect(byText('暂停', sub).disabled).toBe(true);
    expect(byText('继续', sub).disabled).toBe(false);
  });

  it('点击叶子动作后关闭菜单', async () => {
    const onPaste = vi.fn();
    const onClose = vi.fn();
    await render({ onPaste, onClose });
    byText('粘贴').click();
    expect(onPaste).toHaveBeenCalledTimes(1);
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});
```

- [ ] **Step 2: 运行测试确认失败**

Run: `pnpm exec vitest run src/components/terminal/TerminalContextMenu.test.tsx`
Expected: FAIL，组件不存在。

- [ ] **Step 3: 实现组件**

创建 `TerminalContextMenu.tsx`：

1. 按接口拼 `ContextMenuItem[]`：
   - `{ label: '日志', onClick: () => {}, children: [...] }`：
     - 启动：`disabled: logState.status !== 'idle'`
     - 停止：`disabled: logState.status === 'idle'`
     - 暂停：`disabled: logState.status !== 'logging'`
     - 继续：`disabled: logState.status !== 'paused'`
     - `{ divider: true, label: '', onClick: () => {} }`
     - 打开日志文件夹：`disabled: logState.path === null`
   - divider
   - 复制：`disabled: !request.hasSelection`
   - 粘贴：`shortcut: 'Shift+Insert'`
   - divider
   - 全选、选择屏幕、查找
   - divider
   - 发送 Break、清屏
2. 返回 `<ContextMenu x={request.x} y={request.y} items={items} onClose={onClose} />`。

- [ ] **Step 4: 运行测试确认通过**

Run: `pnpm exec vitest run src/components/terminal/TerminalContextMenu.test.tsx`
Expected: PASS。

---

### Task 9: Terminal.tsx 接入右键菜单

**Files:**
- Modify: `src/components/terminal/Terminal.tsx`

**Interfaces:**
- Consumes: `TerminalContextMenu`、`terminalSessionLog`、`buildLogFileName`、`revealLocalPath`、`sshSendInput`、`useConnectionStore`。

- [ ] **Step 1: 写菜单状态与回调**

1. 顶部 import（已有同名导入的合并，不要重复）：
   ```ts
   import type { Terminal as XTerm } from '@xterm/xterm';
   import TerminalContextMenu from './TerminalContextMenu';
   import { terminalSessionLog, buildLogFileName, type TerminalLogState } from './terminalSessionLog';
   import { terminalInstanceManager, type TerminalContextMenuRequest } from './TerminalInstanceManager';
   import { revealLocalPath } from '@/lib/tauri';
   import { useConnectionStore } from '@/stores/connectionStore';
   ```
   `useSessionStore`、`sshSendInput`、`terminalInstanceManager` 在 `Terminal.tsx` 已有导入，把新符号并进现有语句即可。
2. 新增状态（查找的其余状态在 Task 10 补）：
   ```ts
   const [contextMenu, setContextMenu] = useState<{
     request: TerminalContextMenuRequest;
     logState: TerminalLogState;
   } | null>(null);
   const [findOpen, setFindOpen] = useState(false);
   const [findSessionId, setFindSessionId] = useState<string | null>(null);
   ```
3. 在现有“注册粘贴确认与复制回调”的 effect 里加入：
   ```ts
   terminalInstanceManager.setContextMenuCallback((request) => {
     setContextMenu({ request, logState: terminalSessionLog.getState(request.sessionId) });
   });
   ```
   cleanup 里 `terminalInstanceManager.setContextMenuCallback(null);`。

- [ ] **Step 2: 实现动作**

在组件内加入：

```ts
const logBaseName = (sessionId: string) => {
  const session = useSessionStore.getState().sessions[sessionId];
  const connection = useConnectionStore.getState().connections.find((c) => c.id === session?.connectionId);
  return session?.title?.trim() || connection?.name || 'session';
};

const runMenuAction = (fn: (terminal: XTerm, sessionId: string) => void) => {
  const sessionId = contextMenu?.request.sessionId;
  if (!sessionId) return;
  const terminal = terminalInstanceManager.get(sessionId)?.terminal;
  if (!terminal) return;
  fn(terminal, sessionId);
  terminal.focus();
};

const handleMenuCopy = () =>
  runMenuAction((terminal) => {
    if (terminal.hasSelection()) void handleCopy(terminal);
  });

const handleMenuPaste = () => {
  const sessionId = contextMenu?.request.sessionId;
  if (!sessionId) return;
  void terminalInstanceManager.pasteFromClipboard(sessionId);
  terminalInstanceManager.get(sessionId)?.terminal?.focus();
};

const handleMenuSelectAll = () => runMenuAction((terminal) => terminal.selectAll());

const handleMenuSelectScreen = () =>
  runMenuAction((terminal) => {
    const buffer = terminal.buffer.active;
    terminal.selectLines(buffer.viewportY, buffer.viewportY + terminal.rows - 1);
  });

const handleMenuFind = () => {
  const sessionId = contextMenu?.request.sessionId;
  if (!sessionId) return;
  setFindSessionId(sessionId);
  setFindOpen(true);
};

const handleMenuSendBreak = () =>
  runMenuAction((_terminal, sessionId) => {
    void sshSendInput(sessionId, '\x03');
  });

const handleMenuClearScreen = () =>
  runMenuAction((terminal) => {
    terminal.write('\x1b[2J\x1b[H');
    terminal.scrollToBottom();
  });

const handleMenuLogStart = () => {
  const sessionId = contextMenu?.request.sessionId;
  if (!sessionId) return;
  void terminalSessionLog.start(sessionId, buildLogFileName(logBaseName(sessionId), new Date()));
};
const handleMenuLogStop = () => {
  const sessionId = contextMenu?.request.sessionId;
  if (sessionId) void terminalSessionLog.stop(sessionId);
};
const handleMenuLogPause = () => {
  const sessionId = contextMenu?.request.sessionId;
  if (sessionId) terminalSessionLog.pause(sessionId);
};
const handleMenuLogResume = () => {
  const sessionId = contextMenu?.request.sessionId;
  if (sessionId) terminalSessionLog.resume(sessionId);
};
const handleOpenLogFolder = () => {
  const sessionId = contextMenu?.request.sessionId;
  if (!sessionId) return;
  const path = terminalSessionLog.getState(sessionId).path;
  if (path) void revealLocalPath(path).catch(console.error);
};
```

- [ ] **Step 3: 渲染菜单**

在 `return` 的最外层末尾（`PasteConfirmDialog` 之前或之后）加入：

```tsx
{contextMenu && (
  <TerminalContextMenu
    request={contextMenu.request}
    logState={contextMenu.logState}
    onClose={() => setContextMenu(null)}
    onCopy={handleMenuCopy}
    onPaste={handleMenuPaste}
    onSelectAll={handleMenuSelectAll}
    onSelectScreen={handleMenuSelectScreen}
    onFind={handleMenuFind}
    onSendBreak={handleMenuSendBreak}
    onClearScreen={handleMenuClearScreen}
    onLogStart={handleMenuLogStart}
    onLogStop={handleMenuLogStop}
    onLogPause={handleMenuLogPause}
    onLogResume={handleMenuLogResume}
    onOpenLogFolder={handleOpenLogFolder}
  />
)}
```

- [ ] **Step 4: 类型检查**

Run: `pnpm exec tsc --noEmit`
Expected: PASS（查找浮层在 Task 10 接入；本任务只要求菜单相关状态与动作通过编译）。

- [ ] **Step 5: 运行相关测试**

Run: `pnpm exec vitest run src/components/ui/ContextMenu.test.tsx src/components/terminal/TerminalContextMenu.test.tsx`
Expected: PASS。

---

### Task 10: Terminal.tsx 接入查找浮层

**Files:**
- Modify: `src/components/terminal/Terminal.tsx`

**Interfaces:**
- Consumes: `TerminalFindPanel`、`findDecorationColors`、`terminalInstanceManager.findNext/findPrevious/clearSearch`。

- [ ] **Step 1: 补状态与查找动作**

1. 顶部新增 import：
   ```ts
   import TerminalFindPanel, { findDecorationColors, type FindDirection } from './TerminalFindPanel';
   ```
2. 在 Task 9 已声明的 `findOpen` / `findSessionId` 之外，补充：
   ```ts
   const [findTerm, setFindTerm] = useState('');
   const [findDirection, setFindDirection] = useState<FindDirection>('down');
   const [findCaseSensitive, setFindCaseSensitive] = useState(false);
   const [findRegex, setFindRegex] = useState(false);
   const [findError, setFindError] = useState<string | null>(null);
   ```

- 查找动作：
  ```ts
  const runFind = (direction: FindDirection) => {
    const sessionId = findSessionId;
    if (!sessionId) return;
    if (!findTerm) { terminalInstanceManager.clearSearch(sessionId); return; }
    if (findRegex) {
      try { new RegExp(findTerm, findCaseSensitive ? '' : 'i'); }
      catch { setFindError('正则表达式无效'); return; }
    }
    setFindError(null);
    const colors = findDecorationColors(terminalColors.background ?? '#000000');
    const options = { caseSensitive: findCaseSensitive, regex: findRegex, ...colors };
    if (direction === 'down') terminalInstanceManager.findNext(sessionId, findTerm, options);
    else terminalInstanceManager.findPrevious(sessionId, findTerm, options);
  };
  ```
- 关闭：
  ```ts
  const closeFind = () => {
    if (findSessionId) terminalInstanceManager.clearSearch(findSessionId);
    setFindOpen(false);
    setFindSessionId(null);
    setFindError(null);
    terminalInstanceManager.get(activeSessionId ?? '')?.terminal?.focus();
  };
  ```
- 会话切换 effect：
  ```ts
  useEffect(() => {
    if (findSessionId && findSessionId !== activeSessionId) {
      terminalInstanceManager.clearSearch(findSessionId);
      setFindOpen(false);
      setFindSessionId(null);
      setFindError(null);
    }
  }, [activeSessionId, findSessionId]);
  ```

- [ ] **Step 2: 渲染浮层**

在终端区容器（`<div className="relative flex-1 min-h-0 overflow-hidden">`）内、`wrapperRef` 之后加：

```tsx
{findOpen && (
  <TerminalFindPanel
    term={findTerm}
    direction={findDirection}
    caseSensitive={findCaseSensitive}
    regex={findRegex}
    error={findError}
    onTermChange={(v) => { setFindTerm(v); setFindError(null); }}
    onDirectionChange={setFindDirection}
    onCaseSensitiveChange={setFindCaseSensitive}
    onRegexChange={setFindRegex}
    onFind={runFind}
    onClose={closeFind}
  />
)}
```

- [ ] **Step 3: 退出时尽量 flush**

在 Terminal 组件挂载 effect 中加入：

```ts
const onBeforeUnload = () => { void terminalSessionLog.flushAll(); };
window.addEventListener('beforeunload', onBeforeUnload);
return () => window.removeEventListener('beforeunload', onBeforeUnload);
```

- [ ] **Step 4: 类型检查与相关测试**

Run: `pnpm exec tsc --noEmit`
Expected: PASS。

Run: `pnpm exec vitest run src/components/terminal/TerminalFindPanel.test.tsx`
Expected: PASS。

---

### Task 11: 全量验证与手工走查

**Files:** 无代码改动。

- [ ] **Step 1: 全量测试**

Run: `pnpm test`
Expected: 全部 PASS。

- [ ] **Step 2: 构建（含 TypeScript 检查）**

Run: `pnpm build`
Expected: 成功生成 `dist/`。

- [ ] **Step 3: 手工走查（Windows，`pnpm tauri dev`）**

逐项确认：

1. 右键终端只弹菜单、不粘贴；菜单靠近屏幕右下角时不出界，二级菜单能向左翻转。
2. `Shift+Insert` 粘贴单行直接发送；多行弹「安全提示」；`Ctrl+V` 在终端里发出 `^V` 而不是粘贴。
3. 复制仅在选中文本时可用；全选选中回滚内容；选择屏幕只选当前可见屏。
4. 日志：启动 → 选文件 → 有颜色输出后文件是纯文本；暂停/继续/停止；断线横幅也进日志；停止后「打开日志文件夹」仍可用；再次启动同一文件按保存框确认决定覆盖/新建。
5. 休眠：切到其他标签页停留超过休眠阈值再切回，日志文件仍持续增长。
6. 查找：向上/向下、区分大小写、正则、全部高亮；非法正则提示；Esc/取消/× 后高亮消失；切换标签页浮层关闭。
7. vim/htop 备用屏幕内右键菜单可用；点「清屏」先弹确认框（取消不清屏），确认后可见屏和回滚都被清空，远端未提交的输入被丢弃（再按回车不会执行它）；vim/htop 里清屏不会退出程序。
8. 内置 `msfakeserver` 会话右键无菜单（与当前一致）。
9. 关闭应用后日志文件末尾没有明显截断（200ms 内缓冲允许丢失）。

- [ ] **Step 4: 不提交**

报告改动文件与验证结果，等待用户检查；**不要执行 `git commit` 或 `git push`**。

---

## 执行后追加变更（2026-11-30，用户追加需求）

1. **查找浮层改为应用内自由拖动**：面板通过 `createPortal` 挂到 `document.body`，`position: fixed`，不再被终端区 `overflow: hidden` 裁切。新增 `position: { x, y }` / `onPositionChange(next)` 受控属性；标题行 `data-find-drag-handle` 可拖动，`clampFindPosition` 把面板收进视口，窗口 resize 时重新收边。位置由 `Terminal.tsx` 持有，关闭再打开保持。
2. **查找面板静态文字禁止选中/复制**：面板根 `select-none`；查找输入框保留 `select-text`，仍可编辑。对应测试：静态文字类名、输入框类名、拖动调用 `onPositionChange`、`clampFindPosition` 边界。
3. **清屏改为彻底清空并取消远端未提交输入**：菜单点击先弹 `ClearScreenConfirmDialog`（说明会发送 `Ctrl+C`、可能中断正在运行的命令）；确认后调用 `TerminalInstanceManager.clearAll(sessionId)`，本地写入 `\x1b[3J\x1b[2J\x1b[H`（清回滚 + 清可见屏 + 光标归位）并 `scrollToBottom()`；普通屏幕、非调试会话随后发送 `Ctrl+C`（`0x03`）丢弃远端 shell 里未提交的整行并触发新提示符，备用屏幕（vim/htop）和调试会话只做本地清屏。对应测试在 `TerminalInstanceManager.test.ts` 的「清屏」组与 `ClearScreenConfirmDialog.test.tsx`。
4. 因此计划 Task 11 手工走查第 7 项改为：**清屏后可见屏和回滚都被清空**。
