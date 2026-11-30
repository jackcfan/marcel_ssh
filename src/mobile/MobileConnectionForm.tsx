import { useEffect, useState, type ReactNode } from 'react';
import type {
  CredentialRefKind,
  JumpAuthMethod,
  SavedConnection,
  StoredKeyMeta,
} from '@/lib/types';
import { DEFAULT_PORT } from '@/lib/constants';
import * as tauri from '@/lib/tauri';
import {
  buildSavedConnection,
  keyUsageCount,
  parsePortInput,
  planCredentialWrites,
  pruneCredentialRefs,
  secretSaveFailedMessage,
  shouldResetPortOnBlur,
  validateConnectionForm,
} from '@/lib/connectionFormModel';
import { applyCredentialPlan } from '@/lib/credentialWrites';
import { getErrorMessage } from '@/lib/errors';
import { describeAlgorithm, shortFingerprint } from '@/lib/privateKey';
import { portNumber } from '@/lib/privacy';
import { useConnectionStore } from '@/stores/connectionStore';
import KeyManager from '@/components/connection/KeyManager';
import MobileSheet from './ui/MobileSheet';
import MobileSelect from './ui/MobileSelect';

interface MobileConnectionFormProps {
  open: boolean;
  /** Existing connection when editing; undefined when creating. */
  connection?: SavedConnection;
  onSave: (connection: SavedConnection) => Promise<void> | void;
  onCancel: () => void;
  /**
   * 密钥链写入失败的出路。
   *
   * 浮层保存后**立刻关闭**，自己那条提示活不到用户看见；所以失败要说给外面的既有
   * 报错面（连接列表那条红条）。密钥链不可用不拦保存——连接本身照样存下来。
   */
  onSecretSaveError: (message: string) => void;
}

const inputClass =
  'w-full rounded-lg field px-3 py-2.5 text-body text-fg';
const inputErrorClass =
  'w-full rounded-lg field field-invalid px-3 py-2.5 text-body text-fg';

function Field({
  label,
  error,
  children,
}: {
  label: string;
  error?: string;
  children: ReactNode;
}) {
  return (
    <div>
      <label className="mb-1 block text-meta text-fg-secondary">{label}</label>
      {children}
      {error && <p className="mt-1 text-meta text-red-400">{error}</p>}
    </div>
  );
}

/**
 * Mobile create / edit form for a saved SSH connection.
 * Field model mirrors the desktop ConnectionForm (name/host/port/username/
 * auth/group + ProxyJump). Secrets go to the OS keychain via Rust-side IPC.
 */
export default function MobileConnectionForm({
  open,
  connection,
  onSave,
  onCancel,
  onSecretSaveError,
}: MobileConnectionFormProps) {
  const [name, setName] = useState('');
  const [host, setHost] = useState('');
  const [port, setPort] = useState(DEFAULT_PORT);
  const [portInput, setPortInput] = useState(String(DEFAULT_PORT));
  const [username, setUsername] = useState('');
  const [authMethod, setAuthMethod] = useState('Password');
  const [keyPath, setKeyPath] = useState('');
  const [keyId, setKeyId] = useState('');
  const [keys, setKeys] = useState<StoredKeyMeta[]>([]);
  const [keyManagerTarget, setKeyManagerTarget] = useState<'main' | 'jump' | null>(
    null,
  );
  /** 本地已存了主凭证（密码或密钥密码）——用于"已保存 / 修改 / 清除"的呈现 */
  const [hasSecret, setHasSecret] = useState(false);
  const [secretDirty, setSecretDirty] = useState(false);
  const [group, setGroup] = useState('');
  const [tags, setTags] = useState<string[]>([]);
  const [keepAlive, setKeepAlive] = useState(false);
  /** Optional main credential (password or key passphrase) saved to keychain. */
  const [secret, setSecret] = useState('');
  /**
   * 登录密码：私钥连接也能存（供 agent 执行 sudo 时自动填给远端）。
   * 它不用来登录本连接 —— 见桌面 ConnectionForm 里同一字段的说明。
   */
  const [loginPassword, setLoginPassword] = useState('');
  const [hasLoginPassword, setHasLoginPassword] = useState(false);
  const [loginPasswordDirty, setLoginPasswordDirty] = useState(false);
  /** agent 跑 sudo 时用户亲手输过、已加密保存在本设备的密码（值带目标三元组）。 */
  const [hasSudoPassword, setHasSudoPassword] = useState(false);
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [saving, setSaving] = useState(false);

  // Jump host
  const [useJump, setUseJump] = useState(false);
  const [jumpHost, setJumpHost] = useState('');
  const [jumpPort, setJumpPort] = useState(DEFAULT_PORT);
  const [jumpPortInput, setJumpPortInput] = useState(String(DEFAULT_PORT));
  const [jumpUsername, setJumpUsername] = useState('');
  const [jumpAuthMethod, setJumpAuthMethod] =
    useState<JumpAuthMethod>('withTarget');
  const [jumpKeyPath, setJumpKeyPath] = useState('');
  const [jumpKeyId, setJumpKeyId] = useState('');
  const [jumpPassword, setJumpPassword] = useState('');
  const [jumpPassphrase, setJumpPassphrase] = useState('');
  const [hasJumpPassword, setHasJumpPassword] = useState(false);
  const [hasJumpPassphrase, setHasJumpPassphrase] = useState(false);

  // Bastion (JumpServer)
  const [connectionType, setConnectionType] = useState('');
  const [bastionHost, setBastionHost] = useState('');
  const [bastionPort, setBastionPort] = useState(DEFAULT_PORT);
  const [bastionPortInput, setBastionPortInput] = useState(String(DEFAULT_PORT));
  const [bastionUsername, setBastionUsername] = useState('');
  const [targetAddress, setTargetAddress] = useState('');
  const [targetAccount, setTargetAccount] = useState('');
  const [bastionPassword, setBastionPassword] = useState('');
  const [bastionOtpSeed, setBastionOtpSeed] = useState('');
  /** 连接 JSON 里的纯 `${VAR}` 引用（编辑时随 `connection` 一起进来）。 */
  const [credentialRefs, setCredentialRefs] = useState<Record<string, string>>(
    connection?.credentialRefs ?? {},
  );

  const connections = useConnectionStore((s) => s.connections);

  // Re-init form state each time the sheet opens (create vs edit).
  useEffect(() => {
    if (!open) return;
    setName(connection?.name ?? '');
    setHost(connection?.host ?? '');
    const mainPort = portNumber(connection?.port ?? DEFAULT_PORT);
    setPort(mainPort);
    setPortInput(String(connection?.port ?? DEFAULT_PORT));
    setUsername(connection?.username ?? '');
    setAuthMethod(connection?.authMethod ?? 'Password');
    setKeyPath(connection?.keyPath ?? '');
    setKeyId(connection?.keyId ?? '');
    setGroup(connection?.group ?? '');
    setTags(connection?.tags ?? []);
    setKeepAlive(connection?.keepAlive ?? false);
    setSecret('');
    setHasSecret(false);
    setSecretDirty(false);
    setLoginPassword('');
    setHasLoginPassword(false);
    setLoginPasswordDirty(false);
    setErrors({});
    setSaving(false);
    setUseJump(connection?.useJump ?? false);
    setJumpHost(connection?.jumpHost ?? '');
    const jPort = portNumber(connection?.jumpPort ?? DEFAULT_PORT);
    setJumpPort(jPort);
    setJumpPortInput(String(connection?.jumpPort ?? DEFAULT_PORT));
    setJumpUsername(connection?.jumpUsername ?? '');
    setJumpAuthMethod(connection?.jumpAuthMethod ?? 'withTarget');
    setJumpKeyPath(connection?.jumpKeyPath ?? '');
    setJumpKeyId(connection?.jumpKeyId ?? '');
    setJumpPassword('');
    setJumpPassphrase('');
    setHasJumpPassword(false);
    setHasJumpPassphrase(false);
    setConnectionType(connection?.connectionType ?? '');
    setBastionHost(connection?.bastionHost ?? '');
    const bPort = portNumber(connection?.bastionPort ?? DEFAULT_PORT);
    setBastionPort(bPort);
    setBastionPortInput(String(connection?.bastionPort ?? DEFAULT_PORT));
    setBastionUsername(connection?.bastionUsername ?? '');
    setTargetAddress(connection?.targetAddress ?? '');
    setTargetAccount(connection?.targetAccount ?? '');
    setBastionPassword('');
    setBastionOtpSeed('');
    setCredentialRefs(connection?.credentialRefs ?? {});
  }, [open, connection]);

  // 密钥库列表：进入表单时载入；密钥库浮层关闭后重载（期间可能刚导入或删过）
  useEffect(() => {
    if (!open || keyManagerTarget !== null) return;
    let cancelled = false;
    void (async () => {
      try {
        const list = await tauri.listKeys();
        if (!cancelled) setKeys(list);
      } catch {
        /* 私钥库读取失败不该挡住表单 */
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [open, keyManagerTarget]);

  // 主凭证是否已保存（编辑模式才问得出来）。
  // **依赖当前选择的认证方式，而不是保存时那个**：下面那一行的可见性来自
  // hasSecret，标签与「清除」删的账号来自 authMethod——三者必须同源，否则把私钥
  // 连接改成密码认证后，会沿用「密钥密码已存」这一可见性、显示成「密码 / 已保存
  // 在本设备」、点清除却删掉 {id}（那条是本次改动新引入的 sudo 登录密码）。
  useEffect(() => {
    if (!open || !connection?.id) return;
    let cancelled = false;
    void (async () => {
      try {
        const isPassword = authMethod === 'Password';
        const refs = credentialRefs;
        const [has, hasLogin, sudoPassword] = await Promise.all([
          refs[isPassword ? 'loginPassword' : 'keyPassphrase']
            ? Promise.resolve(true)
            : isPassword
              ? tauri.hasPassword(connection.id)
              : tauri.hasPassphrase(connection.id),
          // 私钥连接下这个账号只服务 sudo 自动填充（用私钥登录用不到它）
          isPassword
            ? Promise.resolve(false)
            : refs.loginPassword
              ? Promise.resolve(true)
              : tauri.hasPassword(connection.id),
          tauri.hasSudoPassword(connection.id),
        ]);
        if (!cancelled) {
          setHasSecret(has);
          setHasLoginPassword(hasLogin);
          setHasSudoPassword(sudoPassword);
        }
      } catch {
        /* keychain optional */
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [open, connection, authMethod, credentialRefs]);

  // Check saved jump credentials when editing a jump-enabled connection.
  useEffect(() => {
    if (!open || !connection?.id || !connection.useJump) return;
    let cancelled = false;
    void (async () => {
      try {
        const refs = credentialRefs;
        const [pw, pp] = await Promise.all([
          refs.jumpPassword
            ? Promise.resolve(true)
            : tauri.hasJumpPassword(connection.id),
          refs.jumpPassphrase
            ? Promise.resolve(true)
            : tauri.hasJumpPassphrase(connection.id),
        ]);
        if (!cancelled) {
          setHasJumpPassword(pw);
          setHasJumpPassphrase(pp);
        }
      } catch {
        /* keychain optional */
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [open, connection, credentialRefs]);

  const buildSaved = (): SavedConnection =>
    buildSavedConnection({
      existing: connection,
      name,
      host,
      port: portInput,
      username,
      authMethod,
      keyId,
      keyPath,
      group,
      tags,
      useJump,
      jumpHost,
      jumpPort: jumpPortInput,
      jumpUsername,
      jumpAuthMethod,
      jumpKeyId,
      jumpKeyPath,
      connectionType,
      bastionHost,
      bastionUsername,
      bastionPort: bastionPortInput,
      targetAddress,
      targetAccount,
      keepAlive,
      credentialRefs,
    });

  const validate = (): boolean => {
    const next = validateConnectionForm({
      name,
      host,
      username,
      port: portInput,
      authMethod,
      keyId,
      keyPath,
      useJump,
      jumpHost,
      jumpUsername,
      jumpPort: jumpPortInput,
      jumpAuthMethod,
      jumpKeyId,
      jumpKeyPath,
      jumpPassword,
      hasJumpPassword,
      connectionType,
      bastionHost,
      bastionUsername,
      bastionPort: bastionPortInput,
      targetAddress,
      targetAccount,
      tags,
    });
    setErrors(next);
    return Object.keys(next).length === 0;
  };

  /** 有几条连接在用这把私钥（含作为跳板机私钥），删除前要提醒清楚。 */
  const keyUsage = (id: string) => keyUsageCount(connections, id);

  /** 按当前表单分支收集本次输入的凭据（空 = 不提交，保持原样）。 */
  const collectCredentialEdits = (): Partial<Record<CredentialRefKind, string>> => {
    const edits: Partial<Record<CredentialRefKind, string>> = {};
    if (connectionType === 'bastion') {
      if (bastionPassword) edits.bastionPassword = bastionPassword;
      if (bastionOtpSeed.trim()) edits.bastionOtpSeed = bastionOtpSeed.trim();
      return edits;
    }
    if (secret) {
      if (authMethod === 'Password') edits.loginPassword = secret;
      else if (authMethod === 'PrivateKey') edits.keyPassphrase = secret;
    }
    // 登录密码：私钥连接下它只服务 agent 的 sudo 自动填充。与密钥密码是两个
    // 密钥链账号（`{id}` vs `pk:{id}`），写串了会让 sudo 静默失效。
    if (authMethod === 'PrivateKey' && loginPassword) {
      edits.loginPassword = loginPassword;
    }
    if (useJump) {
      if (jumpAuthMethod === 'Password' && jumpPassword) {
        edits.jumpPassword = jumpPassword;
      } else if (jumpAuthMethod === 'PrivateKey' && jumpPassphrase) {
        edits.jumpPassphrase = jumpPassphrase;
      }
    }
    return edits;
  };

  /** 清除某个凭据：后端同时移除连接 JSON 引用并删密钥链；成功后刷新连接列表。 */
  const clearCredential = async (kind: CredentialRefKind): Promise<boolean> => {
    if (!connection?.id) return false;
    try {
      await tauri.clearConnectionCredential(connection.id, kind);
      setCredentialRefs((prev) => {
        const next = { ...prev };
        delete next[kind];
        return next;
      });
      void useConnectionStore.getState().fetchConnections({ silent: true });
      return true;
    } catch (err) {
      console.warn('清除已保存的凭证失败:', err);
      return false;
    }
  };

  const handleSave = async () => {
    if (!validate()) return;
    const saved = buildSaved();
    const deletes: CredentialRefKind[] = [];
    if (connectionType !== 'bastion' && !useJump && connection?.id) {
      deletes.push('jumpPassword', 'jumpPassphrase');
    }
    const plan = planCredentialWrites(credentialRefs, collectCredentialEdits(), deletes);
    // 连接类型 / 认证方式改过之后，旧形态的引用不再适用：保存时一并剪掉。
    const refs = pruneCredentialRefs(plan.refs, {
      connectionType,
      authMethod,
      useJump,
      jumpAuthMethod,
    });
    saved.credentialRefs = Object.keys(refs).length ? refs : undefined;
    setSaving(true);
    try {
      // 先落连接 JSON（引用），成功后再动密钥链：两边互斥，顺序反了会在保存失败时
      // 留下"引用还在 / 值已经没了"的半截状态。
      try {
        await onSave(saved);
      } catch (err) {
        console.warn('保存连接失败:', err);
        onSecretSaveError(`保存连接失败：${getErrorMessage(err)}`);
        return;
      }
      try {
        await applyCredentialPlan(saved.id, plan);
      } catch (err) {
        console.warn('保存凭证失败:', err);
        // 凭证没进密钥链这件事必须让用户知道（否则他以为已经记住了，下次又得输）。
        onSecretSaveError(secretSaveFailedMessage('凭证', err, 'form'));
      }
    } finally {
      setSaving(false);
    }
  };

  const secretLabel =
    authMethod === 'Password' ? '密码（可选）' : '密钥密码（可选）';
  const secretPlaceholder = connection?.id
    ? '留空则保持不变'
    : '留空则连接时输入';
  const selectedKey = keys.find((k) => k.id === keyId);
  const selectedJumpKey = keys.find((k) => k.id === jumpKeyId);

  return (
    <MobileSheet
      open={open}
      onClose={onCancel}
      title={connection ? '编辑连接' : '新建连接'}
      footer={
        <div className="flex gap-2">
          <button
            type="button"
            onClick={onCancel}
            className="flex-1 rounded-xl bg-fill px-4 py-3 text-body text-fg-secondary active:bg-state-mid"
          >
            取消
          </button>
          <button
            type="button"
            onClick={() => void handleSave()}
            disabled={saving}
            className="flex-1 rounded-xl bg-indigo-600 px-4 py-3 text-body font-medium text-white active:bg-indigo-500 disabled:opacity-40"
          >
            {saving ? '保存中…' : '保存'}
          </button>
        </div>
      }
    >
      <div className="space-y-3 px-4 pb-3">
        <Field label="名称" error={errors.name}>
          <input
            type="text"
            value={name}
            onChange={(e) => setName(e.target.value)}
            placeholder="我的服务器"
            className={errors.name ? inputErrorClass : inputClass}
          />
        </Field>

        <Field label="连接类型">
          <MobileSelect
            ariaLabel="连接类型"
            title="连接类型"
            value={connectionType}
            onChange={setConnectionType}
            className={inputClass}
            options={[
              { value: '', label: '普通 SSH' },
              { value: 'bastion', label: '堡垒机（JumpServer）' },
            ]}
          />
        </Field>

        {connectionType !== 'bastion' && (
          <>
        <div className="grid grid-cols-3 gap-2">
          <div className="col-span-2">
            <Field label="主机" error={errors.host}>
              <input
                type="text"
                value={host}
                onChange={(e) => setHost(e.target.value)}
                placeholder="192.168.1.100"
                autoCapitalize="off"
                autoCorrect="off"
                spellCheck={false}
                className={errors.host ? inputErrorClass : inputClass}
              />
            </Field>
          </div>
          <Field label="端口" error={errors.port}>
            <input
              type="number"
              inputMode="numeric"
              value={portInput}
              onChange={(e) => {
                const val = e.target.value;
                setPortInput(val);
                const parsed = parsePortInput(val);
                if (parsed !== null) {
                  setPort(parsed);
                }
              }}
              onBlur={() => {
                if (shouldResetPortOnBlur(portInput)) {
                  setPortInput(String(DEFAULT_PORT));
                  setPort(DEFAULT_PORT);
                }
              }}
              className={errors.port ? inputErrorClass : inputClass}
            />
          </Field>
        </div>

        <Field label="用户名" error={errors.username}>
          <input
            type="text"
            value={username}
            onChange={(e) => setUsername(e.target.value)}
            placeholder="root"
            autoCapitalize="off"
            autoCorrect="off"
            spellCheck={false}
            className={errors.username ? inputErrorClass : inputClass}
          />
        </Field>

        <Field label="认证方式">
          <MobileSelect
            ariaLabel="认证方式"
            value={authMethod}
            onChange={(next) => {
              setAuthMethod(next);
              setSecret('');
              setSecretDirty(false);
              // 旧值属于旧账号，先撤下（避免重取回来之前那一行还挂着「清除」），
              // 再由上面的 effect 按新的认证方式重取。
              setHasSecret(false);
            }}
            className={inputClass}
            options={[
              { value: 'Password', label: '密码' },
              { value: 'PrivateKey', label: '私钥' },
            ]}
          />
        </Field>

        {authMethod === 'PrivateKey' && (
          <>
            <Field label="私钥">
              <div className="flex gap-2">
                <MobileSelect
                  ariaLabel="私钥"
                  title="选择私钥"
                  value={keyId}
                  onChange={(id) => {
                    setKeyId(id);
                    if (id) setKeyPath('');
                  }}
                  className={`min-w-0 flex-1 ${inputClass}`}
                  options={[
                    {
                      value: '',
                      label: keys.length > 0 ? '未选择' : '还没有导入私钥',
                    },
                    ...keys.map((key) => ({
                      value: key.id,
                      label: `${key.name}（${describeAlgorithm(key.algorithm)}${
                        key.encrypted ? ' · 带密码' : ''
                      }）`,
                    })),
                  ]}
                />
                <button
                  type="button"
                  onClick={() => setKeyManagerTarget('main')}
                  className="shrink-0 rounded-lg bg-fill px-3 py-2.5 text-body text-fg active:bg-state-mid"
                >
                  选择 / 导入…
                </button>
              </div>
              <p className="mt-1 text-caption leading-relaxed text-fg-tertiary">
                {selectedKey
                  ? `${describeAlgorithm(selectedKey.algorithm)} · ${shortFingerprint(selectedKey.fingerprint)}`
                  : '从手机里挑一个密钥文件，或直接粘贴私钥内容。'}
              </p>
            </Field>

            {!keyId && (
              <Field label="私钥路径（高级）" error={errors.keyPath}>
                <input
                  type="text"
                  value={keyPath}
                  onChange={(e) => setKeyPath(e.target.value)}
                  placeholder="~/.ssh/id_rsa"
                  autoCapitalize="off"
                  autoCorrect="off"
                  spellCheck={false}
                  className={errors.keyPath ? inputErrorClass : inputClass}
                />
              </Field>
            )}
          </>
        )}

        {hasSecret && !secretDirty && !secret ? (
          <Field label={authMethod === 'Password' ? '密码' : '密钥密码'}>
            <div className="flex items-center justify-between gap-2">
              <span className="text-body text-fg-secondary">已保存在本设备</span>
              <div className="flex gap-2">
                <button
                  type="button"
                  onClick={() => setSecretDirty(true)}
                  className="rounded-lg bg-state-mid px-3 py-1.5 text-caption text-fg active:bg-state-mid hit-area"
                >
                  修改
                </button>
                <button
                  type="button"
                  onClick={() =>
                    void (async () => {
                      const ok = await clearCredential(
                        authMethod === 'Password'
                          ? 'loginPassword'
                          : 'keyPassphrase',
                      );
                      if (ok) {
                        setHasSecret(false);
                        setSecret('');
                        setSecretDirty(false);
                      }
                    })()
                  }
                  className="rounded-lg px-3 py-1.5 text-caption text-red-400/80 active:bg-state-soft hit-area"
                >
                  清除
                </button>
              </div>
            </div>
          </Field>
        ) : (
          <Field label={secretLabel}>
            <input
              type="password"
              value={secret}
              onChange={(e) => {
                setSecret(e.target.value);
                setSecretDirty(true);
              }}
              placeholder={secretPlaceholder}
              autoComplete="new-password"
              className={inputClass}
            />
            <p className="mt-1 text-caption leading-relaxed text-fg-disabled">
              填写后加密保存到本设备，连接时自动使用。
            </p>
          </Field>
        )}

        {/* 登录密码：与登录无关，只给 agent 执行 sudo 时自动填给远端 */}
        {authMethod === 'PrivateKey' &&
          (hasLoginPassword && !loginPasswordDirty && !loginPassword ? (
            <Field label="登录密码">
              <div className="flex items-center justify-between gap-2">
                <span className="text-body text-fg-secondary">已保存在本设备</span>
                <div className="flex gap-2">
                  <button
                    type="button"
                    onClick={() => setLoginPasswordDirty(true)}
                    className="rounded-lg bg-state-mid px-3 py-1.5 text-caption text-fg active:bg-state-mid hit-area"
                  >
                    修改
                  </button>
                  <button
                    type="button"
                    onClick={() =>
                      void (async () => {
                        const ok = await clearCredential('loginPassword');
                        if (ok) {
                          setHasLoginPassword(false);
                          setLoginPassword('');
                          setLoginPasswordDirty(false);
                        }
                      })()
                    }
                    className="rounded-lg px-3 py-1.5 text-caption text-red-400/80 active:bg-state-soft hit-area"
                  >
                    清除
                  </button>
                </div>
              </div>
            </Field>
          ) : (
            <Field label="登录密码（可选）">
              <input
                type="password"
                value={loginPassword}
                onChange={(e) => {
                  setLoginPassword(e.target.value);
                  setLoginPasswordDirty(true);
                }}
                placeholder="留空则不自动填充"
                autoComplete="new-password"
                className={inputClass}
              />
              <p className="mt-1 text-caption leading-relaxed text-fg-disabled">
                本连接用私钥登录，用不到它。填了之后 agent 执行 sudo
                时会自动填给远端。
              </p>
            </Field>
          ))}

        {/* agent 跑 sudo 时亲手输过、已加密保存的密码。跟登录密码是两个槽位，只清这一条。 */}
        {connection?.id && hasSudoPassword && (
          <Field label="sudo 密码">
            <div className="flex items-center justify-between gap-2">
              <span className="text-body text-fg-secondary">已保存在本设备</span>
              <button
                type="button"
                onClick={() =>
                  void (async () => {
                    if (!connection?.id) return;
                    try {
                      await tauri.deleteSudoPassword(connection.id);
                      setHasSudoPassword(false);
                    } catch {
                      /* keychain optional */
                    }
                  })()
                }
                className="rounded-lg px-3 py-1.5 text-caption text-red-400/80 active:bg-state-soft hit-area"
              >
                清除
              </button>
            </div>
          </Field>
        )}
        </>
      )}

      {connectionType === 'bastion' && (
        <>
          <div className="grid grid-cols-3 gap-2">
            <div className="col-span-2">
              <Field label="堡垒机主机" error={errors.bastionHost}>
                <input
                  type="text"
                  value={bastionHost}
                  onChange={(e) => setBastionHost(e.target.value)}
                  placeholder="192.168.1.100"
                  autoCapitalize="off"
                  autoCorrect="off"
                  spellCheck={false}
                  className={errors.bastionHost ? inputErrorClass : inputClass}
                />
              </Field>
            </div>
            <Field label="端口" error={errors.bastionPort}>
              <input
                type="number"
                inputMode="numeric"
                value={bastionPortInput}
                onChange={(e) => {
                  const val = e.target.value;
                  setBastionPortInput(val);
                  const parsed = parsePortInput(val);
                  if (parsed !== null) setBastionPort(parsed);
                }}
                onBlur={() => {
                  if (shouldResetPortOnBlur(bastionPortInput)) {
                    setBastionPortInput(String(DEFAULT_PORT));
                    setBastionPort(DEFAULT_PORT);
                  }
                }}
                className={errors.bastionPort ? inputErrorClass : inputClass}
              />
            </Field>
          </div>

          <Field label="堡垒机用户名" error={errors.bastionUsername}>
            <input
              type="text"
              value={bastionUsername}
              onChange={(e) => setBastionUsername(e.target.value)}
              placeholder="堡垒机账号"
              autoCapitalize="off"
              autoCorrect="off"
              spellCheck={false}
              className={errors.bastionUsername ? inputErrorClass : inputClass}
            />
          </Field>

          <Field label="堡垒机密码">
            <input
              type="password"
              value={bastionPassword}
              onChange={(e) => setBastionPassword(e.target.value)}
              placeholder={connection?.id ? '留空则保持不变' : '登录密码'}
              autoComplete="new-password"
              className={inputClass}
            />
            {connection?.id && (
              <button
                type="button"
                onClick={() =>
                  void (async () => {
                    if (await clearCredential('bastionPassword')) {
                      setBastionPassword('');
                    }
                  })()
                }
                className="mt-1 rounded-lg px-3 py-1.5 text-caption text-red-400/80 active:bg-state-soft hit-area"
              >
                清除已保存的密码
              </button>
            )}
          </Field>

          <Field label="OTP 种子（可选，base32）">
            <input
              type="text"
              value={bastionOtpSeed}
              onChange={(e) => setBastionOtpSeed(e.target.value)}
              placeholder="有则自动算验证码，没有则连接时手输"
              autoCapitalize="off"
              autoCorrect="off"
              spellCheck={false}
              className={inputClass}
            />
            {connection?.id && (
              <button
                type="button"
                onClick={() =>
                  void (async () => {
                    if (await clearCredential('bastionOtpSeed')) {
                      setBastionOtpSeed('');
                    }
                  })()
                }
                className="mt-1 rounded-lg px-3 py-1.5 text-caption text-red-400/80 active:bg-state-soft hit-area"
              >
                清除已保存的 OTP 种子
              </button>
            )}
          </Field>

          <div className="grid grid-cols-2 gap-2">
            <Field label="目标地址（可选）" error={errors.targetAddress}>
              <input
                type="text"
                value={targetAddress}
                onChange={(e) => setTargetAddress(e.target.value)}
                placeholder="192.168.1.100"
                autoCapitalize="off"
                autoCorrect="off"
                spellCheck={false}
                className={errors.targetAddress ? inputErrorClass : inputClass}
              />
            </Field>
            <Field label="目标账号（可选）">
              <input
                type="text"
                value={targetAccount}
                onChange={(e) => setTargetAccount(e.target.value)}
                placeholder="目标机账号"
                autoCapitalize="off"
                autoCorrect="off"
                spellCheck={false}
                className={inputClass}
              />
            </Field>
          </div>
          <p className="text-caption leading-relaxed text-fg-tertiary">
            填了目标地址和账号会直达目标机；都不填则登录后停在堡垒机菜单。
          </p>
        </>
      )}

        <Field label="分组（可选）">
          <input
            type="text"
            value={group}
            onChange={(e) => setGroup(e.target.value)}
            placeholder="生产环境"
            className={inputClass}
          />
        </Field>

        <div className="flex items-center justify-between gap-3 rounded-xl border border-edge-subtle bg-surface/40 px-3 py-3">
          <div className="min-w-0">
            <p className="text-body font-medium text-fg-secondary">自动保活</p>
            <p className="mt-0.5 text-caption leading-relaxed text-fg-tertiary">
              每 3 分钟在后台发送一次保活请求，避免堡垒机或服务器因空闲断开连接。
            </p>
          </div>
          <button
            type="button"
            role="switch"
            aria-checked={keepAlive}
            aria-label="自动保活"
            onClick={() => setKeepAlive((v) => !v)}
            className={`relative inline-flex h-5 w-9 flex-shrink-0 items-center rounded-full transition-colors ${
              keepAlive ? 'bg-indigo-600' : 'bg-zinc-700'
            }`}
          >
            <span
              className={`inline-block h-3.5 w-3.5 transform rounded-full bg-white transition-transform ${
                keepAlive ? 'translate-x-[18px]' : 'translate-x-0.5'
              }`}
            />
          </button>
        </div>

        {connectionType !== 'bastion' && (
          <>
        {/* Jump host (ProxyJump) */}
        <div className="rounded-xl border border-edge-subtle bg-surface/40">
          <button
            type="button"
            onClick={() => setUseJump((v) => !v)}
            className="flex w-full items-center justify-between rounded-xl px-3 py-3 text-body text-fg-secondary active:bg-state-soft/50"
          >
            <span className="font-medium">跳板机（可选）</span>
            <span
              className={`relative inline-flex h-5 w-9 items-center rounded-full transition-colors ${
                useJump ? 'bg-indigo-600' : 'bg-zinc-700'
              }`}
              role="switch"
              aria-checked={useJump}
            >
              <span
                className={`inline-block h-3.5 w-3.5 transform rounded-full bg-white transition-transform ${
                  useJump ? 'translate-x-[18px]' : 'translate-x-0.5'
                }`}
              />
            </span>
          </button>

          {useJump && (
            <div className="space-y-3 border-t border-edge-subtle px-3 pb-3 pt-3">
              <div className="grid grid-cols-3 gap-2">
                <div className="col-span-2">
                  <Field label="主机" error={errors.jumpHost}>
                    <input
                      type="text"
                      value={jumpHost}
                      onChange={(e) => setJumpHost(e.target.value)}
                      placeholder="bastion.example.com"
                      autoCapitalize="off"
                      autoCorrect="off"
                      spellCheck={false}
                      className={errors.jumpHost ? inputErrorClass : inputClass}
                    />
                  </Field>
                </div>
                <Field label="端口" error={errors.jumpPort}>
                  <input
                    type="number"
                    inputMode="numeric"
                    value={jumpPortInput}
                    onChange={(e) => {
                      const val = e.target.value;
                      setJumpPortInput(val);
                      const parsed = parsePortInput(val);
                      if (parsed !== null) {
                        setJumpPort(parsed);
                      }
                    }}
                    onBlur={() => {
                      if (shouldResetPortOnBlur(jumpPortInput)) {
                        setJumpPortInput(String(DEFAULT_PORT));
                        setJumpPort(DEFAULT_PORT);
                      }
                    }}
                    className={errors.jumpPort ? inputErrorClass : inputClass}
                  />
                </Field>
              </div>

              <Field label="用户名" error={errors.jumpUsername}>
                <input
                  type="text"
                  value={jumpUsername}
                  onChange={(e) => setJumpUsername(e.target.value)}
                  placeholder="jumpuser"
                  autoCapitalize="off"
                  autoCorrect="off"
                  spellCheck={false}
                  className={
                    errors.jumpUsername ? inputErrorClass : inputClass
                  }
                />
              </Field>

              <Field label="认证方式">
                <MobileSelect<JumpAuthMethod>
                  ariaLabel="跳板机认证方式"
                  title="认证方式"
                  value={jumpAuthMethod}
                  onChange={(next) => {
                    setJumpAuthMethod(next);
                    setJumpPassword('');
                    setJumpPassphrase('');
                  }}
                  className={inputClass}
                  options={[
                    { value: 'withTarget', label: '和目标相同' },
                    { value: 'Password', label: '密码' },
                    { value: 'PrivateKey', label: '私钥' },
                  ]}
                />
              </Field>

              {jumpAuthMethod === 'Password' && (
                <Field
                  label={hasJumpPassword ? '密码（已设置）' : '密码'}
                  error={errors.jumpPassword}
                >
                  <input
                    type="password"
                    value={jumpPassword}
                    onChange={(e) => setJumpPassword(e.target.value)}
                    placeholder={
                      hasJumpPassword ? '留空则保持不变' : '跳板机密码'
                    }
                    autoComplete="new-password"
                    className={
                      errors.jumpPassword ? inputErrorClass : inputClass
                    }
                  />
                </Field>
              )}

              {jumpAuthMethod === 'PrivateKey' && (
                <>
                  <Field label="私钥">
                    <div className="flex gap-2">
                      <MobileSelect
                        ariaLabel="跳板机私钥"
                        title="选择私钥"
                        value={jumpKeyId}
                        onChange={(id) => {
                          setJumpKeyId(id);
                          if (id) setJumpKeyPath('');
                        }}
                        className={`min-w-0 flex-1 ${inputClass}`}
                        options={[
                          {
                            value: '',
                            label: keys.length > 0 ? '未选择' : '还没有导入私钥',
                          },
                          ...keys.map((key) => ({
                            value: key.id,
                            label: `${key.name}（${describeAlgorithm(key.algorithm)}）`,
                          })),
                        ]}
                      />
                      <button
                        type="button"
                        onClick={() => setKeyManagerTarget('jump')}
                        className="shrink-0 rounded-lg bg-fill px-3 py-2.5 text-body text-fg active:bg-state-mid"
                      >
                        选择 / 导入…
                      </button>
                    </div>
                    {selectedJumpKey && (
                      <p className="mt-1 text-caption leading-relaxed text-fg-tertiary">
                        {describeAlgorithm(selectedJumpKey.algorithm)} ·{' '}
                        {shortFingerprint(selectedJumpKey.fingerprint)}
                      </p>
                    )}
                  </Field>

                  {!jumpKeyId && (
                    <Field label="私钥路径（高级）" error={errors.jumpKeyPath}>
                      <input
                        type="text"
                        value={jumpKeyPath}
                        onChange={(e) => setJumpKeyPath(e.target.value)}
                        placeholder="~/.ssh/id_rsa"
                        autoCapitalize="off"
                        autoCorrect="off"
                        spellCheck={false}
                        className={
                          errors.jumpKeyPath ? inputErrorClass : inputClass
                        }
                      />
                    </Field>
                  )}
                  <Field
                    label={
                      hasJumpPassphrase
                        ? '密钥密码（已设置）'
                        : '密钥密码（可选）'
                    }
                  >
                    <input
                      type="password"
                      value={jumpPassphrase}
                      onChange={(e) => setJumpPassphrase(e.target.value)}
                      placeholder={
                        hasJumpPassphrase ? '留空则保持不变' : '私钥 passphrase'
                      }
                      autoComplete="new-password"
                      className={inputClass}
                    />
                  </Field>
                </>
              )}
            </div>
          )}
        </div>
          </>
        )}
      </div>

      {/* 私钥库：选文件 / 粘贴内容 / 重命名 / 删除都在同一个界面里。
          浮层叠在表单之上，返回键由 MobileSheet 自己接管，先关它再关表单。 */}
      <MobileSheet
        open={keyManagerTarget !== null}
        onClose={() => setKeyManagerTarget(null)}
        title="私钥"
      >
        <KeyManager
          variant="mobile"
          selectedId={keyManagerTarget === 'jump' ? jumpKeyId : keyId}
          onSelect={(id) => {
            if (keyManagerTarget === 'jump') {
              setJumpKeyId(id ?? '');
              if (id) setJumpKeyPath('');
            } else {
              setKeyId(id ?? '');
              if (id) setKeyPath('');
            }
          }}
          usageOf={keyUsage}
        />
      </MobileSheet>
    </MobileSheet>
  );
}
