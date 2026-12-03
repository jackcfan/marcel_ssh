import {
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
  type CSSProperties,
  type KeyboardEvent as ReactKeyboardEvent,
  type RefObject,
} from 'react';
import { createPortal } from 'react-dom';
import { Search, X } from 'lucide-react';
import StatusDot from '@/components/connection/StatusDot';
import { useAnimatedPresence } from '@/hooks/useAnimatedPresence';
import type { SessionStatus } from '@/lib/types';

export interface SessionSwitcherItem {
  id: string;
  label: string;
  /** 仅用于搜索匹配，不显示。 */
  searchText?: string;
  status: SessionStatus;
  unread: boolean;
  active: boolean;
}

interface SessionSwitcherMenuProps {
  /** 触发按钮：浮层右缘对齐它、贴它下方。 */
  anchorRef: RefObject<HTMLElement | null>;
  open: boolean;
  items: SessionSwitcherItem[];
  onSelect: (id: string) => void;
  onCloseSession: (id: string) => void;
  /** 请求收起（外部点击 / Esc）；再点触发按钮由父级自行切换。 */
  onRequestClose: () => void;
}

const MENU_WIDTH = 320;
const MENU_GAP = 4;
const VIEWPORT_MARGIN = 8;

/**
 * 标签栏右端的「全部会话」浮层。
 *
 * 底下是持续重绘的 xterm canvas，所以用实色底而不是玻璃（玻璃的 backdrop
 * 会被反复重采样，高亮背景可能丢失——与 ContextMenu 的 solid 材质同一原因）。
 */
export default function SessionSwitcherMenu({
  anchorRef,
  open,
  items,
  onSelect,
  onCloseSession,
  onRequestClose,
}: SessionSwitcherMenuProps) {
  const presence = useAnimatedPresence(open);
  const [query, setQuery] = useState('');
  const [focusIdx, setFocusIdx] = useState(0);
  const [menuStyle, setMenuStyle] = useState<CSSProperties>({
    visibility: 'hidden',
  });
  const menuRef = useRef<HTMLDivElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  // combobox ↔ listbox ↔ option 的 id 关系：搜索框是 combobox，aria-controls 指向
  // 列表，aria-activedescendant 指向当前高亮行，读屏才会跟着方向键播报。
  const listId = useId();
  const optionId = (idx: number) => `${listId}-option-${idx}`;

  // 收起时清空搜索：下次打开是一个干净的「全部会话」列表。
  useEffect(() => {
    if (open) {
      if (presence.mounted) inputRef.current?.focus();
      return;
    }
    setQuery('');
    setFocusIdx(0);
  }, [open, presence.mounted]);

  const terms = query.trim().toLowerCase().split(/\s+/).filter(Boolean);
  const visible =
    terms.length === 0
      ? items
      : items.filter((item) => {
          const haystack = `${item.label}\n${item.searchText ?? ''}`.toLowerCase();
          return terms.every((term) => haystack.includes(term));
        });
  // 会话被关闭 / 搜索缩小列表后 focusIdx 可能越界，这里收敛成合法索引。
  const activeIdx =
    visible.length === 0 ? -1 : Math.min(focusIdx, visible.length - 1);

  const place = useCallback(() => {
    const anchor = anchorRef.current;
    if (!anchor) return;
    const r = anchor.getBoundingClientRect();
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    const width = Math.min(MENU_WIDTH, vw - VIEWPORT_MARGIN * 2);
    const left = Math.max(
      VIEWPORT_MARGIN,
      Math.min(r.right - width, vw - width - VIEWPORT_MARGIN),
    );
    const top = r.bottom + MENU_GAP;
    setMenuStyle({
      left,
      top,
      width,
      maxHeight: Math.max(120, vh - top - VIEWPORT_MARGIN),
    });
  }, [anchorRef]);

  useLayoutEffect(() => {
    if (!open) return;
    place();
    window.addEventListener('resize', place);
    return () => window.removeEventListener('resize', place);
  }, [open, place]);

  // 点外部收起。忽略触发按钮本身：它的 pointerdown 之后还会有一个 click，
  // 由父级把 open 翻成 false，不必在这里抢先关一次。
  useEffect(() => {
    if (!open) return;
    const onPointerDown = (e: PointerEvent) => {
      const target = e.target as Node;
      if (menuRef.current?.contains(target)) return;
      if (anchorRef.current?.contains(target)) return;
      onRequestClose();
    };
    document.addEventListener('pointerdown', onPointerDown);
    return () => document.removeEventListener('pointerdown', onPointerDown);
  }, [open, anchorRef, onRequestClose]);

  // 高亮行始终可见（键盘上下移动 / 搜索过滤后回到第一行）。
  useEffect(() => {
    if (!open || activeIdx < 0) return;
    const row = listRef.current?.querySelectorAll<HTMLElement>(
      '[data-session-row]',
    )[activeIdx];
    row?.scrollIntoView?.({ block: 'nearest' });
  }, [open, activeIdx, query]);

  const onKeyDown = (e: ReactKeyboardEvent<HTMLDivElement>) => {
    // 输入法组合中按 Enter / Esc 只是取消候选词，不应选中会话或关闭浮层。
    if (e.nativeEvent.isComposing) return;

    switch (e.key) {
      case 'Escape':
        e.preventDefault();
        onRequestClose();
        break;
      case 'ArrowDown':
        e.preventDefault();
        setFocusIdx((prev) =>
          Math.min(Math.max(prev + 1, 0), Math.max(visible.length - 1, 0)),
        );
        break;
      case 'ArrowUp':
        e.preventDefault();
        setFocusIdx((prev) => Math.max(prev - 1, 0));
        break;
      case 'Enter':
        // 行内关闭按钮也有焦点时，Enter 交给按钮自己处理。
        if (e.target !== inputRef.current) return;
        e.preventDefault();
        if (activeIdx >= 0) onSelect(visible[activeIdx].id);
        break;
    }
  };

  if (!presence.mounted) return null;

  return createPortal(
    <div
      ref={menuRef}
      data-session-menu
      onAnimationEnd={presence.onAnimationEnd}
      onKeyDown={onKeyDown}
      className={`fixed flex flex-col overflow-hidden rounded-xl bg-surface-overlay border border-edge-subtle shadow-overlay p-1 ${
        presence.phase === 'exit'
          ? 'dropdown-exit pointer-events-none'
          : 'dropdown-enter'
      }`}
      style={{ zIndex: 200, ...menuStyle }}
    >
      <div className="flex h-8 flex-shrink-0 items-center gap-2 rounded-lg field px-2.5">
        <Search size={14} strokeWidth={1.5} className="flex-shrink-0 text-fg-tertiary" />
        <input
          ref={inputRef}
          autoFocus
          role="combobox"
          aria-label="搜索会话"
          aria-expanded={open}
          aria-controls={listId}
          aria-autocomplete="list"
          aria-activedescendant={
            activeIdx >= 0 ? optionId(activeIdx) : undefined
          }
          placeholder="搜索会话..."
          value={query}
          onChange={(e) => {
            setQuery(e.target.value);
            setFocusIdx(0);
          }}
          className="min-w-0 flex-1 bg-transparent text-body text-fg outline-none"
        />
      </div>

      <div
        ref={listRef}
        id={listId}
        role="listbox"
        aria-label="全部会话"
        className="mt-1 min-h-0 flex-1 overflow-y-auto"
      >
        {visible.length === 0 ? (
          <div className="px-3 py-4 text-center text-meta text-fg-tertiary">
            没有匹配的会话
          </div>
        ) : (
          visible.map((item, idx) => (
            <div
              key={item.id}
              id={optionId(idx)}
              data-session-row
              data-active={item.active ? 'true' : undefined}
              data-highlighted={idx === activeIdx ? 'true' : undefined}
              role="option"
              aria-selected={idx === activeIdx}
              aria-current={item.active ? 'true' : undefined}
              onClick={() => onSelect(item.id)}
              onPointerEnter={() => setFocusIdx(idx)}
              className={`group flex h-7 items-center gap-2 rounded-lg px-2.5 text-body cursor-pointer transition-colors ${
                idx === activeIdx
                  ? 'bg-fill'
                  : item.active
                    ? 'bg-fill-soft'
                    : 'hover:bg-fill-soft'
              } ${item.active ? 'text-fg' : 'text-fg-secondary'}`}
            >
              <StatusDot status={item.status} unread={item.unread} />
              <span className="min-w-0 flex-1 truncate">{item.label}</span>
              <button
                type="button"
                title="关闭会话"
                aria-label={`关闭 ${item.label}`}
                onClick={(e) => {
                  e.stopPropagation();
                  onCloseSession(item.id);
                }}
                className="h-4 w-4 flex-shrink-0 inline-flex items-center justify-center rounded-md text-fg-tertiary hover:bg-state-mid hover:text-fg transition-colors pressable focus-ring"
              >
                <X size={12} strokeWidth={1.5} />
              </button>
            </div>
          ))
        )}
      </div>
    </div>,
    document.body,
  );
}
