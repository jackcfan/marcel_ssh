// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import TerminalFindPanel, {
  clampFindPosition,
  findDecorationColors,
  type TerminalFindPanelProps,
} from './TerminalFindPanel';

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

let host: HTMLDivElement;
let root: Root;
beforeEach(() => { host = document.createElement('div'); document.body.append(host); root = createRoot(host); });
afterEach(async () => { await act(async () => root.unmount()); host.remove(); });

const baseProps = (): TerminalFindPanelProps => ({
  term: 'meta',
  direction: 'down',
  caseSensitive: false,
  regex: false,
  error: null,
  position: { x: 40, y: 40 },
  onPositionChange: vi.fn(),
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

describe('clampFindPosition', () => {
  it('把面板收进视口，并留出边缘空隙', () => {
    expect(clampFindPosition(-10, -20, 320, 240, 1000, 800)).toEqual({ x: 8, y: 8 });
    expect(clampFindPosition(900, 700, 320, 240, 1000, 800)).toEqual({ x: 672, y: 552 });
    expect(clampFindPosition(200, 160, 320, 240, 1000, 800)).toEqual({ x: 200, y: 160 });
  });
});

describe('TerminalFindPanel', () => {
  it('回车按当前方向，Shift+回车反向', async () => {
    const props = await render();
    const input = document.body.querySelector('input')!;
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
    const cancel = Array.from(document.body.querySelectorAll('button')).find((b) => b.textContent === '取消')!;
    await act(async () => cancel.click());
    expect(props.onClose).toHaveBeenCalledTimes(1);
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }));
    });
    expect(props.onClose).toHaveBeenCalledTimes(2);
  });

  it('展示正则错误', async () => {
    await render({ ...baseProps(), error: '正则表达式无效' });
    expect(document.body.textContent).toContain('正则表达式无效');
  });

  it('关键词为空时禁用查找按钮', async () => {
    await render({ ...baseProps(), term: '' });
    const next = Array.from(document.body.querySelectorAll('button')).find((b) => b.textContent === '查找下一个')!;
    expect(next.disabled).toBe(true);
  });

  it('静态文字不可选中，输入框仍可编辑', async () => {
    await render();
    const dialog = document.body.querySelector('[role="dialog"]')!;
    expect(dialog.className).toContain('select-none');
    const input = document.body.querySelector('input')!;
    expect(input.className).toContain('select-text');
  });

  it('拖动标题行更新位置', async () => {
    const props = await render();
    const handle = document.body.querySelector('[data-find-drag-handle]')!;
    await act(async () => {
      handle.dispatchEvent(
        new MouseEvent('mousedown', { button: 0, clientX: 100, clientY: 100, bubbles: true }),
      );
      window.dispatchEvent(
        new MouseEvent('mousemove', { buttons: 1, clientX: 160, clientY: 140, bubbles: true }),
      );
      window.dispatchEvent(new MouseEvent('mouseup', { bubbles: true }));
    });
    expect(props.onPositionChange).toHaveBeenCalled();
    const next = vi.mocked(props.onPositionChange).mock.calls[0][0];
    expect(next.x).toBeGreaterThan(50);
  });

  it('鼠标松开后在窗口外丢失 mouseup 也不会粘住拖动', async () => {
    const props = await render();
    const handle = document.body.querySelector('[data-find-drag-handle]')!;
    await act(async () => {
      handle.dispatchEvent(
        new MouseEvent('mousedown', { button: 0, clientX: 100, clientY: 100, bubbles: true }),
      );
      window.dispatchEvent(
        new MouseEvent('mousemove', { buttons: 0, clientX: 160, clientY: 140, bubbles: true }),
      );
    });
    expect(props.onPositionChange).not.toHaveBeenCalled();
  });
});
