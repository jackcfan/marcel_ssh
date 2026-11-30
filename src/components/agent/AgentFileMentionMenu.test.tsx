// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import AgentFileMentionMenu from './AgentFileMentionMenu';
import type { RemotePathEntry } from '@/lib/types';

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

const entry = (name: string, is_dir = false): RemotePathEntry => ({ name, is_dir });

let host: HTMLDivElement;
let root: Root;
const scrollIntoView = vi.fn();

beforeEach(() => {
  scrollIntoView.mockClear();
  Element.prototype.scrollIntoView = scrollIntoView as unknown as typeof Element.prototype.scrollIntoView;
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

  it('shows a loading row for the new directory instead of stale entries', () => {
    act(() => root.render(
      <AgentFileMentionMenu open loading dir="/data" entries={[]}
        activeIndex={0} error={null} onHover={() => {}} onPick={() => {}} />,
    ));
    expect(host.querySelector('[data-testid="agent-file-mention-loading"]')).not.toBeNull();
    expect(host.textContent).toContain('/data');
    expect(host.querySelectorAll('[data-testid="agent-file-mention-item"]').length).toBe(0);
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

  it('scrolls the active row into view when the highlight moves', () => {
    const many = Array.from({ length: 20 }, (_, i) => entry(`file-${i}`));
    act(() => root.render(
      <AgentFileMentionMenu open dir="/" entries={many} activeIndex={0}
        error={null} onHover={() => {}} onPick={() => {}} />,
    ));
    scrollIntoView.mockClear();
    act(() => root.render(
      <AgentFileMentionMenu open dir="/" entries={many} activeIndex={7}
        error={null} onHover={() => {}} onPick={() => {}} />,
    ));
    expect(scrollIntoView).toHaveBeenCalledWith({ block: 'nearest' });
  });

  it('shows an error line when listing failed', () => {
    act(() => root.render(
      <AgentFileMentionMenu open dir="/root" entries={[]} activeIndex={0}
        error="permission denied" onHover={() => {}} onPick={() => {}} />,
    ));
    expect(host.textContent).toContain('permission denied');
  });
});
