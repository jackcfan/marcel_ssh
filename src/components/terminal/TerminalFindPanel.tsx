import { useEffect, useRef } from 'react';
import { createPortal } from 'react-dom';
import Button from '@/components/ui/Button';

export interface FindDecorationColors {
  matchBackground: string;
  activeMatchBackground: string;
}

export interface FindPanelPosition {
  x: number;
  y: number;
}

export type FindDirection = 'down' | 'up';

export interface TerminalFindPanelProps {
  term: string;
  direction: FindDirection;
  caseSensitive: boolean;
  regex: boolean;
  error: string | null;
  position: FindPanelPosition;
  onPositionChange(position: FindPanelPosition): void;
  onTermChange(value: string): void;
  onDirectionChange(value: FindDirection): void;
  onCaseSensitiveChange(value: boolean): void;
  onRegexChange(value: boolean): void;
  onFind(direction: FindDirection): void;
  onClose(): void;
}

const DARK_COLORS: FindDecorationColors = {
  matchBackground: '#5c4a12',
  activeMatchBackground: '#a3740a',
};

const LIGHT_COLORS: FindDecorationColors = {
  matchBackground: '#ffe9a0',
  activeMatchBackground: '#ffc247',
};

const EDGE_GAP = 8;

/** 按终端背景明暗选高亮色；解析失败按深色主题处理。 */
export function findDecorationColors(background: string): FindDecorationColors {
  const match = /^#([0-9a-fA-F]{6})$/.exec(background);
  if (!match) return DARK_COLORS;
  const value = Number.parseInt(match[1], 16);
  const r = (value >> 16) & 0xff;
  const g = (value >> 8) & 0xff;
  const b = value & 0xff;
  const luminance = (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255;
  return luminance > 0.5 ? LIGHT_COLORS : DARK_COLORS;
}

/** 把面板收进视口，并留出边缘空隙。 */
export function clampFindPosition(
  x: number,
  y: number,
  width: number,
  height: number,
  viewportWidth: number,
  viewportHeight: number,
  gap = EDGE_GAP,
): FindPanelPosition {
  const maxX = Math.max(gap, viewportWidth - width - gap);
  const maxY = Math.max(gap, viewportHeight - height - gap);
  return {
    x: Math.min(Math.max(gap, x), maxX),
    y: Math.min(Math.max(gap, y), maxY),
  };
}

/**
 * 终端查找浮层。通过 portal 挂到 body、`position: fixed`，因此不受终端区域
 * `overflow: hidden` 裁切；标题行可拖动，自由放在应用窗口内。
 * 静态文字不可选中，输入框保持可编辑。
 */
export default function TerminalFindPanel({
  term,
  direction,
  caseSensitive,
  regex,
  error,
  position,
  onPositionChange,
  onTermChange,
  onDirectionChange,
  onCaseSensitiveChange,
  onRegexChange,
  onFind,
  onClose,
}: TerminalFindPanelProps) {
  const panelRef = useRef<HTMLDivElement>(null);
  const dragRef = useRef<{ offsetX: number; offsetY: number } | null>(null);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      event.preventDefault();
      event.stopPropagation();
      onClose();
    };
    window.addEventListener('keydown', onKeyDown, true);
    return () => window.removeEventListener('keydown', onKeyDown, true);
  }, [onClose]);

  useEffect(() => {
    const onMouseMove = (event: MouseEvent) => {
      const drag = dragRef.current;
      const node = panelRef.current;
      if (!drag || !node) return;
      // 鼠标在窗口外松开时收不到 mouseup，拖拽会粘住；下一次移动的按键状态就是兜底。
      if (event.buttons === 0) {
        dragRef.current = null;
        return;
      }
      onPositionChange(
        clampFindPosition(
          event.clientX - drag.offsetX,
          event.clientY - drag.offsetY,
          node.offsetWidth,
          node.offsetHeight,
          window.innerWidth,
          window.innerHeight,
        ),
      );
    };
    const onMouseUp = () => {
      dragRef.current = null;
    };
    window.addEventListener('mousemove', onMouseMove);
    window.addEventListener('mouseup', onMouseUp);
    window.addEventListener('blur', onMouseUp);
    return () => {
      window.removeEventListener('mousemove', onMouseMove);
      window.removeEventListener('mouseup', onMouseUp);
      window.removeEventListener('blur', onMouseUp);
    };
  }, [onPositionChange]);

  useEffect(() => {
    const onResize = () => {
      const node = panelRef.current;
      if (!node) return;
      onPositionChange(
        clampFindPosition(
          position.x,
          position.y,
          node.offsetWidth,
          node.offsetHeight,
          window.innerWidth,
          window.innerHeight,
        ),
      );
    };
    window.addEventListener('resize', onResize);
    return () => window.removeEventListener('resize', onResize);
  }, [position.x, position.y, onPositionChange]);

  const handleDragStart = (event: React.MouseEvent<HTMLDivElement>) => {
    if (event.button !== 0) return;
    const node = panelRef.current;
    if (!node) return;
    const rect = node.getBoundingClientRect();
    dragRef.current = {
      offsetX: event.clientX - rect.left,
      offsetY: event.clientY - rect.top,
    };
    event.preventDefault();
  };

  const reverse = direction === 'down' ? 'up' : 'down';

  return createPortal(
    <div
      ref={panelRef}
      role="dialog"
      aria-label="查找"
      className="fixed z-20 w-80 select-none rounded-xl surface-glass border border-edge-subtle shadow-2xl p-3"
      style={{ left: position.x, top: position.y }}
    >
      <div
        data-find-drag-handle
        onMouseDown={handleDragStart}
        className="mb-2 flex items-center justify-between cursor-move"
      >
        <h2 className="text-body font-medium text-fg">查找</h2>
        <button
          type="button"
          aria-label="关闭"
          onMouseDown={(event) => event.stopPropagation()}
          onClick={onClose}
          className="text-lg leading-none text-fg-secondary hover:text-fg focus-ring rounded"
        >
          ×
        </button>
      </div>

      <input
        aria-label="查找内容"
        autoFocus
        value={term}
        onChange={(event) => onTermChange(event.target.value)}
        onKeyDown={(event) => {
          if (event.key !== 'Enter') return;
          event.preventDefault();
          onFind(event.shiftKey ? reverse : direction);
        }}
        className="field w-full h-8 rounded-lg px-2.5 text-body text-fg select-text"
        style={{ userSelect: 'text' }}
      />
      {error && <p className="mt-1.5 text-meta text-red-400">{error}</p>}

      <div className="mt-3 flex gap-6">
        <fieldset>
          <legend className="mb-1 text-meta text-fg-secondary">方向</legend>
          <label className="flex items-center gap-1.5 text-body text-fg">
            <input
              type="radio"
              name="terminal-find-direction"
              checked={direction === 'down'}
              onChange={() => onDirectionChange('down')}
              className="accent-indigo-500"
            />
            向下
          </label>
          <label className="flex items-center gap-1.5 text-body text-fg">
            <input
              type="radio"
              name="terminal-find-direction"
              checked={direction === 'up'}
              onChange={() => onDirectionChange('up')}
              className="accent-indigo-500"
            />
            向上
          </label>
        </fieldset>

        <fieldset>
          <legend className="mb-1 text-meta text-fg-secondary">选项</legend>
          <label className="flex items-center gap-1.5 text-body text-fg">
            <input
              type="checkbox"
              checked={caseSensitive}
              onChange={(event) => onCaseSensitiveChange(event.target.checked)}
              className="accent-indigo-500"
            />
            区分大小写
          </label>
          <label className="flex items-center gap-1.5 text-body text-fg">
            <input
              type="checkbox"
              checked={regex}
              onChange={(event) => onRegexChange(event.target.checked)}
              className="accent-indigo-500"
            />
            正则表达式
          </label>
        </fieldset>
      </div>

      <div className="mt-3 flex justify-end gap-2">
        <Button size="sm" disabled={term.trim() === ''} onClick={() => onFind(direction)}>
          查找下一个
        </Button>
        <Button size="sm" variant="secondary" onClick={onClose}>
          取消
        </Button>
      </div>
    </div>,
    document.body,
  );
}
