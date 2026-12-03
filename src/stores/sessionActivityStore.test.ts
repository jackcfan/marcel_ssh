import { beforeEach, describe, expect, it } from 'vitest';
import { useSessionActivityStore } from './sessionActivityStore';

beforeEach(() => {
  useSessionActivityStore.setState({ unreadSessionIds: {} });
});

describe('sessionActivityStore', () => {
  it('标记未读，重复标记不改变状态对象', () => {
    const store = useSessionActivityStore.getState();
    store.markUnread('s1');

    const first = useSessionActivityStore.getState().unreadSessionIds;
    store.markUnread('s1');

    expect(first).toEqual({ s1: true });
    expect(useSessionActivityStore.getState().unreadSessionIds).toBe(first);
  });

  it('清除未读；未标记的会话清除时不改状态', () => {
    const store = useSessionActivityStore.getState();
    store.markUnread('s1');
    store.markUnread('s2');

    store.clearUnread('s1');
    expect(useSessionActivityStore.getState().unreadSessionIds).toEqual({
      s2: true,
    });

    const before = useSessionActivityStore.getState().unreadSessionIds;
    store.clearUnread('missing');
    expect(useSessionActivityStore.getState().unreadSessionIds).toBe(before);
  });
});
