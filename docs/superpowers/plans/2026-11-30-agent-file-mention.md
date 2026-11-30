# Agent 输入框 `@` 远端路径补全 Implementation Plan

> **2026-11-30 后续变更：** 路径范围已收窄为仅 `/` 开头的绝对路径（去掉相对路径、`~/` 与基准目录推断），并修复了绝对路径补全被家目录解析门控的问题。以设计稿 `docs/superpowers/specs/2026-11-30-agent-file-mention-design.md` 和当前代码为准；下文 Task 1/4/6 中关于 baseDir、`~/`、相对路径、`connectionKey` 的段落是初始实现记录。

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 在 Windows 桌面 Agent 聊天框里，输入 `@` 后用 Tab/Enter 从当前 SSH 会话的远端目录补全绝对路径，不存在的路径照常可输入、可发送。

**Architecture:** 纯函数负责 token 解析、远端路径解析、候选过滤与插入文本；`RemoteDirCache` 负责 `sftp_list_dir` 的 TTL 缓存与请求去重；`useAgentFileMention` 把草稿、光标、缓存与键盘状态串起来；`AgentFileMentionMenu` 只负责渲染；最后接进 `AgentComposer` / `AgentPanel`，移动端不动。

**Tech Stack:** React 18 + TypeScript、Zustand（`agentDraftStore` / `fileNavStore` / `settingsStore`）、Tauri invoke（`sftpListDir` / `sftpHomeDir`）、Vitest + jsdom。

**Spec:** `docs/superpowers/specs/2026-11-30-agent-file-mention-design.md`

## Global Constraints

- 只改 Windows 桌面端；**不得修改** `src/mobile/MobileAgentHost.tsx` 的行为。
- 补全对象是当前 SSH 会话的远端 POSIX 路径；插入一律是绝对路径（`/` 开头）。
- **不校验路径是否存在**：没有候选时不弹面板、不拦截 `Enter`；用户可继续手敲。
- 不新增后端/Rust 命令；只使用现有 `sftpListDir` / `sftpHomeDir`。
- 隐藏项（`.` 开头）仅当输入前缀以 `.` 开头时显示；前缀匹配大小写敏感。
- 排序：目录在前，同组按名字的码点顺序；目录路径补全结果以 `/` 结尾。
- 目录缓存 TTL = `15_000` ms，最多 `50` 个 `sessionId + 目录` 条目。
- 新增 UI 文案用中文；面板样式沿用 `surface-glass` 与现有 `/` 菜单的圆角/阴影。
- 测试环境默认 `node`；需要 DOM 的测试文件首行写 `// @vitest-environment jsdom`。
- 每个任务结束前运行该任务的测试；最终 `npm test` 与 `npx tsc --noEmit` 必须通过。

## Review Focus

- **中文输入法组合中按 Tab/Enter**：`isComposing` 时不得接受候选，应交给原输入法/原逻辑。
- **列目录途中切换会话或断线**：旧会话/旧目录的异步结果不得渲染、更不得插入新草稿。
- **不存在的路径**：无候选时面板不出现，`Enter` 必须继续发送；`Tab` 不移动焦点但也不插入内容。
- **远端目录读取失败（权限/断线）**：面板可显示一行错误，但输入与发送完全不受影响。
- **文件/目录名含空格或特殊字符**：从列表选中时原样插入路径，目录加 `/`、文件加尾随空格。

---

### Task 1: Mention 纯函数（解析 / 路径 / 过滤 / 插入）

**Files:**
- Create: `src/lib/fileMention.ts`
- Test: `src/lib/fileMention.test.ts`

**Interfaces:**
- Consumes: `SftpFileEntry`（`@/lib/types`）。
- Produces:
  - `interface MentionToken { start: number; end: number; typed: string }`
  - `interface MentionTarget { dir: string; prefix: string }`
  - `interface MentionInsertion { text: string; caret: number; keepOpen: boolean }`
  - `extractMentionToken(text: string, caret: number): MentionToken | null`
  - `resolveMentionTarget(typed: string, baseDir: string, homeDir: string | null): MentionTarget | null`
  - `filterMentionEntries(entries: SftpFileEntry[], prefix: string): SftpFileEntry[]`
  - `buildMentionInsertion(source: string, token: MentionToken, dir: string, entry: Pick<SftpFileEntry, 'name' | 'is_dir'>): MentionInsertion`

- [ ] **Step 1: Write the failing tests**

Create `src/lib/fileMention.test.ts`:

```ts
import { describe, expect, it } from 'vitest';
import type { SftpFileEntry } from '@/lib/types';
import {
  buildMentionInsertion,
  extractMentionToken,
  filterMentionEntries,
  resolveMentionTarget,
} from './fileMention';

const entry = (name: string, is_dir = false): SftpFileEntry => ({
  name,
  is_dir,
  is_file: !is_dir,
  is_symlink: false,
  size: 0,
  mode: 0o644,
});

describe('extractMentionToken', () => {
  it('finds a token after whitespace and uses the typed part before the caret', () => {
    expect(extractMentionToken('hello @var/lo', 13)).toEqual({
      start: 6,
      end: 13,
      typed: 'var/lo',
    });
  });

  it('ignores email-like @ and @ not at a word boundary', () => {
    expect(extractMentionToken('a@b', 3)).toBeNull();
    expect(extractMentionToken('x@y z', 3)).toBeNull();
  });

  it('accepts a bare @ and a token at the start of the line', () => {
    expect(extractMentionToken('@', 1)).toEqual({ start: 0, end: 1, typed: '' });
    expect(extractMentionToken('@etc', 4)).toEqual({ start: 0, end: 4, typed: 'etc' });
  });

  it('replaces the whole token when the caret sits inside it', () => {
    expect(extractMentionToken('@a/b c', 3)).toEqual({ start: 0, end: 4, typed: 'a/' });
  });
});

describe('resolveMentionTarget', () => {
  it('resolves relative segments against the base directory', () => {
    expect(resolveMentionTarget('var/log', '/home/u', '/home/u')).toEqual({
      dir: '/home/u/var',
      prefix: 'log',
    });
    expect(resolveMentionTarget('', '/home/u', '/home/u')).toEqual({
      dir: '/home/u',
      prefix: '',
    });
    expect(resolveMentionTarget('var/', '/home/u', '/home/u')).toEqual({
      dir: '/home/u/var',
      prefix: '',
    });
  });

  it('resolves absolute and home-relative inputs', () => {
    expect(resolveMentionTarget('/etc/ng', '/home/u', '/home/u')).toEqual({
      dir: '/etc',
      prefix: 'ng',
    });
    expect(resolveMentionTarget('/', '/home/u', '/home/u')).toEqual({ dir: '/', prefix: '' });
    expect(resolveMentionTarget('~/conf', '/home/u', '/home/u')).toEqual({
      dir: '/home/u',
      prefix: 'conf',
    });
    expect(resolveMentionTarget('~', '/home/u', '/home/u')).toEqual({ dir: '/home/u', prefix: '' });
  });

  it('returns null for ~ when the home directory is unknown', () => {
    expect(resolveMentionTarget('~/conf', '/', null)).toBeNull();
  });

  it('normalizes . and .. without escaping the root', () => {
    expect(resolveMentionTarget('../et', '/home/u/proj', '/home/u')).toEqual({
      dir: '/home',
      prefix: 'et',
    });
    expect(resolveMentionTarget('../../../../x', '/home/u', '/home/u')).toEqual({
      dir: '/',
      prefix: 'x',
    });
    expect(resolveMentionTarget('/a/./b/../c', '/', '/')).toEqual({ dir: '/a', prefix: 'c' });
  });
});

describe('filterMentionEntries', () => {
  it('puts directories first, sorts by name, and filters by case-sensitive prefix', () => {
    const entries = [entry('b.txt'), entry('a.txt'), entry('zdir', true), entry('adir', true), entry('Abc')];
    expect(filterMentionEntries(entries, 'a').map((e) => e.name)).toEqual(['adir', 'a.txt']);
    expect(filterMentionEntries(entries, '').map((e) => e.name)).toEqual([
      'adir', 'zdir', 'Abc', 'a.txt', 'b.txt',
    ]);
  });

  it('hides dotfiles unless the prefix starts with a dot', () => {
    const entries = [entry('.env'), entry('.git', true), entry('app.log')];
    expect(filterMentionEntries(entries, '').map((e) => e.name)).toEqual(['app.log']);
    expect(filterMentionEntries(entries, '.').map((e) => e.name)).toEqual(['.git', '.env']);
  });
});

describe('buildMentionInsertion', () => {
  const token = { start: 4, end: 8, typed: 'old' };

  it('completes directories with a trailing slash and keeps the panel open', () => {
    expect(buildMentionInsertion('abc @old rest', token, '/etc', {
      name: 'nginx', is_dir: true,
    })).toEqual({
      text: 'abc @/etc/nginx/ rest',
      caret: 16,
      keepOpen: true,
    });
  });

  it('completes files with an absolute path and a trailing space', () => {
    expect(buildMentionInsertion('@old', { start: 0, end: 4, typed: 'old' }, '/etc', {
      name: 'nginx.conf', is_dir: false,
    })).toEqual({
      text: '@/etc/nginx.conf ',
      caret: 17,
      keepOpen: false,
    });
  });

  it('joins the root directory without a double slash and keeps spaces verbatim', () => {
    expect(buildMentionInsertion('@x', { start: 0, end: 2, typed: 'x' }, '/', {
      name: 'my file.txt', is_dir: false,
    }).text).toBe('@/my file.txt ');
  });
});
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `npx vitest run src/lib/fileMention.test.ts`
Expected: FAIL — cannot resolve `./fileMention`.

- [ ] **Step 3: Implement `src/lib/fileMention.ts`**

Key algorithm (the rest follows the signatures above):

- `extractMentionToken`: take `before = text.slice(0, caret)`, match `/(^|\s)@([^\s]*)$/`;
  `start = before.length - match[2].length - 1`; `end` = end of the whitespace-free run in the
  full text starting at `start + 1`; `typed = before.slice(start + 1)`.
- Internal `normalizeAbsolute(path)` splits on `/`, drops `''`/`.`, pops on `..`, returns `'/' + rest`.
- `resolveMentionTarget`: split `typed` at the last `/` into `dirInput` / `prefix` (`typed === '~'`
  means `dirInput = '~'`, empty prefix). `typed === '~' || typed.startsWith('~/')` → `homeDir`
  required, join `homeDir + '/' + dirInput.slice(1)`; `typed.startsWith('/')` → normalize
  `dirInput || '/'`; otherwise join `baseDir + '/' + dirInput`. Normalize the result.
- `filterMentionEntries`: `showHidden = prefix.startsWith('.')`; keep `(showHidden || !name.startsWith('.')) && name.startsWith(prefix)`; sort `is_dir` desc, then `name` with `<`/`>` comparison.
- `buildMentionInsertion`: `absolute = dir === '/' ? '/' + name : dir + '/' + name`;
  insert `@${absolute}${entry.is_dir ? '/' : ' '}`; `caret = token.start + inserted.length`.

- [ ] **Step 4: Run tests to verify they pass**

Run: `npx vitest run src/lib/fileMention.test.ts`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/lib/fileMention.ts src/lib/fileMention.test.ts
git commit -m "feat: 添加 Agent @ 路径补全的纯函数解析"
```

---

### Task 2: 远端目录缓存与家目录加载

**Files:**
- Create: `src/lib/remoteDirCache.ts`
- Create: `src/lib/remoteDirCache.test.ts`
- Modify: `src/lib/fileManagerPathMemory.ts`
- Modify: `src/lib/fileManagerPathMemory.test.ts`

**Interfaces:**
- Consumes: `sftpListDir(sessionId, path)`, `sftpHomeDir(sessionId)`（`@/lib/tauri`）。
- Produces:
  - `class RemoteDirCache`
    - `constructor(options: { listDir: (sessionId: string, path: string) => Promise<SftpFileEntry[]>; now?: () => number; ttlMs?: number; maxEntries?: number })`
    - `get(sessionId: string, path: string): Promise<SftpFileEntry[]>`
    - `peek(sessionId: string, path: string): SftpFileEntry[] | null`
    - `clearSession(sessionId: string): void`
    - `clear(): void`
  - `remoteDirCache: RemoteDirCache`（用真实 `sftpListDir` 构造）
  - `loadRemoteHomeDir(sessionId: string, fetcher?: (id: string) => Promise<string>): Promise<string | null>`
  - `clearRemoteHomeDir(sessionId?: string): void`
  - 新增 `lookupRememberedPath(connectionKey: string | null, legacy: LegacyPathSettings): string | null`
    （`resolveRememberedPath` 改为 `lookupRememberedPath(...) ?? '/'`，行为不变）

- [ ] **Step 1: Write the failing tests**

Create `src/lib/remoteDirCache.test.ts`:

```ts
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  clearRemoteHomeDir,
  loadRemoteHomeDir,
  RemoteDirCache,
} from './remoteDirCache';

const entry = (name: string) => ({
  name, is_dir: false, is_file: true, is_symlink: false, size: 0, mode: 0o644,
});

describe('RemoteDirCache', () => {
  afterEach(() => {
    clearRemoteHomeDir();
  });

  it('caches a listing within the TTL and refetches after it', async () => {
    let now = 1000;
    const listDir = vi.fn(async () => [entry('a')]);
    const cache = new RemoteDirCache({ listDir, now: () => now, ttlMs: 15_000 });
    await cache.get('s1', '/etc');
    await cache.get('s1', '/etc');
    expect(listDir).toHaveBeenCalledTimes(1);
    now += 15_001;
    await cache.get('s1', '/etc');
    expect(listDir).toHaveBeenCalledTimes(2);
  });

  it('dedupes concurrent requests for the same directory', async () => {
    let resolve!: (v: ReturnType<typeof entry>[]) => void;
    const listDir = vi.fn(() => new Promise<ReturnType<typeof entry>[]>((r) => { resolve = r; }));
    const cache = new RemoteDirCache({ listDir });
    const a = cache.get('s1', '/etc');
    const b = cache.get('s1', '/etc');
    resolve([entry('a')]);
    await expect(a).resolves.toHaveLength(1);
    await expect(b).resolves.toHaveLength(1);
    expect(listDir).toHaveBeenCalledTimes(1);
  });

  it('does not cache failures and lets the next call retry', async () => {
    const listDir = vi.fn()
      .mockRejectedValueOnce(new Error('permission denied'))
      .mockResolvedValueOnce([entry('ok')]);
    const cache = new RemoteDirCache({ listDir });
    await expect(cache.get('s1', '/root')).rejects.toThrow('permission denied');
    await expect(cache.get('s1', '/root')).resolves.toHaveLength(1);
    expect(cache.peek('s1', '/root')).toHaveLength(1);
  });

  it('evicts the least recently used entry beyond maxEntries', async () => {
    let now = 1;
    const listDir = vi.fn(async (_s: string, path: string) => [entry(path)]);
    const cache = new RemoteDirCache({ listDir, now: () => now++, maxEntries: 2 });
    await cache.get('s1', '/a');
    await cache.get('s1', '/b');
    cache.peek('s1', '/a');
    await cache.get('s1', '/c');
    expect(cache.peek('s1', '/b')).toBeNull();
    expect(cache.peek('s1', '/a')).not.toBeNull();
  });

  it('clearSession drops only that session', async () => {
    const listDir = vi.fn(async () => [entry('a')]);
    const cache = new RemoteDirCache({ listDir });
    await cache.get('s1', '/a');
    await cache.get('s2', '/a');
    cache.clearSession('s1');
    expect(cache.peek('s1', '/a')).toBeNull();
    expect(cache.peek('s2', '/a')).not.toBeNull();
  });
});

describe('loadRemoteHomeDir', () => {
  it('memoizes the home directory per session', async () => {
    const fetcher = vi.fn(async () => '/home/u');
    await expect(loadRemoteHomeDir('s1', fetcher)).resolves.toBe('/home/u');
    await expect(loadRemoteHomeDir('s1', fetcher)).resolves.toBe('/home/u');
    expect(fetcher).toHaveBeenCalledTimes(1);
  });

  it('resolves null on failure and retries next time', async () => {
    const fetcher = vi.fn()
      .mockRejectedValueOnce(new Error('offline'))
      .mockResolvedValueOnce('/home/u');
    await expect(loadRemoteHomeDir('s2', fetcher)).resolves.toBeNull();
    await expect(loadRemoteHomeDir('s2', fetcher)).resolves.toBe('/home/u');
    expect(fetcher).toHaveBeenCalledTimes(2);
  });
});
```

In `src/lib/fileManagerPathMemory.test.ts`, add:

```ts
it('lookupRememberedPath returns null when nothing is remembered', () => {
  localStorage.clear();
  expect(lookupRememberedPath(null, {})).toBeNull();
});
it('lookupRememberedPath prefers the connection record then the last global path', () => {
  localStorage.clear();
  rememberPath('a', '/var/log');
  expect(lookupRememberedPath('a', {})).toBe('/var/log');
  expect(lookupRememberedPath('b', {})).toBe('/var/log');
});
```

(Import `lookupRememberedPath` alongside the existing imports.)

- [ ] **Step 2: Run tests to verify they fail**

Run: `npx vitest run src/lib/remoteDirCache.test.ts src/lib/fileManagerPathMemory.test.ts`
Expected: FAIL — `remoteDirCache` / `lookupRememberedPath` not exported.

- [ ] **Step 3: Implement**

- `remoteDirCache.ts`: key = `` `${sessionId}\u0000${path}` ``; entries `{ entries, loadedAt, lastUsed }`;
  `get` returns a fresh `peek` result, otherwise joins the in-flight promise, otherwise calls
  `listDir`, stores on success, deletes the in-flight key on both settle paths. `peek` refreshes
  `lastUsed`. Evict the lowest `lastUsed` when `cache.size > maxEntries` (`50` default, TTL
  `15_000` default).
- `loadRemoteHomeDir`: module `Map<string, Promise<string | null>>`; on rejection delete the key
  and resolve `null`; `clearRemoteHomeDir(sessionId?)` deletes one or all.
- `fileManagerPathMemory.ts`: extract the existing lookup body into
  `lookupRememberedPath` returning `null` instead of `'/'`; keep `resolveRememberedPath` returning
  `lookupRememberedPath(...) ?? '/'`.

- [ ] **Step 4: Run tests to verify they pass**

Run: `npx vitest run src/lib/remoteDirCache.test.ts src/lib/fileManagerPathMemory.test.ts`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/lib/remoteDirCache.ts src/lib/remoteDirCache.test.ts src/lib/fileManagerPathMemory.ts src/lib/fileManagerPathMemory.test.ts
git commit -m "feat: 添加远端目录 TTL 缓存与家目录解析"
```

---

### Task 3: 候选菜单组件

**Files:**
- Create: `src/components/agent/AgentFileMentionMenu.tsx`
- Test: `src/components/agent/AgentFileMentionMenu.test.tsx`

**Interfaces:**
- Consumes: `SftpFileEntry`、`useAnimatedPresence`。
- Produces:
  ```ts
  export interface AgentFileMentionMenuProps {
    open: boolean;
    dir: string | null;
    entries: SftpFileEntry[];
    activeIndex: number;
    error: string | null;
    onHover: (index: number) => void;
    onPick: (index: number) => void;
  }
  export default function AgentFileMentionMenu(props: AgentFileMentionMenuProps): JSX.Element | null
  ```

- [ ] **Step 1: Write the failing test**

Create `src/components/agent/AgentFileMentionMenu.test.tsx`:

```tsx
// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import AgentFileMentionMenu from './AgentFileMentionMenu';
import type { SftpFileEntry } from '@/lib/types';

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

const entry = (name: string, is_dir = false): SftpFileEntry => ({
  name, is_dir, is_file: !is_dir, is_symlink: false, size: 0, mode: 0o644,
});

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('AgentFileMentionMenu', () => {
  it('renders nothing when closed', () => {
    act(() => root.render(
      <AgentFileMentionMenu open={false} dir="/etc" entries={[entry('a')]} activeIndex={0}
        error={null} onHover={() => {}} onPick={() => {}} />,
    ));
    expect(host.querySelector('[data-testid="agent-file-mention"]')).toBeNull();
  });

  it('shows the directory, directories with a slash and the file names', () => {
    act(() => root.render(
      <AgentFileMentionMenu open dir="/etc" entries={[entry('nginx', true), entry('hosts')]}
        activeIndex={0} error={null} onHover={() => {}} onPick={() => {}} />,
    ));
    const text = host.textContent ?? '';
    expect(text).toContain('/etc');
    expect(text).toContain('nginx/');
    expect(text).toContain('hosts');
  });

  it('reports hover and pick by index', () => {
    const onHover = vi.fn();
    const onPick = vi.fn();
    act(() => root.render(
      <AgentFileMentionMenu open dir="/" entries={[entry('a'), entry('b')]}
        activeIndex={0} error={null} onHover={onHover} onPick={onPick} />,
    ));
    const items = host.querySelectorAll('[data-testid="agent-file-mention-item"]');
    act(() => {
      items[1].dispatchEvent(new MouseEvent('mouseover', { bubbles: true }));
      items[1].dispatchEvent(new MouseEvent('click', { bubbles: true }));
    });
    expect(onHover).toHaveBeenCalledWith(1);
    expect(onPick).toHaveBeenCalledWith(1);
  });

  it('shows an error line when listing failed', () => {
    act(() => root.render(
      <AgentFileMentionMenu open dir="/root" entries={[]} activeIndex={0}
        error="permission denied" onHover={() => {}} onPick={() => {}} />,
    ));
    expect(host.textContent).toContain('permission denied');
  });
});
```

- [ ] **Step 2: Run test to verify it fails**

Run: `npx vitest run src/components/agent/AgentFileMentionMenu.test.tsx`
Expected: FAIL — module not found.

- [ ] **Step 3: Implement `AgentFileMentionMenu.tsx`**

Follow `AgentCommandMenu.tsx`'s shell classes: `absolute bottom-full left-0 mb-2 w-80 max-w-[min(24rem,calc(100vw-2rem))] z-50 overflow-hidden origin-bottom-left rounded-xl surface-glass`, `useAnimatedPresence(open)`, return `null` when `!presence.mounted`. Header line: `目录 {dir ?? '/'}` in `text-caption text-fg-tertiary`. List `max-h-72 overflow-y-auto`. Each row is
`role="option"`, `data-testid="agent-file-mention-item"`, `onMouseEnter={() => onHover(index)}`,
`onClick={() => onPick(index)}`; label is `entry.name + (entry.is_dir ? '/' : '')`; active row gets
`bg-fill` like the command menu. If `error`, render it once in `text-meta text-fg-tertiary`; if no
error and no entries, render `可继续输入完整路径`.

- [ ] **Step 4: Run test to verify it passes**

Run: `npx vitest run src/components/agent/AgentFileMentionMenu.test.tsx`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/components/agent/AgentFileMentionMenu.tsx src/components/agent/AgentFileMentionMenu.test.tsx
git commit -m "feat: 添加 Agent @ 路径候选菜单组件"
```

---

### Task 4: `useAgentFileMention` 状态机

**Files:**
- Create: `src/hooks/useAgentFileMention.ts`
- Test: `src/hooks/useAgentFileMention.test.tsx`

**Interfaces:**
- Consumes: Task 1 的全部导出；Task 2 的 `remoteDirCache` / `loadRemoteHomeDir` / `lookupRememberedPath`；`useAgentDraftStore`、`useFileNavStore`、`useSettingsStore`、`getErrorMessage`。
- Produces:
  ```ts
  export interface AgentFileMentionApi {
    open: boolean;
    dir: string | null;
    entries: SftpFileEntry[];
    activeIndex: number;
    error: string | null;
    onDraftChange: (value: string, caret: number) => void;
    syncCaret: () => void;
    handleKeyDown: (e: KeyboardEvent<HTMLTextAreaElement>) => boolean;
    pick: (index: number) => void;
    setActiveIndex: (index: number) => void;
  }
  export function useAgentFileMention(args: {
    draftKey: string;
    sessionId: string | null;
    connectionKey: string | null;
    canInteract: boolean;
    inputRef: RefObject<HTMLTextAreaElement>;
    setInput: (text: string) => void;
  }): AgentFileMentionApi
  ```

**Behavior contract (all pinned by tests below):**
- `baseDir = viewingDir[sessionId] ?? lookupRememberedPath(connectionKey, settings) ?? homeDir ?? '/'`; while no `viewingDir`/remembered exists and home has not resolved, do not list anything (`homeReady` gate).
- Directory listing keyed by `sessionId + dir`, guarded by a sequence number; store `sessionId` and `dir` in the listing state and only expose `entries`/`error` when both match the current request.
- `open` = connected + session + target + not loading + not dismissed for this token + (`entries.length > 0` or `error`).
- `Tab` inside an `@` token always returns `true` (consume, keep focus), but only picks when `open`.
- `Enter` picks only when `open` **and** there is at least one candidate; otherwise returns `false`
  so the caller sends (an error-only panel must not swallow Enter).
- `↑` / `↓` move the highlight only when `open` and there is at least one candidate; otherwise `false`.
- `Escape` when open records the token signature (`start:end:text`) as dismissed and returns `true`.
- `isComposing` keydown returns `false` without touching state.
- After `pick`, update the store text, then set the textarea selection in a layout effect; directory pick keeps the panel open, file pick ends with a space so the token disappears.

- [ ] **Step 1: Write the failing tests**

Create `src/hooks/useAgentFileMention.test.tsx`:

```tsx
// @vitest-environment jsdom
import { act, useRef, type KeyboardEvent as ReactKeyboardEvent, type RefObject } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { SftpFileEntry } from '@/lib/types';

const { sftpListDir, sftpHomeDir } = vi.hoisted(() => ({
  sftpListDir: vi.fn(),
  sftpHomeDir: vi.fn(),
}));
vi.mock('@/lib/tauri', () => ({
  sftpListDir,
  sftpHomeDir,
  agentDeleteMessageImage: vi.fn(),
  agentReadMessageImage: vi.fn(),
}));
vi.mock('@/stores/settingsStore', () => ({
  useSettingsStore: Object.assign(() => ({}), { getState: () => ({ settings: {} }) }),
}));

import { useAgentFileMention, type AgentFileMentionApi } from './useAgentFileMention';
import { remoteDirCache, clearRemoteHomeDir } from '@/lib/remoteDirCache';
import { useAgentDraftStore } from '@/stores/agentDraftStore';
import { useFileNavStore } from '@/stores/fileNavStore';

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

const entry = (name: string, is_dir = false): SftpFileEntry => ({
  name, is_dir, is_file: !is_dir, is_symlink: false, size: 0, mode: 0o644,
});

const DRAFT_KEY = 'conv:test';
let host: HTMLDivElement;
let root: Root;
let api: AgentFileMentionApi;
let textarea: HTMLTextAreaElement;

function Harness(props: { sessionId: string | null; canInteract: boolean }) {
  const inputRef = useRef<HTMLTextAreaElement>(null);
  api = useAgentFileMention({
    draftKey: DRAFT_KEY,
    sessionId: props.sessionId,
    connectionKey: 'conn-1',
    canInteract: props.canInteract,
    inputRef: inputRef as RefObject<HTMLTextAreaElement>,
    setInput: (text) => useAgentDraftStore.getState().setText(DRAFT_KEY, text),
  });
  return <textarea ref={inputRef} />;
}

async function flush() {
  await act(async () => { await Promise.resolve(); });
  await act(async () => { await Promise.resolve(); });
}

async function type(value: string) {
  useAgentDraftStore.getState().setText(DRAFT_KEY, value);
  textarea.value = value;
  textarea.setSelectionRange(value.length, value.length);
  act(() => api.onDraftChange(value, value.length));
  await flush();
}

function key(k: string, opts: { isComposing?: boolean } = {}): ReactKeyboardEvent {
  return {
    key: k,
    shiftKey: false,
    nativeEvent: { isComposing: opts.isComposing ?? false },
  } as unknown as ReactKeyboardEvent;
}

beforeEach(async () => {
  remoteDirCache.clear();
  clearRemoteHomeDir();
  useFileNavStore.setState({ viewingDir: {} });
  useAgentDraftStore.setState({ drafts: {} });
  localStorage.clear();
  sftpHomeDir.mockResolvedValue('/home/u');
  sftpListDir.mockImplementation(async (_s: string, path: string) => {
    if (path === '/home/u') return [entry('etc', true), entry('notes.txt')];
    if (path === '/home/u/etc') return [entry('hosts')];
    return [];
  });
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
  await act(async () => root.render(<Harness sessionId="s1" canInteract />));
  textarea = host.querySelector('textarea') as HTMLTextAreaElement;
  await flush();
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  localStorage.clear();
});

describe('useAgentFileMention', () => {
  function press(k: string, opts: { isComposing?: boolean } = {}) {
    let consumed = false;
    act(() => { consumed = api.handleKeyDown(key(k, opts)); });
    return consumed;
  }

  it('lists the home directory and accepts a directory with Tab', async () => {
    await type('@');
    expect(api.open).toBe(true);
    expect(api.dir).toBe('/home/u');
    expect(api.entries.map((e) => e.name)).toEqual(['etc', 'notes.txt']);
    expect(press('Tab')).toBe(true);
    expect(useAgentDraftStore.getState().getDraft(DRAFT_KEY).text).toBe('@/home/u/etc/');
    expect(textarea.selectionStart).toBe('@/home/u/etc/'.length);
  });

  it('accepts a file with Enter and closes with a trailing space', async () => {
    await type('@');
    act(() => api.setActiveIndex(1));
    expect(press('Enter')).toBe(true);
    expect(useAgentDraftStore.getState().getDraft(DRAFT_KEY).text).toBe('@/home/u/notes.txt ');
    expect(api.open).toBe(false);
  });

  it('does not consume Enter when there are no matches, so sending still works', async () => {
    await type('@no-such-file');
    expect(api.open).toBe(false);
    expect(press('Enter')).toBe(false);
    expect(press('Tab')).toBe(true);
    expect(useAgentDraftStore.getState().getDraft(DRAFT_KEY).text).toBe('@no-such-file');
  });

  it('Escape dismisses the panel for the current token only', async () => {
    await type('@');
    expect(press('Escape')).toBe(true);
    expect(api.open).toBe(false);
    await type('@e');
    expect(api.open).toBe(true);
  });

  it('ignores keys while an IME composition is active', async () => {
    await type('@');
    expect(press('Tab', { isComposing: true })).toBe(false);
    expect(useAgentDraftStore.getState().getDraft(DRAFT_KEY).text).toBe('@');
  });

  it('does not let a stale session result render after switching sessions', async () => {
    let resolveOld!: (v: SftpFileEntry[]) => void;
    sftpListDir.mockImplementationOnce(() => new Promise<SftpFileEntry[]>((r) => { resolveOld = r; }));
    await type('@');
    await act(async () => root.render(<Harness sessionId="s2" canInteract />));
    sftpListDir.mockResolvedValue([]);
    await flush();
    await act(async () => { resolveOld([entry('old-only')]); await Promise.resolve(); });
    expect(api.entries.some((e) => e.name === 'old-only')).toBe(false);
  });

  it('surfaces a listing error but still lets Enter fall through', async () => {
    sftpListDir.mockRejectedValue(new Error('permission denied'));
    await type('@');
    expect(api.dir).toBe('/home/u');
    expect(api.error).toContain('permission denied');
    expect(press('Enter')).toBe(false);
  });

  it('does nothing when the session is disconnected', async () => {
    await act(async () => root.render(<Harness sessionId="s1" canInteract={false} />));
    await type('@');
    expect(api.open).toBe(false);
    expect(press('Tab')).toBe(false);
  });
});
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `npx vitest run src/hooks/useAgentFileMention.test.tsx`
Expected: FAIL — module not found.

- [ ] **Step 3: Implement `useAgentFileMention.ts`**

State: `text` (store selector on `draftKey`), `caret`, `homeDir`, `homeReady`, `listing`
(`{ sessionId, dir, entries, error, loading }`), `activeIndex`, `dismissed`, `pendingCaret`, and a
`seqRef`. Effects:

1. On `sessionId` / `canInteract` change: reset `homeDir`, `homeReady=false`; if session and
   connected, `loadRemoteHomeDir(sessionId).then(h => { setHomeDir(h); setHomeReady(true); })`.
2. On `canInteract` / `sessionId` / `target?.dir` / `baseReady` change: bump `seqRef`; clear
   listing when there is no target; otherwise set a loading listing and call
   `remoteDirCache.get(sessionId, target.dir)`, writing results only when the sequence still
   matches. Use `getErrorMessage` for the error line.
3. Layout effect on `pendingCaret`: focus the textarea, `setSelectionRange(caret, caret)`,
   `setCaret(caret)`, clear `pendingCaret`.
4. Reset `activeIndex` to 0 when `target?.dir` or `target?.prefix` changes; clamp it when the
   filtered list shrinks.

`baseReady = !!viewingDir || remembered !== null || homeReady`. `baseDir` per the contract.

`pick(index)`: use `buildMentionInsertion(text, token, target.dir, entries[index])`, `setInput`,
`setPendingCaret`, `setDismissed(null)`, reset `activeIndex`.

`handleKeyDown`: implement exactly the contract above. Use `e.nativeEvent.isComposing` for the IME
guard. Wrap the active index with `(i + delta + len) % len`.

- [ ] **Step 4: Run tests to verify they pass**

Run: `npx vitest run src/hooks/useAgentFileMention.test.tsx`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/hooks/useAgentFileMention.ts src/hooks/useAgentFileMention.test.tsx
git commit -m "feat: 添加 Agent @ 路径补全状态机"
```

---

### Task 5: `AgentTextarea` 上报草稿与光标

**Files:**
- Modify: `src/components/agent/AgentDraft.tsx:11-15,84-99`
- Test: `src/components/agent/AgentDraft.mention.test.tsx`

**Interfaces:**
- Produces: `AgentTextarea` 新增可选 prop `onDraftChange?: (value: string, caret: number) => void`，
  在内部 `onChange` 调用 `setDraft` 后立即调用，`caret` 取 `event.target.selectionStart ?? value.length`。

- [ ] **Step 1: Write the failing test**

Create `src/components/agent/AgentDraft.mention.test.tsx`:

```tsx
// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { AgentTextarea } from './AgentDraft';
import { useAgentDraftStore } from '@/stores/agentDraftStore';

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  useAgentDraftStore.setState({ drafts: {} });
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

function typeInto(el: HTMLTextAreaElement, value: string, caret: number) {
  const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')?.set;
  act(() => {
    setter?.call(el, value);
    el.setSelectionRange(caret, caret);
    el.dispatchEvent(new Event('input', { bubbles: true }));
  });
}

describe('AgentTextarea onDraftChange', () => {
  it('reports the new value and caret after every change', () => {
    const onDraftChange = vi.fn();
    act(() => root.render(
      <AgentTextarea draftKey="conv:test" maxHeight={96} onDraftChange={onDraftChange} />,
    ));
    const el = host.querySelector('textarea') as HTMLTextAreaElement;
    typeInto(el, 'hi', 2);
    expect(onDraftChange).toHaveBeenLastCalledWith('hi', 2);
    expect(useAgentDraftStore.getState().getDraft('conv:test').text).toBe('hi');
  });
});
```

- [ ] **Step 2: Run test to verify it fails**

Run: `npx vitest run src/components/agent/AgentDraft.mention.test.tsx`
Expected: FAIL — `onDraftChange` is not a prop / not called.

- [ ] **Step 3: Implement**

Extend the `Props` type with `onDraftChange?: (value: string, caret: number) => void`, destructure
it, and call it in `onChange` right after `setDraft(...)`:

```ts
onDraftChange?.(event.target.value, event.target.selectionStart ?? event.target.value.length);
```

Do not change `celebrateTyping` / `onTyping` order semantics.

- [ ] **Step 4: Run test to verify it passes**

Run: `npx vitest run src/components/agent/AgentDraft.mention.test.tsx`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/components/agent/AgentDraft.tsx src/components/agent/AgentDraft.mention.test.tsx
git commit -m "feat: Agent 输入框上报草稿光标位置"
```

---

### Task 6: 接入桌面 Composer 与键盘分发

**Files:**
- Modify: `src/components/agent/panel/AgentComposer.tsx`
- Modify: `src/components/agent/AgentPanel.tsx:549-575`
- Test: `src/components/agent/panel/AgentComposer.mention.test.tsx`

**Interfaces:**
- Consumes: Task 3 的 `AgentFileMentionMenu`；Task 4 的 `useAgentFileMention`；Task 5 的 `onDraftChange`。
- Produces: `AgentComposer` 新增 props `sessionId: string | null`、`connectionKey: string | null`；
  键盘顺序为「@ 补全 → 现有 `onKeyDown`（`/` 菜单、退格、发送）」。

- [ ] **Step 1: Write the failing integration test**

Create `src/components/agent/panel/AgentComposer.mention.test.tsx`:

```tsx
// @vitest-environment jsdom
import { act, createRef, type RefObject } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { AgentAttachments } from '@/hooks/useAgentAttachments';
import type { SftpFileEntry } from '@/lib/types';

const { sftpListDir, sftpHomeDir } = vi.hoisted(() => ({
  sftpListDir: vi.fn(),
  sftpHomeDir: vi.fn(),
}));
vi.mock('@/lib/tauri', () => ({
  sftpListDir,
  sftpHomeDir,
  agentDeleteMessageImage: vi.fn(),
  agentReadMessageImage: vi.fn(),
}));
vi.mock('@/stores/settingsStore', () => ({
  useSettingsStore: Object.assign(() => ({}), { getState: () => ({ settings: {} }) }),
}));
vi.mock('@/lib/typingConfetti', () => ({ celebrateTyping: vi.fn() }));
vi.mock('../AgentCommandMenu', async () => {
  const { forwardRef } = await import('react');
  return { default: forwardRef(() => null) };
});
vi.mock('@/lib/llmRegistry', () => ({
  effectiveModel: () => null, modelLabel: () => '', modelReasoningEfforts: () => [],
}));
vi.mock('../ReasoningEffortPicker', () => ({ ReasoningEffortPicker: () => null }));
vi.mock('../AgentQueueTray', () => ({ default: () => null }));
vi.mock('../DraftAttachments', () => ({ default: () => null }));
vi.mock('../DraftSkillChips', () => ({ default: () => null }));
vi.mock('./ModeSelector', () => ({ ModeSelector: () => null }));
vi.mock('./SendControlButton', () => ({ SendControlButton: () => null }));

import { AgentComposer } from './AgentComposer';
import { useAgentDraftStore } from '@/stores/agentDraftStore';
import { remoteDirCache, clearRemoteHomeDir } from '@/lib/remoteDirCache';

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

const entry = (name: string, is_dir = false): SftpFileEntry => ({
  name, is_dir, is_file: !is_dir, is_symlink: false, size: 0, mode: 0o644,
});

const attachments = {
  draftKey: 'conv:c1',
  items: [],
  skills: [],
  sendBlockedReason: null,
  dragOver: false,
  handleDragOver: vi.fn(),
  handleDragLeave: vi.fn(),
  handleDrop: vi.fn(),
  handleAttach: vi.fn(),
  handlePaste: vi.fn(),
  addSkill: vi.fn(),
  removeSkill: vi.fn(),
  conversationId: 'c1',
} as unknown as AgentAttachments;

let host: HTMLDivElement;
let root: Root;
let textarea: HTMLTextAreaElement;
let inputRef: RefObject<HTMLTextAreaElement>;
let onKeyDown: ReturnType<typeof vi.fn>;

async function flush() {
  await act(async () => { await Promise.resolve(); });
  await act(async () => { await Promise.resolve(); });
}

async function type(value: string) {
  const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')?.set;
  act(() => {
    setter?.call(textarea, value);
    textarea.setSelectionRange(value.length, value.length);
    textarea.dispatchEvent(new Event('input', { bubbles: true }));
  });
  await flush();
}

beforeEach(async () => {
  remoteDirCache.clear();
  clearRemoteHomeDir();
  useAgentDraftStore.setState({ drafts: {} });
  localStorage.clear();
  inputRef = createRef<HTMLTextAreaElement>();
  sftpHomeDir.mockResolvedValue('/home/u');
  sftpListDir.mockImplementation(async (_s: string, path: string) => {
    if (path === '/home/u') return [entry('etc', true), entry('notes.txt')];
    return [];
  });
  onKeyDown = vi.fn();
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
  await act(async () => root.render(
    <AgentComposer
      attachments={attachments}
      mode="agent"
      setMode={vi.fn()}
      isRunning={false}
      isStopping={false}
      isCompacting={false}
      canInteract
      activeSessionStatus="connected"
      commandMenuOpen={false}
      commandMenuRef={{ current: null }}
      inputRef={inputRef}
      onKeyDown={onKeyDown}
      onPickSkill={vi.fn()}
      onCompact={vi.fn()}
      onFork={vi.fn()}
      onClear={vi.fn()}
      setInput={(text) => useAgentDraftStore.getState().setText('conv:c1', text)}
      registry={{} as never}
      activeConversation={null}
      activeConversationId="c1"
      setConversationModel={vi.fn()}
      setConversationEffort={vi.fn()}
      onSend={vi.fn()}
      onStop={vi.fn()}
      onCancelCompaction={vi.fn()}
      sessionId="s1"
      connectionKey="conn-1"
    />,
  ));
  textarea = inputRef.current as HTMLTextAreaElement;
  await flush();
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  localStorage.clear();
});

describe('AgentComposer @ mention wiring', () => {
  it('renders candidates and lets Tab complete instead of sending', async () => {
    await type('@');
    expect(host.querySelector('[data-testid="agent-file-mention"]')).not.toBeNull();
    const ev = new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true });
    act(() => { textarea.dispatchEvent(ev); });
    expect(ev.defaultPrevented).toBe(true);
    expect(onKeyDown).not.toHaveBeenCalled();
    expect(useAgentDraftStore.getState().getDraft('conv:c1').text).toBe('@/home/u/etc/');
  });

  it('sends Enter when there is no match', async () => {
    await type('@no-such');
    expect(host.querySelector('[data-testid="agent-file-mention"]')).toBeNull();
    const ev = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true });
    act(() => { textarea.dispatchEvent(ev); });
    expect(onKeyDown).toHaveBeenCalledTimes(1);
    expect(useAgentDraftStore.getState().getDraft('conv:c1').text).toBe('@no-such');
  });
});
```

- [ ] **Step 2: Run test to verify it fails**

Run: `npx vitest run src/components/agent/panel/AgentComposer.mention.test.tsx`
Expected: FAIL — `AgentComposer` does not accept `sessionId` / `connectionKey`; no mention menu.

- [ ] **Step 3: Implement**

`AgentComposer.tsx`:

- Add imports: `import AgentFileMentionMenu from "../AgentFileMentionMenu";` and
  `import { useAgentFileMention } from "@/hooks/useAgentFileMention";`.
- Add `sessionId` / `connectionKey` props to the type and destructure them.
- Call the hook at the top level of the component (before the `AgentDraft` render prop):
  ```ts
  const mention = useAgentFileMention({
    draftKey: attachments.draftKey,
    sessionId,
    connectionKey,
    canInteract,
    inputRef,
    setInput,
  });
  ```
- Replace the `onKeyDown={onKeyDown}` passed to `AgentTextarea` with:
  ```tsx
  onKeyDown={(e) => {
    if (mention.handleKeyDown(e)) { e.preventDefault(); return; }
    onKeyDown(e);
  }}
  onDraftChange={mention.onDraftChange}
  onSelect={mention.syncCaret}
  onClick={mention.syncCaret}
  onKeyUp={mention.syncCaret}
  ```
- Render inside the `agent-input relative` container, next to `AgentCommandMenu`:
  ```tsx
  <AgentFileMentionMenu
    open={mention.open}
    dir={mention.dir}
    entries={mention.entries}
    activeIndex={mention.activeIndex}
    error={mention.error}
    onHover={mention.setActiveIndex}
    onPick={mention.pick}
  />
  ```

`AgentPanel.tsx` — pass the two new props:

```tsx
sessionId={activeSessionId}
connectionKey={activeConfigId ?? activeSession?.connectionId ?? null}
```

Do not change `MobileAgentHost`.

- [ ] **Step 4: Run the integration test, typecheck, and full suite**

Run:
```bash
npx vitest run src/components/agent/panel/AgentComposer.mention.test.tsx
npx tsc --noEmit
npm test
```
Expected: all PASS.

- [ ] **Step 5: Commit**

```bash
git add src/components/agent/panel/AgentComposer.tsx src/components/agent/AgentPanel.tsx src/components/agent/panel/AgentComposer.mention.test.tsx
git commit -m "feat: Agent 聊天框支持 @ 远端路径 Tab 补全"
```

---

## Self-Review

- **Spec coverage:** 触发边界/路径解析/过滤/插入 → Task 1；TTL 缓存、家目录、记住目录 → Task 2；候选 UI → Task 3；键盘与状态机 → Task 4；光标上报 → Task 5；桌面接线 → Task 6。移动端、本地文件、`C:\` 路径按 spec 明确不做。
- **Type consistency:** `AgentFileMentionMenuProps.onPick(index)` 与 `AgentFileMentionApi.pick(index)` 一致；`onDraftChange(value, caret)` 在 Task 5/6 一致；`lookupRememberedPath` 与 Task 4 调用一致。
- **Review Focus tests:** IME → Task 4；会话切换/断线 → Task 4；不存在路径 → Task 4 + Task 6；列目录失败 → Task 4；含空格名字 → Task 1。
