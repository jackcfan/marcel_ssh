# 连接凭据的环境变量引用随配置同步 — 实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让连接凭据里的纯 `${VAR}` 引用随「普通配置」同步（`credentialRefs`），真实值仍按「机密」档/本机处理；旧的密钥链纯引用启动时迁移；同一凭据只存一处。

**Architecture:** 连接 JSON 新增 `credentialRefs`（6 个 kind，Shared）；读取顺序为 JSON 引用 → 密钥链；写入时引用与直接值二选一；启动期把密钥链里的纯引用迁到 JSON 后再删旧条目；同步落地侧做同样的纯引用净化；顺带修掉机密流首轮镜像回写。

**Tech Stack:** Rust（Tauri 2、serde、keyring）、React 18 + TypeScript、Vitest、cargo test。

**Spec:** `docs/superpowers/specs/2026-11-30-credential-env-refs-design.md`

## Global Constraints

- **不自动提交**：每个任务完成后不要 `git commit`，由用户自行提交。
- Rust 代码改完跑 `cargo fmt --manifest-path src-tauri/Cargo.toml`。
- 纯引用判定必须两端一致：Rust `is_pure_env_ref` 与 TS `isPureEnvRef` 用同一组用例。
- 六个 kind 的拼写固定：`loginPassword`、`keyPassphrase`、`jumpPassword`、`jumpPassphrase`、`bastionPassword`、`bastionOtpSeed`。
- 非纯引用（含字面量片段）永远不能被写进 `credentialRefs`。
- 不把真实密码写进 `connections.json` / `settings.json`。
- 环境变量定义与值不自动增删。
- 旧行为（直接值在密钥链、机密档控制其同步）不变。

## Review Focus

1. `prefix${VAR}` / `${VAR}-suffix` 这类含字面量的值必须留在密钥链、按直接值处理。
2. 机密档关闭的设备也要能通过配置流拿到引用，并在本机用（非加密）环境变量解析成功。
3. 点「清除」后不保存直接关表单，引用也不能残留（否则下次连接仍解析旧引用）。
4. 加入同步时的连接去重必须把被弃连接的引用搬到云端 id，否则新设备上的连接连不上。
5. 旧的密钥链纯引用在迁移落盘失败时必须原样保留，不能出现"文档没写成、密钥链已删"。

---

### Task 1: Rust 纯引用模块、数据模型与净化

**Files:**
- Create: `src-tauri/src/config/credential_refs.rs`
- Modify: `src-tauri/src/config/mod.rs:1-6`（加 `pub mod credential_refs;`）
- Modify: `src-tauri/src/config/connections.rs:51-112`（`SavedConnection` 加字段）
- Modify: `src-tauri/src/commands/connections.rs:24-43`（保存前净化）
- Modify: `src-tauri/src/sync/sources.rs:139-146`（`from_sync_json` 落地净化）
- Test: `src-tauri/src/config/credential_refs.rs` 内 `#[cfg(test)]` 模块；`src-tauri/src/sync/sources.rs` 测试模块

**Interfaces:**
- Produces:
  ```rust
  pub const CREDENTIAL_REF_KINDS: [&str; 6];
  pub fn slot_for(connection_id: &str, kind: &str) -> Option<SecretSlot>;
  pub fn is_pure_env_ref(value: &str) -> bool;
  pub fn sanitize(refs: &mut BTreeMap<String, String>);
  pub fn sanitize_connection(conn: &mut SavedConnection);
  ```
- `SavedConnection` 新字段：`pub credential_refs: BTreeMap<String, String>`，serde `default` + `skip_serializing_if = "BTreeMap::is_empty"`（结构体已 `rename_all = "camelCase"`，JSON 名自动是 `credentialRefs`）。

- [ ] **Step 1: 写失败测试（纯引用判定 + 净化）**

在 `credential_refs.rs` 的 `#[cfg(test)]` 里：

```rust
#[test]
fn pure_env_ref_accepts_only_whole_references() {
    for ok in ["${A}", " ${A} ", "${A}${B}", "${A} ${B}"] {
        assert!(is_pure_env_ref(ok), "{ok}");
    }
    for bad in ["prefix${A}", "${A}-suffix", "${A}x", "${}", "${A", "plain", ""] {
        assert!(!is_pure_env_ref(bad), "{bad}");
    }
}

#[test]
fn sanitize_drops_unknown_kinds_and_literals() {
    let mut refs = std::collections::BTreeMap::from([
        ("bastionPassword".to_string(), "${PW}".to_string()),
        ("bastionOtpSeed".to_string(), "REAL-SECRET".to_string()),
        ("nope".to_string(), "${X}".to_string()),
    ]);
    sanitize(&mut refs);
    assert_eq!(refs.keys().collect::<Vec<_>>(), vec!["bastionPassword"]);
}
```

- [ ] **Step 2: 运行确认失败**

Run: `cd src-tauri && cargo test --lib config::credential_refs`
Expected: 编译失败（`is_pure_env_ref` 不存在）。

- [ ] **Step 3: 实现模块**

- `CREDENTIAL_REF_KINDS` 按 Global Constraints 的六个拼写。
- `slot_for`：`loginPassword → SshPassword(id)`、`keyPassphrase → SshKeyPassphrase(id)`、`jumpPassword → JumpPassword(id)`、`jumpPassphrase → JumpKeyPassphrase(id)`、`bastionPassword → BastionPassword(id)`、`bastionOtpSeed → BastionOtpSeed(id)`，其他返回 `None`。
- `is_pure_env_ref`：扫描 `${` 到下一个 `}`；要求每一处 `${...}` 之前只有空白、`}` 之后要么结束要么是下一个 `${`（允许空白），至少匹配一次；不引入正则依赖。
- `sanitize`：`retain(|kind, value| CREDENTIAL_REF_KINDS.contains(kind) && is_pure_env_ref(value))`。
- `sanitize_connection`：调 `sanitize(&mut conn.credential_refs)`。

- [ ] **Step 4: 加字段并接净化**

- `SavedConnection` 加字段（见 Interfaces）。
- `commands/connections.rs::config_save_connection`：在 `let id = connection.id.clone();` 之前调 `credential_refs::sanitize_connection(&mut connection);`。
- `sync/sources.rs`：
  ```rust
  impl SyncDoc for ConnectionStore {
      fn from_sync_json(v: Value, _current: &Self) -> Result<Self, AppError> {
          let mut store: Self = from_value_with_list(v, "connections")?;
          for conn in &mut store.connections {
              crate::config::credential_refs::sanitize_connection(conn);
          }
          Ok(store)
      }
  }
  ```
- 在 `sync/sources.rs` 测试里加：构造 `{"connections":[{"id":"c1","credentialRefs":{"bastionPassword":"${PW}","bastionOtpSeed":"REAL"}}]}`，断言 `from_sync_json` 后只剩 `bastionPassword`。

- [ ] **Step 5: 序列化测试**

```rust
#[test]
fn empty_refs_are_omitted_and_values_round_trip() { /* serde_json::to_value 不含 credentialRefs；有值时 round-trip 相等 */ }
```

- [ ] **Step 6: 运行测试**

Run: `cd src-tauri && cargo test --lib config::credential_refs && cargo test --lib sync::sources && cargo fmt --manifest-path src-tauri/Cargo.toml`
Expected: PASS。

---

### Task 2: 解析链（引用优先、密钥链兜底）与 sudo 借用

**Files:**
- Modify: `src-tauri/src/commands/ssh.rs:42-115`（`build_jump_config`）
- Modify: `src-tauri/src/commands/ssh.rs:148-217`（`build_bastion_connection_config`）
- Modify: `src-tauri/src/commands/ssh.rs:257-280`（`build_connect_auth_method`）
- Modify: `src-tauri/src/command_exec/sudo.rs:442-458`（登录密码借用）
- Test: `src-tauri/src/commands/ssh.rs` 测试模块

**Interfaces:**
- Consumes: `credential_refs::{slot_for, is_pure_env_ref}`、`SavedConnection.credential_refs`。
- Produces:
  ```rust
  pub(crate) fn credential_value_with(
      saved: &SavedConnection,
      connection_id: &str,
      kind: &str,
      read: &dyn Fn(&SecretSlot) -> Result<Option<String>, AppError>,
  ) -> Result<Option<String>, AppError>;

  pub(crate) fn credential_value(
      saved: &SavedConnection,
      connection_id: &str,
      kind: &str,
  ) -> Result<Option<String>, AppError>; // 用真实 keychain::get，供生产调用
  ```
  两者都返回**未解析**的原始字符串（JSON 引用或密钥链值），由调用方继续 `env_vars::resolve`。

- [ ] **Step 1: 写失败测试（用注入 reader，绝不碰真实密钥链）**

```rust
#[test]
fn credential_ref_from_json_wins_over_keychain() {
    let mut saved = normal_conn();               // 复用测试里现成的构造函数
    saved.credential_refs.insert("loginPassword".into(), "${PW}".into());
    let raw = credential_value_with(&saved, &saved.id, "loginPassword", &|_| Ok(Some("OLD".into()))).unwrap();
    assert_eq!(raw.as_deref(), Some("${PW}"));
}

#[test]
fn credential_falls_back_to_keychain_without_ref() {
    let saved = normal_conn();
    let raw = credential_value_with(&saved, &saved.id, "loginPassword", &|_| Ok(Some("DIRECT".into()))).unwrap();
    assert_eq!(raw.as_deref(), Some("DIRECT"));
}

#[test]
fn non_pure_ref_value_is_treated_as_direct() {
    let mut saved = normal_conn();
    saved.credential_refs.insert("loginPassword".into(), "prefix${PW}".into());
    let raw = credential_value_with(&saved, &saved.id, "loginPassword", &|_| Ok(None)).unwrap();
    assert_eq!(raw, None, "非纯引用不算引用，回落到密钥链");
}
```

- [ ] **Step 2: 运行确认失败**

Run: `cd src-tauri && cargo test --lib commands::ssh::tests::credential`
Expected: 编译失败。

- [ ] **Step 3: 实现助手并替换 6 处读取**

- 助手：若 `saved.credential_refs.get(kind)` 存在且 `is_pure_env_ref` → `Ok(Some(引用.clone()))`；否则 `slot_for(connection_id, kind)` 存在则 `read(&slot)`；再否则 `Ok(None)`。
- `build_connect_auth_method`：
  - 登录密码：`let raw = credential_value(saved, &saved.id, "loginPassword")?.ok_or_else(AppError::needs_password)?; env_vars::resolve(&raw, settings)?`
  - 私钥口令：`let passphrase = credential_value(saved, &saved.id, "keyPassphrase")?;` 传给现有 `build_private_key_auth`（它内部 `env_vars::resolve`，避免双重解析）。
- `build_jump_config`：`jumpPassword` / `jumpPassphrase` 同上，`connection_id` 用传入值。
- `build_bastion_connection_config`：`bastionPassword` / `bastionOtpSeed` 同上；OTP 的 `otp_code` 优先逻辑保持不变。
- `sudo.rs` 的借用分支：在 `same_target` 成立时读 settings 并调用
  `credential_value_with(&c, id, "loginPassword", &|slot| keychain::get(slot)).ok().flatten()`，
  再 `env_vars::resolve`（无法解析时保持现在的"当作没有"）。

- [ ] **Step 4: 运行测试**

Run: `cd src-tauri && cargo test --lib commands::ssh && cargo fmt --manifest-path src-tauri/Cargo.toml`
Expected: PASS（原有测试不回归）。

---

### Task 3: 清除命令 + 前端模型 + 桌面/手机表单

**Files:**
- Modify: `src-tauri/src/commands/keychain.rs`（新增 `config_clear_connection_credential`）
- Modify: `src-tauri/src/lib.rs:1282-1290`（注册命令）
- Modify: `src/lib/types.ts:238-278`（`SavedConnection.credentialRefs`）与 `CredentialRefKind`
- Modify: `src/lib/tauri.ts`（`clearConnectionCredential`）
- Modify: `src/lib/connectionFormModel.ts`（纯逻辑 + 测试）
- Modify: `src/components/connection/ConnectionForm.tsx`
- Modify: `src/mobile/MobileConnectionForm.tsx`
- Modify: `src/stores/connectionStore.ts:64-73`（保存失败要抛给表单）
- Test: `src/lib/connectionFormModel.test.ts`、`src/components/connection/ConnectionForm.test.tsx`、`src/mobile/MobileConnectionForm.test.tsx`

**Interfaces:**
- Rust 命令：
  ```rust
  pub async fn config_clear_connection_credential(
      state: tauri::State<'_, crate::AppState>,
      connection_id: String,
      kind: String,
  ) -> Result<(), crate::error::AppError>
  ```
  行为：先 `connection_store.mutate` 从该连接 `credential_refs` 移除 `kind` 并落盘；成功后
  `keychain::delete(slot_for(...))`；kind 不认识返回 `AppError::Config`。
- 前端：
  ```ts
  export type CredentialRefKind = 'loginPassword' | 'keyPassphrase' | 'jumpPassword'
    | 'jumpPassphrase' | 'bastionPassword' | 'bastionOtpSeed';
  export function isPureEnvRef(value: string): boolean;
  export interface CredentialPlan {
    refs: Record<string, string>;
    writes: Array<{ kind: CredentialRefKind; value: string }>;
    deletes: CredentialRefKind[];
  }
  export function planCredentialWrites(
    existingRefs: Record<string, string> | undefined,
    edits: Partial<Record<CredentialRefKind, string>>,
    deletes?: CredentialRefKind[],
  ): CredentialPlan;
  ```

- [ ] **Step 1: 写失败测试（TS 纯逻辑）**

`connectionFormModel.test.ts`：

```ts
it('isPureEnvRef 与 Rust 同口径', () => {
  for (const ok of ['${A}', ' ${A} ', '${A}${B}', '${A} ${B}']) expect(isPureEnvRef(ok)).toBe(true);
  for (const bad of ['prefix${A}', '${A}-suffix', '${A}x', '${}', '${A', 'plain', ''])
    expect(isPureEnvRef(bad)).toBe(false);
});

it('引用写 refs 并删密钥链，直接值反之，空值不动', () => {
  const p = planCredentialWrites(
    { bastionPassword: '${OLD}' },
    { bastionPassword: '${NEW}', bastionOtpSeed: 'DIRECT', keyPassphrase: '' },
  );
  expect(p.refs).toEqual({ bastionPassword: '${NEW}' });
  expect(p.writes).toEqual([{ kind: 'bastionOtpSeed', value: 'DIRECT' }]);
  expect(p.deletes).toContain('bastionPassword');
  expect(p.deletes).not.toContain('keyPassphrase');
});

it('显式清除同时删 refs 和密钥链', () => {
  const p = planCredentialWrites({ bastionOtpSeed: '${OTP}' }, {}, ['bastionOtpSeed']);
  expect(p.refs).toEqual({});
  expect(p.deletes).toEqual(['bastionOtpSeed']);
});
```

- [ ] **Step 2: 运行确认失败**

Run: `pnpm vitest run src/lib/connectionFormModel.test.ts`
Expected: FAIL（`isPureEnvRef` 未导出）。

- [ ] **Step 3: 实现 TS 纯逻辑与类型**

- `types.ts` 加 `CredentialRefKind` 与 `SavedConnection.credentialRefs?: Partial<Record<CredentialRefKind, string>>`。
- `connectionFormModel.ts`：`CREDENTIAL_REF_KINDS`、`isPureEnvRef`（`value.trim()` 后按 `/\$\{[^}]+\}/g` 逐个剥离，剩余 `trim()` 必须为空且至少匹配一次）、`planCredentialWrites`（先复制 existing、执行 deletes、再执行非空 edits）。
- `ConnectionFormDraft` 加 `credentialRefs: Record<string, string> | undefined`；`buildSavedConnection` 把它带进返回值（空 map 时设 `undefined`）。

- [ ] **Step 4: 桌面表单改造**

- Props：`onSave: (connection: SavedConnection) => Promise<void> | void`。
- 新增 state `credentialRefs`，初值与 `connection?.id` 变化时从 `connection.credentialRefs ?? {}` 重置。
- 显示：每个 `SecretInput` 的 `stored` 改为
  `credentialRefs[kind] ? 'env' : <原 shape>`。
- 保存流程（`handleSave`）：
  1. `const saved = buildSaved();`
  2. 按现有分支生成 `edits`（堡垒机只填 `bastionPassword`/`bastionOtpSeed`；普通连接的 `loginPassword`/`keyPassphrase`；跳板机的 `jumpPassword`/`jumpPassphrase`），`!useJump && connection?.id` 时把 `jumpPassword`、`jumpPassphrase` 放进 `deletes`。
  3. `const plan = planCredentialWrites(connection?.credentialRefs, edits, deletes);`
  4. `saved.credentialRefs = Object.keys(plan.refs).length ? plan.refs : undefined;`
  5. `try { await onSave(saved); } catch { onSecretsSaveError('保存连接失败…'); return; }`
  6. 再逐个执行 `plan.writes`（`savePassword` / `savePassphrase` / `saveJumpPassword` / `saveJumpPassphrase` / `saveBastionPassword` / `saveBastionOtpSeed`）与 `plan.deletes`（对应 delete 命令），失败只 warn 并走 `secretSaveWarning`。
- 清除：`clearBastionOtpSeed`、`clearLoginPassword`、`clearPassphrase` 都改为
  `await tauri.clearConnectionCredential(connection.id, kind)` → 本地 `credentialRefs` 去掉该键 →
  调 `useConnectionStore.getState().fetchConnections({ silent: true })` → 更新 shape。堡垒机密码补一个
  `onClear`（kind `bastionPassword`）。
- `referencedUndefinedEnvVars` 的字段列表补上 6 个凭据输入值。
- `connectionStore.addConnection`：catch 里 `set({ error, loading: false }); throw err;`（两个调用方都已 await）。

- [ ] **Step 5: 手机表单改造**

- 新增 `credentialRefs` state，初值同桌面；`buildSaved` 把它传给 `buildSavedConnection`。
- `persistSecrets` 改为：按现有分支生成 `edits`（`authMethod === 'PrivateKey'` 时的 `keyPassphrase`、
  登录密码 `loginPassword`、`useJump` 时的 `jumpPassword`/`jumpPassphrase`、堡垒机两个字段），
  `!useJump && connection?.id` 时把 `jumpPassword`、`jumpPassphrase` 放进 `deletes`；
  先 `onSave(saved)`（saved 带 `credentialRefs`），成功后再执行 plan 的 writes/deletes；
  **删除** `else if (connection?.id) await tauri.deleteBastionOtpSeed(id)`。
- 显式清除：给堡垒机 OTP 种子加一个「清除」按钮（仅 `connection?.id` 时显示），调用
  `tauri.clearConnectionCredential(id, 'bastionOtpSeed')` 并更新本地 state；堡垒机密码同样加一个。
- `MobileConnectionList.handleSaveConnection` 保持 await，不吞错即可。

- [ ] **Step 6: Rust 清除命令 + 注册 + tauri.ts**

- `kind` → `slot_for`；先 mutate 去 refs，后删密钥链（见 Interfaces）。
- 在 `lib.rs` 的 `generate_handler!` 里加 `commands::keychain::config_clear_connection_credential`。
- `tauri.ts` 加 `export async function clearConnectionCredential(connectionId: string, kind: CredentialRefKind): Promise<void>`。

- [ ] **Step 7: 更新/补充前端测试**

- 桌面：引用保存时 `saveBastionOtpSeed` 不被调用；直接值保存时 `saveBastionPassword` 被调用；
  留空保存不删 OTP；清除走 `clearConnectionCredential`（mock 它）。
- 手机：留空保存 **不再**调用 `deleteBastionOtpSeed`；保存顺序为上 `onSave` 后写密钥链。
- `pnpm vitest run src/components/connection/ConnectionForm.test.tsx src/mobile/MobileConnectionForm.test.tsx`

- [ ] **Step 8: 运行与类型检查**

Run: `pnpm exec tsc --noEmit && pnpm vitest run src/lib/connectionFormModel.test.ts src/components/connection/ConnectionForm.test.tsx src/mobile/MobileConnectionForm.test.tsx`
Expected: PASS。

---

### Task 4: 启动迁移（旧的密钥链纯引用 → credentialRefs）

**Files:**
- Modify: `src-tauri/src/config/credential_refs.rs`（迁移纯函数）
- Modify: `src-tauri/src/lib.rs:609-640` 之后（连接 store 已包装、SyncManager 之前）
- Test: `src-tauri/src/config/credential_refs.rs` 测试模块

**Interfaces:**
- Produces:
  ```rust
  /// 把密钥链里的纯引用写进 conn.credential_refs；返回迁移后应删除的槽位。
  /// `read` 注入读取器（测试不碰真实密钥链）。
  pub fn migrate_legacy_references(
      connections: &mut [SavedConnection],
      read: &dyn Fn(&SecretSlot) -> Option<String>,
  ) -> Vec<SecretSlot>;
  ```

- [ ] **Step 1: 写失败测试**

```rust
#[test]
fn migration_moves_pure_refs_and_reports_slots() {
    let mut conn = /* SavedConnection 构造 */;
    let slots = migrate_legacy_references(std::slice::from_mut(&mut conn), &|slot| {
        (slot.account() == "bastion:c1").then(|| "${PW}".to_string())
    });
    assert_eq!(conn.credential_refs.get("bastionPassword").map(String::as_str), Some("${PW}"));
    assert_eq!(slots.len(), 1);
}

#[test]
fn migration_leaves_direct_values_alone_and_is_idempotent() {
    // 直接值不迁移；第二次运行返回空（ref 已存在且值相等时仍返回槽位以便补删）
}
```

另断言迁移纯函数**只读不删**：用计数 reader 记录调用，函数本身没有任何删除动作——
删除只发生在 `lib.rs` 里 `mutate` 成功返回之后（落盘失败时 `mutate` 返回 `Err`，槽位列表拿不到，
密钥链原值保留）。

- [ ] **Step 2: 运行确认失败**

Run: `cd src-tauri && cargo test --lib config::credential_refs::tests::migration`
Expected: 编译失败。

- [ ] **Step 3: 实现迁移纯函数**

- 对每条连接、`CREDENTIAL_REF_KINDS` 的六个 kind（**不要用 `for_connection`**）：
  - `slot = slot_for(&conn.id, kind)`；
  - `value = read(&slot)`；`is_pure_env_ref(&value)` 才继续；
  - 若 `credential_refs` 缺该键 → 写入；
  - 无论新写还是已有相同引用，只要 `credential_refs[kind] == value` 就把 slot 放进返回列表
    （补删上次失败）。
- 直接值（非纯引用）跳过、不返回。

- [ ] **Step 4: 接入启动流程**

在 `lib.rs` 连接 store 包装之后、`SyncManager::new` 之前：

```rust
{
    let migrated = connection_store_arc
        .mutate(|store| {
            Ok(crate::config::credential_refs::migrate_legacy_references(
                &mut store.connections,
                &|slot| crate::config::keychain::get(slot).ok().flatten(),
            ))
        })
        .await;
    match migrated {
        Ok(slots) if !slots.is_empty() => {
            for slot in &slots {
                if let Err(e) = crate::config::keychain::delete(slot) {
                    log::warn!("迁移凭据引用后删除{}失败: {}", slot.describe(), e);
                }
            }
            log::info!("已把 {} 个连接凭据引用迁移到连接配置", slots.len());
        }
        Ok(_) => {}
        Err(e) => log::warn!("连接凭据引用迁移失败（保留密钥链原值）: {e}"),
    }
}
```

- [ ] **Step 5: 运行测试**

Run: `cd src-tauri && cargo test --lib config::credential_refs && cargo fmt --manifest-path src-tauri/Cargo.toml`
Expected: PASS。

---

### Task 5: 作用域快照、连接去重搬运、复制连接

**Files:**
- Modify: `src-tauri/src/sync/scope_guard.rs:137-168`（样例加 `credential_refs`）
- Modify: `src-tauri/src/sync/scope_snapshot.txt`（重新生成）
- Modify: `src-tauri/src/sync/join.rs:61-125`（`reconcile_connections` 返回值带 refs）
- Modify: `src-tauri/src/sync/streams/config.rs:379-513`（Join 分支搬运 refs）
- Modify: `src/lib/connectionFormModel.ts` + `src/components/connection/ConnectionList.tsx:829-840`（复制连接的纯函数化）
- Test: `src-tauri/src/sync/tests.rs`（现有加入测试补断言）、`src/lib/connectionFormModel.test.ts`

**Interfaces:**
- `reconcile_connections` 改为返回
  `Vec<(String /*local*/, String /*cloud*/, BTreeMap<String, String> /*refs*/)>`
  （或等价的具名结构）；`scratch.dedupe` 只取前两项，`scratch.dedupe_refs` 取第三项。
- `connectionFormModel.ts` 新增
  `export function duplicateConnectionDraft(conn: SavedConnection): SavedConnection`：
  复制除 `id`/`lastConnected` 外全部字段，新 `id = crypto.randomUUID()`，`name = `${conn.name} 副本``。

- [ ] **Step 1: 更新 scope 样例并重新生成快照**

- `connections_sample()` 里给连接加
  `credential_refs: [("bastionPassword","${PW}"), ("bastionOtpSeed","${OTP}"), ("loginPassword","${LOGIN}"), ("keyPassphrase","${PK}"), ("jumpPassword","${JUMP}"), ("jumpPassphrase","${JUMPPK}")]` 的 map。
- Run: `cd src-tauri && UPDATE_SYNC_SNAPSHOT=1 cargo test --lib sync::scope_guard && cargo test --lib sync::scope_guard`
- Expected: 快照新增六条 `connections / * / credentialRefs / <kind>` 且全部 `shared`；第二次测试通过。

- [ ] **Step 2: 写失败的加入去重测试**

在现有 `join` 去重测试里，给本机 `b1` 设
`credential_refs.insert("bastionPassword", "${PW}")`，加入后断言：
- `b.conn("c1").credential_refs["bastionPassword"] == "${PW}"`；
- `b.conn("b1")` 不存在。
Cloud 与 Merge 两种策略各覆盖一次。

- [ ] **Step 3: 实现搬运**

- `reconcile_connections` 在 `list.retain` 之前从被弃连接对象取出 `credential_refs` 并随 pair 返回。
- `config.rs` `Scratch` 增加 `dedupe_refs: Vec<(String, BTreeMap<String, String>)>`；Join 分支拿到返回值后填两个字段。
- 在 `apply_to_doc` 之后、`ref_fixes` 块附近：对每个 `(cloud_id, refs)`，在 `new_doc.connections`
  里找到 `id == cloud_id` 的连接；对每个 `(kind, ref)`，若目标缺该键则
  `docedit`/直接改 JSON 写入，并生成 `Op { hlc: Hlc::zero_for(device), kind: Set(ref), path }`
  合进 `ledger.mirrors` 与 `ledger.outbox`（照抄 `ref_fixes` 的写法，`config.rs:479-507`）。
- Cloud / Local / Merge 三种策略都执行（`scratch.dedupe` 在策略分支前就已算出）。

- [ ] **Step 4: 复制连接纯函数 + 测试**

- 把 `ConnectionList.duplicateConnection` 里构造对象的逻辑抽到 `duplicateConnectionDraft`，组件改调它。
- 测试：`credentialRefs` 被原样复制、`id` 不同、`lastConnected` 清空。

- [ ] **Step 5: 「机密档关着也能用」集成测试**

在 `sync/tests.rs` 加一条：两台设备只开普通配置档（`secret: false`）。A 的连接带
`credentialRefs.bastionPassword = "${PW}"`，设置里有一个非加密环境变量 `PW=secret`。同步后断言：
- B 的连接 `credentialRefs` 与 A 相同；
- B 用 `credential_value_with(&conn, &conn.id, "bastionPassword", &|_| Ok(None))` +
  `env_vars::resolve(..., &settings)` 得到 `secret`；
- B 的机密流没有构造（`tiers.secret == false`）。

- [ ] **Step 6: 运行测试**

Run: `cd src-tauri && cargo test --lib sync::tests && cargo test --lib sync::scope_guard`
Run: `pnpm vitest run src/lib/connectionFormModel.test.ts`
Expected: PASS。

---

### Task 6: 机密流首轮镜像修复

**Files:**
- Modify: `src-tauri/src/sync/streams/sec.rs`（驱动字段与 capture/export/ack）
- Modify: `src-tauri/src/sync/engine.rs:1576-1584`（`enable_tier` 注入 DK/后端）
- Test: `src-tauri/src/sync/streams/sec.rs` 测试模块、`src-tauri/src/sync/tests.rs`

**Interfaces:**
- 驱动新增私有字段 `pending_ops: Vec<SecretOp>`。
- 行为变更：`capture` / `export_full` **不再**直接合并镜像；把本轮 op 存进 `pending_ops`；
  `ack_capture` 在更新基线之前，用当前 `self.dk` 把 `pending_ops` 合并进镜像并
  `mirror.save`，成功后才清空 `pending_ops` 并写基线；`self.dk` 为 `None` 时返回错误（不应发生）。
- `enable_tier`：`let dk = self.data_key()?;` 之后、`export_full_for_join` 之前对目标驱动调
  `driver.set_data_key(&dk); driver.set_backend(backend.clone());`

- [ ] **Step 1: 写失败测试（驱动级）**

```rust
#[tokio::test]
async fn capture_without_dk_is_merged_into_mirror_at_ack() {
    // 驱动不 with_data_key 就 capture；op 应产生段
    // 再 set_data_key(dk) + ack_capture
    // 断言 SecretMirror::load(dir, Some(&dk)) 里能读到刚捕获的值
}
```

再加一条回归：构造"镜像里是旧值、捕获到新值"的场景，走 `capture→set_data_key→ack_capture→land`，
断言密钥链仍是新值（不被旧镜像写回）。用 `MemorySecrets` + 临时目录，不碰真实密钥链。

- [ ] **Step 2: 运行确认失败**

Run: `cd src-tauri && cargo test --lib sync::streams::sec`
Expected: FAIL（镜像里没有值）。

- [ ] **Step 3: 实现**

- `capture`/`export_full`：删除镜像合并块，改为 `self.pending_ops = ops.clone()`（或移动后在编码时借用）。
- `ack_capture`：
  ```rust
  let Some(dk) = self.dk.clone() else { return Err(AppError::Other("机密流缺少数据密钥".into())) };
  let mut mirror = SecretMirror::load(&self.config_dir, Some(&dk));
  for op in &self.pending_ops { mirror.merge(op, &self.catalog); }
  mirror.save(Some(&dk))?;
  self.pending_ops.clear();
  // 然后才是现有的基线更新
  ```
  基线更新失败时不要清空 `pending_ops`（先合并、后写基线；失败下轮重试）。
- `enable_tier` 补两行注入（见 Interfaces）。

- [ ] **Step 4: 集成回归**

在 `sync/tests.rs` 加一条：两设备同步机密，A 在"首轮"（驱动 dk 为 None 的路径可用测试钩子模拟）
修改一个 keychain 值，跑完整轮后 A 的值不被回滚、B 收到新值。

- [ ] **Step 5: 运行测试**

Run: `cd src-tauri && cargo test --lib sync:: && cargo fmt --manifest-path src-tauri/Cargo.toml`
Expected: PASS。

---

### Task 7: 文档与最终验证

**Files:**
- Modify: `README.md:86-92`（三档说明 + 引用/加密变量行为）

- [ ] **Step 1: 更新 README**

把"密码、私钥口令、加密的环境变量这类机密本期不参与同步"改为：
- 三档：普通配置（连接、设置…）、对话与记忆、机密（密码/私钥/API Key，默认关）；
- 连接凭据里填 `${变量}` 时，只有引用随普通配置同步；真实值仍在环境变量页管理；
- 加密环境变量的值永远只在本机；
- 直接填的密码是否跨设备由「机密」档决定。

- [ ] **Step 2: 全量验证**

Run: `cd src-tauri && cargo test --lib`
Run: `pnpm exec tsc --noEmit`
Run: `pnpm vitest run`
Expected: 全绿（若个别既有用例因行为变更需要更新，按本计划的语义调整断言，不改实现）。

- [ ] **Step 3: 不提交**

按仓库约定，改动留给用户自行 `git commit`。
