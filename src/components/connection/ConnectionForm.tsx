import { useEffect, useState } from 'react';
import type {
  CredentialRefKind,
  JumpAuthMethod,
  SavedConnection,
  StoredKeyMeta,
} from '@/lib/types';
import { DEFAULT_PORT } from '@/lib/constants';
import * as tauri from '@/lib/tauri';
import type { StoredSecretShape } from '@/lib/tauri';
import {
  buildSavedConnection,
  keyUsageCount,
  parsePortInput,
  planCredentialWrites,
  pruneCredentialRefs,
  referencedUndefinedEnvVars,
  secretSaveFailedMessage,
  shouldResetPortOnBlur,
  validateConnectionForm,
} from '@/lib/connectionFormModel';
import type { CredentialPlan } from '@/lib/connectionFormModel';
import { applyCredentialPlan } from '@/lib/credentialWrites';
import { getErrorMessage } from '@/lib/errors';
import { describeAlgorithm, shortFingerprint } from '@/lib/privateKey';
import { portNumber } from '@/lib/privacy';
import { useConnectionStore } from '@/stores/connectionStore';
import { useSettingsStore } from '@/stores/settingsStore';
import Button from '@/components/ui/Button';
import Input from '@/components/ui/Input';
import Modal from '@/components/ui/Modal';
import Select from '@/components/ui/Select';
import Toggle from '@/components/ui/Toggle';
import KeyManager from './KeyManager';
import SecretInput from './SecretInput';
import TagInput from './TagInput';

interface Props {
  connection?: SavedConnection;
  onSave: (connection: SavedConnection) => Promise<void> | void;
  onCancel: () => void;
  onTestConnection?: (connection: SavedConnection) => void;
  /**
   * 密钥链写入失败的出路。
   *
   * 表单保存后**立刻关闭**，自己那条提示活不到用户看见；所以失败要说给外面的既有
   * 报错面（连接列表那条红条）。密钥链不可用不拦保存——连接本身照样存下来。
   */
  onSecretsSaveError: (message: string) => void;
}

export default function ConnectionForm({
  connection,
  onSave,
  onCancel,
  onTestConnection,
  onSecretsSaveError,
}: Props) {
  const [name, setName] = useState(connection?.name ?? '');
  const [host, setHost] = useState(connection?.host ?? '');
  const [port, setPort] = useState<number>(
    connection ? portNumber(connection.port) : DEFAULT_PORT,
  );
  const [portInput, setPortInput] = useState(String(connection?.port ?? DEFAULT_PORT));
  const [username, setUsername] = useState(connection?.username ?? '');
  const [authMethod, setAuthMethod] = useState(connection?.authMethod ?? 'Password');
  const [keyPath, setKeyPath] = useState(connection?.keyPath ?? '');
  const [keyId, setKeyId] = useState(connection?.keyId ?? '');
  const [passphrase, setPassphrase] = useState('');
  const [passphraseShape, setPassphraseShape] =
    useState<StoredSecretShape>('none');
  /**
   * 登录密码：**私钥连接也能存一个**。
   *
   * 它不用来登录（登录用的是私钥），存在的理由是 agent 执行 `sudo` 时可能把它
   * 借去当 sudo 密码（command_exec 的 askpass 桥：同一条连接、sudo 问的正是
   * 登录用户本人时才借，见 `command_exec/sudo.rs`）。
   */
  const [loginPassword, setLoginPassword] = useState('');
  const [loginPasswordShape, setLoginPasswordShape] =
    useState<StoredSecretShape>('none');
  /** agent 执行 sudo 时用户亲手输过、已加密保存在本设备的密码（值带目标三元组）。 */
  const [hasSudoPassword, setHasSudoPassword] = useState(false);
  const [keys, setKeys] = useState<StoredKeyMeta[]>([]);
  const [keyManagerTarget, setKeyManagerTarget] = useState<'main' | 'jump' | null>(
    null,
  );
  const [group, setGroup] = useState(connection?.group ?? '');
  const [tags, setTags] = useState<string[]>(connection?.tags ?? []);
  const [keepAlive, setKeepAlive] = useState(connection?.keepAlive ?? false);
  const [errors, setErrors] = useState<Record<string, string>>({});

  // Jump host
  const [useJump, setUseJump] = useState(connection?.useJump ?? false);
  const [jumpHost, setJumpHost] = useState(connection?.jumpHost ?? '');
  const [jumpPort, setJumpPort] = useState<number>(
    portNumber(connection?.jumpPort ?? DEFAULT_PORT),
  );
  const [jumpPortInput, setJumpPortInput] = useState(String(connection?.jumpPort ?? DEFAULT_PORT));
  const [jumpUsername, setJumpUsername] = useState(connection?.jumpUsername ?? '');
  const [jumpAuthMethod, setJumpAuthMethod] = useState<JumpAuthMethod>(
    connection?.jumpAuthMethod ?? 'withTarget',
  );
  const [jumpKeyPath, setJumpKeyPath] = useState(connection?.jumpKeyPath ?? '');
  const [jumpKeyId, setJumpKeyId] = useState(connection?.jumpKeyId ?? '');
  const [jumpPassword, setJumpPassword] = useState('');
  const [jumpPassphrase, setJumpPassphrase] = useState('');
  const [jumpPasswordShape, setJumpPasswordShape] =
    useState<StoredSecretShape>('none');
  const [jumpPassphraseShape, setJumpPassphraseShape] =
    useState<StoredSecretShape>('none');

  // Bastion (JumpServer)
  const [connectionType, setConnectionType] = useState(connection?.connectionType ?? '');
  const [bastionHost, setBastionHost] = useState(connection?.bastionHost ?? '');
  const [bastionPort, setBastionPort] = useState<number>(
    portNumber(connection?.bastionPort ?? DEFAULT_PORT),
  );
  const [bastionPortInput, setBastionPortInput] = useState(
    String(connection?.bastionPort ?? DEFAULT_PORT),
  );
  const [bastionUsername, setBastionUsername] = useState(connection?.bastionUsername ?? '');
  const [targetAddress, setTargetAddress] = useState(connection?.targetAddress ?? '');
  const [targetAccount, setTargetAccount] = useState(connection?.targetAccount ?? '');
  const [bastionPassword, setBastionPassword] = useState('');
  const [bastionPasswordShape, setBastionPasswordShape] =
    useState<StoredSecretShape>('none');
  const [bastionOtpSeed, setBastionOtpSeed] = useState('');
  const [bastionOtpSeedShape, setBastionOtpSeedShape] =
    useState<StoredSecretShape>('none');

  /** 连接 JSON 里的纯 `${VAR}` 引用（编辑时随 `connection` 一起进来）。 */
  const [credentialRefs, setCredentialRefs] = useState<Record<string, string>>(
    connection?.credentialRefs ?? {},
  );

  const connections = useConnectionStore((s) => s.connections);
  const environmentVariables = useSettingsStore((s) => s.settings.environmentVariables);

  // 密钥库列表：进入表单时载入；密钥库弹层关闭后重载（期间可能刚导入或删过）。
  // keyManagerTarget 回到 null 就是"弹层刚关上"，这样导入完立刻能在下拉里看到。
  useEffect(() => {
    if (keyManagerTarget !== null) return;
    let cancelled = false;
    void (async () => {
      try {
        const list = await tauri.listKeys();
        if (!cancelled) setKeys(list);
      } catch (err) {
        console.warn('读取私钥库失败:', err);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [keyManagerTarget]);

  // 已保存凭证的形态（编辑模式才问得出来）。
  //
  // 只问「有没有 / 是不是 `${变量}` 引用」，密码原文永远不出后端。表单据此把输入框
  // 回显成 `********`；引用型直接显示引用原文（`${VAR}`，变量名不是秘密）。以前这些都
  // 直接渲染成空输入框 / 「已保存」行，用户看不出到底录没录。sudo 密码不在表单里编辑，只取一个布尔。
  useEffect(() => {
    if (!connection?.id) return;
    let cancelled = false;
    const id = connection.id;
    setCredentialRefs(connection.credentialRefs ?? {});
    void (async () => {
      try {
        const [
          nextPassphrase,
          nextLoginPassword,
          nextJumpPassword,
          nextJumpPassphrase,
          nextBastionPassword,
          nextBastionOtpSeed,
          sudoPassword,
        ] = await Promise.all([
          tauri.storedSecretShape(id, 'passphrase'),
          tauri.storedSecretShape(id, 'login_password'),
          tauri.storedSecretShape(id, 'jump_password'),
          tauri.storedSecretShape(id, 'jump_passphrase'),
          tauri.storedSecretShape(id, 'bastion_password'),
          tauri.storedSecretShape(id, 'bastion_otp_seed'),
          tauri.hasSudoPassword(id),
        ]);
        if (!cancelled) {
          setPassphraseShape(nextPassphrase);
          setLoginPasswordShape(nextLoginPassword);
          setJumpPasswordShape(nextJumpPassword);
          setJumpPassphraseShape(nextJumpPassphrase);
          setBastionPasswordShape(nextBastionPassword);
          setBastionOtpSeedShape(nextBastionOtpSeed);
          setHasSudoPassword(sudoPassword);
        }
      } catch (err) {
        console.warn('检查已保存的凭证失败:', err);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [connection?.id]);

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
      hasJumpPassword: jumpPasswordShape !== 'none',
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

  /** 已保存形态：连接 JSON 里有纯引用时优先按环境变量引用显示。 */
  const storedShape = (
    kind: CredentialRefKind,
    shape: StoredSecretShape,
    enabled = true,
  ): StoredSecretShape =>
    !enabled ? 'none' : credentialRefs[kind] ? 'env' : shape;

  /** 已保存的 `${VAR}` 引用原文，供密码框直接显示变量名而不是打码。 */
  const storedEnvRef = (kind: CredentialRefKind): string | undefined =>
    credentialRefs[kind];

  /** 按当前表单分支收集本次输入的凭据（空 = 不提交，保持原样）。 */
  const collectCredentialEdits = (): Partial<Record<CredentialRefKind, string>> => {
    const edits: Partial<Record<CredentialRefKind, string>> = {};
    if (connectionType === 'bastion') {
      if (bastionPassword) edits.bastionPassword = bastionPassword;
      if (bastionOtpSeed.trim()) edits.bastionOtpSeed = bastionOtpSeed.trim();
      return edits;
    }
    if (authMethod === 'PrivateKey' && passphrase) {
      edits.keyPassphrase = passphrase;
    }
    // 登录密码。密码认证下它就是 SSH 登录密码；私钥连接下供 agent 的 sudo 自动填充。
    if (loginPassword) edits.loginPassword = loginPassword;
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

  const clearPassphrase = async () => {
    if (await clearCredential('keyPassphrase')) {
      setPassphraseShape('none');
      setPassphrase('');
    }
  };

  /** 删掉 account = 连接 id 的那条：密码认证下它就是登录密码，私钥连接下它是给
   *  agent 的 sudo 自动填充用的登录密码——同一个账号，两个分支共用这一个清除动作。 */
  const clearLoginPassword = async () => {
    if (await clearCredential('loginPassword')) {
      setLoginPasswordShape('none');
      setLoginPassword('');
    }
  };

  /** 清掉已保存的堡垒机密码。 */
  const clearBastionPassword = async () => {
    if (await clearCredential('bastionPassword')) {
      setBastionPasswordShape('none');
      setBastionPassword('');
    }
  };

  /** 清掉已保存的堡垒机 OTP 种子（表单里留空 = 保持不变，删除只能走这里）。 */
  const clearBastionOtpSeed = async () => {
    if (await clearCredential('bastionOtpSeed')) {
      setBastionOtpSeedShape('none');
      setBastionOtpSeed('');
    }
  };

  /** 只清 sudo 密码，不动登录凭据——它俩是两条独立的密钥链条目。 */
  const clearSudoPassword = async () => {
    if (!connection?.id) return;
    try {
      await tauri.deleteSudoPassword(connection.id);
      setHasSudoPassword(false);
    } catch (err) {
      console.warn('清除已保存的 sudo 密码失败:', err);
    }
  };

  const handleSave = async () => {
    if (!validate()) return;
    const saved = buildSaved();
    const deletes: CredentialRefKind[] = [];
    if (connectionType !== 'bastion' && !useJump && connection?.id) {
      // 关闭跳板机：与旧行为一致地清掉已保存的跳板机凭据，同时移除对应引用。
      deletes.push('jumpPassword', 'jumpPassphrase');
    }
    const plan: CredentialPlan = planCredentialWrites(
      credentialRefs,
      collectCredentialEdits(),
      deletes,
    );
    // 连接类型 / 认证方式改过之后，旧形态的引用不再适用：保存时一并剪掉。
    const refs = pruneCredentialRefs(plan.refs, {
      connectionType,
      authMethod,
      useJump,
      jumpAuthMethod,
    });
    saved.credentialRefs = Object.keys(refs).length ? refs : undefined;

    // 先落连接 JSON（引用），成功后再动密钥链：两边互斥，顺序反了会在保存失败时
    // 留下"引用还在 / 值已经没了"的半截状态。
    try {
      await onSave(saved);
    } catch (err) {
      console.warn('保存连接失败:', err);
      onSecretsSaveError(`保存连接失败：${getErrorMessage(err)}`);
      return;
    }
    try {
      await applyCredentialPlan(saved.id, plan);
    } catch (err) {
      console.warn('保存凭证失败:', err);
      // 凭证没进密钥链这件事必须让用户知道（否则他以为已经记住了，下次又得输）。
      // 连接本身照存——这是既有的取舍：密钥链不可用不该挡着保存/连接。
      onSecretsSaveError(secretSaveFailedMessage('凭证', err, 'form'));
    }
    // 引用了未定义环境变量：不拦保存，但提醒一句（连接时 Rust 侧会报「未定义」）。
    const undefinedVars = referencedUndefinedEnvVars(environmentVariables, [
      host,
      username,
      portInput,
      jumpHost,
      jumpUsername,
      jumpPortInput,
      bastionHost,
      bastionUsername,
      bastionPortInput,
      targetAddress,
      targetAccount,
      keyPath,
      jumpKeyPath,
      bastionPassword,
      bastionOtpSeed,
      passphrase,
      loginPassword,
      jumpPassword,
      jumpPassphrase,
    ]);
    if (undefinedVars.length > 0) {
      onSecretsSaveError(
        `引用了未定义的环境变量：${undefinedVars.map((v) => `\${${v}}`).join('、')}，连接时可能失败`,
      );
    }
  };

  const handleTest = () => {
    if (!validate()) return;
    onTestConnection?.(buildSaved());
  };

  const selectedKey = keys.find((k) => k.id === keyId);
  const selectedJumpKey = keys.find((k) => k.id === jumpKeyId);

  return (
    <div className="px-4 pb-4 pt-1 space-y-4">
      <Input
        label="名称"
        value={name}
        onChange={(e) => setName(e.target.value)}
        placeholder="我的服务器"
        error={errors.name}
      />

      <div>
        <label className="block text-meta font-medium text-fg-secondary mb-1">
          连接类型
        </label>
        <Select
          className="w-full"
          ariaLabel="连接类型"
          value={connectionType}
          onChange={setConnectionType}
          options={[
            { value: '', label: '普通 SSH' },
            { value: 'bastion', label: '堡垒机（JumpServer）' },
          ]}
        />
      </div>

      {connectionType !== 'bastion' && (
        <>
          <div className="grid grid-cols-3 gap-3">
        <div className="col-span-2">
          <Input
            label="主机"
            value={host}
            onChange={(e) => setHost(e.target.value)}
            placeholder="192.168.1.100"
            error={errors.host}
          />
        </div>
        <Input
          label="端口"
          type="text"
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
          error={errors.port}
        />
      </div>

      <Input
        label="用户名"
        value={username}
        onChange={(e) => setUsername(e.target.value)}
        placeholder="root"
        error={errors.username}
      />

      <div>
        <label className="block text-meta font-medium text-fg-secondary mb-1">
          认证方式
        </label>
        <Select
          className="w-full"
          ariaLabel="认证方式"
          value={authMethod}
          onChange={setAuthMethod}
          options={[
            { value: 'Password', label: '密码' },
            { value: 'PrivateKey', label: '私钥' },
          ]}
        />
      </div>

      {/*
        密码认证的登录密码。新建时也给输入框（以前只有编辑模式才有「重设密码」，
        新建连接根本无处录密码）；已保存时回显 `********`，一眼看得出来录没录。
      */}
      {authMethod === 'Password' && (
        <SecretInput
          label="密码（可选）"
          value={loginPassword}
          onChange={setLoginPassword}
          stored={storedShape('loginPassword', loginPasswordShape, Boolean(connection?.id))}
          envRef={storedEnvRef('loginPassword')}
          placeholder={
            connection?.id ? '留空则保持不变' : '留空则连接时输入'
          }
          onClear={
            connection?.id ? () => void clearLoginPassword() : undefined
          }
        />
      )}

      {/* agent 跑 sudo 时用户亲手输过、且已加密保存的密码。跟登录密码是两个槽位，
          只清这一条；改了地址 / 用户名后旧的那份不再匹配，会重新问。 */}
      {connection?.id && hasSudoPassword && (
        <div className="flex items-center justify-between gap-2">
          <span className="text-body text-fg-secondary">sudo 密码：已保存</span>
          <Button
            variant="ghost"
            size="sm"
            onClick={() => void clearSudoPassword()}
          >
            清除
          </Button>
        </div>
      )}

      {authMethod === 'PrivateKey' && (
        <>
          <div>
            <label className="block text-meta font-medium text-fg-secondary mb-1">
              私钥
            </label>
            <div className="flex gap-2 items-center">
              <Select
                className="min-w-0 flex-1"
                ariaLabel="私钥"
                value={keyId}
                onChange={(v) => {
                  setKeyId(v);
                  if (v) setKeyPath('');
                }}
                options={[
                  {
                    value: '',
                    label: keys.length > 0 ? '未选择（也可在下方直接填路径）' : '还没有导入私钥',
                  },
                  ...keys.map((key) => ({
                    value: key.id,
                    label: `${key.name}（${describeAlgorithm(key.algorithm)}${key.encrypted ? ' · 带密码' : ''}）`,
                  })),
                ]}
              />
              <Button
                variant="secondary"
                onClick={() => setKeyManagerTarget('main')}
                size="lg"
              className="whitespace-nowrap"
              >
                选择 / 导入…
              </Button>
            </div>
            {selectedKey && (
              <p className="mt-1 text-meta text-fg-tertiary">
                {describeAlgorithm(selectedKey.algorithm)} ·{' '}
                {shortFingerprint(selectedKey.fingerprint)} · 共{' '}
                {keyUsage(selectedKey.id)} 条连接在用
              </p>
            )}
          </div>

          {!keyId && (
            <Input
              label="私钥路径（高级）"
              value={keyPath}
              onChange={(e) => setKeyPath(e.target.value)}
              placeholder="~/.ssh/id_rsa"
              error={errors.keyPath}
            />
          )}

          <SecretInput
            label="密钥密码（可选）"
            value={passphrase}
            onChange={setPassphrase}
            stored={storedShape('keyPassphrase', passphraseShape, Boolean(connection?.id))}
            envRef={storedEnvRef('keyPassphrase')}
            placeholder={
              connection?.id ? '留空则保持不变' : '留空则连接时输入'
            }
            onClear={connection?.id ? () => void clearPassphrase() : undefined}
          />

          {/* 登录密码：与 SSH 登录无关，只给 agent 执行 sudo 时用 */}
          <div>
            <SecretInput
              label="登录密码（可选）"
              value={loginPassword}
              onChange={setLoginPassword}
              stored={storedShape('loginPassword', loginPasswordShape, Boolean(connection?.id))}
              envRef={storedEnvRef('loginPassword')}
              placeholder={
                connection?.id ? '留空则保持不变' : '留空则不自动填充'
              }
              onClear={
                connection?.id ? () => void clearLoginPassword() : undefined
              }
            />
            <p className="mt-1 text-meta text-fg-tertiary">
              本连接用私钥登录，用不到这个密码。填了之后，agent 执行
              sudo 时会自动把它填给远端（我们自己的通道没有终端，sudo 没法回来问你）。
            </p>
          </div>
        </>
      )}
        </>
      )}

      {connectionType === 'bastion' && (
        <>
          <div className="grid grid-cols-3 gap-3">
            <div className="col-span-2">
              <Input
                label="堡垒机主机"
                value={bastionHost}
                onChange={(e) => setBastionHost(e.target.value)}
                placeholder="192.168.1.100"
                error={errors.bastionHost}
              />
            </div>
            <Input
              label="堡垒机端口"
              type="text"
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
              error={errors.bastionPort}
            />
          </div>

          <Input
            label="堡垒机用户名"
            value={bastionUsername}
            onChange={(e) => setBastionUsername(e.target.value)}
            placeholder="堡垒机账号"
            error={errors.bastionUsername}
          />

          <SecretInput
            label="堡垒机密码"
            value={bastionPassword}
            onChange={setBastionPassword}
            stored={storedShape(
              'bastionPassword',
              bastionPasswordShape,
              Boolean(connection?.id) && connectionType === 'bastion',
            )}
            envRef={storedEnvRef('bastionPassword')}
            placeholder={connection?.id ? '留空则保持不变' : '登录密码'}
            onClear={
              connection?.id ? () => void clearBastionPassword() : undefined
            }
          />

          <SecretInput
            label="OTP 种子（可选，base32）"
            value={bastionOtpSeed}
            onChange={setBastionOtpSeed}
            stored={storedShape(
              'bastionOtpSeed',
              bastionOtpSeedShape,
              Boolean(connection?.id) && connectionType === 'bastion',
            )}
            envRef={storedEnvRef('bastionOtpSeed')}
            placeholder="有则自动算验证码，没有则连接时手输"
            onClear={
              connection?.id ? () => void clearBastionOtpSeed() : undefined
            }
          />

          <div className="grid grid-cols-2 gap-3">
            <Input
              label="目标地址（可选）"
              value={targetAddress}
              onChange={(e) => setTargetAddress(e.target.value)}
              placeholder="192.168.1.100"
              error={errors.targetAddress}
            />
            <Input
              label="目标账号（可选）"
              value={targetAccount}
              onChange={(e) => setTargetAccount(e.target.value)}
              placeholder="目标机账号"
            />
          </div>
          <p className="text-meta text-fg-tertiary">
            填了目标地址和账号会直达目标机；都不填则登录后停在堡垒机菜单。
          </p>
        </>
      )}

      <Input
        label="分组（可选）"
        value={group}
        onChange={(e) => setGroup(e.target.value)}
        placeholder="生产环境"
      />

      <TagInput value={tags} onChange={setTags} />

      <div className="flex items-center justify-between gap-3 rounded-xl border border-field-edge px-3 py-2.5">
        <div className="min-w-0">
          <p className="text-body font-medium text-fg">自动保活</p>
          <p className="mt-0.5 text-meta text-fg-tertiary">
            每 3 分钟在后台发送一次保活请求，避免堡垒机或服务器因空闲断开连接。
          </p>
        </div>
        <Toggle checked={keepAlive} onChange={setKeepAlive} ariaLabel="自动保活" />
      </div>

      {connectionType !== 'bastion' && (
        <>
          {/* Jump host (ProxyJump) */}
          <div className="rounded-xl border border-field-edge">
        <button
          type="button"
          onClick={() => setUseJump((v) => !v)}
          className="focus-ring w-full flex items-center justify-between rounded-xl px-3 h-11 text-body text-fg"
        >
          <span className="font-medium">跳板机（可选）</span>
          <span
            className={`relative inline-flex h-5 w-9 items-center rounded-full transition-colors duration-200 ease-standard ${
              useJump ? 'bg-indigo-600' : 'bg-fill-strong'
            }`}
            role="switch"
            aria-checked={useJump}
          >
            <span
              className={`inline-block h-4 w-4 transform rounded-full bg-white shadow-raised transition-transform duration-200 ease-standard ${
                useJump ? 'translate-x-[18px]' : 'translate-x-0.5'
              }`}
            />
          </span>
        </button>

        {useJump && (
          <div className="px-3 pb-3 space-y-4 border-t border-field-edge pt-3">
            <div className="grid grid-cols-3 gap-3">
              <div className="col-span-2">
                <Input
                  label="主机"
                  value={jumpHost}
                  onChange={(e) => setJumpHost(e.target.value)}
                  placeholder="bastion.example.com"
                  error={errors.jumpHost}
                />
              </div>
              <Input
                label="端口"
                type="text"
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
                error={errors.jumpPort}
              />
            </div>

            <Input
              label="用户名"
              value={jumpUsername}
              onChange={(e) => setJumpUsername(e.target.value)}
              placeholder="jumpuser"
              error={errors.jumpUsername}
            />

            <div>
              <label className="block text-meta font-medium text-fg-secondary mb-1">
                认证方式
              </label>
              <Select<JumpAuthMethod>
                className="w-full"
                ariaLabel="跳板机认证方式"
                value={jumpAuthMethod}
                onChange={(v) => {
                  setJumpAuthMethod(v);
                  setJumpPassword('');
                  setJumpPassphrase('');
                }}
                options={[
                  { value: 'withTarget', label: '和目标相同' },
                  { value: 'Password', label: '密码' },
                  { value: 'PrivateKey', label: '私钥' },
                ]}
              />
            </div>

            {jumpAuthMethod === 'Password' && (
              <SecretInput
                label="密码"
                value={jumpPassword}
                onChange={setJumpPassword}
                stored={storedShape(
                  'jumpPassword',
                  jumpPasswordShape,
                  Boolean(connection?.id) && useJump,
                )}
                envRef={storedEnvRef('jumpPassword')}
                placeholder={
                  connection?.id ? '留空则保持不变' : '跳板机密码'
                }
                error={errors.jumpPassword}
              />
            )}

            {jumpAuthMethod === 'PrivateKey' && (
              <>
                <div>
                  <label className="block text-meta font-medium text-fg-secondary mb-1">
                    私钥
                  </label>
                  <div className="flex gap-2 items-center">
                    <Select
                      className="min-w-0 flex-1"
                      ariaLabel="跳板机私钥"
                      value={jumpKeyId}
                      onChange={(v) => {
                        setJumpKeyId(v);
                        if (v) setJumpKeyPath('');
                      }}
                      options={[
                        {
                          value: '',
                          label:
                            keys.length > 0 ? '未选择（也可在下方直接填路径）' : '还没有导入私钥',
                        },
                        ...keys.map((key) => ({
                          value: key.id,
                          label: `${key.name}（${describeAlgorithm(key.algorithm)}）`,
                        })),
                      ]}
                    />
                    <Button
                      variant="secondary"
                      onClick={() => setKeyManagerTarget('jump')}
                      size="lg"
              className="whitespace-nowrap"
                    >
                      选择 / 导入…
                    </Button>
                  </div>
                  {selectedJumpKey && (
                    <p className="mt-1 text-meta text-fg-tertiary">
                      {describeAlgorithm(selectedJumpKey.algorithm)} ·{' '}
                      {shortFingerprint(selectedJumpKey.fingerprint)}
                    </p>
                  )}
                </div>

                {!jumpKeyId && (
                  <Input
                    label="私钥路径（高级）"
                    value={jumpKeyPath}
                    onChange={(e) => setJumpKeyPath(e.target.value)}
                    placeholder="~/.ssh/id_rsa"
                    error={errors.jumpKeyPath}
                  />
                )}
                <SecretInput
                  label="密钥密码（可选）"
                  value={jumpPassphrase}
                  onChange={setJumpPassphrase}
                  stored={storedShape(
                    'jumpPassphrase',
                    jumpPassphraseShape,
                    Boolean(connection?.id) && useJump,
                  )}
                  envRef={storedEnvRef('jumpPassphrase')}
                  placeholder={
                    connection?.id ? '留空则保持不变' : '私钥 passphrase'
                  }
                />
              </>
            )}
          </div>
        )}
      </div>
        </>
      )}

      {/* Actions */}
      <div className="flex justify-end gap-2 pt-2">
        <Button variant="ghost" onClick={onCancel}>
          取消
        </Button>
        {onTestConnection && (
          <Button variant="secondary" onClick={handleTest}>
            测试连接
          </Button>
        )}
        <Button variant="primary" onClick={() => void handleSave()}>
          保存
        </Button>
      </div>

      {/* 私钥库：选文件 / 粘贴内容 / 重命名 / 删除都在同一个界面里 */}
      <Modal
        open={keyManagerTarget !== null}
        onClose={() => setKeyManagerTarget(null)}
        title="私钥"
      >
        <KeyManager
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
      </Modal>
    </div>
  );
}
