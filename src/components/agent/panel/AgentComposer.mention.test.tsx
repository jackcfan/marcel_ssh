// @vitest-environment jsdom
import { act, createRef, type RefObject } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { AgentAttachments } from '@/hooks/useAgentAttachments';
import type { RemotePathEntry } from '@/lib/types';

const { remoteListDirForCompletion } = vi.hoisted(() => ({
  remoteListDirForCompletion: vi.fn(),
}));
vi.mock('@/lib/tauri', () => ({
  remoteListDirForCompletion,
  agentDeleteMessageImage: vi.fn(),
  agentReadMessageImage: vi.fn(),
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
import { remoteDirCache } from '@/lib/remoteDirCache';

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

const entry = (name: string, is_dir = false): RemotePathEntry => ({ name, is_dir });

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
  // 目录列举是异步的；多轮 act 让每次状态更新都落在 act 内，避免 act(...) 警告。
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
  useAgentDraftStore.setState({ drafts: {} });
  localStorage.clear();
  inputRef = createRef<HTMLTextAreaElement>();
  remoteListDirForCompletion.mockImplementation(async (_s: string, path: string) => {
    if (path === '/') return [entry('data', true), entry('notes.txt')];
    if (path === '/data') return [entry('logs', true), entry('www', true)];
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
  it('lists the root directory for @/', async () => {
    await type('@/');
    expect(host.querySelector('[data-testid="agent-file-mention"]')).not.toBeNull();
    const names = Array.from(host.querySelectorAll('[data-testid="agent-file-mention-item"]'))
      .map((el) => el.textContent ?? '')
      .join(' ');
    expect(names).toContain('data');
  });

  it('does not trigger when @ is glued to Chinese text', async () => {
    await type('看看@/');
    expect(host.querySelector('[data-testid="agent-file-mention"]')).toBeNull();
  });

  it('renders candidates for @/data and lets Tab complete instead of sending', async () => {
    await type('@/data');
    expect(host.querySelector('[data-testid="agent-file-mention"]')).not.toBeNull();
    const ev = new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true });
    act(() => { textarea.dispatchEvent(ev); });
    expect(ev.defaultPrevented).toBe(true);
    expect(onKeyDown).not.toHaveBeenCalled();
    expect(useAgentDraftStore.getState().getDraft('conv:c1').text).toBe('@/data/');
    // 目录补全后插入了新目录列举，等异步落定再结束测试。
    await flush();
  });

  it('sends Enter when there is no match', async () => {
    await type('@/no-such');
    // 列举期间面板以加载态打开过，结果无匹配后收起（jsdom 不跑退场动画，节点可能还在）。
    expect(host.querySelector('[data-testid="agent-file-mention-item"]')).toBeNull();
    expect(host.querySelector('[data-testid="agent-file-mention-loading"]')).toBeNull();
    const ev = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true });
    act(() => { textarea.dispatchEvent(ev); });
    expect(onKeyDown).toHaveBeenCalledTimes(1);
    expect(useAgentDraftStore.getState().getDraft('conv:c1').text).toBe('@/no-such');
  });

  it('keeps focus in the textarea on Tab when no mention is active', async () => {
    await type('普通文本');
    const tab = new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true });
    act(() => { textarea.dispatchEvent(tab); });
    expect(tab.defaultPrevented).toBe(true);
    expect(onKeyDown).not.toHaveBeenCalled();

    const shiftTab = new KeyboardEvent('keydown', {
      key: 'Tab',
      shiftKey: true,
      bubbles: true,
      cancelable: true,
    });
    act(() => { textarea.dispatchEvent(shiftTab); });
    expect(shiftTab.defaultPrevented).toBe(false);
    expect(onKeyDown).toHaveBeenCalledTimes(1);
  });
});
