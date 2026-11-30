// @vitest-environment jsdom
import { describe, expect, it, vi, beforeEach, afterEach } from 'vitest';
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import type { SavedConnection } from '@/lib/types';

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

const {
  listKeys,
  storedSecretShape,
  hasSudoPassword,
  savePassphrase,
  savePassword,
  deletePassphrase,
  deletePassword,
  deleteSudoPassword,
  saveBastionPassword,
  saveBastionOtpSeed,
  deleteBastionOtpSeed,
  clearConnectionCredential,
  getConnections,
} = vi.hoisted(() => ({
  listKeys: vi.fn(),
  storedSecretShape: vi.fn(),
  hasSudoPassword: vi.fn(),
  savePassphrase: vi.fn(),
  savePassword: vi.fn(),
  deletePassphrase: vi.fn(),
  deletePassword: vi.fn(),
  deleteSudoPassword: vi.fn(),
  saveBastionPassword: vi.fn(),
  saveBastionOtpSeed: vi.fn(),
  deleteBastionOtpSeed: vi.fn(),
  clearConnectionCredential: vi.fn(),
  getConnections: vi.fn(),
}));

vi.mock('@/lib/tauri', () => ({
  listKeys,
  storedSecretShape,
  hasSudoPassword,
  savePassphrase,
  savePassword,
  deletePassphrase,
  deletePassword,
  deleteSudoPassword,
  saveBastionPassword,
  saveBastionOtpSeed,
  deleteBastionOtpSeed,
  clearConnectionCredential,
  getConnections,
  hasJumpPassword: vi.fn().mockResolvedValue(false),
  hasJumpPassphrase: vi.fn().mockResolvedValue(false),
  saveJumpPassword: vi.fn(),
  saveJumpPassphrase: vi.fn(),
  deleteJumpPassword: vi.fn().mockResolvedValue(undefined),
  deleteJumpPassphrase: vi.fn().mockResolvedValue(undefined),
}));

import ConnectionForm from './ConnectionForm';

const PRIVATE_KEY_CONN: SavedConnection = {
  id: 'c1',
  name: '生产机',
  host: '10.0.0.1',
  port: 22,
  username: 'root',
  authMethod: 'PrivateKey',
  keyPath: '~/.ssh/id_ed25519',
};

const PASSWORD_CONN: SavedConnection = {
  id: 'c1',
  name: '生产机',
  host: '10.0.0.1',
  port: 22,
  username: 'root',
  authMethod: 'Password',
};

const BASTION_CONN: SavedConnection = {
  id: 'b1',
  name: '堡垒机',
  host: '1.2.3.4',
  port: 22,
  username: 'ops',
  authMethod: 'Password',
  connectionType: 'bastion',
  bastionHost: '1.2.3.4',
  bastionPort: 22,
  bastionUsername: 'ops',
};

let container: HTMLDivElement;
let root: Root;
const onSave = vi.fn();
const onCancel = vi.fn();
const onSecretsSaveError = vi.fn();

async function renderForm(connection: SavedConnection | undefined) {
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
  await act(async () => {
    root.render(
      <ConnectionForm
        connection={connection}
        onSave={onSave}
        onCancel={onCancel}
        onSecretsSaveError={onSecretsSaveError}
      />,
    );
  });
}

async function render(connection: SavedConnection = PRIVATE_KEY_CONN) {
  await renderForm(connection);
}

/** 新建连接（没有 connection）。 */
async function renderNew() {
  await renderForm(undefined);
}

/** 按 label 文案找输入框（桌面 Input 把 label 与 input 放在同一个包裹元素里）。 */
function inputByLabel(text: string): HTMLInputElement {
  const label = Array.from(container.querySelectorAll('label')).find((l) =>
    (l.textContent ?? '').includes(text),
  );
  const input = label?.parentElement?.querySelector('input');
  if (!input) throw new Error(`找不到「${text}」输入框`);
  return input as HTMLInputElement;
}

function buttonByText(text: string): HTMLButtonElement {
  const found = Array.from(container.querySelectorAll('button')).find((b) =>
    (b.textContent ?? '').includes(text),
  );
  if (!found) throw new Error(`找不到按钮「${text}」`);
  return found as HTMLButtonElement;
}

async function type(input: HTMLInputElement, value: string) {
  await act(async () => {
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!;
    setter.call(input, value);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
}

/** 让某个槽位“已保存”。kind 与 Rust `config_stored_secret_shape` 一致。 */
function storedSecret(kind: string, shape: 'plain' | 'env') {
  storedSecretShape.mockImplementation(async (_id: string, requested: string) =>
    requested === kind ? shape : 'none',
  );
}

beforeEach(() => {
  vi.clearAllMocks();
  listKeys.mockResolvedValue([]);
  storedSecretShape.mockResolvedValue('none');
  hasSudoPassword.mockResolvedValue(false);
  savePassphrase.mockResolvedValue(undefined);
  savePassword.mockResolvedValue(undefined);
  deletePassphrase.mockResolvedValue(undefined);
  deletePassword.mockResolvedValue(undefined);
  deleteSudoPassword.mockResolvedValue(undefined);
  saveBastionPassword.mockResolvedValue(undefined);
  saveBastionOtpSeed.mockResolvedValue(undefined);
  deleteBastionOtpSeed.mockResolvedValue(undefined);
  clearConnectionCredential.mockResolvedValue(undefined);
  getConnections.mockResolvedValue([]);
});

afterEach(() => {
  act(() => root?.unmount());
  container?.remove();
});

/**
 * 私钥连接的「登录密码」字段。
 *
 * 它存在的唯一理由是 agent 执行 sudo 时要把它自动填给远端（bash 工具的 sudo
 * 改写读的是密钥链里 account = 连接 id 那条）。所以这一组盯死一件事：**写对账号**。
 * 密钥密码走 `pk:{id}`，登录密码走 `{id}`，两者串了会静默失效——sudo 填不上、
 * 或者连接拿密钥密码去当登录密码——而且完全没有报错提示。
 */
describe('私钥连接的登录密码', () => {
  it('私钥认证下提供登录密码字段，并说清它不是用来登录的', async () => {
    await render();
    const input = inputByLabel('登录密码');
    expect(input).toBeTruthy();
    expect(container.textContent).toContain('用不到这个密码');
  });

  it('填写后写进密码账号（savePassword），不是密钥密码账号', async () => {
    await render();
    await type(inputByLabel('登录密码'), 'sudo-pw');
    await act(async () => buttonByText('保存').click());

    expect(savePassword).toHaveBeenCalledWith('c1', 'sudo-pw');
    expect(savePassphrase).not.toHaveBeenCalled();
  });

  it('密钥密码仍然写进密钥密码账号（savePassphrase），两者互不串台', async () => {
    await render();
    await type(inputByLabel('密钥密码'), 'key-pass');
    await type(inputByLabel('登录密码'), 'sudo-pw');
    await act(async () => buttonByText('保存').click());

    expect(savePassphrase).toHaveBeenCalledWith('c1', 'key-pass');
    expect(savePassword).toHaveBeenCalledWith('c1', 'sudo-pw');
  });

  it('留空时什么都不写（不能把已保存的那份悄悄清掉）', async () => {
    await render();
    await act(async () => buttonByText('保存').click());

    expect(savePassword).not.toHaveBeenCalled();
    expect(savePassphrase).not.toHaveBeenCalled();
  });

  it('已保存时回显固定掩码，清除走 clearConnectionCredential', async () => {
    storedSecret('login_password', 'plain');
    await render();

    const input = inputByLabel('登录密码');
    expect(input.value).toBe('********');
    await act(async () => buttonByText('清除').click());

    expect(clearConnectionCredential).toHaveBeenCalledWith('c1', 'loginPassword');
    expect(deletePassphrase).not.toHaveBeenCalled();
    expect(input.value).toBe('');
  });

  it('密码认证下不出现这个字段（那是登录密码本身，另有一套）', async () => {
    await render({ ...PRIVATE_KEY_CONN, authMethod: 'Password', keyPath: undefined });
    const labels = Array.from(container.querySelectorAll('label')).map((l) => l.textContent ?? '');
    expect(labels.some((l) => l.includes('登录密码'))).toBe(false);
  });
});

/**
 * 密码认证的密码输入。
 *
 * 以前新建连接时根本没有密码框（只有编辑模式下的「重设密码」浮层），密码被藏起来
 * 了；编辑时已保存的密码也只显示一行「已保存」，看不出有没有录。现在统一成：没录
 * 就留空，录了就回显 `********`，环境变量引用直接显示引用原文（`${VAR}`）。
 */
describe('密码认证：密码输入框', () => {
  it('新建连接也提供密码输入框，填写后保存到密钥链', async () => {
    await renderNew();
    await type(inputByLabel('名称'), '测试机');
    await type(inputByLabel('主机'), '10.0.0.9');
    await type(inputByLabel('用户名'), 'root');

    const input = inputByLabel('密码（可选）');
    expect(input.value).toBe('');
    await type(input, 'new-pw');
    await act(async () => buttonByText('保存').click());

    expect(savePassword).toHaveBeenCalledWith(expect.any(String), 'new-pw');
  });

  it('新建连接可以把密码写成环境变量引用（引用进连接配置，不进密钥链）', async () => {
    await renderNew();
    await type(inputByLabel('名称'), '测试机');
    await type(inputByLabel('主机'), '10.0.0.9');
    await type(inputByLabel('用户名'), 'root');
    await type(inputByLabel('密码（可选）'), '${prod_password}');
    await act(async () => buttonByText('保存').click());

    expect(savePassword).not.toHaveBeenCalled();
    const saved = onSave.mock.calls[onSave.mock.calls.length - 1]?.[0] as SavedConnection;
    expect(saved.credentialRefs).toEqual({ loginPassword: '${prod_password}' });
  });

  it('从引用改成直接值：写密钥链并清掉连接里的引用', async () => {
    await render({ ...PASSWORD_CONN, credentialRefs: { loginPassword: '${old}' } });
    expect(inputByLabel('密码（可选）').value).toBe('${old}');

    await type(inputByLabel('密码（可选）'), 'new-pw');
    await act(async () => buttonByText('保存').click());

    expect(savePassword).toHaveBeenCalledWith('c1', 'new-pw');
    const saved = onSave.mock.calls[onSave.mock.calls.length - 1]?.[0] as SavedConnection;
    expect(saved.credentialRefs).toBeUndefined();
  });

  it('保存时剪掉认证方式不再适用的引用', async () => {
    await render({ ...PASSWORD_CONN, credentialRefs: { keyPassphrase: '${PK}' } });
    await act(async () => buttonByText('保存').click());

    const saved = onSave.mock.calls[onSave.mock.calls.length - 1]?.[0] as SavedConnection;
    expect(saved.credentialRefs).toBeUndefined();
  });

  it('编辑时已保存的密码回显 ********（不是空框，也不再是「已保存」一行）', async () => {
    storedSecret('login_password', 'plain');
    await render(PASSWORD_CONN);

    const input = inputByLabel('密码（可选）');
    expect(input.value).toBe('********');
    expect(input.type).toBe('text');
    expect(container.textContent).not.toContain('密码：已保存');
    expect(buttonByText('清除')).toBeTruthy();
  });

  it('已保存的是环境变量引用时直接显示变量名（不打码）', async () => {
    await render({ ...PASSWORD_CONN, credentialRefs: { loginPassword: '${prod_password}' } });

    expect(inputByLabel('密码（可选）').value).toBe('${prod_password}');
  });

  it('聚焦后掩码让位给输入，失焦且没输入时掩码回来', async () => {
    storedSecret('login_password', 'plain');
    await render(PASSWORD_CONN);
    const input = inputByLabel('密码（可选）');

    await act(async () => {
      input.dispatchEvent(new FocusEvent('focusin', { bubbles: true }));
    });
    expect(input.value).toBe('');

    await act(async () => {
      input.dispatchEvent(new FocusEvent('focusout', { bubbles: true }));
    });
    expect(input.value).toBe('********');
  });

  it('留空保存不会把已保存的密码写回来', async () => {
    storedSecret('login_password', 'plain');
    await render(PASSWORD_CONN);
    await act(async () => buttonByText('保存').click());

    expect(savePassword).not.toHaveBeenCalled();
  });

  it('清除后输入框留空，保存也不会写回', async () => {
    storedSecret('login_password', 'plain');
    await render(PASSWORD_CONN);

    await act(async () => buttonByText('清除').click());
    expect(clearConnectionCredential).toHaveBeenCalledWith('c1', 'loginPassword');
    expect(inputByLabel('密码（可选）').value).toBe('');

    await act(async () => buttonByText('保存').click());
    expect(savePassword).not.toHaveBeenCalled();
  });
});

/**
 * 堡垒机的密码 / OTP 种子。
 *
 * OTP 种子以前编辑时不回填，而且留空保存会把旧种子当成「用户清空了」删掉。
 * 现在回显掩码，留空 = 保持不变，删除只能走明确的「清除」。
 */
describe('堡垒机：密码与 OTP 种子', () => {
  it('已保存的 OTP 种子回显掩码', async () => {
    storedSecret('bastion_otp_seed', 'plain');
    await render(BASTION_CONN);

    expect(inputByLabel('OTP 种子').value).toBe('********');
  });

  it('留空保存不会删掉已保存的 OTP 种子', async () => {
    storedSecret('bastion_otp_seed', 'plain');
    await render(BASTION_CONN);
    await act(async () => buttonByText('保存').click());

    expect(deleteBastionOtpSeed).not.toHaveBeenCalled();
    expect(saveBastionOtpSeed).not.toHaveBeenCalled();
  });

  it('清除 OTP 种子走 clearConnectionCredential', async () => {
    storedSecret('bastion_otp_seed', 'env');
    await render(BASTION_CONN);

    expect(inputByLabel('OTP 种子').value).toBe('${********}');
    await act(async () => buttonByText('清除').click());
    expect(clearConnectionCredential).toHaveBeenCalledWith('b1', 'bastionOtpSeed');
  });
});

/**
 * sudo 密码的清除入口。
 *
 * 它是 agent 跑 sudo 时用户亲手输过的那份（密钥链 `sudo:{连接 id}`），和登录密码是
 * 两个槽位：清登录密码不能把 sudo 密码一起带走，反过来也一样。
 */
describe('sudo 密码：独立于登录凭据的清除入口', () => {
  it('已保存时显示一行并可清除，删的是 sudo 槽位', async () => {
    hasSudoPassword.mockResolvedValue(true);
    await render(PASSWORD_CONN);

    expect(container.textContent).toContain('sudo 密码：已保存');
    await act(async () => buttonByText('清除').click());

    expect(deleteSudoPassword).toHaveBeenCalledWith('c1');
    expect(deletePassword).not.toHaveBeenCalled();
    expect(container.textContent).not.toContain('sudo 密码：已保存');
  });

  it('未保存时不显示这一行', async () => {
    await render(PASSWORD_CONN);
    expect(container.textContent).not.toContain('sudo 密码：已保存');
  });
});

/**
 * 凭证没写进密钥链时必须出声。
 *
 * 表单保存后**立刻关闭**，自己那条提示活不到用户看见，所以失败经
 * `onSecretsSaveError` 说给外面的既有报错面（连接列表那条红条）。以前这里只
 * `console.warn`：用户看到的是"保存成功"的表象，实际什么都没存上，下次连接又得
 * 重新输一遍，而他会以为自己早就存过了。
 *
 * 保存本身不拦——密钥链不可用不该挡着存连接，这是既有的取舍。
 */
describe('凭证写入失败要说出来', () => {
  it('persistSecrets 失败仍保存连接，但把原因报到宿主', async () => {
    savePassphrase.mockRejectedValueOnce({
      kind: 'Config',
      message: '保存密码到密钥链失败：access denied',
    });
    await render();
    await type(inputByLabel('密钥密码'), 'key-pass');
    await act(async () => buttonByText('保存').click());

    expect(onSave).toHaveBeenCalledTimes(1);
    expect(onSecretsSaveError).toHaveBeenCalledTimes(1);
    const msg = onSecretsSaveError.mock.calls[0][0] as string;
    expect(msg).toContain('access denied');
    expect(msg).toContain('下次连接');
  });

  it('一切正常时不打扰（不报空警告）', async () => {
    await render();
    await type(inputByLabel('密钥密码'), 'key-pass');
    await act(async () => buttonByText('保存').click());

    expect(onSave).toHaveBeenCalledTimes(1);
    expect(onSecretsSaveError).not.toHaveBeenCalled();
  });
});

describe('自动保活开关', () => {
  it('默认关闭；开启后保存为 true', async () => {
    await render();
    const toggle = container.querySelector(
      '[role="switch"][aria-label="自动保活"]',
    ) as HTMLButtonElement;
    expect(toggle).toBeTruthy();
    expect(toggle.getAttribute('aria-checked')).toBe('false');

    await act(async () => toggle.click());
    await act(async () => buttonByText('保存').click());

    expect(onSave).toHaveBeenCalledTimes(1);
    expect(onSave.mock.calls[0][0].keepAlive).toBe(true);
  });

  it('编辑已开启保活的连接时开关为开，保存保留', async () => {
    await render({ ...PRIVATE_KEY_CONN, keepAlive: true });
    const toggle = container.querySelector(
      '[role="switch"][aria-label="自动保活"]',
    ) as HTMLButtonElement;
    expect(toggle.getAttribute('aria-checked')).toBe('true');

    await act(async () => buttonByText('保存').click());
    expect(onSave.mock.calls[0][0].keepAlive).toBe(true);
  });
});
