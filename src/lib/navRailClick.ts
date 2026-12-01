import type { ViewProvider } from './types';

export type NavRailClickAction =
  | { kind: 'toggle-sidebar' }
  | { kind: 'switch'; openSidebar: boolean }
  | { kind: 'none' };

/**
 * 点击 NavRail 项时的决定：只有挂在侧栏且非独占的视图才涉及左侧栏。
 * 点当前项 = 翻转侧栏；点其它项 = 切视图（侧栏收起时顺带展开）。
 */
export function resolveNavRailClick(params: {
  id: string;
  activeId: string;
  sidebarOpen: boolean;
  provider: ViewProvider | undefined;
}): NavRailClickAction {
  const { id, activeId, sidebarOpen, provider } = params;
  const isSidebarView = provider?.mount === 'sidebar' && !provider.exclusive;
  if (id === activeId) {
    return isSidebarView ? { kind: 'toggle-sidebar' } : { kind: 'none' };
  }
  return { kind: 'switch', openSidebar: isSidebarView && !sidebarOpen };
}
