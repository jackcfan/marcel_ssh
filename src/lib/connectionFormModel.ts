import type { CredentialRefKind, JumpAuthMethod, SavedConnection } from '@/lib/types';
import { getErrorMessage } from '@/lib/errors';

/**
 * 连接表单的纯逻辑（桌面 ConnectionForm / 移动 MobileConnectionForm 共用）。
 *
 * 这里只放「算什么」：校验规则、保存时派生哪些字段、端口输入怎么解析。**「怎么
 * 渲染」「状态放哪」留在各自组件**——两端 UI 形态不同（桌面 Modal + Input 组件、
 * 移动 MobileSheet + 原生 input），共享的只是这张表单背后的数据模型。
 */

/** 与 Rust `credential_refs::CREDENTIAL_REF_KINDS` 同序同拼写。 */
export const CREDENTIAL_REF_KINDS: CredentialRefKind[] = [
  'loginPassword',
  'keyPassphrase',
  'jumpPassword',
  'jumpPassphrase',
  'bastionPassword',
  'bastionOtpSeed',
];

/**
 * 值是不是"纯引用"：整串只由若干 `${...}` 与空白组成。
 *
 * 与 Rust `credential_refs::is_pure_env_ref` 同口径：带字面量片段的
 * （`prefix${A}`）不算，必须留在密钥链里按直接值处理。
 */
export function isPureEnvRef(value: string): boolean {
  let rest = value.trim();
  if (!rest) return false;
  let matched = false;
  while (rest) {
    rest = rest.trimStart();
    if (!rest) return matched;
    if (!rest.startsWith('${')) return false;
    const end = rest.indexOf('}', 2);
    if (end === -1) return false;
    if (end === 2) return false; // `${}` 不是变量名
    matched = true;
    rest = rest.slice(end + 1);
  }
  return matched;
}

export interface CredentialPlan {
  /** 新的 `credentialRefs`（空对象表示不写这个字段）。 */
  refs: Record<string, string>;
  /** 要写进密钥链的直接值。 */
  writes: Array<{ kind: CredentialRefKind; value: string }>;
  /** 要从密钥链删掉的槽位。 */
  deletes: CredentialRefKind[];
}

/**
 * 按"空 = 不动、纯引用与直接值二选一"算出本次保存要做的三件事。
 *
 * - 显式 `deletes`（用户点了清除、或关闭了跳板机）先删 refs；
 * - 非空输入是纯引用 → 写 refs、删密钥链；
 * - 非空输入是直接值 → 写密钥链、删 refs；
 * - 空输入 → 两边都不动。
 */
export function planCredentialWrites(
  existingRefs: Record<string, string> | undefined,
  edits: Partial<Record<CredentialRefKind, string>>,
  deletes: CredentialRefKind[] = [],
): CredentialPlan {
  const refs: Record<string, string> = { ...(existingRefs ?? {}) };
  const plan: CredentialPlan = { refs, writes: [], deletes: [...deletes] };
  for (const kind of deletes) delete refs[kind];
  for (const kind of CREDENTIAL_REF_KINDS) {
    const value = edits[kind];
    if (!value) continue;
    if (isPureEnvRef(value)) {
      refs[kind] = value;
      if (!plan.deletes.includes(kind)) plan.deletes.push(kind);
    } else {
      delete refs[kind];
      plan.writes.push({ kind, value });
    }
  }
  return plan;
}

/** 连接形态：决定哪些凭据 kind 还适用。 */
export interface CredentialShape {
  connectionType: string;
  authMethod: string;
  useJump: boolean;
  jumpAuthMethod: JumpAuthMethod;
}

/** 当前形态下真正会用到的凭据 kind。 */
export function applicableCredentialKinds(
  shape: CredentialShape,
): Set<CredentialRefKind> {
  const allowed = new Set<CredentialRefKind>();
  if (shape.connectionType === 'bastion') {
    allowed.add('bastionPassword');
    allowed.add('bastionOtpSeed');
    return allowed;
  }
  // 密码登录用它登录；私钥登录时它是 agent 跑 sudo 时借用的登录密码。
  allowed.add('loginPassword');
  if (shape.authMethod === 'PrivateKey') allowed.add('keyPassphrase');
  if (shape.useJump) {
    if (shape.jumpAuthMethod === 'Password') allowed.add('jumpPassword');
    else if (shape.jumpAuthMethod === 'PrivateKey') allowed.add('jumpPassphrase');
  }
  return allowed;
}

/**
 * 保存前按连接形态剪掉不再适用的引用。
 *
 * 未知 kind 原样保留（可能是更新版本加的字段，本版本不该吞掉）。
 */
export function pruneCredentialRefs(
  refs: Record<string, string>,
  shape: CredentialShape,
): Record<string, string> {
  const allowed = applicableCredentialKinds(shape);
  const out: Record<string, string> = {};
  for (const [kind, value] of Object.entries(refs)) {
    const known = (CREDENTIAL_REF_KINDS as readonly string[]).includes(kind);
    if (!known || allowed.has(kind as CredentialRefKind)) {
      out[kind] = value;
    }
  }
  return out;
}

/** 表单里参与校验的那部分字段（两端组件的 useState 同名同义）。 */
export interface ConnectionFormValues {
  name: string;
  host: string;
  username: string;
  port: number | string;
  authMethod: string;
  keyId: string;
  keyPath: string;
  useJump: boolean;
  jumpHost: string;
  jumpUsername: string;
  jumpPort: number | string;
  jumpAuthMethod: JumpAuthMethod;
  jumpKeyId: string;
  jumpKeyPath: string;
  jumpPassword: string;
  /** 编辑模式下跳板机密码是否已存过（存过则留空 = 保持不变） */
  hasJumpPassword: boolean;
  /** 连接类型：'' = 普通，'bastion' = 堡垒机 */
  connectionType: string;
  bastionHost: string;
  bastionUsername: string;
  bastionPort: number | string;
  targetAddress: string;
  targetAccount: string;
  /** 多个标签（chip 录入，落盘为去空白去空串数组）。 */
  tags: string[];
}

/**
 * 校验连接表单，返回「字段 → 错误文案」；空对象 = 通过。
 *
 * 五条跳板机规则与主连接规则同源：必填三项、端口范围、私钥（密钥库 id 或手填
 * 路径二选一）、跳板机密码（本次没填且以前也没存过才算缺）。
 */
export function validateConnectionForm(
  values: ConnectionFormValues,
): Record<string, string> {
  const errors: Record<string, string> = {};
  if (!values.name.trim()) errors.name = '名称为必填项';
  if (values.connectionType === 'bastion') {
    if (!values.bastionHost.trim()) errors.bastionHost = '堡垒机主机为必填项';
    if (!values.bastionUsername.trim()) errors.bastionUsername = '堡垒机用户名为必填项';
    if (
      typeof values.bastionPort === 'number' &&
      (values.bastionPort < 1 || values.bastionPort > 65535)
    ) {
      errors.bastionPort = '端口必须在 1-65535 之间';
    }
    if (!!values.targetAddress.trim() !== !!values.targetAccount.trim()) {
      errors.targetAddress = '目标地址与账号需同时填写';
    }
    return errors;
  }
  if (!values.host.trim()) errors.host = '主机为必填项';
  if (!values.username.trim()) errors.username = '用户名为必填项';
  if (typeof values.port === 'number' && (values.port < 1 || values.port > 65535)) {
    errors.port = '端口必须在 1-65535 之间';
  }
  if (values.authMethod === 'PrivateKey' && !values.keyId && !values.keyPath.trim()) {
    errors.keyPath = '请选择或导入一把私钥';
  }
  if (values.useJump) {
    if (!values.jumpHost.trim()) errors.jumpHost = '跳板机主机为必填项';
    if (!values.jumpUsername.trim()) errors.jumpUsername = '跳板机用户名为必填项';
    if (
      typeof values.jumpPort === 'number' &&
      (values.jumpPort < 1 || values.jumpPort > 65535)
    ) {
      errors.jumpPort = '端口必须在 1-65535 之间';
    }
    if (
      values.jumpAuthMethod === 'PrivateKey' &&
      !values.jumpKeyId &&
      !values.jumpKeyPath.trim()
    ) {
      errors.jumpKeyPath = '请选择或导入跳板机的私钥';
    }
    if (
      values.jumpAuthMethod === 'Password' &&
      !values.jumpPassword &&
      !values.hasJumpPassword
    ) {
      errors.jumpPassword = '请填写跳板机密码';
    }
  }
  return errors;
}

/** 组装 SavedConnection 时从现有连接继承的字段（编辑模式才有）。 */
export interface ConnectionFormDraft {
  existing?: Pick<SavedConnection, 'id' | 'lastConnected' | 'host' | 'remotePlatform'>;
  name: string;
  host: string;
  port: number | string;
  username: string;
  authMethod: string;
  keyId: string;
  keyPath: string;
  group: string;
  useJump: boolean;
  jumpHost: string;
  jumpPort: number | string;
  jumpUsername: string;
  jumpAuthMethod: JumpAuthMethod;
  jumpKeyId: string;
  jumpKeyPath: string;
  connectionType: string;
  bastionHost: string;
  bastionUsername: string;
  bastionPort: number | string;
  targetAddress: string;
  targetAccount: string;
  /** 标签（去空白去空串后落盘）。 */
  tags: string[];
  /** 自动保活：开启后后端起 3 分钟心跳。 */
  keepAlive: boolean;
  /** 当前连接已有的纯引用（编辑模式）；保存时与本次输入合并。 */
  credentialRefs?: Record<string, string>;
}

/**
 * 表单状态 → 要落盘的 SavedConnection。
 *
 * 派生规则（两端必须一致，否则同一份连接在两端保存出两种形状）：
 * - 选了密钥库里的私钥就不再记路径；反之保留手填路径（老数据与高级用法）
 * - 分组 trim 后为空 = 未分组（落盘为缺省）
 * - 跳板机关闭时所有 jump* 字段一律缺省，不留残值
 * - 编辑时目标主机未改就继承自动识别的远端系统；改主机则清掉旧标识
 */
export function buildSavedConnection(draft: ConnectionFormDraft): SavedConnection {
  const credentialRefs =
    draft.credentialRefs && Object.keys(draft.credentialRefs).length > 0
      ? draft.credentialRefs
      : undefined;
  if (draft.connectionType === 'bastion') {
    const bastionHost = draft.bastionHost.trim();
    const bastionUsername = draft.bastionUsername.trim();
    const targetAddress = draft.targetAddress.trim();
    const targetAccount = draft.targetAccount.trim();
    return {
      id: draft.existing?.id ?? crypto.randomUUID(),
      name: draft.name.trim(),
      // host/username 只作列表展示：有目标机显示目标机，否则显示堡垒机。
      host: targetAddress || bastionHost,
      port: draft.bastionPort,
      username: targetAccount || bastionUsername,
      authMethod: 'Password',
      group: draft.group.trim() || undefined,
      lastConnected: draft.existing?.lastConnected,
      connectionType: 'bastion',
      bastionHost,
      bastionPort: draft.bastionPort,
      bastionUsername,
      targetAddress: targetAddress || undefined,
      targetAccount: targetAccount || undefined,
      tags: draft.tags.map((t) => t.trim()).filter(Boolean),
      keepAlive: draft.keepAlive || undefined,
      credentialRefs,
    };
  }
  const host = draft.host.trim();
  const keepsSameTarget = Boolean(
    draft.existing && host.toLowerCase() === draft.existing.host.trim().toLowerCase(),
  );
  return {
    id: draft.existing?.id ?? crypto.randomUUID(),
    name: draft.name.trim(),
    host,
    port: draft.port,
    username: draft.username.trim(),
    authMethod: draft.authMethod,
    keyPath:
      draft.authMethod === 'PrivateKey' && !draft.keyId
        ? draft.keyPath.trim()
        : undefined,
    keyId: draft.authMethod === 'PrivateKey' ? draft.keyId || undefined : undefined,
    group: draft.group.trim() || undefined,
    lastConnected: draft.existing?.lastConnected,
    remotePlatform: keepsSameTarget ? draft.existing?.remotePlatform : undefined,
    useJump: draft.useJump,
    jumpHost: draft.useJump ? draft.jumpHost.trim() : undefined,
    jumpPort: draft.useJump ? draft.jumpPort : undefined,
    jumpUsername: draft.useJump ? draft.jumpUsername.trim() : undefined,
    jumpAuthMethod: draft.useJump ? draft.jumpAuthMethod : undefined,
    jumpKeyPath:
      draft.useJump && draft.jumpAuthMethod === 'PrivateKey' && !draft.jumpKeyId
        ? draft.jumpKeyPath.trim()
        : undefined,
    jumpKeyId:
      draft.useJump && draft.jumpAuthMethod === 'PrivateKey'
        ? draft.jumpKeyId || undefined
        : undefined,
    tags: draft.tags.map((t) => t.trim()).filter(Boolean),
    keepAlive: draft.keepAlive || undefined,
    credentialRefs,
  };
}

/** 复制一条连接：新 id、名字加「副本」、清掉上次连接时间；引用与其它字段原样带走。 */
export function duplicateConnectionDraft(conn: SavedConnection): SavedConnection {
  return {
    ...conn,
    id: crypto.randomUUID(),
    name: `${conn.name} 副本`,
    lastConnected: undefined,
  };
}

/** 有几条连接在用这把私钥（含作为跳板机私钥），删除前要提醒清楚。 */
export function keyUsageCount(
  connections: ReadonlyArray<{ keyId?: string; useJump?: boolean; jumpKeyId?: string }>,
  id: string,
): number {
  return connections.filter(
    (c) => c.keyId === id || (c.useJump && c.jumpKeyId === id),
  ).length;
}

/**
 * 端口输入框 onChange 的解析规则：能解析出**正整数**才采纳，否则返回 null =
 * 保持当前 port 不动。
 *
 * 刻意不做范围检查：65536 这类越界值先照单全收，由 validateConnectionForm 在
 * 保存时拦下并提示「1-65535」——边打边报错会打断输入。
 */
export function parsePortInput(raw: string): number | null {
  const parsed = parseInt(raw, 10);
  return Number.isNaN(parsed) || parsed <= 0 ? null : parsed;
}

/**
 * 端口输入框 onBlur 的回落规则：**完全不是数字**（或整个为空）才回落到默认端口。
 *
 * 与 parsePortInput 是两条不同的规则，这是既有行为：「0」「-5」这类能解析出数字
 * 的输入失焦时**不**回落（保留用户打的字，保存时由校验拦），只有乱码才还原成 22。
 */
export function shouldResetPortOnBlur(raw: string): boolean {
  return !raw || Number.isNaN(parseInt(raw, 10));
}

/**
 * 收集字段里引用但未定义的环境变量 key（软警告用，不拦截保存）。
 * 精确匹配 `${key}`；只扫字符串字段（端口是数字时跳过）。
 */
export function referencedUndefinedEnvVars(
  envVars: ReadonlyArray<{ key: string }>,
  fields: ReadonlyArray<string | number | undefined>,
): string[] {
  const defined = new Set(envVars.map((v) => v.key));
  const referenced = new Set<string>();
  for (const field of fields) {
    if (typeof field !== 'string') continue;
    for (const m of field.matchAll(/\$\{([^}]+)\}/g)) {
      referenced.add(m[1]);
    }
  }
  return [...referenced].filter((key) => !defined.has(key));
}

/** 密钥链写入失败提示的两种口径：表单里存凭证 vs 连接途中存凭证。 */
export type SecretSaveMessageVariant = 'form' | 'connect';

/**
 * 密钥链写入失败的提示文案。
 *
 * 只说这件事本身——不回显、不记录任何凭据（错误文案来自后端密钥链，只有系统层面
 * 的原因）。历史上这条提示在桌面/移动的表单与列表里各抄一份（共四处），现在收敛
 * 到这里：
 * - `form`：表单保存后立刻关闭，说「下次连接还得再输一次」就够了；
 * - `connect`：连接途中的保存失败不拦连接，要多说一句「本次连接照常进行」，
 *   否则用户看到红条会以为这次连接也黄了。
 */
export function secretSaveFailedMessage(
  what: string,
  err: unknown,
  variant: SecretSaveMessageVariant,
): string {
  const reason = getErrorMessage(err);
  if (variant === 'connect') {
    return `${what}没能保存到本设备（${reason}）。本次连接照常进行，但下次连接和「重连」还得再输一次。`;
  }
  return `${what}没能保存到本设备（${reason}）。下次连接和「重连」还得再输一次。`;
}
