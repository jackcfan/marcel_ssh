import { beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('@/components/terminal/TerminalInstanceManager', () => ({
  terminalInstanceManager: {
    prepareReconnect: vi.fn(),
    onReconnected: vi.fn(),
    showDisconnectBanner: vi.fn(),
    setStdinEnabled: vi.fn(),
  },
}));

import { useSessionStore } from '@/stores/sessionStore';
import { useSessionActivityStore } from '@/stores/sessionActivityStore';
import { terminalInstanceManager } from '@/components/terminal/TerminalInstanceManager';
import * as tauri from '@/lib/tauri';
import type { ConnectionConfig, Session } from '@/lib/types';

const { sshConnect, connectWithSavedPassword, connectWithSavedPassphrase } =
  vi.hoisted(() => ({
    sshConnect: vi.fn(),
    connectWithSavedPassword: vi.fn(),
    connectWithSavedPassphrase: vi.fn(),
  }));

vi.mock('@/lib/tauri', () => ({
  sshConnect,
  connectWithSavedPassword,
  connectWithSavedPassphrase,
  sshDisconnect: vi.fn(),
  detectRemoteOs: vi.fn().mockResolvedValue('linux'),
  forgetRemoteOs: vi.fn(),
  // 连接成功后会拉一次会话快照做对齐，成功路径需要它
  sshListSessions: vi.fn().mockResolvedValue([]),
}));

vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn(),
}));

function makeConfig(): ConnectionConfig {
  return {
    host: 'example.test',
    port: 22,
    username: 'root',
    authMethod: { type: 'Password', password: 'secret' },
  };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((res) => {
    resolve = res;
  });
  return { promise, resolve };
}

describe('sessionStore', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    useSessionStore.setState({
      sessions: {},
      activeSessionId: null,
      tabOrder: [],
    });
    useSessionActivityStore.setState({ unreadSessionIds: {} });
  });

  it('切到会话时清掉它的未读标记', () => {
    useSessionActivityStore.getState().markUnread('s1');

    useSessionStore.getState().setActiveSession('s1');

    expect(useSessionActivityStore.getState().unreadSessionIds).toEqual({});
  });

  it('关闭会话时清掉未读标记', async () => {
    const session: Session = {
      id: 's1',
      connectionId: 'root@example.test:22',
      status: 'connected',
      createdAt: '2026-01-01T00:00:00Z',
    };
    useSessionStore.setState({
      sessions: { s1: session },
      activeSessionId: 's1',
      tabOrder: ['s1'],
    });
    useSessionActivityStore.getState().markUnread('s1');

    await useSessionStore.getState().disconnect('s1');

    expect(useSessionActivityStore.getState().unreadSessionIds).toEqual({});
  });

  it('keeps failed quick connection visible with its error message', async () => {
    sshConnect.mockRejectedValueOnce('连接失败: connection refused');

    await expect(useSessionStore.getState().connect(makeConfig())).rejects.toBe(
      '连接失败: connection refused',
    );

    const { activeSessionId, sessions } = useSessionStore.getState();
    expect(activeSessionId).toBeTruthy();
    expect(sessions[activeSessionId!]).toMatchObject({
      connectionId: 'root@example.test:22',
      status: 'error',
      errorMessage: '连接失败: connection refused',
    });
  });

  it('creates and reuses the local debug server session without SSH', () => {
    const first = useSessionStore.getState().connectDebugServer();
    const stateAfterFirst = useSessionStore.getState();

    expect(first).toMatch(/^debug-session:/);
    expect(stateAfterFirst.sessions[first]).toMatchObject({
      connectionId: 'msfakeserver',
      configId: 'debug:msfakeserver',
      status: 'connected',
    });

    const second = useSessionStore.getState().connectDebugServer();
    expect(second).toBe(first);
    expect(Object.keys(useSessionStore.getState().sessions)).toEqual([first]);
    expect(sshConnect).not.toHaveBeenCalled();
  });

  it('keeps failed saved-password connection visible with its error message', async () => {
    connectWithSavedPassword.mockRejectedValueOnce(new Error('认证失败：用户名或密码/密钥错误'));

    await expect(
      useSessionStore.getState().connectWithSavedPassword('conn-1', 'root@example.test:22'),
    ).rejects.toThrow('认证失败：用户名或密码/密钥错误');

    const { activeSessionId, sessions } = useSessionStore.getState();
    expect(activeSessionId).toBeTruthy();
    expect(sessions[activeSessionId!]).toMatchObject({
      connectionId: 'root@example.test:22',
      status: 'error',
      errorMessage: '认证失败：用户名或密码/密钥错误',
      configId: 'conn-1',
    });
  });

  describe('失败后重试不再攒出一摞同名标签', () => {
    it('重试同一条连接时复用那条失败会话，只留一个标签', async () => {
      sshConnect
        .mockRejectedValueOnce('第一次失败')
        .mockRejectedValueOnce('第二次失败');

      const config = { ...makeConfig(), connectionId: 'conn-1' };
      await expect(useSessionStore.getState().connect(config)).rejects.toBe(
        '第一次失败',
      );
      const firstId = useSessionStore.getState().activeSessionId;

      await expect(useSessionStore.getState().connect(config)).rejects.toBe(
        '第二次失败',
      );
      const { sessions, activeSessionId } = useSessionStore.getState();

      expect(Object.keys(sessions)).toHaveLength(1);
      expect(activeSessionId).toBe(firstId);
      // 复用槽位也要把新的失败原因带上，否则用户看到的是上一次的原因
      expect(sessions[firstId!].errorMessage).toBe('第二次失败');
    });

    it('复用失败槽位时清掉"横幅已显示"标记（否则第二次失败在终端里什么都不显示）', async () => {
      sshConnect.mockRejectedValue('失败');
      const config = { ...makeConfig(), connectionId: 'conn-1' };

      await expect(useSessionStore.getState().connect(config)).rejects.toBe('失败');
      const firstId = useSessionStore.getState().activeSessionId;
      await expect(useSessionStore.getState().connect(config)).rejects.toBe('失败');

      // 第一次是新建槽位，第二次才是复用；复用必须触发一次 prepareReconnect
      expect(vi.mocked(terminalInstanceManager.prepareReconnect)).toHaveBeenCalledWith(
        firstId,
      );
    });

    it('不同连接的失败各自留一个标签，不会互相顶掉', async () => {
      sshConnect.mockRejectedValue('失败');

      await expect(
        useSessionStore.getState().connect({ ...makeConfig(), connectionId: 'conn-1' }),
      ).rejects.toBe('失败');
      await expect(
        useSessionStore.getState().connect({ ...makeConfig(), connectionId: 'conn-2' }),
      ).rejects.toBe('失败');

      const { sessions } = useSessionStore.getState();
      expect(Object.keys(sessions)).toHaveLength(2);
    });

    it('手动保存凭证的连接（拿到密钥密码后重试）同样复用槽位', async () => {
      connectWithSavedPassphrase
        .mockRejectedValueOnce('密码不对')
        .mockRejectedValueOnce('还是不对');

      await expect(
        useSessionStore
          .getState()
          .connectWithSavedPassphrase('conn-9', 'root@example.test:22'),
      ).rejects.toBe('密码不对');
      const firstId = useSessionStore.getState().activeSessionId;

      await expect(
        useSessionStore
          .getState()
          .connectWithSavedPassphrase('conn-9', 'root@example.test:22'),
      ).rejects.toBe('还是不对');

      const { sessions, activeSessionId } = useSessionStore.getState();
      expect(Object.keys(sessions)).toHaveLength(1);
      expect(activeSessionId).toBe(firstId);
    });

    it('连接成功后自动把远端系统写进会话', async () => {
      sshConnect.mockResolvedValueOnce('session-win');
      vi.mocked(tauri.sshListSessions).mockResolvedValueOnce(['session-win']);
      vi.mocked(tauri.detectRemoteOs).mockResolvedValueOnce('windows');

      await useSessionStore.getState().connect({
        ...makeConfig(),
        connectionId: 'conn-win',
      });

      await vi.waitFor(() => {
        expect(useSessionStore.getState().sessions['session-win'].remotePlatform).toBe('windows');
      });
    });

    it('连接成功后失败槽位被正式会话取代（不残留）', async () => {
      sshConnect.mockRejectedValueOnce('先失败');
      const config = { ...makeConfig(), connectionId: 'conn-1' };
      await expect(useSessionStore.getState().connect(config)).rejects.toBe('先失败');

      sshConnect.mockResolvedValueOnce('session-real');
      // 连接成功后会拉一次会话快照做对齐：后端要认得这个新会话
      vi.mocked(tauri.sshListSessions).mockResolvedValueOnce(['session-real']);
      await useSessionStore.getState().connect(config);

      const { sessions, activeSessionId } = useSessionStore.getState();
      expect(Object.keys(sessions)).toEqual(['session-real']);
      expect(activeSessionId).toBe('session-real');
      expect(sessions['session-real'].status).toBe('connected');
    });
  });
});

describe('tabOrder 维护', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    useSessionStore.setState({
      sessions: {},
      activeSessionId: null,
      tabOrder: [],
    });
  });

  it('新会话追加到末尾', async () => {
    sshConnect.mockResolvedValueOnce('session-a');
    vi.mocked(tauri.sshListSessions).mockResolvedValueOnce(['session-a']);

    await useSessionStore.getState().connect({ ...makeConfig(), connectionId: 'conn-a' });

    expect(useSessionStore.getState().tabOrder).toEqual(['session-a']);
  });

  it('临时 id 换成真实 id 时原地替换，不打乱位置', async () => {
    sshConnect.mockResolvedValueOnce('session-a');
    vi.mocked(tauri.sshListSessions).mockResolvedValueOnce(['session-a']);
    await useSessionStore.getState().connect({ ...makeConfig(), connectionId: 'conn-a' });

    const pending = deferred<string>();
    sshConnect.mockReturnValueOnce(pending.promise);
    const connecting = useSessionStore
      .getState()
      .connect({ ...makeConfig(), connectionId: 'conn-b' });
    const tempId = useSessionStore.getState().activeSessionId!;

    // 模拟用户在连接完成前把它拖到最前
    useSessionStore.setState({ tabOrder: [tempId, 'session-a'] });

    vi.mocked(tauri.sshListSessions).mockResolvedValueOnce(['session-b']);
    pending.resolve('session-b');
    await connecting;

    expect(useSessionStore.getState().tabOrder).toEqual(['session-b', 'session-a']);
  });

  it('失败槽位被复用时 tabOrder 不重复追加', async () => {
    sshConnect.mockRejectedValueOnce('第一次失败');
    const config = { ...makeConfig(), connectionId: 'conn-1' };
    await expect(useSessionStore.getState().connect(config)).rejects.toBe('第一次失败');
    expect(useSessionStore.getState().tabOrder).toHaveLength(1);

    sshConnect.mockRejectedValueOnce('第二次失败');
    await expect(useSessionStore.getState().connect(config)).rejects.toBe('第二次失败');
    expect(useSessionStore.getState().tabOrder).toHaveLength(1);
  });

  it('断开连接时从 tabOrder 移除', async () => {
    sshConnect.mockResolvedValueOnce('session-a');
    vi.mocked(tauri.sshListSessions).mockResolvedValueOnce(['session-a']);
    await useSessionStore.getState().connect({ ...makeConfig(), connectionId: 'conn-a' });

    sshConnect.mockResolvedValueOnce('session-b');
    vi.mocked(tauri.sshListSessions).mockResolvedValueOnce(['session-b']);
    await useSessionStore.getState().connect({ ...makeConfig(), connectionId: 'conn-b' });

    await useSessionStore.getState().disconnect('session-a');

    expect(useSessionStore.getState().tabOrder).toEqual(['session-b']);
  });

  it('调试会话也加入 tabOrder', () => {
    const id = useSessionStore.getState().connectDebugServer();
    expect(useSessionStore.getState().tabOrder).toEqual([id]);
  });
});

const sessionOf = (id: string): Session => ({
  id,
  connectionId: id,
  status: 'connected',
  createdAt: '2026-01-01T00:00:00Z',
});

function seedOrder(ids: string[], tabOrder = ids) {
  useSessionStore.setState({
    sessions: Object.fromEntries(ids.map((id) => [id, sessionOf(id)])),
    tabOrder,
    activeSessionId: ids[0] ?? null,
  });
}

describe('moveSession', () => {
  it('把后面的会话往前挪', () => {
    seedOrder(['a', 'b', 'c']);
    useSessionStore.getState().moveSession('c', 'a');
    expect(useSessionStore.getState().tabOrder).toEqual(['c', 'a', 'b']);
  });

  it('把前面的会话往后挪到指定标签之前', () => {
    seedOrder(['a', 'b', 'c']);
    useSessionStore.getState().moveSession('a', 'c');
    expect(useSessionStore.getState().tabOrder).toEqual(['b', 'a', 'c']);
  });

  it('beforeId 为 null 时挪到末尾', () => {
    seedOrder(['a', 'b', 'c']);
    useSessionStore.getState().moveSession('a', null);
    expect(useSessionStore.getState().tabOrder).toEqual(['b', 'c', 'a']);
  });

  it('tabOrder 缺项时先补齐再移动', () => {
    seedOrder(['a', 'b'], ['b']);
    useSessionStore.getState().moveSession('a', 'b');
    expect(useSessionStore.getState().tabOrder).toEqual(['a', 'b']);
  });

  it('未知会话或 beforeId 等于自己时顺序不变', () => {
    seedOrder(['a', 'b']);
    useSessionStore.getState().moveSession('ghost', 'a');
    expect(useSessionStore.getState().tabOrder).toEqual(['a', 'b']);
    useSessionStore.getState().moveSession('a', 'a');
    expect(useSessionStore.getState().tabOrder).toEqual(['a', 'b']);
  });
});

describe('renameSession', () => {
  it('写入 trim 后的自定义标题', () => {
    seedOrder(['a']);
    useSessionStore.getState().renameSession('a', '  迁移机  ');
    expect(useSessionStore.getState().sessions.a.title).toBe('迁移机');
  });

  it('null 或空白清除自定义标题', () => {
    seedOrder(['a']);
    useSessionStore.getState().renameSession('a', '迁移机');
    useSessionStore.getState().renameSession('a', '   ');
    expect(useSessionStore.getState().sessions.a.title).toBeUndefined();
  });
});
