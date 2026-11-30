// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import ClearScreenConfirmDialog from './ClearScreenConfirmDialog';

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

let host: HTMLDivElement;
let root: Root;
beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});
afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
});

async function render(props: { open: boolean; onCancel: () => void; onConfirm: () => void }) {
  await act(async () => root.render(<ClearScreenConfirmDialog {...props} />));
}

const button = (text: string) =>
  Array.from(document.body.querySelectorAll<HTMLButtonElement>('button')).find(
    (b) => b.textContent === text,
  )!;

describe('ClearScreenConfirmDialog', () => {
  it('说明会发送 Ctrl+C 并可能中断正在运行的命令', async () => {
    await render({ open: true, onCancel: vi.fn(), onConfirm: vi.fn() });
    const text = document.body.textContent ?? '';
    expect(text).toContain('Ctrl+C');
    expect(text).toContain('中断');
  });

  it('取消与继续分别回调', async () => {
    const onCancel = vi.fn();
    const onConfirm = vi.fn();
    await render({ open: true, onCancel, onConfirm });
    await act(async () => {
      button('取消').click();
    });
    expect(onCancel).toHaveBeenCalledTimes(1);
    await act(async () => {
      button('继续清屏').click();
    });
    expect(onConfirm).toHaveBeenCalledTimes(1);
  });
});
