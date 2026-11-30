// @vitest-environment jsdom
import { act, useRef, type KeyboardEvent as ReactKeyboardEvent, type RefObject } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { RemotePathEntry } from '@/lib/types';

const { remoteListDirForCompletion } = vi.hoisted(() => ({
  remoteListDirForCompletion: vi.fn(),
}));
vi.mock('@/lib/tauri', () => ({
  remoteListDirForCompletion,
  agentDeleteMessageImage: vi.fn(),
  agentReadMessageImage: vi.fn(),
}));

import { useAgentFileMention, type AgentFileMentionApi } from './useAgentFileMention';
import { remoteDirCache } from '@/lib/remoteDirCache';
import { useAgentDraftStore } from '@/stores/agentDraftStore';

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

const entry = (name: string, is_dir = false): RemotePathEntry => ({ name, is_dir });

const DRAFT_KEY = 'conv:test';
let host: HTMLDivElement;
let root: Root;
let api: AgentFileMentionApi;
let textarea: HTMLTextAreaElement;
/** 每次渲染的面板状态，用于断言「中途没有关过」。 */
let renders: { open: boolean; loading: boolean }[] = [];

function Harness(props: { sessionId: string | null; canInteract: boolean }) {
  const inputRef = useRef<HTMLTextAreaElement>(null);
  api = useAgentFileMention({
    draftKey: DRAFT_KEY,
    sessionId: props.sessionId,
    canInteract: props.canInteract,
    inputRef: inputRef as RefObject<HTMLTextAreaElement>,
    setInput: (text) => useAgentDraftStore.getState().setText(DRAFT_KEY, text),
  });
  renders.push({ open: api.open, loading: api.loading });
  return <textarea ref={inputRef} />;
}

async function flush() {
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
  useAgentDraftStore.setState({ drafts: {} });
  remoteListDirForCompletion.mockImplementation(async (_s: string, path: string) => {
    if (path === '/') {
      return [entry('data', true), entry('etc', true), entry('notes.txt')];
    }
    if (path === '/data') {
      return [entry('logs', true), entry('qw', true), entry('www', true)];
    }
    if (path === '/etc') return [entry('hosts')];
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
});

describe('useAgentFileMention', () => {
  function press(k: string, opts: KeyOptions = {}) {
    let consumed = false;
    act(() => { consumed = api.handleKeyDown(key(k, opts)); });
    return consumed;
  }

  it('completes @/data from the root without any home or file-manager state', async () => {
    await type('@/data');
    expect(api.open).toBe(true);
    expect(api.dir).toBe('/');
    expect(api.entries.map((e) => e.name)).toEqual(['data']);
    expect(press('Tab')).toBe(true);
    expect(useAgentDraftStore.getState().getDraft(DRAFT_KEY).text).toBe('@/data/');
    expect(textarea.selectionStart).toBe('@/data/'.length);
    await flush();
  });

  it('lists root entries for a bare @/ and accepts a directory with Tab', async () => {
    await type('@/');
    expect(api.open).toBe(true);
    expect(api.dir).toBe('/');
    expect(api.entries.map((e) => e.name)).toEqual(['data', 'etc', 'notes.txt']);
    expect(press('Tab')).toBe(true);
    expect(useAgentDraftStore.getState().getDraft(DRAFT_KEY).text).toBe('@/data/');
    await flush();
  });

  it('accepts a file with Enter and closes with a trailing space', async () => {
    await type('@/');
    act(() => api.setActiveIndex(2));
    expect(press('Enter')).toBe(true);
    expect(useAgentDraftStore.getState().getDraft(DRAFT_KEY).text).toBe('@/notes.txt ');
    expect(api.open).toBe(false);
  });

  it('does not open or consume keys for relative tokens', async () => {
    await type('@data');
    expect(api.open).toBe(false);
    expect(press('Enter')).toBe(false);
    expect(press('Tab')).toBe(false);
    expect(useAgentDraftStore.getState().getDraft(DRAFT_KEY).text).toBe('@data');
  });

  it('does not consume Enter when there are no matches, so sending still works', async () => {
    await type('@/no-such-file');
    expect(api.open).toBe(false);
    expect(press('Enter')).toBe(false);
    expect(press('Tab')).toBe(true);
    expect(useAgentDraftStore.getState().getDraft(DRAFT_KEY).text).toBe('@/no-such-file');
  });

  it('Escape dismisses the panel for the current token only', async () => {
    await type('@/e');
    expect(press('Escape')).toBe(true);
    expect(api.open).toBe(false);
    await type('@/etc');
    expect(api.open).toBe(true);
  });

  it('reopens after Escape once the caret moves within the same token', async () => {
    await type('@/e');
    expect(press('Escape')).toBe(true);
    expect(api.open).toBe(false);
    act(() => { api.onDraftChange('@/e', 2); });
    await flush();
    expect(api.open).toBe(true);
  });

  it('reopens after Escape once the token is cleared and retyped', async () => {
    await type('@/');
    expect(press('Escape')).toBe(true);
    expect(api.open).toBe(false);
    await type('');
    await type('@/');
    expect(api.open).toBe(true);
  });

  it('does not consume Shift+Enter so it can insert a newline', async () => {
    await type('@/');
    expect(api.open).toBe(true);
    const before = useAgentDraftStore.getState().getDraft(DRAFT_KEY).text;
    expect(press('Enter', { shiftKey: true })).toBe(false);
    expect(useAgentDraftStore.getState().getDraft(DRAFT_KEY).text).toBe(before);
  });

  it('ignores keys while an IME composition is active', async () => {
    await type('@/');
    expect(press('Tab', { isComposing: true })).toBe(false);
    expect(useAgentDraftStore.getState().getDraft(DRAFT_KEY).text).toBe('@/');
  });

  it('does not let a stale session result render after switching sessions', async () => {
    let resolveOld!: (v: RemotePathEntry[]) => void;
    remoteListDirForCompletion.mockImplementationOnce(() => new Promise<RemotePathEntry[]>((r) => { resolveOld = r; }));
    await type('@/');
    await act(async () => root.render(<Harness sessionId="s2" canInteract />));
    remoteListDirForCompletion.mockResolvedValue([]);
    await flush();
    await act(async () => { resolveOld([entry('old-only')]); await Promise.resolve(); });
    expect(api.entries.some((e) => e.name === 'old-only')).toBe(false);
  });

  it('surfaces a listing error but still lets Enter fall through', async () => {
    remoteListDirForCompletion.mockRejectedValue(new Error('permission denied'));
    await type('@/');
    expect(api.dir).toBe('/');
    expect(api.error).toContain('permission denied');
    expect(press('Enter')).toBe(false);
  });

  it('keeps the panel open in a loading state while descending into a directory', async () => {
    await type('@/');
    let resolveData!: (v: RemotePathEntry[]) => void;
    remoteListDirForCompletion.mockImplementationOnce(
      () => new Promise<RemotePathEntry[]>((r) => { resolveData = r; }),
    );
    renders = [];
    expect(press('Tab')).toBe(true);
    await flush();
    expect(api.dir).toBe('/data');
    expect(api.open).toBe(true);
    expect(api.loading).toBe(true);
    expect(api.entries).toEqual([]);
    // 加载中按 Enter 不能把半截路径发出去。
    expect(press('Enter')).toBe(true);
    await act(async () => { resolveData([entry('logs', true)]); await Promise.resolve(); });
    await flush();
    expect(api.loading).toBe(false);
    expect(api.entries.map((e) => e.name)).toEqual(['logs']);
    expect(renders.every((r) => r.open)).toBe(true);
  });

  it('renders a cached directory without a loading flash', async () => {
    await type('@/');
    await type('');
    renders = [];
    await type('@/');
    expect(renders.some((r) => r.loading)).toBe(false);
    expect(api.entries.map((e) => e.name)).toEqual(['data', 'etc', 'notes.txt']);
  });

  it('does nothing when the session is disconnected', async () => {
    await act(async () => root.render(<Harness sessionId="s1" canInteract={false} />));
    await type('@/');
    expect(api.open).toBe(false);
    expect(press('Tab')).toBe(false);
  });
});
