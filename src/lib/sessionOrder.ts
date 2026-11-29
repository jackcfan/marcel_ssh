import type { Session } from './types';

/**
 * 标签栏的渲染顺序：先按显式的 tabOrder，再把 tabOrder 里没有的会话
 * 按对象键顺序补到末尾。顺序表因此永远不会让会话从界面上消失。
 */
export function orderedSessions(
  sessions: Record<string, Session>,
  tabOrder: string[],
): Session[] {
  const result: Session[] = [];
  const seen = new Set<string>();
  for (const id of tabOrder) {
    const session = sessions[id];
    if (!session || seen.has(id)) continue;
    result.push(session);
    seen.add(id);
  }
  for (const session of Object.values(sessions)) {
    if (seen.has(session.id)) continue;
    result.push(session);
    seen.add(session.id);
  }
  return result;
}
