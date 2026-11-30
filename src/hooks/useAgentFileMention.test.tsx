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
  // 家目录解析 → 目录列举是串行的异步链，每轮 act 之后再让下一轮微任务落定，
  // 避免第一轮列表更新落到 act 之外触发警告。
  for (let i = 0; i < 3; i += 1) {
    await act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)); });
  }
}

async function type(value: string) {
  act(() => {
    useAgentDraftStore.getState().setText(DRAFT_KEY, value);
    textarea.value = value;
    textarea.setSelectionRange(value.length, value.length);
    api.onDraftChange(value, value.length);
  });
  await flush();
}

interface KeyOptions {
  isComposing?: boolean;
  shiftKey?: boolean;
}

function key(k: string, opts: KeyOptions = {}): ReactKeyboardEvent<HTMLTextAreaElement> {
  return {
    key: k,
    shiftKey: opts.shiftKey ?? false,
    nativeEvent: { isComposing: opts.isComposing ?? false },
  } as unknown as ReactKeyboardEvent<HTMLTextAreaElement>;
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
  function press(k: string, opts: KeyOptions = {}) {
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
    // 目录补全后面板保持打开并列举新目录，等这次异步落定再结束测试。
    await flush();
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

  it('reopens after Escape once the caret moves within the same token', async () => {
    await type('@e');
    expect(press('Escape')).toBe(true);
    expect(api.open).toBe(false);
    act(() => { api.onDraftChange('@e', 1); });
    await flush();
    expect(api.open).toBe(true);
  });

  it('reopens after Escape once the token is cleared and retyped', async () => {
    await type('@');
    expect(press('Escape')).toBe(true);
    expect(api.open).toBe(false);
    await type('');
    await type('@');
    expect(api.open).toBe(true);
  });

  it('does not consume Shift+Enter so it can insert a newline', async () => {
    await type('@');
    expect(api.open).toBe(true);
    const before = useAgentDraftStore.getState().getDraft(DRAFT_KEY).text;
    expect(press('Enter', { shiftKey: true })).toBe(false);
    expect(useAgentDraftStore.getState().getDraft(DRAFT_KEY).text).toBe(before);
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
