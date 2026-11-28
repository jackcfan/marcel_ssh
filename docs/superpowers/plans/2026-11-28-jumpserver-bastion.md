# JumpServer 堡垒机登录 实现计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 给 Marcel 加一种「堡垒机」连接类型：密码 + OTP 认证，可选目标 IP/账号直达目标机，终端 / SFTP / Agent / MCP 全部复用现有能力。

**Architecture:** 复用 JumpServer 的「SSH 直达资产」格式（登录名 `堡垒机用户@账号@目标IP`）——它不依赖任何 API/权限，只需「连接」权限；koko 把 shell / exec / SFTP 都桥接到目标机。后端新增 TOTP 计算与「密码 + keyboard-interactive OTP」认证，前端在连接表单与连接流程里加堡垒机分支与 OTP 弹窗。

**Tech Stack:** Rust (russh 0.60, RustCrypto hmac/sha2/sha1), Tauri 2, React + TypeScript (zustand, vitest).

**Spec:** `docs/superpowers/specs/2026-11-28-jumpserver-bastion-design.md`

## Global Constraints

- Rust 版本下限 1.77.2；russh 0.60；新增依赖仅 `sha1 = "0.10"`（与既有 `hmac`/`sha2` 同代 RustCrypto）。
- 所有新增 `SavedConnection` / `ConnectionConfig` 字段必须 `#[serde(default)]`（Rust）或可选 `?`（TS），老数据不报错。
- 密码 / OTP 种子只在 Rust 侧从密钥链读写，绝不进 WebView。
- 密钥链账号名冻结：新槽位用新前缀 `bastion:` 与 `bastion:otp:`，不改任何已有账号名（快照测试护栏）。
- TOTP：RFC 6238，SHA-1，6 位，30 秒窗口。
- 组合用户名：`bastion_username@target_account@target_address`；target 缺省时就是 `bastion_username`（落到菜单）。
- `SecretSlot` 与 `AuthMethod` 上的 `match` 都是穷尽式（无 `_ =>`），新增变体必须同步补全各 `match` 与测试快照。

## Review Focus

| # | 输入 / 失败模式 | 期望行为 | 钉住它的测试（任务） |
|---|---|---|---|
| 1 | target 地址或账号为空 | 用户名就是 `bastion_username`，不拼出 `user@@` | Task 4 |
| 2 | OTP 种子非法 base32 / 为空 | `totp_code` 返回 Err，连接报清晰错误，不 panic | Task 1、Task 4 |
| 3 | 无种子且未提供 OTP 码 | 后端返回 `needs_otp`，前端弹窗索取 | Task 4、Task 7 |
| 4 | OTP 码错误 / 过期 | 认证失败返回 `rejected`，前端复问并带提示 | Task 2、Task 7 |
| 5 | 堡垒机 + 目标机的会话元数据 | `host`/`username` 报**目标机**，不是组合名/堡垒机 | Task 4 |

---

### Task 1: TOTP 计算模块

**Files:**
- Create: `src-tauri/src/ssh/totp.rs`
- Modify: `src-tauri/Cargo.toml`（`[dependencies]` 加 `sha1 = "0.10"`）
- Test: `src-tauri/src/ssh/totp.rs`（`#[cfg(test)] mod tests`）

**Interfaces:**
- Produces:
  - `pub fn totp_code(seed: &str, unix_secs: u64) -> Result<String, String>` — 返回零填充的 6 位十进制码。
  - `pub fn decode_base32(seed: &str) -> Result<Vec<u8>, String>` — RFC 4648 解码，忽略空白、大小写不敏感、容忍尾部 `=` 填充。

- [ ] **Step 1: 写失败测试**（RFC 6238 附录 B 的 SHA-1 向量，种子 `GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ` = ASCII `12345678901234567890`）

```rust
#[test]
fn totp_matches_rfc6238_sha1_vectors() {
    let seed = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
    assert_eq!(totp_code(seed, 59).unwrap(), "287082");
    assert_eq!(totp_code(seed, 1111111109).unwrap(), "081804");
    assert_eq!(totp_code(seed, 2000000000).unwrap(), "279037");
}

#[test]
fn decode_base32_accepts_lowercase_spaces_and_padding() {
    assert_eq!(decode_base32("MZXW6").unwrap(), b"foo");
    assert_eq!(decode_base32("MZXW6===").unwrap(), b"foo");
    assert_eq!(decode_base32(" mz xw 6 ").unwrap(), b"foo");
}

#[test]
fn decode_base32_rejects_invalid_chars() {
    assert!(decode_base32("MZXW1").is_err()); // '1' 不在 base32 字母表
    assert!(decode_base32("").is_err());
}
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test --lib ssh::totp`
Expected: FAIL（`totp_code` 未定义）

- [ ] **Step 3: 实现 `totp_code` / `decode_base32`**

`decode_base32`：过滤空白与 `=`，逐字符映射到 5 位（大写/小写都收），按位拼字节，末尾不足 8 位报 `Err`。`totp_code`：`decode_base32(seed)` → `hmac::Hmac::<sha1::Sha1>` 对 8 字节大端计数器（`unix_secs / 30`）求 HMAC-SHA1 → 动态截断取 4 字节 → 取模 `1_000_000` → 零填充 6 位。

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test --lib ssh::totp`
Expected: PASS

- [ ] **Step 5: Commit**

```bash
git add src-tauri/Cargo.toml src-tauri/src/ssh/totp.rs
git commit -m "feat: 新增 TOTP（RFC 6238 SHA-1）计算模块，供堡垒机 OTP 认证用"
```

---

### Task 2: 密码 + OTP 认证方式与 MFA 认证

**Files:**
- Modify: `src-tauri/src/ssh/auth.rs`（`OtpCredential`、`AuthMethod::PasswordWithOtp`）
- Modify: `src-tauri/src/ssh/manager.rs`（`authenticate` 新分支 + `authenticate_keyboard_interactive_otp`）
- Test: `src-tauri/src/ssh/manager.rs`（`#[cfg(test)]` 新模块，仿 `keyboard_interactive_tests`）

**Interfaces:**
- Consumes: `ssh::totp::totp_code`（Task 1）
- Produces:
  - `pub enum OtpCredential { Seed { seed: String }, Code { code: String } }`（`Deserialize`，`#[serde(tag = "type", rename_all_fields = "camelCase")]`）
  - `pub enum AuthMethod { ..., PasswordWithOtp { password: String, otp: OtpCredential } }`
  - `async fn authenticate_keyboard_interactive_otp(handle, username, otp: &str) -> Result<bool, AppError>`（私有）

- [ ] **Step 1: 写失败测试**（回环 sshd 只开 keyboard-interactive、期待 OTP `"123456"`；`auth.rs` 里补 `OtpCredential`/`PasswordWithOtp` 的 `Debug` 脱敏与 `Drop` zeroize，不加新测试）

```rust
#[tokio::test]
async fn otp_keyboard_interactive_authenticates_with_the_otp_code() {
    let mut handle = connect_otp_only_server().await; // auth_keyboard_interactive 期待 "123456"
    SshManager::authenticate_keyboard_interactive_otp(&mut handle, "tester", "123456")
        .await
        .expect("OTP 正确应通过");
}

#[tokio::test]
async fn wrong_otp_is_rejected() {
    let mut handle = connect_otp_only_server().await;
    assert!(matches!(
        SshManager::authenticate_keyboard_interactive_otp(&mut handle, "tester", "000000").await,
        Ok(false)
    ));
}
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test --lib ssh::manager`
Expected: FAIL（`authenticate_keyboard_interactive_otp` 未定义）

- [ ] **Step 3: 实现认证逻辑**

`auth.rs`：加 `OtpCredential`、`AuthMethod::PasswordWithOtp`（`Debug` 里密码/otp 打 `***`，`Drop` 里 zeroize）。`manager.rs`：把现有 `authenticate_keyboard_interactive`（答案填密码）泛化/复制一份 `authenticate_keyboard_interactive_otp`（每个 prompt 填 `otp`）。`authenticate` 增加 `PasswordWithOtp` 分支：先 `authenticate_password`；返回 `AuthResult::Failure { remaining_methods }` 且含 `KeyboardInteractive` 时，`Seed` 用 `totp_code(seed, now)` 算码、`Code` 直接用，走 `authenticate_keyboard_interactive_otp`；否则失败返回 `KeyAuth { code: Rejected }`。russh 多因子（password 成功后接 keyboard-interactive）的服务端表达，参照同文件 `keyboard_interactive_tests` 的 `KbdOnly` 落地。

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test --lib ssh::manager`
Expected: PASS

- [ ] **Step 5: Commit**

```bash
git add src-tauri/src/ssh/auth.rs src-tauri/src/ssh/manager.rs
git commit -m "feat: 新增 PasswordWithOtp 认证与 keyboard-interactive OTP 流程"
```

---

### Task 3: 密钥链新增堡垒机槽位

**Files:**
- Modify: `src-tauri/src/config/keychain.rs`
- Test: `src-tauri/src/config/keychain.rs`（现有 `tests` 模块更新快照）

**Interfaces:**
- Produces:
  - `SecretSlot::BastionPassword(String)`（账号 `bastion:{id}`，`tier` = Secret，`describe` = "堡垒机密码"）
  - `SecretSlot::BastionOtpSeed(String)`（账号 `bastion:otp:{id}`，`tier` = Secret，`describe` = "堡垒机 OTP 种子"）

- [ ] **Step 1: 改测试快照（先红）**——在 `all_samples()` 加两个样本、`account_names_match_pre_slot_table_snapshot` 加 `("bastion:c1" / "bastion:otp:c1")`、`for_connection_lists_every_connection_bound_slot` 的连接绑定槽位从 5 提到 7、`every_sample_account_round_trips_through_from_account` 依赖 `from_account` 认 `bastion:`/`bastion:otp:` 前缀

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test --lib config::keychain`
Expected: FAIL（`match` 不穷尽 / 快照对不上）

- [ ] **Step 3: 实现槽位**——`SecretSlot` 加两个变体；补全 `account()`、`tier()`、`describe()`、`for_connection()`（返回 7 个槽位）、`from_account()`（长前缀 `bastion:otp:` 先于 `bastion:`）；`tests` 里的 `fixed_slots_cover_every_unit_variant` 把两个新变体归为「带参数」（非 fixed）。

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test --lib config::keychain`
Expected: PASS

- [ ] **Step 5: Commit**

```bash
git add src-tauri/src/config/keychain.rs
git commit -m "feat: 密钥链新增堡垒机密码与 OTP 种子槽位"
```

---

### Task 4: 连接配置、组合用户名与会话逻辑身份

**Files:**
- Modify: `src-tauri/src/config/connections.rs`（`SavedConnection` 堡垒机字段）
- Modify: `src-tauri/src/ssh/manager.rs`（`ConnectionConfig` 加 `bastion_target`，`connect_inner` 写逻辑身份）
- Modify: `src-tauri/src/commands/ssh.rs`（`build_saved_connection_config` 堡垒机分支 + `ssh_connect_bastion` 命令）
- Modify: `src-tauri/src/error.rs`（`KeyAuthCode::NeedsOtp` = "needs_otp" + `AppError::needs_otp()`，仿 `needs_password`）
- Modify: `src-tauri/src/commands/mod.rs` / `src-tauri/src/lib.rs`（注册新命令，若已有同类注册点则跟随）
- Test: `src-tauri/src/config/connections.rs`、`src-tauri/src/commands/ssh.rs`（新 `#[cfg(test)]`）

**Interfaces:**
- Consumes: `SecretSlot::BastionPassword`/`BastionOtpSeed`（Task 3）、`OtpCredential`（Task 2）
- Produces:
  - `SavedConnection` 新字段：`connection_type: Option<String>`、`bastion_host: Option<String>`、`bastion_port: Option<u16>`、`bastion_username: Option<String>`、`target_address: Option<String>`、`target_account: Option<String>`（均 `#[serde(default)]`）
  - `ConnectionConfig.bastion_target: Option<BastionTarget>`，`BastionTarget { host: String, username: String }`
  - 命令 `ssh_connect_bastion(app, state, connection_id, otp_code: Option<String>, trust_new_host_key: Option<bool>) -> Result<String, AppError>`
  - 纯函数 `pub fn compose_bastion_username(bastion_username: &str, target_account: Option<&str>, target_address: Option<&str>) -> String`

- [ ] **Step 1: 写失败测试**

```rust
// connections.rs
#[test]
fn bastion_fields_deserialize_with_defaults() {
    let c: SavedConnection = serde_json::from_str(r#"{"id":"b1","name":"堡垒","host":"","port":22,"username":"","auth_method":"Password","connection_type":"bastion","bastion_host":"10.11.0.3","bastion_port":7850,"bastion_username":"gang.wu","target_address":"10.11.6.27","target_account":"gitlab-runner"}"#).unwrap();
    assert_eq!(c.connection_type.as_deref(), Some("bastion"));
    assert_eq!(c.target_address.as_deref(), Some("10.11.6.27"));
    let old: SavedConnection = serde_json::from_str(r#"{"id":"x","name":"旧","host":"1.2.3.4","port":22,"username":"root","auth_method":"Password"}"#).unwrap();
    assert_eq!(old.connection_type, None);
}

// commands/ssh.rs
#[test]
fn compose_bastion_username_composes_or_falls_back() {
    assert_eq!(compose_bastion_username("gang.wu", Some("gitlab-runner"), Some("10.11.6.27")),
               "gang.wu@gitlab-runner@10.11.6.27");
    assert_eq!(compose_bastion_username("gang.wu", None, None), "gang.wu");
    assert_eq!(compose_bastion_username("gang.wu", Some("gitlab-runner"), None), "gang.wu");
}
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test --lib config::connections commands::ssh`
Expected: FAIL（字段/函数未定义）

- [ ] **Step 3: 实现配置与组装**

`SavedConnection` 加 6 个 `#[serde(default)]` 字段。`compose_bastion_username`：`target_account` 与 `target_address` **都**非空才拼 `@account@address`，否则返回 `bastion_username`。`ssh_connect_bastion`：读 `BastionPassword` 密钥链（缺失 → `needs_password`）；有 `BastionOtpSeed` → `OtpCredential::Seed`，否则 `otp_code` 非空 → `OtpCredential::Code`，否则 → `needs_otp`；组 `ConnectionConfig { host: bastion_host, port: bastion_port, username: composite, auth_method: PasswordWithOtp{..}, bastion_target: Some(BastionTarget{ host: target_address, username: target_account }) }`（无 target 时 `bastion_target = None`）→ `state.ssh_manager.connect`。`build_saved_connection_config`：`connection_type == "bastion"` 时走同一套组装（供 MCP 无头复用；无种子时返回清晰错误「堡垒机连接需 OTP 种子才能供 Agent/MCP 使用」）。`connect_inner`：`config.bastion_target` 为 `Some` 时，`SshConnection.host`/`username` 用 target 值（逻辑身份），否则照旧。

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test --lib config::connections commands::ssh`
Expected: PASS

- [ ] **Step 5: Commit**

```bash
git add src-tauri/src/config/connections.rs src-tauri/src/ssh/manager.rs src-tauri/src/commands/ssh.rs src-tauri/src/error.rs
git commit -m "feat: 堡垒机连接配置、组合用户名与会话逻辑身份"
```

---

### Task 5: 前端类型与密钥链/连接命令封装

**Files:**
- Modify: `src/lib/types.ts`（`SavedConnection` 加堡垒机字段）
- Modify: `src/lib/tauri.ts`（堡垒机密钥链 + 连接命令封装）
- Test: 无新增（类型层；由 Task 6/7 的测试覆盖）

**Interfaces:**
- Consumes: 后端命令名（Task 4）
- Produces:
  - `SavedConnection` 可选字段：`connectionType?: 'bastion'`、`bastionHost?: string`、`bastionPort?: number`、`bastionUsername?: string`、`targetAddress?: string`、`targetAccount?: string`
  - `saveBastionPassword(id, password)`、`hasBastionPassword(id)`、`deleteBastionPassword(id)`、`saveBastionOtpSeed(id, seed)`、`hasBastionOtpSeed(id)`、`deleteBastionOtpSeed(id)`、`connectBastion(id, otpCode?: string, trustNewHostKey?: boolean): Promise<string>`

- [ ] **Step 1: 加类型与封装**（照 `savePassword`/`hasPassword`/`connectWithSavedPassword` 的现有写法，命令名 `config_save_bastion_password` / `config_has_bastion_password` / `config_delete_bastion_password` / `config_save_bastion_otp_seed` / `config_has_bastion_otp_seed` / `config_delete_bastion_otp_seed` / `ssh_connect_bastion`）

- [ ] **Step 2: 类型检查通过**

Run: `pnpm exec tsc --noEmit`
Expected: 无新增类型错误

- [ ] **Step 3: Commit**

```bash
git add src/lib/types.ts src/lib/tauri.ts
git commit -m "feat: 前端堡垒机类型与密钥链/连接命令封装"
```

---

### Task 6: 连接表单加堡垒机字段

**Files:**
- Modify: `src/lib/connectionFormModel.ts`（`ConnectionFormValues` / `ConnectionFormDraft` / 校验 / `buildSavedConnection`）
- Modify: `src/components/connection/ConnectionForm.tsx`、`src/mobile/MobileConnectionForm.tsx`（堡垒机类型开关 + 字段）
- Test: `src/lib/connectionFormModel.test.ts`、`src/components/connection/ConnectionForm.test.tsx`、`src/mobile/MobileConnectionForm.test.tsx`

**Interfaces:**
- Consumes: `SavedConnection` 新字段（Task 5）
- Produces: 表单模型新增 `connectionType`、`bastionHost`、`bastionPort`、`bastionUsername`、`targetAddress`、`targetAccount` 字段与校验

- [ ] **Step 1: 写失败测试**（`connectionFormModel.test.ts`）

```ts
test('堡垒机类型校验：堡垒机三项必填、目标地址账号成对', () => {
  expect(validateConnectionForm({ ...base, connectionType: 'bastion', bastionHost: '', bastionUsername: 'gang.wu', targetAddress: '10.11.6.27', targetAccount: '' }))
    .toHaveProperty('bastionHost', '堡垒机主机为必填项');
});

test('buildSavedConnection 堡垒机字段落盘/清空', () => {
  const c = buildSavedConnection({ ...baseDraft, connectionType: 'bastion', bastionHost: '10.11.0.3', bastionPort: 7850, bastionUsername: 'gang.wu', targetAddress: '10.11.6.27', targetAccount: 'gitlab-runner' });
  expect(c.connectionType).toBe('bastion');
  expect(c.targetAccount).toBe('gitlab-runner');
  // 普通连接不写这些字段
  expect(buildSavedConnection({ ...baseDraft, connectionType: undefined })).not.toHaveProperty('bastionHost');
});
```

- [ ] **Step 2: 跑测试确认失败**

Run: `pnpm exec vitest run src/lib/connectionFormModel.test.ts`
Expected: FAIL

- [ ] **Step 3: 实现表单模型与 UI**

`connectionFormModel.ts`：`ConnectionFormValues`/`Draft` 加字段；`validateConnectionForm` 在 `connectionType === 'bastion'` 时校验 `bastionHost`/`bastionUsername` 必填、`bastionPort` 1-65535、`targetAddress`/`targetAccount` **要么都填要么都不填**；`buildSavedConnection` 按类型写/清字段。`ConnectionForm.tsx` / `MobileConnectionForm.tsx`：加「连接类型」选择（普通 / 堡垒机），堡垒机时显示堡垒机 host/port/username + 目标 IP/账号 + OTP 种子输入框（提交时 `saveBastionOtpSeed`），密码沿用现有密码流程（改为存 `saveBastionPassword`）。种子输入框留空 = 不存种子（连接时弹 OTP）。

- [ ] **Step 4: 跑测试确认通过**

Run: `pnpm exec vitest run src/lib/connectionFormModel.test.ts src/components/connection/ConnectionForm.test.tsx src/mobile/MobileConnectionForm.test.tsx`
Expected: PASS

- [ ] **Step 5: Commit**

```bash
git add src/lib/connectionFormModel.ts src/components/connection/ConnectionForm.tsx src/mobile/MobileConnectionForm.tsx
git commit -m "feat: 连接表单支持堡垒机类型与字段"
```

---

### Task 7: 连接流程与 OTP 弹窗

**Files:**
- Modify: `src/lib/connectFlow.ts`（`handleConnect` 堡垒机分支 + `promptForOtp`）
- Modify: `src/lib/connectionAuth.ts`（`recoverConnectionAuth` 识别 `needs_otp`）
- Modify: `src/components/connection/ConnectionList.tsx` / `src/mobile/MobileConnectionList.tsx`（接入 `promptForOtp`，复用 `PasswordPrompt`）
- Test: `src/components/connection/ConnectionList.test.tsx`、`src/mobile/MobileConnectionList.test.tsx`

**Interfaces:**
- Consumes: `connectBastion`/`hasBastionPassword`/`hasBastionOtpSeed`（Task 5）
- Produces: 堡垒机连接的点击连接流程；`promptForOtp(conn, rejected: boolean)` 弹 OTP 输入（`PasswordPrompt`，title "OTP 验证码"，不落盘）

- [ ] **Step 1: 写失败测试**（`ConnectionList.test.tsx`，仿现有 Password 分支）

```tsx
test('堡垒机连接无种子时弹 OTP，提交后带码连接', async () => {
  const conn = { ...baseConn, connectionType: 'bastion' } as SavedConnection;
  mock(tauri.hasBastionOtpSeed).resolves(false);
  mock(tauri.connectBastion).mockRejectedValueOnce({ kind: 'KeyAuth', data: { code: 'needs_otp' } });
  render(<ConnectionList .../>);
  // 点击连接 → 断言 OTP 弹窗出现 → 提交 6 位码 → connectBastion(id, '123456') 被调
});
```

- [ ] **Step 2: 跑测试确认失败**

Run: `pnpm exec vitest run src/components/connection/ConnectionList.test.tsx`
Expected: FAIL

- [ ] **Step 3: 实现连接流程**

`handleConnect` 顶部加 `if (connection.connectionType === 'bastion')`：先 `hasBastionPassword`（无 → `promptForPassword` 走 `saveBastionPassword` 后重连），再 `connectBastion(connection.id)`；catch 里 `needs_otp` → `promptForOtp(conn, false)`，`rejected` → `promptForOtp(conn, true)`（文案「OTP 验证码错误或已过期」），`HostKeyMismatch` → 现有 `promptMismatch` 带 `connectBastion(..., trust=true)`，其余 `reportFailure`。`promptForOtp` 的 `onSubmit` 直接 `connectBastion(connection.id, code)`，**不保存**。`recoverConnectionAuth` 里为 `needs_otp` 增加识别分支（kind `otp`，但 OTP 不落盘、直接重试）。

- [ ] **Step 4: 跑测试确认通过**

Run: `pnpm exec vitest run src/components/connection/ConnectionList.test.tsx src/mobile/MobileConnectionList.test.tsx`
Expected: PASS

- [ ] **Step 5: Commit**

```bash
git add src/lib/connectFlow.ts src/lib/connectionAuth.ts src/components/connection/ConnectionList.tsx src/mobile/MobileConnectionList.tsx
git commit -m "feat: 堡垒机连接流程与 OTP 弹窗"
```

---

### Task 8: 端到端手工验证

**Files:** 无（验证，不改代码）

- [ ] **Step 1:** 桌面 `scripts/dev.cmd` 起应用，新增一条堡垒机连接（`10.11.0.3:7850` / `gang.wu` / 目标 `10.11.6.27` / `gitlab-runner`），存密码 + OTP 种子。

- [ ] **Step 2:** 点击连接 → 应直达目标机 `[gitlab-runner@vm-6-27-centos ~]$`，无菜单；终端、SFTP 面板（`ls` 看到 `builds logs nacos`）、Agent `bash`（`whoami` 返回 `gitlab-runner`）、MCP `ssh_execute` 均正常。

- [ ] **Step 3:** 删掉 OTP 种子再连 → 应弹 OTP 输入框，手输当前码能连上；输错码 → 复问并提示。

- [ ] **Step 4:** 记录验证结果；有偏差回到对应任务修复。

---

## Self-Review 结论

- **Spec 覆盖**：直达登录（Task 4 组合用户名）、OTP 种子自动/弹窗（Task 1/2/4/7）、目标可选（Task 4 `compose_bastion_username` 回落）、SFTP/Agent/MCP 不改（Task 8 验证）、密钥链（Task 3/5）、逻辑身份（Task 4）、弃用 API/私钥/菜单解析（非目标，无任务）。
- **类型一致**：`BastionPassword`/`BastionOtpSeed`、`OtpCredential`、`compose_bastion_username`、`connectBastion`、`promptForOtp` 在各任务命名一致。
- **Review Focus**：5 条各有对应测试（Task 1/2/4/7）。
- **比例**：计划约 300 行，实现预期远超；签名、测试名、断言都已给到，函数体留给实现者。
