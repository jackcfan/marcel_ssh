import ContextMenu, { type ContextMenuItem } from '@/components/ui/ContextMenu';
import type { TerminalContextMenuRequest } from './TerminalInstanceManager';
import type { TerminalLogState } from './terminalSessionLog';

export interface TerminalContextMenuProps {
  request: TerminalContextMenuRequest;
  logState: TerminalLogState;
  onClose(): void;
  onCopy(): void;
  onPaste(): void;
  onSelectAll(): void;
  onSelectScreen(): void;
  onFind(): void;
  onSendBreak(): void;
  onClearScreen(): void;
  onLogStart(): void;
  onLogStop(): void;
  onLogPause(): void;
  onLogResume(): void;
  onOpenLogFolder(): void;
}

const separator = (): ContextMenuItem => ({ label: '', onClick: () => {}, divider: true });

/** 终端右键菜单。日志子项的禁用态由右击瞬间的日志状态快照决定。 */
export default function TerminalContextMenu({
  request,
  logState,
  onClose,
  onCopy,
  onPaste,
  onSelectAll,
  onSelectScreen,
  onFind,
  onSendBreak,
  onClearScreen,
  onLogStart,
  onLogStop,
  onLogPause,
  onLogResume,
  onOpenLogFolder,
}: TerminalContextMenuProps) {
  const items: ContextMenuItem[] = [
    {
      label: '日志',
      onClick: () => {},
      children: [
        { label: '启动', disabled: logState.status !== 'idle', onClick: onLogStart },
        { label: '停止', disabled: logState.status === 'idle', onClick: onLogStop },
        { label: '暂停', disabled: logState.status !== 'logging', onClick: onLogPause },
        { label: '继续', disabled: logState.status !== 'paused', onClick: onLogResume },
        separator(),
        { label: '打开日志文件夹', disabled: logState.path === null, onClick: onOpenLogFolder },
      ],
    },
    separator(),
    { label: '复制', disabled: !request.hasSelection, onClick: onCopy },
    { label: '粘贴', shortcut: 'Shift+Insert', onClick: onPaste },
    separator(),
    { label: '全选', onClick: onSelectAll },
    { label: '选择屏幕', onClick: onSelectScreen },
    { label: '查找', onClick: onFind },
    separator(),
    { label: '发送 Break', onClick: onSendBreak },
    { label: '清屏', onClick: onClearScreen },
  ];

  // 实色底：菜单下面是持续重绘的 xterm WebGL canvas，玻璃底的 backdrop 会被反复
  // 重采样，WebView2 局部重绘时丢掉菜单项的悬停高亮（高亮一闪就消失）。
  return <ContextMenu x={request.x} y={request.y} material="solid" items={items} onClose={onClose} />;
}
