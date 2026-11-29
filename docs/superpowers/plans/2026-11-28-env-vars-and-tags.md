# 环境变量与连接标签 实现计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 给 Marcel SSH 增加「环境变量」（一处定义、连接里 `${key}` 引用、Rust 侧连接时替换，加密值进钥匙串不同步）与「连接标签」（表单多标签、列表悬停显示、搜索匹配）两个功能。

**Architecture:** 数据模型两端同构（Rust `config/` + TS `lib/types.ts`）。加密环境变量值走系统钥匙串 `SecretSlot`（`Local` 档，不随同步走）；非加密值进 `settings.json`。`${key}` 以字面量存在 `SavedConnection` 各字段，连接时在 Rust `commands/ssh.rs` 的装配函数里统一展开。标签是 `SavedConnection.tags: string[]`，纯数据 + 前端展示。

**Tech Stack:** Tauri 2 + Rust（后端）、React 18 + TypeScript + Zustand + vitest（前端）。

**Spec:** `docs/superpowers/specs/2026-11-28-env-vars-and-tags-design.md`

## Global Constraints

- 所有新增配置字段都必须 serde 向后兼容：Rust 用 `#[serde(default)]` 或 untagged 枚举；旧数据（`port: 22` 数字）必须原样加载。
- 加密环境变量值**只允许** `set` / `has` / `delete`，**绝不提供读回命令**（WebView 永不见明文）。
- `${key}` 替换**只在 Rust 侧、连接时**发生；前端只存字面引用。
- 替换失败（未定义 key / 加密变量本机无值 / 端口值非数字）必须返回明确错误，**绝不静默连错**。
- 环境变量 key 规则：非空、不含空白、不含 `${` / `}`、不重复。
- 替换范围 = 除 `name` / `group` 外所有连接对话框自由输入字段（`group` 是分组标签、无连接时用途，与 `name` 一样排除）。
- sudo 密码不在替换范围（非对话框字段 + 槽位存 JSON 结构）。
- 本期只做桌面端 UI（数据字段双端共享）。
- 提交信息结尾带 `Co-Authored-By: Claude Code <noreply@anthropic.com>`。

## Review Focus

1. 连接引用未定义的 `${key}` 时，必须报错而不是拿字面 `${key}` 去连。（Task 7/8）
2. 加密变量「已定义但本机无值」（跨设备同步后）必须报「在本设备未设置值」，而不是当成未定义或空值。（Task 7）
3. 端口字段：旧数据 `port: 22`（数字）必须原样加载；`${db_port}` 解析成非数字时必须报错。（Task 6/8）
4. 密码槽位里存 `${key}` 引用时，解析出的真实密码**绝不能进 WebView**——解析只在 Rust。（Task 8）
5. 标签搜索要匹配 tags 而不只是 name/host；无标签的连接悬停不能因空数组崩掉。（Task 3）

---

### Task 1: `SavedConnection.tags` 数据字段（Rust + TS）

**Files:**
- Modify: `src-tauri/src/config/connections.rs`（`SavedConnection` 加 `tags` 字段 + 测试）
- Modify: `src/lib/types.ts`（`SavedConnection` 加 `tags?: string[]`）

**Interfaces:**
- Produces: `SavedConnection.tags: Vec<String>`（Rust，`#[serde(default)]`）/ `tags?: string[]`（TS）。后续 Task 2（表单落盘）、Task 3（列表）消费。

- [ ] **Step 1: 写 Rust 测试**

在 `connections.rs` 的 `tests` 模块加：

```rust
#[test]
fn tags_deserialize_with_default_for_old_data() {
    let old: SavedConnection = serde_json::from_str(
        r#"{"id":"x","name":"旧","host":"1.2.3.4","port":22,"username":"root","authMethod":"Password"}"#,
    ).unwrap();
    assert!(old.tags.is_empty(), "老数据缺 tags 字段必须回落空数组");
}

#[test]
fn tags_roundtrip() {
    let mut c: SavedConnection = serde_json::from_str(
        r#"{"id":"x","name":"n","host":"h","port":22,"username":"u","authMethod":"Password","tags":["生产","堡垒机"]}"#,
    ).unwrap();
    assert_eq!(c.tags, vec!["生产", "堡垒机"]);
    let json = serde_json::to_string(&c).unwrap();
    assert!(json.contains("\"tags\":[\"生产\",\"堡垒机\"]"));
}
```

- [ ] **Step 2: 运行确认失败**

Run（在 `src-tauri/` 下）: `cargo test tags_` → 编译失败（`tags` 字段不存在）。

- [ ] **Step 3: 在 `SavedConnection` 加 `tags: Vec<String>`**

在 `config/connections.rs` 的 `SavedConnection` 结构体加 `#[serde(default)] pub tags: Vec<String>`；同步在测试 helper `conn()` 里补 `tags: vec![]`。

- [ ] **Step 4: 在 TS `SavedConnection` 加 `tags?: string[]`**

在 `src/lib/types.ts` 的 `SavedConnection` 接口加 `tags?: string[]`（带注释「多个标签，悬停提示 + 搜索用」）。

- [ ] **Step 5: 运行确认通过**

Run: `cargo test tags_` → PASS。

- [ ] **Step 6: Commit**

```bash
git add src-tauri/src/config/connections.rs src/lib/types.ts
git commit -m "feat: SavedConnection 增加 tags 字段（双端）"
```

---

### Task 2: 连接表单标签输入

**Files:**
- Modify: `src/lib/connectionFormModel.ts`（`ConnectionFormValues` 加 `tags`；`buildSavedConnection` 落 tags）
- Modify: `src/components/connection/ConnectionForm.tsx`（chip 输入）
- Test: `src/lib/connectionFormModel.test.ts`（如已存在则追加）

**Interfaces:**
- Consumes: `SavedConnection.tags`（Task 1）。
- Produces: `ConnectionFormValues.tags: string[]`；`buildSavedConnection` 输出的 `SavedConnection.tags` 为去空白、去空串后的数组。

- [ ] **Step 1: 写 `buildSavedConnection` 落 tags 的测试**

在 `connectionFormModel.test.ts` 加：

```ts
test("buildSavedConnection 把 tags 去空白、去空串后落盘", () => {
  const saved = buildSavedConnection({ ...baseDraft, tags: [" 生产 ", "", "堡垒机"] });
  expect(saved.tags).toEqual(["生产", "堡垒机"]);
});
```

- [ ] **Step 2: 运行确认失败**

Run: `pnpm vitest run src/lib/connectionFormModel.test.ts` → FAIL（`tags` 未落盘）。

- [ ] **Step 3: 改 `connectionFormModel.ts`**

`ConnectionFormValues` 加 `tags: string[]`；`buildSavedConnection` 里加 `tags: draft.tags.map(t => t.trim()).filter(Boolean)`（普通与堡垒机两个返回分支都加）。

- [ ] **Step 4: 在 `ConnectionForm.tsx` 加 chip 输入**

`const [tags, setTags] = useState<string[]>(connection?.tags ?? [])`；在「分组」`<Input>` 之后加 `TagInput`（新建 `src/components/connection/TagInput.tsx`：受控组件，`value: string[]` + `onChange(tags: string[])`，回车添加、点 × 删除、去重去空）。`buildSaved` 里把 `tags` 传进 `buildSavedConnection`。

- [ ] **Step 5: 运行确认通过**

Run: `pnpm vitest run src/lib/connectionFormModel.test.ts` → PASS。

- [ ] **Step 6: Commit**

```bash
git add src/lib/connectionFormModel.ts src/lib/connectionFormModel.test.ts src/components/connection/ConnectionForm.tsx src/components/connection/TagInput.tsx
git commit -m "feat: 连接表单新增标签 chip 输入并落盘"
```

---

### Task 3: 连接列表标签悬停 + 搜索

**Files:**
- Modify: `src/components/connection/ConnectionList.tsx`（hover title + 搜索匹配 tags）
- Test: `src/components/connection/ConnectionList.test.tsx`

**Interfaces:**
- Consumes: `SavedConnection.tags`（Task 1）。

- [ ] **Step 1: 写搜索匹配测试**

在 `ConnectionList.test.tsx` 加：

```tsx
test("搜索框能按标签匹配到连接", async () => {
  renderList([{ ...conn, name: "db", host: "1.2.3.4", tags: ["生产"] }]);
  await typeInSearch("生产");
  expect(screen.getByText("db")).toBeInTheDocument();
});

test("无标签连接悬停 title 只显示上次连接、不含标签", async () => {
  renderList([{ ...conn, tags: undefined }]);
  const row = screen.getByText("db").closest("button");
  expect(row).toHaveAttribute("title", expect.not.stringContaining("标签"));
});
```

- [ ] **Step 2: 运行确认失败**

Run: `pnpm vitest run src/components/connection/ConnectionList.test.tsx` → FAIL。

- [ ] **Step 3: 改 `filteredConnections` 与 hover title**

`filteredConnections` 的 filter 条件增加 `(c.tags ?? []).some(t => t.toLowerCase().includes(q))`；行内 `title` 属性在「上次连接」之后，`conn.tags?.length` 时追加 `；标签：${conn.tags.join('、')}`。

- [ ] **Step 4: 运行确认通过**

Run: `pnpm vitest run src/components/connection/ConnectionList.test.tsx` → PASS。

- [ ] **Step 5: Commit**

```bash
git add src/components/connection/ConnectionList.tsx src/components/connection/ConnectionList.test.tsx
git commit -m "feat: 连接列表支持标签悬停提示与搜索匹配"
```

---

### Task 4: `EnvironmentVariable` 数据模型（Rust + TS + settingsStore）

**Files:**
- Modify: `src-tauri/src/config/settings.rs`（`EnvironmentVariable` struct + `AppSettings.environment_variables`）
- Modify: `src/lib/types.ts`（`EnvironmentVariable` 接口 + `AppSettings.environmentVariables`）
- Modify: `src/stores/settingsStore.ts`（`DEFAULT_SETTINGS` + `hydrateSettings`）

**Interfaces:**
- Produces: `EnvironmentVariable { key: string; encrypted: boolean; value?: string; remark?: string }`（TS）；Rust 同名 camelCase struct，`value: Option<String>`。`AppSettings.environmentVariables`（TS）/ `environment_variables`（Rust，`#[serde(default)]`）。Task 5/6/7/10 消费。

- [ ] **Step 1: 写 Rust 测试**

在 `settings.rs` 的 `tests` 模块加：

```rust
#[test]
fn environment_variables_deserialize_with_default() {
    let s: AppSettings = serde_json::from_str("{\"fontSize\":14}").unwrap();
    assert!(s.environment_variables.is_empty(), "老配置缺 environmentVariables 必须回落空数组");
}

#[test]
fn environment_variable_roundtrip() {
    let s: AppSettings = serde_json::from_str(
        r#"{"environmentVariables":[{"key":"db_password","encrypted":true,"remark":"库密码"},{"key":"db_host","encrypted":false,"value":"1.2.3.4"}]}"#,
    ).unwrap();
    assert_eq!(s.environment_variables.len(), 2);
    assert_eq!(s.environment_variables[0].key, "db_password");
    assert!(s.environment_variables[0].encrypted);
    assert!(s.environment_variables[0].value.is_none(), "加密项 value 恒为 None");
    assert_eq!(s.environment_variables[1].value.as_deref(), Some("1.2.3.4"));
}
```

- [ ] **Step 2: 运行确认失败**

Run: `cargo test environment_variable` → 编译失败。

- [ ] **Step 3: 加 Rust struct + 字段**

`EnvironmentVariable { #[serde(default)] pub key: String, #[serde(default)] pub encrypted: bool, #[serde(default)] pub value: Option<String>, #[serde(default)] pub remark: Option<String> }`（`rename_all = "camelCase", default`）；`AppSettings` 加 `#[serde(default)] pub environment_variables: Vec<EnvironmentVariable>` 与 `Default` 里的 `vec![]`。

- [ ] **Step 4: 加 TS 类型 + settingsStore**

`src/lib/types.ts` 加 `EnvironmentVariable` 接口与 `AppSettings.environmentVariables: EnvironmentVariable[]`；`settingsStore.ts` 的 `DEFAULT_SETTINGS` 加 `environmentVariables: []`、`hydrateSettings` 加 `environmentVariables: fromDisk.environmentVariables ?? []`。

- [ ] **Step 5: 运行确认通过**

Run: `cargo test environment_variable` → PASS。

- [ ] **Step 6: Commit**

```bash
git add src-tauri/src/config/settings.rs src/lib/types.ts src/stores/settingsStore.ts
git commit -m "feat: AppSettings 增加 environmentVariables 数据模型（双端）"
```

---

### Task 5: 密钥链 `EnvVarValue` 槽位 + 命令

**Files:**
- Modify: `src-tauri/src/config/keychain.rs`（`SecretSlot::EnvVarValue` + 各 match）
- Modify: `src-tauri/src/commands/keychain.rs`（三个命令）
- Modify: `src/lib/tauri.ts`（三个封装）
- Modify: `src-tauri/src/commands/mod.rs`（如命令在此注册）

**Interfaces:**
- Produces: `SecretSlot::EnvVarValue(String)`，account `env:{key}`，`tier()=Local`，`describe()="环境变量值"`。命令 `config_save_env_var_value(key, value)` / `config_has_env_var_value(key)` / `config_delete_env_var_value(key)`。前端 `tauri.saveEnvVarValue(key, value)` / `tauri.hasEnvVarValue(key)` / `tauri.deleteEnvVarValue(key)`。Task 7/10 消费。

- [ ] **Step 1: 写 Rust 纯函数测试**

在 `keychain.rs` 的 `tests` 模块加：

```rust
#[test]
fn env_var_slot_account_tier_and_name() {
    let slot = SecretSlot::EnvVarValue("db_password".into());
    assert_eq!(slot.account(), "env:db_password");
    assert_eq!(slot.tier(), SyncTier::Local, "加密环境变量值不得随同步走");
    assert_eq!(slot.describe(), "环境变量值");
}
```

并把 `SecretSlot::EnvVarValue("k".into())` 加进 `all_samples()` 与 `account_names_match_pre_slot_table_snapshot` 快照（`("env:k")`）。

- [ ] **Step 2: 运行确认失败**

Run: `cargo test env_var_slot` → 编译失败。

- [ ] **Step 3: 加枚举变体 + 三个 match**

`SecretSlot::EnvVarValue(String)`；补 `account()`（`env:{key}`）、`tier()`（`Local`）、`describe()`（`环境变量值`）、`from_account`（`strip_prefix("env:")`）、`fixed_slots` 无需加（带参数变体）；同步更新 `all_samples`、快照、`fixed_slots_cover_every_unit_variant` 的 match 分支。确认 `from_account("env:k", ...)` 不依赖 catalog 也能认出（带参数但 id 来自设置里的环境变量清单——实现者按现有 catalog 语义决定是否扩 `SecretSlotCatalog`，需保证反查能识别 `env:` 前缀）。

- [ ] **Step 4: 加三个命令 + 前端封装**

`config_save_env_var_value(key, value)` → `keychain::set(&SecretSlot::EnvVarValue(key), &value)`；`config_has_env_var_value(key)` → `has`；`config_delete_env_var_value(key)` → `delete`。前端 `tauri.ts` 按现有 `config_save_password` 模式封装三个函数（camelCase 参数）。**不提供 get 命令。**

- [ ] **Step 5: 运行确认通过**

Run: `cargo test env_var_slot` 与 `cargo test fixed_slots_cover` → PASS。

- [ ] **Step 6: Commit**

```bash
git add src-tauri/src/config/keychain.rs src-tauri/src/commands/keychain.rs src-tauri/src/commands/mod.rs src/lib/tauri.ts
git commit -m "feat: 密钥链新增环境变量加密值槽位与读写命令"
```

---

### Task 6: 端口 `PortSpec` 数据模型

**Files:**
- Modify: `src-tauri/src/config/connections.rs`（`PortSpec`；`SavedConnection.port/jump_port/bastion_port` 改类型）
- Modify: `src/lib/types.ts`（`SavedConnection.port/jumpPort/bastionPort` 改 `number | string`）

**Interfaces:**
- Produces: Rust `PortSpec` untagged 枚举 `Number(u16) | Ref(String)`，`resolve(&self, settings) -> Result<u16, AppError>`（Task 7 后可用；本任务只定义类型 + 解析 `Number` 与纯数字 `Ref`，`${key}` 展开留 Task 7/8）。TS `port: number | string`。Task 8/9 消费。

- [ ] **Step 1: 写 Rust 测试**

```rust
#[test]
fn port_spec_deserializes_number_and_string() {
    let n: PortSpec = serde_json::from_str("22").unwrap();
    assert_eq!(n.resolve(&AppSettings::default()).unwrap(), 22);
    let r: PortSpec = serde_json::from_str("\"${db_port}\"").unwrap();
    assert!(matches!(r, PortSpec::Ref(s) if s == "${db_port}"));
}

#[test]
fn old_connection_port_number_still_loads() {
    let c: SavedConnection = serde_json::from_str(
        r#"{"id":"x","name":"n","host":"h","port":22,"username":"u","authMethod":"Password"}"#,
    ).unwrap();
    assert!(matches!(c.port, PortSpec::Number(22)));
}
```

- [ ] **Step 2: 运行确认失败**

Run: `cargo test port_spec` → 编译失败。

- [ ] **Step 3: 改 Rust 类型**

`#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)] #[serde(untagged)] pub enum PortSpec { Number(u16), Ref(String) }`，加 `resolve()`（`Number(n)` 直接回 n；`Ref(s)` 若 s 为纯数字解析成 u16、含 `${` 时返回「端口环境变量尚未在连接时展开」占位错误——真正展开在 Task 7/8 接入 `env_vars::resolve`）。`SavedConnection.port: PortSpec`、`jump_port: Option<PortSpec>`、`bastion_port: Option<PortSpec>`；更新所有 `.port` 为 `u16` 的引用点（含 `ssh.rs` 里 `saved.port` 处，暂用 `resolve` 或最小占位，Task 8 统一接入）。

- [ ] **Step 4: 改 TS 类型**

`src/lib/types.ts`：`SavedConnection.port: number | string`、`jumpPort?: number | string`、`bastionPort?: number | string`。

- [ ] **Step 5: 运行确认通过**

Run: `cargo test port_spec` 与 `cargo test old_connection_port` → PASS。

- [ ] **Step 6: Commit**

```bash
git add src-tauri/src/config/connections.rs src/lib/types.ts src-tauri/src/commands/ssh.rs
git commit -m "feat: 端口字段支持数字或 \${key} 引用（PortSpec 向后兼容）"
```

---

### Task 7: `env_vars::resolve` 纯函数模块（Rust）

**Files:**
- Create: `src-tauri/src/config/env_vars.rs`
- Modify: `src-tauri/src/config/mod.rs`（如模块在此声明）

**Interfaces:**
- Consumes: `EnvironmentVariable`（Task 4）、`SecretSlot::EnvVarValue`（Task 5）。
- Produces: `pub fn resolve(input: &str, settings: &AppSettings) -> Result<String, AppError>`；`pub fn resolve_port(spec: &PortSpec, settings: &AppSettings) -> Result<u16, AppError>`。Task 8 消费。

- [ ] **Step 1: 写测试**

在 `env_vars.rs` 加：

```rust
#[test]
fn resolve_replaces_known_plain_var() {
    let settings = settings_with(vec![("db_host", false, Some("1.2.3.4"))]);
    assert_eq!(resolve("${db_host}", &settings).unwrap(), "1.2.3.4");
}

#[test]
fn resolve_errors_on_undefined_key() {
    let settings = AppSettings::default();
    let err = resolve("${nope}", &settings).unwrap_err().to_string();
    assert!(err.contains("未定义"), "错误要指名未定义，且绝不返回字面 ${nope}");
}

#[test]
fn resolve_encrypted_without_local_value_errors() {
    // 加密变量已定义但本机钥匙串无值（同步后）
    let settings = settings_with(vec![("db_password", true, None)]);
    let err = resolve("${db_password}", &settings).unwrap_err().to_string();
    assert!(err.contains("在本设备未设置值"), "{err}");
}

#[test]
fn resolve_keeps_literal_when_no_brace() {
    let settings = AppSettings::default();
    assert_eq!(resolve("plain.host", &settings).unwrap(), "plain.host");
}
```

加密值读取通过 `keychain::get(&SecretSlot::EnvVarValue(key))`（测试里用测试用临时钥匙链或注入读取函数，按现有 `config/keychain.rs` 测试惯例，**不碰真实钥匙链**）。

- [ ] **Step 2: 运行确认失败**

Run: `cargo test env_vars` → 编译失败（模块不存在）。

- [ ] **Step 3: 实现 `resolve`**

`resolve`：扫描 `${...}`；命中 `settings.environment_variables` 里 key 精确匹配的项 → 非加密取 `value`（无值报「未设置值」）、加密取钥匙串 `EnvVarValue`（无值报「在本设备未设置值」）；未命中且形如 `${x}` → 报「环境变量 `${x}` 未定义」；不含 `${}` 或含 `${` 但无闭合 `}` → 原文保留。`resolve_port`：`Number(n)` 回 n；`Ref(s)` 先 `resolve` 再 `parse::<u16>()`，解析失败报「环境变量 `${x}` 的值不是合法端口」。

- [ ] **Step 4: 运行确认通过**

Run: `cargo test env_vars` → PASS。

- [ ] **Step 5: Commit**

```bash
git add src-tauri/src/config/env_vars.rs src-tauri/src/config/mod.rs
git commit -m "feat: 环境变量 \${key} 解析纯函数（含未定义/无值/端口错误）"
```

---

### Task 8: 连接时替换集成（Rust `ssh.rs`）

**Files:**
- Modify: `src-tauri/src/commands/ssh.rs`

**Interfaces:**
- Consumes: `env_vars::resolve` / `resolve_port`（Task 7）、`PortSpec`（Task 6）。

- [ ] **Step 1: 写测试**

在 `ssh.rs` 的 `tests` 模块加（用 `AppSettings` 注入 env vars 后调装配函数）：

```rust
#[test]
fn build_saved_connection_config_resolves_host_and_username() {
    let saved = saved_with_host("${db_host}").username("${db_user}");
    let config = build_saved_connection_config(&saved, "c1", false).unwrap();
    assert_eq!(config.host, "1.2.3.4");
    assert_eq!(config.username, "root");
}

#[test]
fn build_saved_connection_config_errors_on_undefined_key() {
    let saved = saved_with_host("${nope}");
    assert!(build_saved_connection_config(&saved, "c1", false).is_err());
}

#[test]
fn jump_and_bastion_fields_resolve() {
    // jump_host / jump_username / bastion_host / bastion_username / target_address 各给一个 ${key}，断言解析结果
}
```

- [ ] **Step 2: 运行确认失败**

Run: `cargo test build_saved_connection_config_resolves` → FAIL（当前原样返回 `${db_host}`）。

- [ ] **Step 3: 在各装配函数接入 `resolve`**

`build_saved_connection_config`、`build_jump_config`、`build_bastion_connection_config`、`build_connect_auth_method`、`build_private_key_auth`（key_path/jump_key_path）、`ssh_connect_with_saved_password`、`ssh_connect_with_saved_passphrase`：对每个从 `SavedConnection` 读出的字段先 `resolve`（`host`/`username`/`jump_host`/`jump_username`/`bastion_host`/`bastion_username`/`target_address`/`target_account`/`key_path`/`jump_key_path`），端口用 `resolve_port`；钥匙串取出的密码 / passphrase / OTP 种子若以 `${` 开头也先 `resolve`。解析都在 Rust 侧，明文不进 WebView。

- [ ] **Step 4: 运行确认通过**

Run: `cargo test build_saved_connection_config` → PASS。

- [ ] **Step 5: Commit**

```bash
git add src-tauri/src/commands/ssh.rs
git commit -m "feat: 连接时在 Rust 侧展开 \${key}（覆盖普通/跳板/堡垒机/密码字段）"
```

---

### Task 9: 连接表单端口字符串化 + `${key}` 软警告

**Files:**
- Modify: `src/lib/connectionFormModel.ts`（`ConnectionFormValues`/`buildSavedConnection`/`validateConnectionForm`）
- Modify: `src/components/connection/ConnectionForm.tsx`
- Test: `src/lib/connectionFormModel.test.ts`

**Interfaces:**
- Consumes: `EnvironmentVariable`（Task 4，用于软警告判断）、`port: number | string`（Task 6）。

- [ ] **Step 1: 写测试**

```ts
test("validateConnectionForm 对引用未定义环境变量给出软警告但不拦截", () => {
  const errors = validateConnectionForm({ ...base, host: "${nope}" });
  expect(errors.host).toBeUndefined(); // 不拦保存
  expect(warnReferencedUndefined(host)).toContain("未定义"); // 软警告另有出口
});

test("buildSavedConnection 把 portInput 原样落为字符串（数字或 ${key}）", () => {
  expect(buildSavedConnection({ ...base, portInput: "${db_port}" }).port).toBe("${db_port}");
});
```

- [ ] **Step 2: 运行确认失败**

Run: `pnpm vitest run src/lib/connectionFormModel.test.ts` → FAIL。

- [ ] **Step 3: 改 `connectionFormModel.ts` + `ConnectionForm.tsx`**

`buildSavedConnection` 落 `port: draft.portInput`（字符串），`jumpPort` / `bastionPort` 同理用对应 `*PortInput`；`validateConnectionForm` 放宽端口校验：端口输入是 `${...}` 引用时跳过 1-65535 数字校验。新增 `referencedUndefinedEnvVars(settings, values)` 纯函数返回引用但未定义的 key 列表；`ConnectionForm.tsx` 保存前据此显示非拦截提示「引用了未定义的环境变量 `${x}`」。端口输入框 `type` 从 `number` 改为 `text`（可容纳 `${db_port}`）。

- [ ] **Step 4: 运行确认通过**

Run: `pnpm vitest run src/lib/connectionFormModel.test.ts` → PASS。

- [ ] **Step 5: Commit**

```bash
git add src/lib/connectionFormModel.ts src/lib/connectionFormModel.test.ts src/components/connection/ConnectionForm.tsx
git commit -m "feat: 表单端口支持 \${key} 引用并对未定义变量给软警告"
```

---

### Task 10: 环境变量设置页 UI

**Files:**
- Create: `src/components/settings/EnvironmentVariablesSection.tsx`
- Modify: `src/lib/settingsCatalog.ts`（新增 page id `environment`）
- Modify: `src/components/settings/settingsNavigation.tsx`（页图标 + section + span）
- Modify: `src/components/settings/SettingsContent.tsx`（注册 section）

**Interfaces:**
- Consumes: `AppSettings.environmentVariables`（Task 4）、`tauri.saveEnvVarValue/hasEnvVarValue/deleteEnvVarValue`（Task 5）。

- [ ] **Step 1: 写测试**

在 `src/components/settings/EnvironmentVariablesSection.test.tsx`：

```tsx
test("加密变量的值只显示「已设置」、点击修改，不回显明文", async () => {
  renderSection([{ key: "db_password", encrypted: true, remark: "库密码" }]);
  expect(screen.getByText("已设置")).toBeInTheDocument();
  expect(screen.queryByText(/明文值/)).not.toBeInTheDocument();
});

test("新增环境变量保存后出现在列表", async () => {
  // 走 update() 后断言新行出现；加密项触发 saveEnvVarValue 而非把值写进 settings
});
```

- [ ] **Step 2: 运行确认失败**

Run: `pnpm vitest run src/components/settings/EnvironmentVariablesSection.test.tsx` → FAIL（组件不存在）。

- [ ] **Step 3: 实现 Section**

用 `Card`/`SettingItem`（`./helpers`）+ `useSettingsActions()` 的 `update` 读写 `environmentVariables`。列表展示：key、是否加密（Toggle + 提示「加密字段不能同步」）、备注、值（非加密可看可改；加密显示「已设置 · 点击修改」，点开只允许重写）。加密项的值走 `tauri.saveEnvVarValue/hasEnvVarValue/deleteEnvVarValue`，**不写进 `value` 字段**（`value` 恒 undefined）；非加密项值直接进 `environmentVariables`。新增时校验 key 非空、无空白、无 `${}`、不重复。

- [ ] **Step 4: 注册页面**

`settingsCatalog.ts` 加 `{ id: 'environment', title: '环境变量', description: '连接里可用 ${key} 引用的键值', group: 'app', aliases: ['env', '变量'] }`（并把 `'environment'` 加入 `SettingsPageId` 联合类型）；`settingsNavigation.tsx` 的 `DESKTOP_PAGE_LAYOUT` 加 `environment: { icon: <Key/>, sections: ['settings-environment-variables'] }`，`SETTINGS_SECTION_SPAN` 加 `'settings-environment-variables': 'full'`；`SettingsContent.tsx` 的 `allSections` 加 `{ id: 'settings-environment-variables', element: <EnvironmentVariablesSection /> }`。

- [ ] **Step 5: 运行确认通过**

Run: `pnpm vitest run src/components/settings/EnvironmentVariablesSection.test.tsx` → PASS。

- [ ] **Step 6: Commit**

```bash
git add src/components/settings/EnvironmentVariablesSection.tsx src/components/settings/EnvironmentVariablesSection.test.tsx src/lib/settingsCatalog.ts src/components/settings/settingsNavigation.tsx src/components/settings/SettingsContent.tsx
git commit -m "feat: 设置页新增环境变量管理（加密值走钥匙串且提示不可同步）"
```

---

## 完成校验

全部任务完成后，跑一次整仓测试确认无回归：

- `pnpm vitest run`（前端全量）
- `cargo test`（后端，在 `src-tauri/` 下）
