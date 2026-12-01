// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import ContextMenu, { type ContextMenuItem } from './ContextMenu';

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

const items: ContextMenuItem[] = [
  { label: '复制最后一条回复', description: '只复制模型说的最后一段话', onClick: vi.fn() },
  { label: '复制整个任务', description: '含工具调用与返回，不含思考过程', onClick: vi.fn() },
];

async function render(props: Partial<React.ComponentProps<typeof ContextMenu>> = {}) {
  await act(async () => {
    root.render(<ContextMenu x={10} y={20} items={items} onClose={vi.fn()} {...props} />);
  });
  return document.body.querySelector('[role="menu"]') as HTMLElement;
}
const buttons = () => Array.from(document.body.querySelectorAll<HTMLButtonElement>('[role="menu"] button'));

describe('ContextMenu 关闭', () => {
  it('在别处再点右键会关掉自己，即使那处的右键处理器 stopPropagation（否则两张菜单叠在一起）', async () => {
    // 右键不产生 click，只产生 contextmenu；文件链接芯片的右键处理器还会 stopPropagation，
    // 所以必须在捕获阶段监听，才不会旧菜单留着、新菜单又开出来。
    const onClose = vi.fn();
    await render({ onClose });
    const other = document.createElement('button');
    other.addEventListener('contextmenu', (e) => e.stopPropagation());
    document.body.append(other);
    other.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
    other.remove();
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});

// jsdom 不做布局，量不出宽高与圆角；下面钉住的是各自的「原因」。
describe('ContextMenu 版式', () => {
  it('每一项都是块级：菜单宽度取最宽一项，而不是各项并排之和', async () => {
    // <button> 默认 inline-block，fixed 菜单按收缩宽度排版时会把它们并排在一行，菜单就被
    // 撑成各项宽度之和（带说明文字的两项曾因此撑出一条比内容宽近一倍的菜单）。
    await render();
    expect(buttons()).toHaveLength(2);
    for (const button of buttons()) expect(button.classList.contains('block')).toBe(true);
  });

  it('菜单整体圆角裁切，菜单项是内缩的圆角块：悬停高亮不戳出外轮廓', async () => {
    // 新观感：容器 p-1 内缩 + 菜单项 rounded-md（内圆角 < 外圆角），高亮是独立的小圆角块。
    const el = await render();
    expect(el.classList.contains('overflow-hidden')).toBe(true);
    expect(el.classList.contains('rounded-xl')).toBe(true);
    expect(el.classList.contains('surface-glass')).toBe(true);
    for (const button of buttons()) {
      expect(button.classList.contains('rounded-md')).toBe(true);
    }
  });

  it('实色材质不套玻璃层，自带描边与阴影（终端菜单用：画布上的玻璃层会丢悬停高亮）', async () => {
    const el = await render({ material: 'solid' });
    expect(el.classList.contains('surface-glass')).toBe(false);
    expect(el.classList.contains('bg-surface-overlay')).toBe(true);
    expect(el.classList.contains('border')).toBe(true);
    expect(el.classList.contains('shadow-overlay')).toBe(true);
  });

  it('菜单行悬停用 fill 填充，不用与菜单底同色的 state-soft', async () => {
    await render();
    expect(buttons()[0].classList.contains('hover:bg-fill')).toBe(true);
    expect(buttons()[0].classList.contains('hover:bg-state-soft')).toBe(false);
  });
});

describe('ContextMenu 扩展项', () => {
  it('禁用项不触发 onClick，也不关闭菜单', async () => {
    const onClick = vi.fn();
    const onClose = vi.fn();
    await render({ onClose, items: [{ label: '复制', onClick, disabled: true }] });
    const button = buttons()[0];
    expect(button.disabled).toBe(true);
    button.click();
    expect(onClick).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
  });

  it('渲染右侧快捷键提示', async () => {
    await render({ items: [{ label: '粘贴', shortcut: 'Shift+Insert', onClick: vi.fn() }] });
    expect(buttons()[0].textContent).toContain('Shift+Insert');
  });

  it('带 children 的项点击不关闭根菜单，而是展开二级菜单', async () => {
    const onClose = vi.fn();
    const childClick = vi.fn();
    await render({
      onClose,
      items: [{
        label: '日志',
        onClick: vi.fn(),
        children: [{ label: '启动', onClick: childClick }],
      }],
    });
    await act(async () => {
      buttons()[0].click();
    });
    expect(onClose).not.toHaveBeenCalled();
    const menus = document.body.querySelectorAll('[role="menu"]');
    expect(menus.length).toBe(2);
    const child = Array.from(menus[1].querySelectorAll('button')).find((b) => b.textContent?.includes('启动'))!;
    await act(async () => {
      child.click();
    });
    expect(childClick).toHaveBeenCalledTimes(1);
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});
