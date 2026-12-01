import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { MENU_EDGE_GAP, useMenuViewportFit } from '@/hooks/useMenuViewportFit';

export interface ContextMenuItem {
  label: string;
  /** 标题下面一行说明（可选）：两项只差范围时，用一句话讲清各自复制什么。 */
  description?: string;
  onClick: () => void;
  variant?: 'default' | 'danger';
  divider?: boolean;
  /** 禁用项：灰显、不可点击，点击也不关闭菜单。 */
  disabled?: boolean;
  /** 右侧快捷键提示，如 `Shift+Insert`。 */
  shortcut?: string;
  /** 二级菜单；带 children 的项点击/悬停只展开菜单，不执行 onClick。 */
  children?: ContextMenuItem[];
}

interface ContextMenuProps {
  x: number;
  y: number;
  /**
   * `y` 是菜单的哪条边：`below`（默认）= 上边缘，菜单往下长；`above` = 下边缘，
   * 菜单往上长。菜单从触发点朝上弹出时必须用 `above`：下边缘贴死触发点，高度
   * 不用估算，展开动画也从下边缘出发（朝上弹出的菜单从上边缘缩放，会像是飘开的）。
   */
  anchor?: 'below' | 'above';
  /**
   * 菜单材质：默认 `glass`（`surface-glass` 玻璃）。下方是**持续重绘的画布**
   * （终端 xterm 的 WebGL canvas，光标闪烁每 500ms 一帧）时必须用 `solid`：
   * 玻璃层的 backdrop 会随画布重绘反复重采样，Chromium/WebView2 在局部重绘时
   * 会丢掉该层里子元素（菜单项悬停高亮）的背景——表现为「悬停先高亮、随后
   * 高亮块消失、菜单还在」。实色底没有 backdrop 采样，不受影响。
   */
  material?: 'glass' | 'solid';
  items: ContextMenuItem[];
  onClose: () => void;
}

/** 玻璃 / 实色两种菜单底：玻璃自带描边与阴影，实色要自己补同一套。 */
function surfaceClass(material: 'glass' | 'solid'): string {
  return material === 'solid'
    ? 'bg-surface-overlay border border-edge-subtle shadow-overlay'
    : 'surface-glass';
}

interface ItemRenderOptions {
  onPick: (item: ContextMenuItem, element: HTMLButtonElement, index: number) => void;
  onHover?: (item: ContextMenuItem, element: HTMLButtonElement, index: number) => void;
  openIndex?: number | null;
}

function renderItems(items: ContextMenuItem[], options: ItemRenderOptions) {
  return items.map((item, idx) =>
    item.divider ? (
      <hr key={idx} className="border-edge-subtle my-1" />
    ) : (
      <button
        key={idx}
        type="button"
        disabled={item.disabled}
        aria-disabled={item.disabled || undefined}
        aria-haspopup={item.children ? 'menu' : undefined}
        aria-expanded={item.children ? options.openIndex === idx : undefined}
        onClick={(event) => options.onPick(item, event.currentTarget, idx)}
        onMouseEnter={(event) => options.onHover?.(item, event.currentTarget, idx)}
        // `block` 不能省：<button> 默认 inline-block，菜单是 fixed + 收缩宽度，
        // 各项会被并排算进同一行，菜单宽度成了「各项宽度之和」而不是「最宽一项」。
        // 菜单行悬停用 `fill`（主文字色 11% 的半透明灰），不用 state-soft：
        // 后者与卡片/玻璃浮层同色，高亮会融进菜单底（见 globals.css 填充令牌的说明）。
        className={`block w-full text-left px-3 py-1.5 min-h-7 text-body rounded-md transition-colors duration-120 ${
          item.disabled
            ? 'text-fg-disabled cursor-not-allowed'
            : `hover:bg-fill focus-ring ${item.variant === 'danger' ? 'text-red-400' : 'text-fg'}`
        }`}
      >
        <span className="flex w-full items-center justify-between gap-4">
          <span>{item.label}</span>
          {item.shortcut && <span className="text-meta text-fg-tertiary">{item.shortcut}</span>}
          {item.children && (
            <span aria-hidden="true" className="text-fg-tertiary">
              ›
            </span>
          )}
        </span>
        {item.description && (
          <span className="block text-meta text-fg-tertiary">{item.description}</span>
        )}
      </button>
    ),
  );
}

/**
 * 二级菜单：定位贴着父项右侧，右缘放不下时翻到左侧；不注册自己的全局关闭
 * 监听，根菜单统一负责收起（点击子项由根菜单的 closeAll 收尾）。
 */
function SubMenu({
  anchor,
  items,
  material,
  onClose,
}: {
  anchor: DOMRect;
  items: ContextMenuItem[];
  material: 'glass' | 'solid';
  onClose: () => void;
}) {
  const menuRef = useRef<HTMLDivElement>(null);

  useLayoutEffect(() => {
    const node = menuRef.current;
    if (!node) return;
    const width = node.offsetWidth;
    const height = node.offsetHeight;
    let left = anchor.right + 2;
    if (left + width > window.innerWidth - MENU_EDGE_GAP) {
      left = anchor.left - width - 2;
    }
    left = Math.max(MENU_EDGE_GAP, left);
    let top = anchor.top - 4;
    if (top + height > window.innerHeight - MENU_EDGE_GAP) {
      top = window.innerHeight - height - MENU_EDGE_GAP;
    }
    top = Math.max(MENU_EDGE_GAP, top);
    node.style.left = `${left}px`;
    node.style.top = `${top}px`;
  });

  return createPortal(
    <div
      ref={menuRef}
      role="menu"
      className={`context-menu-enter fixed z-50 ${surfaceClass(material)} rounded-xl overflow-hidden min-w-32 p-1`}
      style={{ top: anchor.top, left: anchor.right + 2 }}
      onClick={(e) => e.stopPropagation()}
      onContextMenu={(e) => e.stopPropagation()}
    >
      {renderItems(items, {
        onPick: (item) => {
          item.onClick();
          onClose();
        },
      })}
    </div>,
    document.body,
  );
}

export default function ContextMenu({
  x,
  y,
  anchor = 'below',
  material = 'glass',
  items,
  onClose,
}: ContextMenuProps) {
  const menuRef = useRef<HTMLDivElement>(null);
  const [openSubmenu, setOpenSubmenu] = useState<{ index: number; rect: DOMRect } | null>(null);
  const menuBounds = { maxHeight: window.innerHeight - MENU_EDGE_GAP * 2, overflowY: 'auto' as const };

  // 菜单项多时（目录树右键有十来项）靠近窗口下/右缘会被裁掉：整张菜单收进屏内（见 hook 注释）。
  useMenuViewportFit(menuRef, x, y, { anchor });

  const closeAll = useCallback(() => {
    setOpenSubmenu(null);
    onClose();
  }, [onClose]);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') closeAll();
    };
    window.addEventListener('click', closeAll);
    window.addEventListener('keydown', onKeyDown);
    // 在别处再点一次右键不会产生 click，只会产生 contextmenu；不监听的话旧菜单留着、
    // 新菜单又开出来，屏幕上就叠了两张。必须挂捕获阶段：很多右键处理器（如文件链接芯片）
    // 会 stopPropagation，冒泡阶段根本传不到 window。新菜单是在这次事件分发中途才挂上监听的，
    // 而捕获阶段已经过了，所以不会把自己刚开出来的菜单关掉。
    window.addEventListener('contextmenu', closeAll, true);
    return () => {
      window.removeEventListener('click', closeAll);
      window.removeEventListener('keydown', onKeyDown);
      window.removeEventListener('contextmenu', closeAll, true);
    };
  }, [closeAll]);

  const handlePick = (item: ContextMenuItem, element: HTMLButtonElement, index: number) => {
    if (item.children) {
      setOpenSubmenu({ index, rect: element.getBoundingClientRect() });
      return;
    }
    item.onClick();
    closeAll();
  };

  const handleHover = (item: ContextMenuItem, element: HTMLButtonElement, index: number) => {
    if (item.children) {
      setOpenSubmenu({ index, rect: element.getBoundingClientRect() });
    } else {
      setOpenSubmenu(null);
    }
  };

  const submenuItems = openSubmenu ? items[openSubmenu.index]?.children : undefined;

  return (
    <>
      {createPortal(
        <div
          ref={menuRef}
          role="menu"
          // overflow-hidden 且容器不留上下内边距：悬停高亮是铺满整行的方块，留着内边距它既碰不到
          // 菜单边缘（上下各空一截），方角又会戳出圆角轮廓；改成由菜单自己裁切，高亮就铺到边、
          // 角被圆角裁掉。首项/末项用自己的 pt/pb 补回这段间距（见下），文字位置不变。
          className={`context-menu-enter fixed z-50 ${surfaceClass(material)} rounded-xl overflow-hidden min-w-32 p-1`}
          // 菜单比窗口还高时（窗口很矮）封顶并允许内部滚动，末项至少够得着
          style={
            anchor === 'above'
              ? { bottom: window.innerHeight - y, left: x, transformOrigin: 'bottom left', ...menuBounds }
              : { top: y, left: x, ...menuBounds }
          }
          onClick={(e) => e.stopPropagation()}
        >
          {renderItems(items, {
            onPick: handlePick,
            onHover: handleHover,
            openIndex: openSubmenu?.index ?? null,
          })}
        </div>,
        document.body,
      )}
      {openSubmenu && submenuItems && (
        <SubMenu
          anchor={openSubmenu.rect}
          items={submenuItems}
          material={material}
          onClose={closeAll}
        />
      )}
    </>
  );
}
