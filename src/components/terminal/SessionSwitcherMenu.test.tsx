// @vitest-environment jsdom
import { describe, expect, it, vi, beforeEach, afterEach } from 'vitest';
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import type { RefObject } from 'react';
import SessionSwitcherMenu, { type SessionSwitcherItem } from './SessionSwitcherMenu';

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

const ITEMS: SessionSwitcherItem[] = [
  { id: 's1', label: '生产机', searchText: 'root@10.0.0.1:22', status: 'connected', unread: false, active: true },
  { id: 's2', label: '预发机', searchText: 'deploy@10.0.0.2:22', status: 'disconnected', unread: true, active: false },
  { id: 's3', label: '数据库', searchText: 'dba@10.0.0.3:22', status: 'connected', unread: false, active: false },
];

let container: HTMLDivElement;
let root: Root | null = null;
let anchor: HTMLButtonElement;

function rect(right: number): DOMRect {
  return { left: right - 32, right, top: 0, bottom: 32, width: 32, height: 32, x: right - 32, y: 0, toJSON: () => ({}) } as DOMRect;
}

function renderMenu(overrides: Partial<Parameters<typeof SessionSwitcherMenu>[0]> = {}) {
  container = document.createElement('div');
  document.body.appendChild(container);
  anchor = document.createElement('button');
  document.body.appendChild(anchor);
  anchor.getBoundingClientRect = () => rect(900);
  const props = {
    anchorRef: { current: anchor } as RefObject<HTMLElement | null>,
    open: true,
    items: ITEMS,
    onSelect: vi.fn(),
    onCloseSession: vi.fn(),
    onRequestClose: vi.fn(),
    ...overrides,
  };
  root = createRoot(container);
  act(() => root!.render(<SessionSwitcherMenu {...props} />));
  return props;
}

function rows(): HTMLElement[] {
  return [...document.querySelectorAll<HTMLElement>('[data-session-row]')];
}

function searchInput(): HTMLInputElement {
  return document.querySelector<HTMLInputElement>('input[aria-label="搜索会话"]')!;
}

function setNativeValue(input: HTMLInputElement, value: string) {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!;
  setter.call(input, value);
  input.dispatchEvent(new Event('input', { bubbles: true }));
}

async function typeQuery(value: string) {
  await act(async () => setNativeValue(searchInput(), value));
}

beforeEach(() => {
  vi.clearAllMocks();
});

afterEach(() => {
  if (root) {
    const mounted = root;
    act(() => mounted.unmount());
    root = null;
  }
  container?.remove();
  document.body.innerHTML = '';
});

describe('SessionSwitcherMenu', () => {
  it('按传入顺序渲染全部会话，当前会话带 data-active', () => {
    renderMenu();
    expect(rows().map((row) => row.textContent)).toEqual(['生产机', '预发机', '数据库']);
    expect(rows()[0].getAttribute('data-active')).toBe('true');
    expect(rows()[1].getAttribute('data-active')).toBeNull();
  });

  it('多个关键字同时命中才显示，无匹配显示空态', async () => {
    renderMenu();
    await typeQuery('deploy 10.0.0.2');
    expect(rows().map((row) => row.textContent)).toEqual(['预发机']);

    await typeQuery('不存在');
    expect(rows()).toHaveLength(0);
    expect(document.body.textContent).toContain('没有匹配的会话');
  });

  it('点行触发 onSelect', async () => {
    const props = renderMenu();
    await act(async () => rows()[1].click());
    expect(props.onSelect).toHaveBeenCalledWith('s2');
  });

  it('点行内 × 只触发 onCloseSession，不触发 onSelect', async () => {
    const props = renderMenu();
    const close = rows()[1].querySelector<HTMLButtonElement>('button[title="关闭会话"]')!;
    await act(async () => close.click());
    expect(props.onCloseSession).toHaveBeenCalledWith('s2');
    expect(props.onSelect).not.toHaveBeenCalled();
  });

  it('方向键移动高亮，Enter 选中高亮行', async () => {
    const props = renderMenu();
    const input = searchInput();
    await act(async () => input.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true })));
    expect(rows()[1].getAttribute('data-highlighted')).toBe('true');
    await act(async () => input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })));
    expect(props.onSelect).toHaveBeenCalledWith('s2');
  });

  it('过滤为空后按 Enter 不选中任何会话', async () => {
    const props = renderMenu();
    await typeQuery('不存在');
    await act(async () => searchInput().dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })));
    expect(props.onSelect).not.toHaveBeenCalled();
  });

  it('输入法组合中的 Enter / Esc 不触发动作', async () => {
    const props = renderMenu();
    const input = searchInput();
    const enter = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true });
    Object.defineProperty(enter, 'isComposing', { value: true });
    await act(async () => input.dispatchEvent(enter));
    expect(props.onSelect).not.toHaveBeenCalled();

    const esc = new KeyboardEvent('keydown', { key: 'Escape', bubbles: true });
    Object.defineProperty(esc, 'isComposing', { value: true });
    await act(async () => input.dispatchEvent(esc));
    expect(props.onRequestClose).not.toHaveBeenCalled();
  });

  it('Esc 请求关闭，外部 pointerdown 请求关闭，浮层内部 pointerdown 不关', async () => {
    const props = renderMenu();
    await act(async () => searchInput().dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })));
    expect(props.onRequestClose).toHaveBeenCalledTimes(1);

    const inside = document.querySelector('[role="listbox"]')!;
    await act(async () => inside.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true })));
    expect(props.onRequestClose).toHaveBeenCalledTimes(1);

    await act(async () => document.body.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true })));
    expect(props.onRequestClose).toHaveBeenCalledTimes(2);

    await act(async () => anchor.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true })));
    expect(props.onRequestClose).toHaveBeenCalledTimes(2);
  });

  it('搜索框是 combobox，方向键高亮通过 aria-activedescendant 暴露', async () => {
    renderMenu();
    const input = searchInput();
    expect(input.getAttribute('role')).toBe('combobox');
    expect(input.getAttribute('aria-expanded')).toBe('true');

    const listbox = document.querySelector('[role="listbox"]')!;
    expect(listbox.id).not.toBe('');
    expect(input.getAttribute('aria-controls')).toBe(listbox.id);
    expect(input.getAttribute('aria-activedescendant')).toBe(rows()[0].id);

    await act(async () =>
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true })),
    );
    expect(input.getAttribute('aria-activedescendant')).toBe(rows()[1].id);
    expect(rows()[1].getAttribute('aria-selected')).toBe('true');
    expect(rows()[0].getAttribute('aria-selected')).toBe('false');
  });

  it('窄窗口下浮层宽度不超出视口', () => {
    const original = window.innerWidth;
    Object.defineProperty(window, 'innerWidth', { configurable: true, value: 400 });
    try {
      renderMenu();
      const menu = document.querySelector<HTMLElement>('[data-session-menu]')!;
      const style = menu.getAttribute('style') ?? '';
      const match = /width:\s*([\d.]+)px/.exec(style);
      expect(match).not.toBeNull();
      expect(Number(match![1])).toBeLessThanOrEqual(400 - 16);
    } finally {
      Object.defineProperty(window, 'innerWidth', { configurable: true, value: original });
    }
  });
});
