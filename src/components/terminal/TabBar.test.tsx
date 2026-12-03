// @vitest-environment jsdom
/**
 * 标签栏「重连」遇到"存的那份密码被服务器拒了"时的处理。
 *
 * 这个场景以前是一条死路：`ssh_reconnect` 每次都从密钥链取回**同一份**密码重放，
 * 用户点多少次「重连」都是同一个结果，界面上却只有一句 console.error——既没有解释，
 * 也没有换一份的入口。这一组钉住就地复问这条路：
 *  1. 认得出「密码被拒」→ 弹密码框，新密码覆盖密钥链里那份错的，再重连一次；
 *  2. 同一个原因码在私钥流程里表示"这把密钥被拒"→ **不许**追问密码；
 *  3. 拿不到连接记录（已被删 / 列表未载入）→ 说清去处，而不是默默失败；
 *  4. 新密码没进密钥链 → 不假装成功再重连一次（重连只会继续重放旧密码）。
 */
import { describe, expect, it, vi, beforeEach, afterEach } from 'vitest';
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import type { SavedConnection, Session } from '@/lib/types';

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

const mocks = vi.hoisted(() => ({
  savePassword: vi.fn(),
  savePassphrase: vi.fn(),
  saveJumpPassword: vi.fn(),
  reconnect: vi.fn(),
  prompt: vi.fn(),
  privacy: false,
  sessions: {} as Record<string, Session>,
  tabOrder: [] as string[],
  activeSessionId: 's1' as string | null,
  connections: [] as SavedConnection[],
  setActiveSession: vi.fn(),
  moveSession: vi.fn(),
  renameSession: vi.fn(),
  connect: vi.fn(),
  connectWithSavedPassword: vi.fn(),
  connectWithSavedPassphrase: vi.fn(),
  connectBastion: vi.fn(),
  hasPassword: vi.fn(),
  onConnected: vi.fn(),
  disconnect: vi.fn(),
}));

vi.mock('@/lib/tauri', () => ({ savePassword: mocks.savePassword, savePassphrase: mocks.savePassphrase, saveJumpPassword: mocks.saveJumpPassword, hasPassword: mocks.hasPassword }));

vi.mock('@/stores/sessionStore', () => ({
  useSessionStore: (selector: (s: Record<string, unknown>) => unknown) =>
    selector({
      sessions: mocks.sessions,
      tabOrder: mocks.tabOrder,
      activeSessionId: mocks.activeSessionId,
      setActiveSession: mocks.setActiveSession,
      disconnect: mocks.disconnect,
      reconnect: mocks.reconnect,
      moveSession: mocks.moveSession,
      renameSession: mocks.renameSession,
      connect: mocks.connect,
      connectWithSavedPassword: mocks.connectWithSavedPassword,
      connectWithSavedPassphrase: mocks.connectWithSavedPassphrase,
      connectBastion: mocks.connectBastion,
    }),
}));

vi.mock('@/stores/connectionStore', () => ({
  useConnectionStore: (selector: (s: Record<string, unknown>) => unknown) =>
    selector({ connections: mocks.connections }),
}));

vi.mock('@/stores/taskStore', () => ({
  useTaskStore: (selector: (s: Record<string, unknown>) => unknown) =>
    selector({ tasks: {}, unreadCompletedConversations: [] }),
}));

vi.mock('@/hooks/useSessionLifecycle', () => ({
  useSessionLifecycle: () => ({
    onDisconnected: vi.fn(),
    onConnected: mocks.onConnected,
  }),
}));

vi.mock('@/hooks/useHostKeyMismatch', () => ({
  useHostKeyMismatch: () => ({ prompt: vi.fn(), Modal: null }),
}));

vi.mock('@/hooks/useConnectWithPassword', () => ({
  useConnectWithPassword: () => ({ prompt: mocks.prompt, dismiss: vi.fn(), Prompt: null }),
}));

vi.mock('@/hooks/usePrivacyMode', () => ({ usePrivacyMode: () => mocks.privacy }));

import TabBar from './TabBar';
import { useSessionActivityStore } from '@/stores/sessionActivityStore';

const PW_CONN: SavedConnection = {
  id: 'c1',
  name: '生产机',
  host: '10.0.0.1',
  port: 22,
  username: 'root',
  authMethod: 'Password',
};

const KEY_CONN: SavedConnection = { ...PW_CONN, id: 'c1', authMethod: 'PrivateKey', keyId: 'k1' };

/** 断开的会话：只有这种状态才出现「重连」按钮。 */
const FAILED_SESSION: Session = {
  id: 's1',
  connectionId: 'root@10.0.0.1:22',
  status: 'error',
  createdAt: '2026-01-01T00:00:00Z',
  configId: 'c1',
};

let container: HTMLDivElement;
let root: Root | null = null;

function render() {
  container = document.createElement('div');
  document.body.appendChild(container);
  const mounted = createRoot(container);
  root = mounted;
  act(() => {
    mounted.render(<TabBar />);
  });
}

/** 后端「服务器拒绝了这份凭据」的唯一线上形态：kind=KeyAuth + data.code。 */
function keyAuthError(code: string, message = '认证失败：用户名或密码错误') {
  return { kind: 'KeyAuth', message, data: { code } };
}

async function clickReconnect() {
  const button = document.querySelector<HTMLButtonElement>('button[title="重新连接"]');
  if (!button) throw new Error('找不到「重连」按钮');
  await act(async () => {
    button.click();
  });
  await act(async () => {});
}

beforeEach(() => {
  vi.clearAllMocks();
  mocks.privacy = false;
  mocks.sessions = { s1: FAILED_SESSION };
  mocks.tabOrder = ['s1'];
  mocks.activeSessionId = 's1';
  mocks.connections = [PW_CONN];
  useSessionActivityStore.setState({ unreadSessionIds: {} });
  mocks.setActiveSession.mockClear();
  mocks.hasPassword.mockResolvedValue(true);
  mocks.connectWithSavedPassword.mockResolvedValue('session-new');
  mocks.reconnect.mockResolvedValue(undefined);
  mocks.savePassword.mockResolvedValue(undefined);
  mocks.disconnect.mockResolvedValue(undefined);
});

afterEach(() => {
  if (root) {
    const mounted = root;
    act(() => mounted.unmount());
    root = null;
  }
  container?.remove();
  document.body.innerHTML = '';
});

describe('重连：存的那份密码被拒后换一份', () => {
  it.each(['needs_password', 'needs_passphrase', 'bad_passphrase'])('重连缺少凭据或口令错误（%s）可就地补输', async (code) => {
    mocks.connections = [code === 'needs_password' ? PW_CONN : KEY_CONN];
    mocks.reconnect.mockRejectedValueOnce(keyAuthError(code));
    render();
    await clickReconnect();
    expect(mocks.prompt).toHaveBeenCalledOnce();
    await act(async () => mocks.prompt.mock.calls[0][0].onSubmit('new'));
    expect(code === 'needs_password' ? mocks.savePassword : mocks.savePassphrase).toHaveBeenCalledWith('c1', 'new');
    expect(mocks.reconnect).toHaveBeenCalledTimes(2);
  });

  it('目标用私钥、跳板机缺密码时，只补跳板机密码', async () => {
    mocks.connections = [{ ...KEY_CONN, useJump: true, jumpAuthMethod: 'Password', jumpHost: 'proxy' }];
    mocks.reconnect.mockRejectedValueOnce({ kind: 'KeyAuth', message: 'missing', data: { code: 'needs_password', hop: 'jump' } });
    render();
    await clickReconnect();
    expect(mocks.prompt.mock.calls[0][0].title).toContain('跳板机');
    await act(async () => mocks.prompt.mock.calls[0][0].onSubmit('jump'));
    expect(mocks.saveJumpPassword).toHaveBeenCalledWith('c1', 'jump');
    expect(mocks.savePassword).not.toHaveBeenCalled();
    expect(mocks.savePassphrase).not.toHaveBeenCalled();
    expect(mocks.reconnect).toHaveBeenCalledTimes(2);
  });
  it('弹密码框说明"换一份"，并给出脱敏后的连接称谓', async () => {
    mocks.reconnect.mockRejectedValue(keyAuthError('rejected'));

    render();
    await clickReconnect();

    expect(mocks.prompt).toHaveBeenCalledTimes(1);
    const asked = mocks.prompt.mock.calls[0][0] as { title: string; description: string };
    expect(asked.title).toBe('SSH 密码');
    expect(asked.description).toContain('上次保存的密码被服务器拒绝');
    expect(asked.description).toContain('root@10.0.0.1:22');
  });

  it('输入的新密码覆盖密钥链里那份错的，然后重连', async () => {
    mocks.reconnect.mockRejectedValueOnce(keyAuthError('rejected'));

    render();
    await clickReconnect();
    const asked = mocks.prompt.mock.calls[0][0] as {
      onSubmit: (password: string) => Promise<void>;
    };
    await act(async () => {
      await asked.onSubmit('正确的密码');
    });

    expect(mocks.savePassword).toHaveBeenCalledWith('c1', '正确的密码');
    // 第一次是用户点的、第二次是覆盖成功后自动再来一遍
    expect(mocks.reconnect).toHaveBeenCalledTimes(2);
  });

  it('隐私模式下密码框不出现真实主机与端口', async () => {
    mocks.privacy = true;
    mocks.reconnect.mockRejectedValue(keyAuthError('rejected'));

    render();
    await clickReconnect();

    const asked = mocks.prompt.mock.calls[0][0] as { description: string };
    expect(asked.description).toContain('root@***:****');
    expect(asked.description).not.toContain('10.0.0.1');
  });

  it('弹过框就不再留红条（同一件事不说两遍）', async () => {
    mocks.reconnect.mockRejectedValue(keyAuthError('rejected'));

    render();
    await clickReconnect();

    expect(document.querySelector('[role="alert"]')).toBeNull();
  });
});

describe('重连：不该追问密码的情形', () => {
  it('私钥被拒时不追问密码（同一个原因码在两个流程里意义不同）', async () => {
    mocks.connections = [KEY_CONN];
    mocks.reconnect.mockRejectedValue(
      keyAuthError('rejected', '服务器拒绝了这把密钥'),
    );

    render();
    await clickReconnect();

    expect(mocks.prompt).not.toHaveBeenCalled();
    expect(mocks.savePassword).not.toHaveBeenCalled();
    // 拿不到"这是密码流程"的依据时，只能把去处说清楚
    expect(document.querySelector('[role="alert"]')?.textContent).toContain('连接列表');
  });

  it('拿不到连接记录（列表未载入 / 记录已删）时说清去处', async () => {
    mocks.connections = [];
    mocks.reconnect.mockRejectedValue(keyAuthError('rejected'));

    render();
    await clickReconnect();

    expect(mocks.prompt).not.toHaveBeenCalled();
    const notice = document.querySelector('[role="alert"]')?.textContent ?? '';
    expect(notice).toContain('连接列表');
    expect(notice).toContain('认证失败');
  });

  it('别的原因（网络不通）不追问密码、也不冒充其它提示', async () => {
    mocks.reconnect.mockRejectedValue({
      kind: 'Ssh',
      message: 'SSH error: 连接失败: Network is unreachable',
    });

    render();
    await clickReconnect();

    expect(mocks.prompt).not.toHaveBeenCalled();
    expect(document.querySelector('[role="alert"]')).toBeNull();
  });
});

describe('重连：新密码没进密钥链', () => {
  it('说出"没记住"并让用户去连接列表，而不是假装成功再重连一次', async () => {
    mocks.reconnect.mockRejectedValueOnce(keyAuthError('rejected'));
    mocks.savePassword.mockRejectedValue({
      kind: 'Config',
      message: '保存密码到密钥链失败：access denied',
    });

    render();
    await clickReconnect();
    const asked = mocks.prompt.mock.calls[0][0] as {
      onSubmit: (password: string) => Promise<void>;
    };
    await act(async () => {
      await asked.onSubmit('正确的密码');
    });

    // 只有用户点的那一次；重连只会继续重放旧密码，不能自动再试
    expect(mocks.reconnect).toHaveBeenCalledTimes(1);
    const notice = document.querySelector('[role="alert"]')?.textContent ?? '';
    expect(notice).toContain('access denied');
    expect(notice).toContain('连接列表');
  });
});

const SECOND_SESSION: Session = {
  ...FAILED_SESSION,
  id: 's2',
  connectionId: 'deploy@10.0.0.2:22',
};

function tabEl(id: string): HTMLElement | null {
  return document.querySelector(`[data-tab-id="${id}"]`);
}

describe('标签顺序与悬浮提示', () => {
  it('按 tabOrder 渲染标签顺序', () => {
    mocks.sessions = { s1: FAILED_SESSION, s2: SECOND_SESSION };
    mocks.tabOrder = ['s2', 's1'];
    render();

    expect(
      [...document.querySelectorAll('[data-tab-id]')].map((el) =>
        el.getAttribute('data-tab-id'),
      ),
    ).toEqual(['s2', 's1']);
  });

  it('悬浮提示只显示标签本身，不带前缀', () => {
    mocks.connections = [{ ...PW_CONN, tags: ['生产', '堡垒机'] }];
    render();

    expect(tabEl('s1')!.getAttribute('title')).toBe('生产、堡垒机');
  });

  it('没有标签时不挂 title', () => {
    mocks.connections = [{ ...PW_CONN, tags: [] }];
    render();

    expect(tabEl('s1')!.getAttribute('title')).toBeNull();
  });

  it('没有已保存连接（临时 / 调试会话）时不挂 title', () => {
    mocks.connections = [];
    render();

    expect(tabEl('s1')!.getAttribute('title')).toBeNull();
  });

  it('自定义标题原样显示，默认名重名时保持同名', () => {
    mocks.sessions = {
      s1: { ...FAILED_SESSION, title: '迁移机' },
      s2: SECOND_SESSION,
    };
    mocks.tabOrder = ['s1', 's2'];
    render();

    expect(tabEl('s1')!.querySelector('.truncate')?.textContent).toBe('迁移机');
    expect(tabEl('s2')!.querySelector('.truncate')?.textContent).toBe('生产机');
  });

  it('两条同名会话都直接显示连接名，不追加 :序号', () => {
    mocks.sessions = { s1: CONNECTED_SESSION, s2: { ...SECOND_SESSION, configId: 'c1' } };
    mocks.tabOrder = ['s1', 's2'];
    render();

    expect(tabEl('s1')!.querySelector('.truncate')?.textContent).toBe('生产机');
    expect(tabEl('s2')!.querySelector('.truncate')?.textContent).toBe('生产机');
  });
});

describe('后台新输出黄点', () => {
  it('非当前会话有未读输出时标黄', () => {
    mocks.sessions = { s1: CONNECTED_SESSION, s2: { ...CONNECTED_SESSION, id: 's2' } };
    mocks.tabOrder = ['s1', 's2'];
    mocks.activeSessionId = 's1';
    useSessionActivityStore.setState({ unreadSessionIds: { s2: true } });
    render();

    expect(
      tabEl('s2')!.querySelector('.status-dot')?.getAttribute('data-unread'),
    ).toBe('true');
    expect(
      tabEl('s1')!.querySelector('.status-dot')?.getAttribute('data-unread'),
    ).toBeNull();
  });

  it('当前会话即使被标记未读也永远不标黄', () => {
    mocks.sessions = { s1: CONNECTED_SESSION, s2: { ...CONNECTED_SESSION, id: 's2' } };
    mocks.tabOrder = ['s1', 's2'];
    mocks.activeSessionId = 's2';
    useSessionActivityStore.setState({ unreadSessionIds: { s1: true, s2: true } });
    render();

    expect(
      tabEl('s1')!.querySelector('.status-dot')?.getAttribute('data-unread'),
    ).toBe('true');
    expect(
      tabEl('s2')!.querySelector('.status-dot')?.getAttribute('data-unread'),
    ).toBeNull();
  });
});

describe('关闭按钮布局', () => {
  it('绝对定位，不占标签 flex 宽度', () => {
    render();

    const close = tabEl('s1')!.querySelector('button[title="关闭会话"]')!;
    expect(close.className).toContain('absolute');
    expect(close.className).not.toContain('flex-shrink-0');
  });

  it('重命名时不渲染关闭按钮', async () => {
    render();

    await openRenameMenu('s1');

    expect(tabEl('s1')!.querySelector('button[title="关闭会话"]')).toBeNull();
  });
});

function setNativeValue(input: HTMLInputElement, value: string) {
  const setter = Object.getOwnPropertyDescriptor(
    HTMLInputElement.prototype,
    'value',
  )!.set!;
  setter.call(input, value);
  input.dispatchEvent(new Event('input', { bubbles: true }));
}

async function openContextMenu(id = 's1') {
  await act(async () => {
    tabEl(id)!.dispatchEvent(
      new MouseEvent('contextmenu', { bubbles: true, clientX: 40, clientY: 20 }),
    );
  });
}

function renameMenuItem(): HTMLButtonElement | null {
  return (
    [...document.querySelectorAll<HTMLButtonElement>('[role="menu"] button')]
      .find((button) => button.textContent === '重命名') ?? null
  );
}

async function clickRenameMenuItem() {
  const item = renameMenuItem();
  if (!item) throw new Error('找不到「重命名」菜单项');
  await act(async () => {
    item.click();
  });
  return document.querySelector<HTMLInputElement>(
    'input[aria-label="重命名标签页"]',
  )!;
}

async function openRenameMenu(id = 's1') {
  await openContextMenu(id);
  return clickRenameMenuItem();
}

describe('右键重命名', () => {
  it('菜单只有「重命名」，点开后预填当前显示名', async () => {
    render();
    await openContextMenu();

    expect(
      [...document.querySelectorAll('[role="menu"] button')].map(
        (button) => button.textContent,
      ),
    ).toEqual(['重命名']);

    const input = await clickRenameMenuItem();
    expect(input.value).toBe('生产机');
    expect(mocks.setActiveSession).toHaveBeenCalledWith('s1');
  });

  it('输入框获得焦点时全选当前名称', async () => {
    render();
    const input = await openRenameMenu();
    await act(async () => {
      input.dispatchEvent(new FocusEvent('focusin', { bubbles: true }));
    });

    expect(input.selectionStart).toBe(0);
    expect(input.selectionEnd).toBe(input.value.length);
  });

  it('Enter 提交裁剪后的标题', async () => {
    render();
    const input = await openRenameMenu();
    await act(async () => {
      setNativeValue(input, '  迁移机  ');
    });
    await act(async () => {
      input.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }),
      );
    });

    expect(mocks.renameSession).toHaveBeenCalledTimes(1);
    expect(mocks.renameSession).toHaveBeenCalledWith('s1', '迁移机');
    expect(
      document.querySelector('input[aria-label="重命名标签页"]'),
    ).toBeNull();
  });

  it('Esc 取消，不提交', async () => {
    render();
    const input = await openRenameMenu();
    await act(async () => {
      setNativeValue(input, '不要保存');
    });
    await act(async () => {
      input.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }),
      );
    });

    expect(mocks.renameSession).not.toHaveBeenCalled();
    expect(
      document.querySelector('input[aria-label="重命名标签页"]'),
    ).toBeNull();
  });

  it('空白提交清除自定义标题', async () => {
    render();
    const input = await openRenameMenu();
    await act(async () => {
      setNativeValue(input, '   ');
    });
    await act(async () => {
      input.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }),
      );
    });

    expect(mocks.renameSession).toHaveBeenCalledWith('s1', null);
  });

  it('失焦提交', async () => {
    render();
    const input = await openRenameMenu();
    await act(async () => {
      setNativeValue(input, '失焦名');
    });
    await act(async () => {
      input.dispatchEvent(new FocusEvent('focusout', { bubbles: true }));
    });

    expect(mocks.renameSession).toHaveBeenCalledWith('s1', '失焦名');
  });
});

function rect(left: number, width: number): DOMRect {
  return {
    left,
    right: left + width,
    top: 0,
    bottom: 28,
    width,
    height: 28,
    x: left,
    y: 0,
    toJSON: () => ({}),
  } as DOMRect;
}

function stubTabRects() {
  const width = 100;
  ['s1', 's2', 's3'].forEach((id, index) => {
    tabEl(id)!.getBoundingClientRect = () => rect(index * width, width);
  });
}

function pointer(type: string, clientX: number) {
  return new PointerEvent(type, { bubbles: true, button: 0, pointerId: 1, clientX });
}

const THIRD_SESSION: Session = { ...FAILED_SESSION, id: 's3' };

async function renderThreeTabs() {
  mocks.sessions = {
    s1: FAILED_SESSION,
    s2: SECOND_SESSION,
    s3: THIRD_SESSION,
  };
  mocks.tabOrder = ['s1', 's2', 's3'];
  render();
  stubTabRects();
}

describe('拖拽排序', () => {
  it('轻点只切换，不排序', async () => {
    await renderThreeTabs();
    await act(async () => {
      tabEl('s1')!.dispatchEvent(pointer('pointerdown', 10));
      window.dispatchEvent(pointer('pointermove', 12));
      window.dispatchEvent(pointer('pointerup', 12));
      tabEl('s1')!.click();
    });

    expect(mocks.setActiveSession).toHaveBeenCalledWith('s1');
    expect(mocks.moveSession).not.toHaveBeenCalled();
  });

  it('重命名进行中不开始拖拽', async () => {
    await renderThreeTabs();
    await openRenameMenu('s1');
    await act(async () => {
      tabEl('s2')!.dispatchEvent(pointer('pointerdown', 110));
      window.dispatchEvent(pointer('pointermove', 10));
      window.dispatchEvent(pointer('pointerup', 10));
    });

    expect(mocks.moveSession).not.toHaveBeenCalled();
  });

  it('拖到最右后松手，提交到末尾', async () => {
    await renderThreeTabs();
    await act(async () => {
      tabEl('s1')!.dispatchEvent(pointer('pointerdown', 10));
      window.dispatchEvent(pointer('pointermove', 260));
      window.dispatchEvent(pointer('pointerup', 260));
    });

    expect(mocks.moveSession).toHaveBeenCalledWith('s1', null);
  });

  it('把最后一个标签拖到最前，提交到第一个之前', async () => {
    await renderThreeTabs();
    await act(async () => {
      tabEl('s3')!.dispatchEvent(pointer('pointerdown', 210));
      window.dispatchEvent(pointer('pointermove', 10));
      window.dispatchEvent(pointer('pointerup', 10));
    });

    expect(mocks.moveSession).toHaveBeenCalledWith('s3', 's1');
  });

  it('拖拽后补发的 click 被吞掉，不切换标签', async () => {
    await renderThreeTabs();
    await act(async () => {
      tabEl('s1')!.dispatchEvent(pointer('pointerdown', 10));
      window.dispatchEvent(pointer('pointermove', 260));
      window.dispatchEvent(pointer('pointerup', 260));
      tabEl('s1')!.click();
    });

    expect(mocks.moveSession).toHaveBeenCalledWith('s1', null);
    expect(mocks.setActiveSession).not.toHaveBeenCalled();
  });

  it('窗口失焦时取消拖拽，之后松手也不提交', async () => {
    await renderThreeTabs();
    await act(async () => {
      tabEl('s1')!.dispatchEvent(pointer('pointerdown', 10));
      window.dispatchEvent(pointer('pointermove', 260));
      window.dispatchEvent(new Event('blur'));
    });

    await act(async () => {
      window.dispatchEvent(pointer('pointerup', 260));
    });

    expect(mocks.moveSession).not.toHaveBeenCalled();
    expect(document.body.style.userSelect).toBe('');
  });

  it('拖拽中卸载标签栏会清理监听，松手不再提交', async () => {
    await renderThreeTabs();
    await act(async () => {
      tabEl('s1')!.dispatchEvent(pointer('pointerdown', 10));
      window.dispatchEvent(pointer('pointermove', 260));
    });

    await act(async () => {
      const mounted = root!;
      root = null;
      mounted.unmount();
    });

    await act(async () => {
      window.dispatchEvent(pointer('pointerup', 260));
    });

    expect(mocks.moveSession).not.toHaveBeenCalled();
    expect(document.body.style.userSelect).toBe('');
  });
});

const CONNECTED_SESSION: Session = { ...FAILED_SESSION, status: 'connected' };

function dblclick(el: Element) {
  el.dispatchEvent(new MouseEvent('dblclick', { bubbles: true }));
}

describe('双击复制连接', () => {
  it('双击已连接的保存连接，按保存配置再开一条会话', async () => {
    mocks.sessions = { s1: CONNECTED_SESSION };
    render();

    await act(async () => {
      dblclick(tabEl('s1')!);
    });
    await act(async () => {});

    expect(mocks.hasPassword).toHaveBeenCalledWith('c1');
    expect(mocks.connectWithSavedPassword).toHaveBeenCalledWith(
      'c1',
      'root@10.0.0.1:22',
    );
    expect(mocks.onConnected).toHaveBeenCalledWith('c1', 'session-new');
  });

  it('双击临时连接不动作', async () => {
    mocks.sessions = { s1: { ...CONNECTED_SESSION, configId: undefined } };
    render();

    await act(async () => {
      dblclick(tabEl('s1')!);
    });

    expect(mocks.connectWithSavedPassword).not.toHaveBeenCalled();
  });

  it('双击未连接的标签不动作', async () => {
    render();

    await act(async () => {
      dblclick(tabEl('s1')!);
    });

    expect(mocks.connectWithSavedPassword).not.toHaveBeenCalled();
  });

  it('双击关闭按钮或重命名输入框不触发', async () => {
    mocks.sessions = { s1: CONNECTED_SESSION };
    render();

    const close = tabEl('s1')!.querySelector('button[title="关闭会话"]')!;
    await act(async () => {
      dblclick(close);
    });
    expect(mocks.connectWithSavedPassword).not.toHaveBeenCalled();

    const input = await openRenameMenu('s1');
    await act(async () => {
      dblclick(input);
    });
    expect(mocks.connectWithSavedPassword).not.toHaveBeenCalled();
  });

  it('拖拽刚结束的合成双击不发起连接', async () => {
    mocks.sessions = { s1: CONNECTED_SESSION };
    render();
    tabEl('s1')!.getBoundingClientRect = () => rect(0, 100);

    await act(async () => {
      tabEl('s1')!.dispatchEvent(pointer('pointerdown', 10));
      window.dispatchEvent(pointer('pointermove', 60));
      window.dispatchEvent(pointer('pointerup', 60));
      dblclick(tabEl('s1')!);
    });

    expect(mocks.connectWithSavedPassword).not.toHaveBeenCalled();
  });
});

describe('鼠标竖向滚轮横向滚动', () => {
  function scroller() {
    return document.querySelector<HTMLElement>('[data-tab-scroller]')!;
  }
  function stubOverflow(el: HTMLElement, scrollWidth: number, clientWidth: number) {
    Object.defineProperty(el, 'scrollWidth', { configurable: true, value: scrollWidth });
    Object.defineProperty(el, 'clientWidth', { configurable: true, value: clientWidth });
  }

  it('标签溢出时，竖向滚轮转成横向滚动并拦截默认行为', () => {
    render();
    const el = scroller();
    stubOverflow(el, 900, 300);
    el.scrollLeft = 0;
    const event = new WheelEvent('wheel', {
      deltaY: 120,
      bubbles: true,
      cancelable: true,
    });

    expect(el.dispatchEvent(event)).toBe(false);
    expect(el.scrollLeft).toBe(120);
  });

  it('标签没溢出时不拦截滚轮', () => {
    render();
    const el = scroller();
    stubOverflow(el, 300, 300);
    el.scrollLeft = 0;
    const event = new WheelEvent('wheel', {
      deltaY: 120,
      bubbles: true,
      cancelable: true,
    });

    expect(el.dispatchEvent(event)).toBe(true);
    expect(el.scrollLeft).toBe(0);
  });

  it('触控板的横向滚动交给浏览器原生处理', () => {
    render();
    const el = scroller();
    stubOverflow(el, 900, 300);
    el.scrollLeft = 0;
    const event = new WheelEvent('wheel', {
      deltaX: 120,
      deltaY: 4,
      bubbles: true,
      cancelable: true,
    });

    expect(el.dispatchEvent(event)).toBe(true);
    expect(el.scrollLeft).toBe(0);
  });
});

describe('标签标题不可选中', () => {
  it('标签禁用文本选择，重命名输入框恢复可选', async () => {
    render();

    expect(tabEl('s1')!.className).toContain('select-none');

    const input = await openRenameMenu('s1');
    expect(input.className).toContain('select-text');
  });
});

describe('全部会话下拉', () => {
  function switcherButton() {
    return document.querySelector<HTMLButtonElement>('button[title="全部会话"]');
  }
  async function click(el: Element) {
    await act(async () => (el as HTMLElement).click());
  }

  it('没有会话时整条标签栏（含下拉按钮）不渲染', () => {
    mocks.sessions = {};
    mocks.tabOrder = [];
    render();
    expect(switcherButton()).toBeNull();
  });

  it('下拉按钮包在覆盖整条预留区的实色托盘里，悬停不会穿透到标签', () => {
    render();
    const tray = switcherButton()!.parentElement!;
    expect(tray.className).toContain('absolute');
    expect(tray.className).toContain('inset-y-0');
    expect(tray.className).toContain('right-0');
    expect(tray.className).toContain('w-10');
    expect(tray.className).toContain('bg-surface');
    expect(tray.className).toContain('z-10');
  });

  it('标签滚动区隐藏滚动条但保留横向滚动', () => {
    render();
    const scroller = document.querySelector('[data-tab-scroller]')!;
    expect(scroller.className).toContain('overflow-x-auto');
    expect(scroller.className).toContain('scrollbar-none');
  });

  it('点按钮展开全部会话，按标签顺序排列', async () => {
    mocks.sessions = { s1: FAILED_SESSION, s2: { ...SECOND_SESSION, title: '备用机' } };
    mocks.tabOrder = ['s2', 's1'];
    render();
    await click(switcherButton()!);
    expect(switcherButton()!.getAttribute('aria-expanded')).toBe('true');
    expect(
      [...document.querySelectorAll('[data-session-row]')].map((row) => row.textContent),
    ).toEqual(['备用机', '生产机']);
  });

  it('点会话切换并收起浮层', async () => {
    mocks.sessions = { s1: FAILED_SESSION, s2: SECOND_SESSION };
    mocks.tabOrder = ['s1', 's2'];
    render();
    await click(switcherButton()!);
    await click(document.querySelectorAll('[data-session-row]')[1]);
    expect(mocks.setActiveSession).toHaveBeenCalledWith('s2');
    expect(switcherButton()!.getAttribute('aria-expanded')).toBe('false');
  });

  it('行内关闭按钮断开该会话，浮层保持展开', async () => {
    mocks.sessions = { s1: FAILED_SESSION, s2: SECOND_SESSION };
    mocks.tabOrder = ['s1', 's2'];
    render();
    await click(switcherButton()!);
    const row = document.querySelectorAll('[data-session-row]')[1];
    await click(row.querySelector('button[title="关闭会话"]')!);
    expect(mocks.disconnect).toHaveBeenCalledWith('s2');
    expect(mocks.setActiveSession).not.toHaveBeenCalled();
    expect(switcherButton()!.getAttribute('aria-expanded')).toBe('true');
  });

  it('切换会话时把对应标签滚进视野', async () => {
    mocks.sessions = { s1: FAILED_SESSION, s2: SECOND_SESSION };
    mocks.tabOrder = ['s1', 's2'];
    mocks.activeSessionId = 's1';
    render();
    const spy = vi.fn();
    tabEl('s2')!.scrollIntoView = spy;
    mocks.activeSessionId = 's2';
    await act(async () => {
      root!.render(<TabBar />);
    });
    expect(spy).toHaveBeenCalledWith({ block: 'nearest', inline: 'nearest' });
  });
});
