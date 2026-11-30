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
