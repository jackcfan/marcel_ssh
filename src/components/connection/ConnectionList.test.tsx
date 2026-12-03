// @vitest-environment jsdom
import { describe, expect, it, vi, beforeEach, afterEach } from 'vitest';
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import type { SavedConnection } from '@/lib/types';

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

/** Modal 用它量高度；jsdom 不实现。 */
(globalThis as Record<string, unknown>).ResizeObserver = class {
  observe() {}
  unobserve() {}
  disconnect() {}
};

const mocks = vi.hoisted(() => ({
  hasPassword: vi.fn(),
  savePassword: vi.fn(),
  hasPassphrase: vi.fn(),
  savePassphrase: vi.fn(),
  listKeys: vi.fn(),
  connect: vi.fn(),
  connectWithSavedPassword: vi.fn(),
  connectWithSavedPassphrase: vi.fn(),
  prompt: vi.fn(),
  privacy: false,
  connections: [] as SavedConnection[],
  loaded: true,
}));

vi.mock('@/lib/tauri', () => ({
  hasPassword: mocks.hasPassword,
  savePassword: mocks.savePassword,
  hasPassphrase: mocks.hasPassphrase,
  savePassphrase: mocks.savePassphrase,
  listKeys: mocks.listKeys,
}));

vi.mock('@/stores/connectionStore', () => ({
  useConnectionStore: (selector: (s: Record<string, unknown>) => unknown) =>
    selector({
      connections: mocks.connections,
      loading: false,
      loaded: mocks.loaded,
      fetchConnections: vi.fn(),
      addConnection: vi.fn(),
      removeConnection: vi.fn(),
      applyConnectionOrder: vi.fn(),
      activeConnectionId: null,
      setActiveConnection: vi.fn(),
      error: null,
    }),
}));

vi.mock('@/stores/sessionStore', () => ({
  useSessionStore: (selector: (s: Record<string, unknown>) => unknown) =>
    selector({
      connect: mocks.connect,
      connectWithSavedPassword: mocks.connectWithSavedPassword,
      connectWithSavedPassphrase: mocks.connectWithSavedPassphrase,
    }),
}));

vi.mock('@/hooks/useSessionLifecycle', () => ({
  useSessionLifecycle: () => ({ onConnected: vi.fn(), onDisconnected: vi.fn() }),
}));

vi.mock('@/hooks/useConnectWithPassword', () => ({
  useConnectWithPassword: () => ({ prompt: mocks.prompt, dismiss: vi.fn(), Prompt: null }),
}));

vi.mock('@/hooks/useHostKeyMismatch', () => ({
  useHostKeyMismatch: () => ({ prompt: vi.fn(), Modal: null }),
}));

vi.mock('@/hooks/usePrivacyMode', () => ({ usePrivacyMode: () => mocks.privacy }));

// 表单与本组测试无关（新建/编辑连接是另一条路），渲染它只会把密钥库等依赖拖进来。
vi.mock('@/components/connection/ConnectionForm', () => ({ default: () => null }));

import ConnectionList from './ConnectionList';

const PW_CONN: SavedConnection = {
  id: 'c1',
  name: '生产机',
  host: '10.0.0.1',
  port: 22,
  username: 'root',
  authMethod: 'Password',
};

const KEY_CONN: SavedConnection = {
  id: 'c2',
  name: '密钥机',
  host: '10.0.0.2',
  port: 2222,
  username: 'deploy',
  authMethod: 'PrivateKey',
  keyId: 'k1',
};

let container: HTMLDivElement;
let root: Root;

function render() {
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
  act(() => {
    root.render(<ConnectionList />);
  });
}

/** 连接行的双击打开（行是列表里唯一带 data-conn-id 的按钮）。 */
async function doubleClickRow(name: string) {
  const row = Array.from(document.querySelectorAll<HTMLButtonElement>('[data-conn-id]')).find(
    (el) => el.textContent?.includes(name),
  );
  if (!row) throw new Error(`找不到连接行：${name}`);
  await act(async () => {
    row.dispatchEvent(new MouseEvent('dblclick', { bubbles: true }));
  });
  // handleConnect 是 async 且由 onDoubleClick 直接调用，多让出一拍把 catch 走完
  await act(async () => {});
}

/** 后端「服务器拒绝了这份凭据」的唯一线上形态：kind=KeyAuth + data.code。 */
function keyAuthError(code: string, message = '认证失败：用户名或密码错误') {
  return { kind: 'KeyAuth', message, data: { code } };
}

beforeEach(() => {
  vi.clearAllMocks();
  localStorage.clear();
  mocks.privacy = false;
  mocks.connections = [PW_CONN];
  mocks.loaded = true;
  mocks.connect.mockResolvedValue('session-1');
  mocks.savePassword.mockResolvedValue(undefined);
  mocks.savePassphrase.mockResolvedValue(undefined);
  mocks.hasPassword.mockResolvedValue(true);
  mocks.hasPassphrase.mockResolvedValue(true);
  mocks.listKeys.mockResolvedValue([]);
});

afterEach(() => {
  act(() => root?.unmount());
  container?.remove();
  document.body.innerHTML = '';
});

/**
 * 启动首帧 store 里的 `connections: []` 只是占位，不代表用户没有连接。
 * 没读回过后端真值前画「暂无已保存的连接」，用户会先看到空态再看到真实列表（与移动端同口径）。
 */
describe('启动加载态与空态', () => {
  it('已探测到的远端系统作为标签显示在连接行', () => {
    mocks.connections = [{ ...PW_CONN, remotePlatform: 'windows' }];

    render();

    expect(document.body.textContent).toContain('Windows');
  });

  it('尚未读回过后端真值：加载中，不闪「暂无已保存的连接」', () => {
    mocks.connections = [];
    mocks.loaded = false;

    render();

    const text = document.body.textContent ?? '';
    expect(text).toContain('加载中');
    expect(text).not.toContain('暂无已保存的连接');
  });

  it('读回后确实没有连接：才画空态，且不再显示加载中', () => {
    mocks.connections = [];
    mocks.loaded = true;

    render();

    const text = document.body.textContent ?? '';
    expect(text).toContain('暂无已保存的连接');
    expect(text).not.toContain('加载中');
  });

  it('加载指示延后现身（样式类），数据很快回来时用户根本看不到转圈', () => {
    mocks.connections = [];
    mocks.loaded = false;

    render();

    expect(document.querySelector('.load-indicator-delayed')).not.toBeNull();
  });
});

/**
 * 密钥链里存着的那份密码被服务器拒了——必须**重新追问**，不能把这份打错一个字符的
 * 密码一路重放下去（每个连接都重放、每个「重连」也重放，用户永远等不到输入框）。
 *
 * 判据只认后端的原因码（`data.code === 'rejected'`），不认中文文案；`rejected` 在密码
 * 流程里的意思就是"这份密码被拒"（见 `src/lib/privateKey.ts`）。
 */
describe('已保存密码被拒后重新追问', () => {
  it('服务器拒绝密码时重新弹出密码框，并说明这次是"换一份"', async () => {
    mocks.connectWithSavedPassword.mockRejectedValue(keyAuthError('rejected'));

    render();
    await doubleClickRow('生产机');

    expect(mocks.connectWithSavedPassword).toHaveBeenCalledTimes(1);
    expect(mocks.prompt).toHaveBeenCalledTimes(1);
    const asked = mocks.prompt.mock.calls[0][0] as { title: string; description: string };
    expect(asked.title).toBe('SSH 密码');
    expect(asked.description).toContain('上次保存的密码被服务器拒绝');
    expect(asked.description).toContain('root@10.0.0.1:22');
  });

  it('复问时输入的新密码会覆盖密钥链里那份错的，并用它去连', async () => {
    mocks.connectWithSavedPassword.mockRejectedValue(keyAuthError('rejected'));

    render();
    await doubleClickRow('生产机');
    const asked = mocks.prompt.mock.calls[0][0] as {
      onSubmit: (password: string) => Promise<void>;
    };

    await act(async () => {
      await asked.onSubmit('正确的密码');
    });

    expect(mocks.savePassword).toHaveBeenCalledWith('c1', '正确的密码');
    expect(mocks.connect).toHaveBeenCalledTimes(1);
    expect(mocks.connect.mock.calls[0][0]).toMatchObject({
      username: 'root',
      authMethod: { type: 'Password', password: '正确的密码' },
    });
  });

  it('别的原因（网络不通等）不追问密码——用户照着提示也做不对下一步', async () => {
    mocks.connectWithSavedPassword.mockRejectedValue({
      kind: 'Ssh',
      message: 'SSH error: 连接失败: Network is unreachable',
    });

    render();
    await doubleClickRow('生产机');

    expect(mocks.prompt).not.toHaveBeenCalled();
    expect(mocks.savePassword).not.toHaveBeenCalled();
  });

  it('同一种 kind 但原因码是别的（缺密码 / 私钥那几档）也不追问', async () => {
    mocks.connectWithSavedPassword.mockRejectedValue(keyAuthError('key_missing_from_store'));

    render();
    await doubleClickRow('生产机');

    expect(mocks.prompt).not.toHaveBeenCalled();
  });
});

/**
 * 两处密码框的文案都过 `formatConnLabel`（隐私模式下 `***:****`）——浮层最容易漏，
 * 它是写在字符串里而不是渲染在 JSX 里的。
 */
describe('密码框文案走隐私模式口径', () => {
  it('密码框：隐私模式下不出现真实主机与端口', async () => {
    mocks.privacy = true;
    mocks.connectWithSavedPassword.mockRejectedValue(keyAuthError('rejected'));

    render();
    await doubleClickRow('生产机');

    const asked = mocks.prompt.mock.calls[0][0] as { description: string };
    expect(asked.description).toContain('root@***:****');
    expect(asked.description).not.toContain('10.0.0.1');
    expect(asked.description).not.toContain(':22');
  });

  it('私钥密码框：隐私模式下同样不出现真实主机与端口', async () => {
    mocks.privacy = true;
    mocks.connections = [KEY_CONN];
    mocks.connectWithSavedPassphrase.mockRejectedValue(
      keyAuthError('bad_passphrase', '私钥密码不正确'),
    );

    render();
    await doubleClickRow('密钥机');

    expect(mocks.prompt).toHaveBeenCalledTimes(1);
    const asked = mocks.prompt.mock.calls[0][0] as { title: string; description: string };
    expect(asked.title).toBe('私钥密码');
    expect(asked.description).toContain('deploy@***:****');
    expect(asked.description).not.toContain('10.0.0.2');
    expect(asked.description).not.toContain('2222');
  });

  it('非隐私模式下照实显示 user@host:port', async () => {
    mocks.connections = [KEY_CONN];
    mocks.connectWithSavedPassphrase.mockRejectedValue(
      keyAuthError('bad_passphrase', '私钥密码不正确'),
    );

    render();
    await doubleClickRow('密钥机');

    const asked = mocks.prompt.mock.calls[0][0] as { description: string };
    expect(asked.description).toContain('deploy@10.0.0.2:2222');
  });
});

/**
 * 密钥链写入失败必须出声。
 *
 * 保存失败**不拦连接**（密钥链不可用时照样把这次连接连上，既有取舍），但用户不能
 * 被留在"连上了"的表象里——那份密码根本没记住，下次连接与「重连」还会再要一次。
 * 以前这里静默吞掉，用户以为自己早就存过了。
 */
describe('密钥链写入失败要出声', () => {
  function alertText(): string {
    // 本地错误红条（连接列表页顶部的 role="alert"）
    return document.querySelector('[role="alert"]')?.textContent ?? '';
  }

  it('密码没能保存：连接照常进行，红条说明这次没记住', async () => {
    mocks.hasPassword.mockResolvedValue(false);
    mocks.savePassword.mockRejectedValue({
      kind: 'Config',
      message: '保存密码到密钥链失败：access denied',
    });

    render();
    await doubleClickRow('生产机');
    const asked = mocks.prompt.mock.calls[0][0] as {
      onSubmit: (password: string) => Promise<void>;
    };
    await act(async () => {
      await asked.onSubmit('pw');
    });

    expect(mocks.connect).toHaveBeenCalledTimes(1);
    expect(alertText()).toContain('access denied');
    expect(alertText()).toContain('下次连接');
  });

  it('密钥密码没能保存：同样出声', async () => {
    mocks.connections = [KEY_CONN];
    mocks.connectWithSavedPassphrase.mockRejectedValue(keyAuthError('bad_passphrase'));
    mocks.savePassphrase.mockRejectedValue({
      kind: 'Config',
      message: '保存密码到密钥链失败：access denied',
    });

    render();
    await doubleClickRow('密钥机');
    const asked = mocks.prompt.mock.calls[0][0] as {
      onSubmit: (passphrase: string) => Promise<void>;
    };
    await act(async () => {
      await asked.onSubmit('key-pass');
    });

    expect(mocks.connect).toHaveBeenCalledTimes(1);
    expect(alertText()).toContain('access denied');
  });

  it('保存成功时不出红条（不能无端吓人）', async () => {
    mocks.hasPassword.mockResolvedValue(false);

    render();
    await doubleClickRow('生产机');
    const asked = mocks.prompt.mock.calls[0][0] as {
      onSubmit: (password: string) => Promise<void>;
    };
    await act(async () => {
      await asked.onSubmit('pw');
    });

    expect(mocks.savePassword).toHaveBeenCalledWith('c1', 'pw');
    expect(alertText()).toBe('');
  });
});

describe('标签搜索与悬停提示', () => {
  function typeSearch(text: string) {
    const input = document.querySelector<HTMLInputElement>(
      'input[placeholder="搜索连接..."]',
    );
    if (!input) throw new Error('找不到搜索框');
    const setter = Object.getOwnPropertyDescriptor(
      HTMLInputElement.prototype,
      'value',
    )!.set!;
    setter.call(input, text);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  }

  function rowTitle(name: string): string {
    const row = Array.from(
      document.querySelectorAll<HTMLButtonElement>('[data-conn-id]'),
    ).find((el) => el.textContent?.includes(name));
    return row?.querySelector('[title]')?.getAttribute('title') ?? '';
  }

  it('搜索框能按标签匹配到连接', () => {
    mocks.connections = [{ ...PW_CONN, name: '数据库', host: '1.2.3.4', tags: ['生产'] }];

    render();
    act(() => typeSearch('生产'));

    expect(document.body.textContent).toContain('数据库');
  });

  it('按 Esc 清空搜索框且输入框保持焦点', () => {
    mocks.connections = [
      { ...PW_CONN, id: 'a', name: '数据库', host: '1.2.3.4' },
      { ...PW_CONN, id: 'b', name: '缓存', host: '1.2.3.5' },
    ];

    render();
    act(() => typeSearch('数据库'));
    const input = document.querySelector<HTMLInputElement>(
      'input[placeholder="搜索连接..."]',
    )!;
    input.focus();

    act(() => {
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    });

    expect(input.value).toBe('');
    // 清空后恢复完整列表，且焦点留在框内方便继续输入
    expect(document.body.textContent).toContain('数据库');
    expect(document.body.textContent).toContain('缓存');
    expect(document.activeElement).toBe(input);
  });

  it('空格分割的多个关键字需同时命中', () => {
    mocks.connections = [
      { ...PW_CONN, id: 'a', name: 'nginx-web', host: '10.0.0.1', tags: ['生产'] },
      { ...PW_CONN, id: 'b', name: 'redis-cache', host: '10.0.0.2', tags: ['生产'] },
    ];

    render();
    act(() => typeSearch('nginx 生产'));

    expect(document.body.textContent).toContain('nginx-web');
    // redis 也带「生产」标签，但不含 nginx，应被过滤
    expect(document.body.textContent).not.toContain('redis-cache');
  });

  it('关键字可分别命中名称与标签', () => {
    mocks.connections = [{ ...PW_CONN, name: 'nginx-web', host: '10.0.0.1', tags: ['生产'] }];

    render();
    act(() => typeSearch('  nginx   生产  '));

    expect(document.body.textContent).toContain('nginx-web');
  });

  it('有标签的连接悬停提示含「标签」', () => {
    mocks.connections = [{ ...PW_CONN, tags: ['生产', '堡垒机'] }];

    render();

    expect(rowTitle('生产机')).toContain('标签：生产、堡垒机');
  });

  it('无标签连接悬停 title 不含「标签」', () => {
    mocks.connections = [{ ...PW_CONN, tags: undefined }];

    render();

    expect(rowTitle('生产机')).not.toContain('标签');
  });
});

const GROUPED: SavedConnection[] = [
  { ...PW_CONN, id: 'g1', name: '生产机', group: '生产' },
  { ...KEY_CONN, id: 'g2', name: '密钥机', group: '测试' },
];

describe('展开 / 折叠全部', () => {
  function headerButtons(): HTMLButtonElement[] {
    const panel = document.querySelector('[data-region="sessions"]')!;
    return [
      ...panel.firstElementChild!.querySelectorAll<HTMLButtonElement>('button'),
    ];
  }
  function button(title: string): HTMLButtonElement {
    const el = document.querySelector<HTMLButtonElement>(
      `button[title="${title}"]`,
    );
    if (!el) throw new Error(`找不到按钮：${title}`);
    return el;
  }
  function gridClassOf(group: string): string {
    const block = document.querySelector(`[data-group-block="${group}"]`);
    if (!block) throw new Error(`找不到分组：${group}`);
    return block.querySelector('.grid')!.className;
  }

  it('加号后面依次是「展开全部」「折叠全部」', () => {
    mocks.connections = GROUPED;
    render();

    expect(headerButtons().map((b) => b.getAttribute('title'))).toEqual([
      '新建连接',
      '展开全部',
      '折叠全部',
    ]);
  });

  it('「折叠全部」折叠所有分组并写回 localStorage，「展开全部」恢复', async () => {
    mocks.connections = GROUPED;
    render();
    expect(gridClassOf('生产')).toContain('grid-rows-[1fr]');
    expect(gridClassOf('测试')).toContain('grid-rows-[1fr]');

    await act(async () => button('折叠全部').click());
    expect(gridClassOf('生产')).toContain('grid-rows-[0fr]');
    expect(gridClassOf('测试')).toContain('grid-rows-[0fr]');
    expect(
      new Set(
        JSON.parse(
          localStorage.getItem('marcel-collapsed-connection-groups')!,
        ),
      ),
    ).toEqual(new Set(['生产', '测试']));

    await act(async () => button('展开全部').click());
    expect(gridClassOf('生产')).toContain('grid-rows-[1fr]');
    expect(
      JSON.parse(
        localStorage.getItem('marcel-collapsed-connection-groups')!,
      ),
    ).toEqual([]);
  });

  it('没有分组时两个按钮都禁用', () => {
    mocks.connections = [];
    render();

    expect(button('展开全部').disabled).toBe(true);
    expect(button('折叠全部').disabled).toBe(true);
  });

  it('没有折叠项时展开禁用；全部折叠后折叠禁用', async () => {
    mocks.connections = GROUPED;
    render();
    expect(button('展开全部').disabled).toBe(true);
    expect(button('折叠全部').disabled).toBe(false);

    await act(async () => button('折叠全部').click());
    expect(button('展开全部').disabled).toBe(false);
    expect(button('折叠全部').disabled).toBe(true);
  });
});

describe('分组名搜索', () => {
  function typeSearch(text: string) {
    const input = document.querySelector<HTMLInputElement>(
      'input[placeholder="搜索连接..."]',
    );
    if (!input) throw new Error('找不到搜索框');
    const setter = Object.getOwnPropertyDescriptor(
      HTMLInputElement.prototype,
      'value',
    )!.set!;
    setter.call(input, text);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  }

  it('按分组名能匹配到组内连接（名称/主机/标签都不含该词）', () => {
    // 名称 web-01、主机 10.0.0.1、无标签——只有 group「生产」含「生产」二字，
    // 命中的话证明分组名参与了匹配，而不是蹭了别的字段。
    mocks.connections = [
      { ...PW_CONN, id: 'g1', name: 'web-01', host: '10.0.0.1', group: '生产' },
      { ...KEY_CONN, id: 'g2', name: 'db-01', host: '10.0.0.2', group: '测试' },
    ];

    render();
    act(() => typeSearch('生产'));

    expect(document.body.textContent).toContain('web-01');
    expect(document.body.textContent).not.toContain('db-01');
  });

  it('分组名与名称/标签可叠加命中，且互不相干的关键字仍过滤', () => {
    mocks.connections = [
      { ...PW_CONN, id: 'g1', name: 'nginx-web', host: '10.0.0.1', group: '生产' },
      { ...PW_CONN, id: 'g2', name: 'redis-cache', host: '10.0.0.2', group: '生产', tags: ['缓存'] },
    ];

    render();
    act(() => typeSearch('生产 nginx'));

    expect(document.body.textContent).toContain('nginx-web');
    expect(document.body.textContent).not.toContain('redis-cache');
  });
});
