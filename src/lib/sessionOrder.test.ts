import { describe, expect, it } from 'vitest';
import { orderedSessions } from './sessionOrder';
import type { Session } from './types';

const s = (id: string): Session => ({
  id,
  connectionId: id,
  status: 'connected',
  createdAt: '2026-01-01T00:00:00Z',
});

describe('orderedSessions', () => {
  it('按 tabOrder 排序', () => {
    const sessions = { a: s('a'), b: s('b'), c: s('c') };
    expect(orderedSessions(sessions, ['c', 'a', 'b']).map((x) => x.id)).toEqual([
      'c',
      'a',
      'b',
    ]);
  });

  it('过滤 tabOrder 中已不存在的会话，并把漏掉的会话补到末尾', () => {
    const sessions = { a: s('a'), b: s('b') };
    expect(orderedSessions(sessions, ['ghost', 'b']).map((x) => x.id)).toEqual([
      'b',
      'a',
    ]);
  });

  it('tabOrder 为空时按对象键顺序返回', () => {
    const sessions = { b: s('b'), a: s('a') };
    expect(orderedSessions(sessions, []).map((x) => x.id)).toEqual(['b', 'a']);
  });
});
