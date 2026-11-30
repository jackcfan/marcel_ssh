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
  // 家目录解析 → 目录列举是串行的异步链，多轮 act 才能让每轮状态更新都落在
  // act 内，避免出现 act(...) 警告。
  for (let i = 0; i < 3; i += 1) {
    await act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)); });
  }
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
    // 目录补全后插入了新目录列举，等异步落定再结束测试。
    await flush();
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
