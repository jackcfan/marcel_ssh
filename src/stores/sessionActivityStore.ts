import { create } from 'zustand';

interface SessionActivityState {
  /** 有后台新输出、尚未被查看的会话。值恒为 true，删键即已读。 */
  unreadSessionIds: Record<string, true>;
  markUnread: (sessionId: string) => void;
  clearUnread: (sessionId: string) => void;
}

/**
 * 会话「有新输出」标记。独立于 sessionStore 是为了打破循环依赖：
 * sessionStore 已经 import TerminalInstanceManager，而管理器需要反向写入这个标记。
 */
export const useSessionActivityStore = create<SessionActivityState>((set, get) => ({
  unreadSessionIds: {},

  markUnread: (sessionId) => {
    if (get().unreadSessionIds[sessionId]) return;
    set((state) => ({
      unreadSessionIds: { ...state.unreadSessionIds, [sessionId]: true },
    }));
  },

  clearUnread: (sessionId) => {
    if (!get().unreadSessionIds[sessionId]) return;
    set((state) => {
      const unreadSessionIds = { ...state.unreadSessionIds };
      delete unreadSessionIds[sessionId];
      return { unreadSessionIds };
    });
  },
}));
