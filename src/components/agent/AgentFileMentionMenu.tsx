import type { SftpFileEntry } from '@/lib/types';
import { useAnimatedPresence } from '@/hooks/useAnimatedPresence';

/**
 * 智能助手输入框的 `@` 路径候选面板。
 *
 * 纯展示组件：候选项的获取、过滤、排序和高亮索引都由上游维护。
 * 输入框内的键盘交互（↑ / ↓ / Tab / Enter / Esc）由宿主读取 activeIndex 转发，
 * 本组件只负责渲染与鼠标 hover / 点击回调。
 */
export interface AgentFileMentionMenuProps {
  open: boolean;
  dir: string | null;
  entries: SftpFileEntry[];
  activeIndex: number;
  error: string | null;
  onHover: (index: number) => void;
  onPick: (index: number) => void;
}

export default function AgentFileMentionMenu({
  open,
  dir,
  entries,
  activeIndex,
  error,
  onHover,
  onPick,
}: AgentFileMentionMenuProps): JSX.Element | null {
  const presence = useAnimatedPresence(open);

  if (!presence.mounted) return null;

  return (
    <div
      data-testid="agent-file-mention"
      className={`absolute bottom-full left-0 mb-2 w-80 max-w-[min(24rem,calc(100vw-2rem))] z-50 overflow-hidden origin-bottom-left rounded-xl surface-glass ${
        presence.phase === 'exit' ? 'animate-slide-down-out' : 'animate-slide-up'
      }`}
      style={{ transformOrigin: 'bottom left' }}
      onAnimationEnd={presence.onAnimationEnd}
    >
      <div className="px-3 pt-2.5 pb-1 text-caption text-fg-tertiary">
        目录 {dir ?? '/'}
      </div>
      <div role="listbox" className="max-h-72 overflow-y-auto overscroll-contain p-1">
        {error ? (
          <div className="px-3 py-3 text-meta text-fg-tertiary">{error}</div>
        ) : entries.length === 0 ? (
          <div className="px-3 py-3 text-meta text-fg-tertiary">可继续输入完整路径</div>
        ) : (
          entries.map((entry, index) => (
            <div
              key={`${entry.name}-${index}`}
              data-testid="agent-file-mention-item"
              role="option"
              aria-selected={index === activeIndex}
              onMouseEnter={() => onHover(index)}
              onClick={() => onPick(index)}
              className={`cursor-pointer rounded-lg px-3 py-2 text-read text-fg transition-colors duration-120 ${
                index === activeIndex ? 'bg-fill' : ''
              }`}
            >
              <span className="truncate" title={entry.name}>
                {entry.name}
                {entry.is_dir ? '/' : ''}
              </span>
            </div>
          ))
        )}
      </div>
    </div>
  );
}
