// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import TerminalContextMenu from './TerminalContextMenu';

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

let host: HTMLDivElement;
let root: Root;
beforeEach(() => { host = document.createElement('div'); document.body.append(host); root = createRoot(host); });
afterEach(async () => { await act(async () => root.unmount()); host.remove(); });

const noop = vi.fn();
const props = (over: Partial<React.ComponentProps<typeof TerminalContextMenu>> = {}) => ({
  request: { sessionId: 's1', x: 10, y: 20, hasSelection: false },
  logState: { status: 'idle' as const, path: null, lastError: null },
  onClose: noop, onCopy: noop, onPaste: noop, onSelectAll: noop, onSelectScreen: noop,
  onFind: noop, onSendBreak: noop, onClearScreen: noop, onLogStart: noop, onLogStop: noop,
  onLogPause: noop, onLogResume: noop, onOpenLogFolder: noop, ...over,
});
const byText = (text: string, scope: Document | HTMLElement = document) =>
  Array.from(scope.querySelectorAll<HTMLButtonElement>('button')).find((b) => b.textContent?.includes(text))!;

async function render(over: Partial<React.ComponentProps<typeof TerminalContextMenu>> = {}) {
  await act(async () => root.render(<TerminalContextMenu {...props(over)} />));
}

describe('TerminalContextMenu', () => {
  it('无选区时复制禁用；其它项存在', async () => {
    await render();
    expect(byText('复制').disabled).toBe(true);
    expect(byText('粘贴').textContent).toContain('Shift+Insert');
  });

  it('idle 时只有启动可用', async () => {
    await render();
    await act(async () => {
      byText('日志').click();
    });
    const sub = document.body.querySelectorAll('[role="menu"]')[1] as HTMLElement;
    expect(byText('启动', sub).disabled).toBe(false);
    expect(byText('停止', sub).disabled).toBe(true);
    expect(byText('暂停', sub).disabled).toBe(true);
    expect(byText('继续', sub).disabled).toBe(true);
    expect(byText('打开日志文件夹', sub).disabled).toBe(true);
  });

  it('logging 时可停止/暂停，继续禁用；paused 时相反', async () => {
    await render({ logState: { status: 'logging', path: 'C:/a.log', lastError: null } });
    await act(async () => {
      byText('日志').click();
    });
    let sub = document.body.querySelectorAll('[role="menu"]')[1] as HTMLElement;
    expect(byText('停止', sub).disabled).toBe(false);
    expect(byText('暂停', sub).disabled).toBe(false);
    expect(byText('继续', sub).disabled).toBe(true);
    expect(byText('打开日志文件夹', sub).disabled).toBe(false);

    await render({ logState: { status: 'paused', path: 'C:/a.log', lastError: null } });
    await act(async () => {
      byText('日志').click();
    });
    sub = document.body.querySelectorAll('[role="menu"]')[1] as HTMLElement;
    expect(byText('暂停', sub).disabled).toBe(true);
    expect(byText('继续', sub).disabled).toBe(false);
  });

  it('点击叶子动作后关闭菜单', async () => {
    const onPaste = vi.fn();
    const onClose = vi.fn();
    await render({ onPaste, onClose });
    await act(async () => {
      byText('粘贴').click();
    });
    expect(onPaste).toHaveBeenCalledTimes(1);
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});
