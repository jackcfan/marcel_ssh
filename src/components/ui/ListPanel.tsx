import type { ReactNode } from 'react';
import { Plus } from 'lucide-react';

interface ListPanelProps {
  title: string;
  onAdd?: () => void;
  addButtonTitle?: string;
  /** 加号后面的额外操作按钮（如「展开全部 / 折叠全部」）。 */
  actions?: ReactNode;
  searchQuery: string;
  onSearchChange: (query: string) => void;
  searchPlaceholder?: string;
  status?: ReactNode;
  children: ReactNode;
  /** Forwarded to the root div (e.g. `data-region`). */
  [key: string]: unknown;
}

export default function ListPanel({
  title,
  onAdd,
  addButtonTitle = `新建${title}`,
  actions,
  searchQuery,
  onSearchChange,
  searchPlaceholder = '搜索...',
  status,
  children,
  ...rest
}: ListPanelProps) {
  return (
    <div {...rest} className="flex flex-col h-full">
      {/* Header */}
      <div className="flex items-center justify-between px-3 py-2">
        <h2 className="text-meta font-semibold text-fg-secondary uppercase tracking-wider">
          {title}
        </h2>
        {(onAdd || actions) && (
          <div className="flex items-center gap-0.5">
            {onAdd && (
              <button
                onClick={onAdd}
                className="pressable focus-ring flex h-6 w-6 items-center justify-center rounded-md text-fg-secondary hover:bg-state-soft hover:text-fg"
                title={addButtonTitle}
                aria-label={addButtonTitle}
              >
                <Plus size={16} strokeWidth={1.5} />
              </button>
            )}
            {actions}
          </div>
        )}
      </div>

      {/* Search */}
      <div className="px-2 pb-2">
        <input
          type="text"
          value={searchQuery}
          onChange={(e) => onSearchChange(e.target.value)}
          onKeyDown={(e) => {
            if (e.key !== 'Escape') return;
            // 输入法组合中按 Esc 只是取消候选词，不该连带清掉已输入的内容
            if (e.nativeEvent.isComposing) return;
            // 空框不抢 Esc：没有可清的内容时留给上层（关闭浮层/面板）
            if (!searchQuery) return;
            e.stopPropagation();
            onSearchChange('');
          }}
          placeholder={searchPlaceholder}
          className="w-full h-8 rounded-lg field px-3 text-body text-fg"
        />
      </div>

      {/* Status */}
      {status && (
        <div className="px-3 py-1.5 text-meta text-fg-tertiary">
          {status}
        </div>
      )}

      {/* Content */}
      <div className="flex-1 overflow-y-auto p-2">{children}</div>
    </div>
  );
}
