import { useRef, useState, type MouseEvent } from 'react';
import { useSessionStore } from '@/stores/sessionStore';
import { useConnectionStore } from '@/stores/connectionStore';
import { useTaskStore } from '@/stores/taskStore';
import { getSessionAgentStatus } from '@/stores/agentStatusSelectors';
import { AgentStatusIndicator } from '@/components/agent/AgentStatusIndicator';
import { useSessionLifecycle } from '@/hooks/useSessionLifecycle';
import { useTabDragReorder } from './useTabDragReorder';
import { useHostKeyMismatch } from '@/hooks/useHostKeyMismatch';
import { useConnectWithPassword } from '@/hooks/useConnectWithPassword';
import { usePrivacyMode } from '@/hooks/usePrivacyMode';
import { asHostKeyMismatch, getErrorMessage, parseAppError } from '@/lib/errors';
import { isPasswordRejected } from '@/lib/privateKey';
import { recoverConnectionAuth } from '@/lib/connectionAuth';
import { createConnectFlow } from '@/lib/connectFlow';
import StatusDot from '@/components/connection/StatusDot';
import ContextMenu from '@/components/ui/ContextMenu';
import { RefreshCw, X } from 'lucide-react';
import RemotePlatformBadge from '@/components/connection/RemotePlatformBadge';
import { orderedSessions } from '@/lib/sessionOrder';
import type { SavedConnection } from '@/lib/types';

export default function TabBar() {
  const sessions = useSessionStore((s) => s.sessions);
  const tabOrder = useSessionStore((s) => s.tabOrder);
  const activeSessionId = useSessionStore((s) => s.activeSessionId);
  const setActiveSession = useSessionStore((s) => s.setActiveSession);
  const renameSession = useSessionStore((s) => s.renameSession);
  const moveSession = useSessionStore((s) => s.moveSession);
  const disconnect = useSessionStore((s) => s.disconnect);
  const reconnect = useSessionStore((s) => s.reconnect);
  const connect = useSessionStore((s) => s.connect);
  const connectWithSavedPassword = useSessionStore(
    (s) => s.connectWithSavedPassword,
  );
  const connectWithSavedPassphrase = useSessionStore(
    (s) => s.connectWithSavedPassphrase,
  );
  const connectBastion = useSessionStore((s) => s.connectBastion);
  const connections = useConnectionStore((s) => s.connections);
  const tasks = useTaskStore((s) => s.tasks);
  const unreadCompletedConversations = useTaskStore(
    (s) => s.unreadCompletedConversations,
  );
  const { onDisconnected, onConnected } = useSessionLifecycle();
  const mismatch = useHostKeyMismatch();
  const privacyMode = usePrivacyMode();
  const { prompt: promptPassword, Prompt: PasswordPromptEl } =
    useConnectWithPassword();
  /**
   * 重连本身留下的提示（无法就地补救时才有值）。
   *
   * 标签栏没有别的报错面：失败详情由 sessionStore 打进那条会话的终端横幅，但用户
   * 点「重连」时看的往往是另一条标签，横幅在别处。这里补一条最轻的、与连接列表
   * 同款的红条，只装"你下一步该去哪"。
   */
  const [reconnectNotice, setReconnectNotice] = useState<string | null>(null);
  const [contextMenu, setContextMenu] = useState<{
    x: number;
    y: number;
    sessionId: string;
  } | null>(null);
  const [renamingId, setRenamingId] = useState<string | null>(null);
  const [renameDraft, setRenameDraft] = useState('');
  const renameCancelledRef = useRef(false);
  const renameDoneRef = useRef(false);

  // 双击标签复制连接：走与连接列表相同的判定树（已存凭据、堡垒机 OTP、主机密钥）。
  const { handleConnect } = createConnectFlow({
    connect,
    connectWithSavedPassword,
    connectWithSavedPassphrase,
    connectBastion,
    promptPassword,
    promptMismatch: mismatch.prompt,
    onSessionEstablished: (connId, sessionId) => {
      if (connId) void onConnected(connId, sessionId);
    },
    setLocalError: setReconnectNotice,
    privacyMode,
    beforeAttempt: () => {},
    beforeSessionConnect: async () => {},
    afterAttempt: () => {},
    reportFailure: (err, site) => {
      switch (site) {
        case 'doConnect':
        case 'savedPasswordRetry':
        case 'savedPassphraseRetry':
          console.error('连接失败:', err);
          return;
        case 'savedPassword':
        case 'savedPassphrase':
        case 'keyConnect':
          console.warn('连接失败:', err);
          return;
        default:
          console.warn('检查已保存凭据失败:', err);
      }
    },
    onDebugConnect: () => {},
  });

  const sessionList = orderedSessions(sessions, tabOrder);
  const scrollerRef = useRef<HTMLDivElement>(null);
  const drag = useTabDragReorder({
    scrollerRef,
    ids: sessionList.map((session) => session.id),
    disabled: renamingId !== null,
    onReorder: moveSession,
  });

  if (sessionList.length === 0) {
    return null;
  }

  const baseLabelOf = (session: (typeof sessionList)[number]) => {
    const saved = session.configId ? connections.find((c) => c.id === session.configId) : null;
    return saved?.name || session.connectionId || '未命名';
  };

  /** 这条会话对应的已保存连接；拿不到就没法就地补密码（记录被删 / 列表还没载入）。 */
  const savedConnectionOf = (sessionId: string): SavedConnection | undefined => {
    const configId = sessionList.find((s) => s.id === sessionId)?.configId;
    return configId ? connections.find((c) => c.id === configId) : undefined;
  };

  const labelCounts: Record<string, number> = {};
  for (const s of sessionList) {
    const l = baseLabelOf(s);
    labelCounts[l] = (labelCounts[l] || 0) + 1;
  }

  const dupSeen: Record<string, number> = {};
  const dupIndex: Record<string, number> = {};
  sessionList
    .slice()
    .sort((a, b) => a.createdAt.localeCompare(b.createdAt))
    .forEach((s) => {
      const l = baseLabelOf(s);
      if (labelCounts[l] > 1) {
        const idx = dupSeen[l] || 0;
        dupSeen[l] = idx + 1;
        dupIndex[s.id] = idx;
      }
    });

  /** 标签当前显示名：自定义标题优先，否则是带同名编号的默认名。 */
  const labelOf = (session: (typeof sessionList)[number]) => {
    const base = baseLabelOf(session);
    const defaultLabel =
      labelCounts[base] > 1 ? `${base}:${dupIndex[session.id]}` : base;
    return session.title?.trim() || defaultLabel;
  };

  const commitRename = () => {
    if (renameCancelledRef.current || renameDoneRef.current || !renamingId) return;
    renameDoneRef.current = true;
    const next = renameDraft.trim();
    renameSession(renamingId, next ? next : null);
    setRenamingId(null);
    setRenameDraft('');
  };

  const cancelRename = () => {
    renameCancelledRef.current = true;
    setRenamingId(null);
    setRenameDraft('');
  };

  /**
   * 重连（含主机密钥确认后的重试）。失败一律回到这里处理，两条路共用同一套判据。
   */
  const runReconnect = (sessionId: string, trust = false): Promise<void> => {
    setReconnectNotice(null);
    return reconnect(sessionId, trust).catch((err) => {
      const m = asHostKeyMismatch(parseAppError(err));
      if (m) {
        mismatch.prompt({
          data: m,
          onTrust: () => runReconnect(sessionId, true),
        });
        return;
      }
      const saved = savedConnectionOf(sessionId);
      if (saved && recoverConnectionAuth({
        error: err, connection: saved, privacyMode, prompt: promptPassword,
        retry: () => runReconnect(sessionId, trust),
        onSaveError: (saveErr) => setReconnectNotice(
          `新密码没能保存到本设备（${getErrorMessage(saveErr)}），请到连接列表里重新设置后重连。`,
        ),
      })) return;
      console.error('重连失败:', err);
      if (isPasswordRejected(err)) {
        // 凭据被拒，但拿不到这条连接的记录（已被删除 / 列表还没载入）→ 就地补不了，
        // 只能把去处说清楚。
        setReconnectNotice(
          `重连失败：${getErrorMessage(err)}。到连接列表里重新设置密码或检查私钥，然后重试。`,
        );
      }
    });
  };

  const handleReconnect = (sessionId: string, e: MouseEvent) => {
    e.stopPropagation();
    runReconnect(sessionId);
  };

  return (
    <>
      {reconnectNotice && (
        <div
          role="alert"
          className="flex items-start justify-between gap-2 border-b border-red-900/50 bg-red-950/40 px-3 py-1.5 text-meta leading-relaxed text-red-300"
        >
          <span>{reconnectNotice}</span>
          <button
            type="button"
            onClick={() => setReconnectNotice(null)}
            className="shrink-0 text-red-400/70 hover:text-red-200"
            aria-label="关闭提示"
          >
            &times;
          </button>
        </div>
      )}
      {/* 顶部条不再用下沉黑底：与 Agent 面板头部同为 surface，靠同一条
          border-b 收口，两栏在顶部连成一条。h-8 与 AgentPanelHeader 同高，
          标签 h-7 居中，底缘对齐。 */}
      <div
        ref={scrollerRef}
        className="flex h-8 items-center bg-surface overflow-x-auto border-b border-edge-subtle px-1"
      >
        <div className="flex items-center gap-0.5">
          {sessionList.map((session) => {
            const isActive = session.id === activeSessionId;
            const label = labelOf(session);
            const isDragging = drag.dragId === session.id;
            const shift = isDragging ? 0 : drag.shiftOf(session.id);
            const tags = (savedConnectionOf(session.id)?.tags ?? [])
              .map((tag) => tag.trim())
              .filter(Boolean);
            const canReconnect =
              (session.status === 'disconnected' || session.status === 'error') &&
              Boolean(session.configId);
            const showReconnectHint =
              session.status === 'disconnected' || session.status === 'error';

            return (
              <div
                key={session.id}
                data-tab-id={session.id}
                title={tags.length > 0 ? tags.join('、') : undefined}
                onClick={() => {
                  if (drag.shouldSuppressClick()) return;
                  if (renamingId === session.id) return;
                  setActiveSession(session.id);
                }}
                onContextMenu={(e) => {
                  e.preventDefault();
                  e.stopPropagation();
                  setActiveSession(session.id);
                  setContextMenu({
                    x: e.clientX,
                    y: e.clientY,
                    sessionId: session.id,
                  });
                }}
                onDoubleClick={(e) => {
                  if (drag.shouldSuppressClick()) return;
                  if ((e.target as HTMLElement).closest('button, input')) return;
                  if (session.status !== 'connected') return;
                  const saved = savedConnectionOf(session.id);
                  if (!saved) return;
                  void handleConnect(saved);
                }}
                onPointerDown={(e) => drag.onTabPointerDown(e, session.id)}
                style={
                  isDragging
                    ? { transform: `translateX(${drag.dragDx}px)`, zIndex: 10 }
                    : shift !== 0
                      ? { transform: `translateX(${shift}px)` }
                      : undefined
                }
                className={`
                  group flex h-7 items-center gap-2 px-3 text-body select-none
                  rounded-lg min-w-0 max-w-[180px]
                  transition-colors
                  ${isDragging ? 'cursor-grabbing' : 'cursor-pointer'}
                  ${drag.dragId && !isDragging ? 'transition-transform duration-150' : ''}
                  ${
                    isActive
                      ? 'bg-fill text-fg'
                      : 'text-fg-secondary hover:bg-fill-soft hover:text-fg'
                  }
                `}
              >
                {/* Status dot */}
                <StatusDot status={session.status} />
                {/* Label */}
                {renamingId === session.id ? (
                  <input
                    aria-label="重命名标签页"
                    value={renameDraft}
                    autoFocus
                    onFocus={(e) => e.currentTarget.select()}
                    onChange={(e) => setRenameDraft(e.target.value)}
                    onBlur={commitRename}
                    onKeyDown={(e) => {
                      if (e.key === 'Enter') commitRename();
                      else if (e.key === 'Escape') cancelRename();
                      e.stopPropagation();
                    }}
                    onClick={(e) => e.stopPropagation()}
                    onMouseDown={(e) => e.stopPropagation()}
                    className="min-w-0 flex-1 select-text bg-transparent text-body text-fg outline-none"
                  />
                ) : (
                  <span className="truncate flex-1">{label}</span>
                )}

                <RemotePlatformBadge
                  compact
                  platform={
                    session.remotePlatform ??
                    savedConnectionOf(session.id)?.remotePlatform
                  }
                />

                {/* Agent Activity Status (OpenCode style Spinner / Amber dot / Emerald dot) */}
                <AgentStatusIndicator
                  status={getSessionAgentStatus(
                    session.id,
                    tasks,
                    unreadCompletedConversations,
                  )}
                  size="xs"
                  showTooltip
                />

                {/* Reconnect on disconnected/error */}
                {showReconnectHint && (
                  <button
                    type="button"
                    onClick={(e) => {
                      if (!canReconnect) {
                        e.stopPropagation();
                        return;
                      }
                      handleReconnect(session.id, e);
                    }}
                    disabled={!canReconnect || session.status === 'connecting'}
                    className={`
                      h-5 w-5 inline-flex items-center justify-center rounded-md flex-shrink-0
                      transition-colors pressable focus-ring
                      ${
                        canReconnect
                          ? 'text-fg-secondary hover:bg-state-mid hover:text-emerald-400'
                          : 'text-fg-disabled cursor-not-allowed'
                      }
                    `}
                    title={
                      canReconnect
                        ? '重新连接'
                        : '临时连接无法自动重连，请去侧边栏重新连接'
                    }
                  >
                    <RefreshCw size={14} strokeWidth={1.5} />
                  </button>
                )}

                {/* Close button */}
                <button
                  type="button"
                  onClick={(e) => {
                    e.stopPropagation();
                    const configId = session.configId;
                    const sid = session.id;
                    disconnect(sid).then(() => {
                      if (configId) {
                        onDisconnected(configId, sid);
                      }
                    });
                  }}
                  className="
                    opacity-0 group-hover:opacity-100 focus-visible:opacity-100
                    h-5 w-5 inline-flex items-center justify-center rounded-md hover:bg-state-mid text-fg-tertiary hover:text-fg
                    transition-opacity flex-shrink-0 pressable focus-ring
                  "
                  title="关闭会话"
                >
                  <X size={14} strokeWidth={1.5} />
                </button>
              </div>
            );
          })}
        </div>
      </div>
      {contextMenu && (
        <ContextMenu
          x={contextMenu.x}
          y={contextMenu.y}
          items={[
            {
              label: '重命名',
              onClick: () => {
                const session = sessionList.find(
                  (s) => s.id === contextMenu.sessionId,
                );
                if (!session) return;
                renameCancelledRef.current = false;
                renameDoneRef.current = false;
                setRenameDraft(labelOf(session));
                setRenamingId(session.id);
              },
            },
          ]}
          onClose={() => setContextMenu(null)}
        />
      )}
      {mismatch.Modal}
      {PasswordPromptEl}
    </>
  );
}
