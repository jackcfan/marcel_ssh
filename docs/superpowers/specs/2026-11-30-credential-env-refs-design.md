# 连接凭据的环境变量引用随配置同步 — 设计文档

日期：2026-11-30
状态：已审批（含 Opus 评审修订）

## 意图（为什么做）

现在连接凭据里的 `${VAR}` 引用被当成"密码原文"存在系统密钥链的 Secret 槽位里
（`commands/keychain.rs:171-175` 注释原话："保存时就是把字面量写进钥匙串的"），所以它和真实密码一样，
只有打开「机密」同步档才会跨设备。用户希望：

- 引用不是机密，应当随「普通配置」档同步——机密档关着也能在另一台设备上拿到；
- 真实值只有两个位置：环境变量页（统一管理）或连接密钥链槽位（直接值的兜底）；
- 同一个机密字段只存一处：用引用时连接 JSON 里只有引用，用直接值时密钥链里只有值。

## 目标

- 连接凭据里"纯 `${VAR}` 引用"随「普通配置」档同步（`credentialRefs`，Shared 作用域）。
- 加密环境变量值继续 `Local`、永不出本机（现状已如此，只加测试钉住）。
- 直接填的密码/口令/OTP 种子仍在密钥链，是否跨设备由「机密」档决定（现状不变）。
- 同一连接同一凭据二选一：引用（JSON）或直接值（密钥链），切换时清掉另一处。
- 旧数据（密钥链里的纯引用）启动时幂等迁移到 `credentialRefs`，不影响连接使用。
- 顺带修掉手机端"留空保存会删除已存 OTP 种子"的行为（`mobile/MobileConnectionForm.tsx:313-323`）。

## 非目标

- **不自动增删环境变量**（用户已定：变量这次不用下次可能还要用；连接不再引用它时只清连接里的引用）。
- 不做 sudo 密码的引用：它的值带目标三元组（JSON），不是纯字符串（`config/keychain.rs:162-170`）。
- 不改加密环境变量值的 Local 语义。
- 不做"环境变量被哪些连接引用"的统计/拦截页面（以后可加）。
- 不改「机密」档对直接值的行为。

## 反目标

- 不把真实密码写进 `connections.json` / `settings.json`（引用除外）。
- 迁移不能丢数据：先把新位置（连接 JSON）持久化成功，再删旧位置（密钥链）。
- 不改变现有直填密码在密钥链里的读写路径与错误文案。

## 现状与约束（已核实）

1. 连接 JSON 没有密码字段（`config/connections.rs:54-112`）；凭据都在密钥链槽位。
2. `${VAR}` 不仅用于密码：host / port / username / bastionHost / keyPath / targetAddress / jump*
   都支持（`commands/ssh.rs:57-311`、`multi_host/mod.rs:292-294`）。后续任何"引用计数"都必须扫全部字段。
3. 解析点集中在 `commands/ssh.rs` 的 `build_connect_auth_method` / `build_jump_config` /
   `build_bastion_connection_config` / `build_saved_connection_config`，另有 sudo 的登录密码借用
   （`command_exec/sudo.rs:442-458`）。
4. 配置流按字段合并，对象字段会扁平化为 `connections / <id> / credentialRefs / <key>`；
   未登记的作用域默认 `Shared`（`sync/scopes.rs:1-14`），但 `scope_guard` 快照需要更新
   （`sync/scope_snapshot.txt`）。
5. 启动期迁移有现成范式（MCP 鉴权头迁移，`lib.rs:622-640`），运行在 `SyncManager` 构造之前。

## 方案（已选 A）

**A. 连接对象内新增 `credentialRefs` 映射。** 键与"跟着连接走"的凭据类型一一对应：

```jsonc
// connections.json
{
  "id": "c1", "name": "...", ...,
  "credentialRefs": {
    "loginPassword":    "${bastion_pw}",   // 槽位 {id}（登录密码，兼 sudo 借用）
    "keyPassphrase":    "${pk_pass}",      // 槽位 pk:{id}
    "jumpPassword":     "${jump_pw}",      // 槽位 jump:{id}
    "jumpPassphrase":   "${jump_pk_pass}", // 槽位 jump:pk:{id}
    "bastionPassword":  "${bastion_pw}",   // 槽位 bastion:{id}
    "bastionOtpSeed":   "${bastion_otp}"   // 槽位 bastion:otp:{id}
  }
}
```

- Rust：`SavedConnection.credential_refs: BTreeMap<String, String>`，`#[serde(default,
  skip_serializing_if = "BTreeMap::is_empty")]`；前端同名 `credentialRefs?`。
- 值必须是**纯引用**：整串只由若干 `${...}` 与空白组成（如 `${A}`、`${A}${B}`、` ${A} `）。
  带有字面量片段的（`prefix${A}`）继续视为直接值、留在密钥链——它本身就含真实秘密。
- 作用域：`Shared`（引用不敏感）。
- **净化（两个入口，共用同一判定）**：`config_save_connection`（本机保存）与
  `ConnectionStore::from_sync_json`（同步落地）都调用同一个"纯引用判定"，非纯引用条目一律丢弃。
  只净化保存侧不够：落地是 `from_value_with_list` 直通 serde（`sync/sources.rs:143-146`），
  云端脏数据或坏客户端仍可能把真实密码经配置流明文带进来。
- **纯引用判定只写一份**：迁移、保存净化、同步落地净化、前端 `planCredentialWrites` 共用同一口径
  （前端 TS 侧是同一规则的镜像实现），避免三处各写一个判定。

**弃用方案：**

| 方案 | 弃用原因 |
|---|---|
| B. 单独同步文档 `credential_refs.json` | 多一个数据源与一套生命周期，收益与 A 相同 |
| C. 让机密流把纯引用当非机密上传 | 两条流耦合；引用仍躺在密钥链里，语义混乱 |

## 如何做（已定）

### 1) 读取：引用优先，密钥链兜底

新增一个解析助手（放在 `commands/ssh.rs` 或 `config/env_vars.rs`）：

```text
resolve_credential(saved, kind, slot, settings) ->
    若 saved.credentialRefs 有 kind 非空 -> env_vars::resolve(该引用, settings)
    否则 -> keychain::get(slot) -> 有值则 env_vars::resolve(值, settings)（旧数据里的纯引用同样生效）
    否则 -> Ok(None)（调用方维持 needs_password / needs_otp）
```

替换 5 处读取：主登录密码、私钥口令、跳板机密码/口令、堡垒机密码/OTP 种子。
`command_exec/sudo.rs` 借用登录密码的路径也改用它（顺带修掉旧行为：纯引用登录密码在 sudo
借用时会把字面 `${VAR}` 当密码发出去）。

### 2) 写入：空 = 保持不变；引用与直接值二选一

桌面与手机共用 `connectionFormModel.ts` 里的纯函数（便于单测）：

```text
planCredentialWrites(existingRefs, 用户本次输入) ->
    refs（新的 credentialRefs）
    keychainWrites（要写的槽位与值）
    keychainDeletes（要删的槽位）
```

规则：

- 字段留空 → 不动（不写、不删）。手机端"留空删 OTP 种子"的行为就此消失。
- 输入是纯引用 → 写入 `credentialRefs[kind]`；删除该连接对应密钥链槽位。
- 输入是直接值 → 写密钥链槽位；删除 `credentialRefs[kind]`。
- 显式「清除」→ 删密钥链槽位 + 从该连接 `credentialRefs` 摘掉对应 kind，**并持久化连接**
  （复用 `onSave` 或新增"清凭据+清引用"命令）。现有桌面/移动清除按钮只删密钥链、不保存连接
  （`ConnectionForm.tsx:289-334`、`MobileConnectionForm.tsx:582-597`），本次必须补上；
  否则用户点"清除"后引用仍在 JSON 里，读取时继续生效。

> 环境变量本身不在这里处理：引用被移除后，变量定义与值原样保留（用户已定）。

**执行顺序（先 JSON、后密钥链）**：先 `onSave` 把 `credentialRefs` 落进连接 JSON，成功后
（或至少以 JSON 落盘成功为准）再执行密钥链写入/删除；密钥链失败仍只 warn、不拦保存。
原因：引用改直接值时若先写密钥链、JSON 保存失败，旧引用还在且读取优先引用，新值被永远忽略；
直接值改引用时若先删密钥链、JSON 保存失败，密码直接丢。
桌面 `onSave` 当前是同步签名 `(c) => void`（`ConnectionForm.tsx:30`），需改成
`Promise<void> | void` 并在表单内 `await`；移动端已是 async（`MobileConnectionForm.tsx:24`），
直接调换 `persistSecrets` 与 `onSave` 的顺序即可。

### 3) 显示

- `credentialRefs[kind]` 存在 → 直接回显引用原文（如 `${prod_password}`，变量名不是秘密），不再查密钥链。
  这个判断在前端做（连接对象里就有 refs），后端 `config_stored_secret_shape` 不必改。
- 否则走现有 `storedSecretShape`。
- 纯引用判定以后端为准、前端用同一规则的镜像实现；旧的 `is_env_reference`
  （`keychain.rs:172-175`，只查首尾）只用于显示形态，不再作为存储/迁移依据。
- `referencedUndefinedEnvVars` 的检查范围补上凭据输入框（现在只查 host/username 等非密码字段，
  `ConnectionForm.tsx:353-367`），引用未定义的变量时给出提醒（不拦保存）。

### 4) 旧数据迁移（启动期，幂等）

在连接存储包装好之后、`SyncManager` 构造之前（参考 `lib.rs:622-640`）：

1. **先持久化新位置**：遍历每条连接 × **显式列出的 6 个可引用槽位**
   （`SshPassword / SshKeyPassphrase / JumpPassword / JumpKeyPassphrase / BastionPassword /
   BastionOtpSeed`，**不要用 `SecretSlot::for_connection`**——它含 `SudoPassword`，共 7 个，
   而 sudo 值是带目标三元组的 JSON）；若 `credentialRefs` 缺该键且密钥链值是纯引用，
   则写入内存并随 `mutate` 落盘。落盘失败则中止，不删密钥链。
2. **再删旧位置**：落盘成功后，逐条 `keychain::delete(slot)`（best-effort，失败只记 warn）。
   删除条件统一为"`credentialRefs[kind]` 是纯引用且与 `keychain::get(slot)` 的值相等"，
   这样上次删除失败的残留会在下次启动被补删，且不会误删用户后来改成的直接值。
3. 迁移只处理纯引用；直接值原样不动。

副作用说明：迁移的删除会广播机密变更。启动时 `SyncManager` 尚未订阅，没有影响；若该设备开着
「机密」档，下一轮机密流会把这些纯引用作为 Del 同步出去，而引用本身已由配置流送达，
最终两边都只剩配置里的引用。短暂窗口内对端可能解析不到引用，下一轮同步即恢复。

### 5) 连接去重（加入同步）时一并搬运

**放置点不能写在 `reconcile_connections` 里**：它工作在本机文档上，而云端重复连接的 id 此时
还不在本机文档里（`join.rs:89`、`104-106`；云端连接随后才由 `apply_to_doc` 从镜像物化，
`config.rs:470-474`），往里合并是 no-op，被弃连接的引用会随 `list.retain` 一起消失。

正确做法：

1. `reconcile_connections` 在剪枝**之前**把被弃连接的 `credentialRefs` 摘出来（返回值携带）。
2. 在 `merge_into_doc` 的 Join 分支、`export_all_at` 之后、`affected_vs_doc` 之前，
   把缺失的键以 `Hlc::zero_for(device)` 的 `Set` op 并入镜像（沿用 `config.rs:440-449`
   的"云端赢"语义：云端已有同名键则不动，只补缺失键）。
3. Cloud / Local 两种策略都要执行——`scratch.dedupe` 在策略分支之前就算出来了
   （`config.rs:404-411`）。

「以云端为准」剔除本机独有连接时，引用随连接一起消失（与凭据清理一致）。

### 6) 相关修复（必要）：机密流首轮镜像回写

迁移依赖"删密钥链 → 机密流发 Del"。但机密流在应用启动后的首轮、或长时间离线后首轮成功同步时，
`capture()` 拿不到 DK，不把本机 op 合并进镜像；随后 `land()` 会用旧镜像把值写回密钥链
（根因见 `streams/sec.rs:772-787`、`710-747`，`engine.rs:743-768`）。这会让迁移删掉的纯引用
被复活进密钥链（功能上无害——读取以 JSON 引用优先——但违反"一处存储"，且会反复占用密钥链）。

修法（实现约束）：

- 驱动新增字段保留本轮 `capture`/`export_full` 产出的 op（现在只保留了 `pending_baseline`，
  `sec.rs:780-781`）；`set_data_key` 在 DK **由无变有**时把保留的 op 合并进镜像并落盘。
- `enable_tier` 在 `data_key()` 之后、`export_full_for_join()` 之前补 `driver.set_data_key(&dk)`
  （`engine.rs:1576-1584` 现在没有这一步，否则 `export_full` 内的镜像合并同样失效）。
- 覆盖确认：Local 轮不落地（`engine.rs:586-592` 提前返回），不会回滚；`self.dk` 在 `data_key()`
  后缓存（`engine.rs:493`），次轮 `build_drivers` 自带 DK，可以自愈。
- 回归测试要覆盖两条路径：重启首轮改/删机密后不回滚、不复活；`enable_tier` 首次导出后的镜像一致。

这是独立的正确性修复，但本特性依赖它（否则迁移删掉的纯引用可能被回写进密钥链）。

## 测试

- Rust：
  - 纯引用判定（含 `${A}${B}`、空白、`prefix${A}` 不算）；
  - 解析优先级：JSON 引用 > 密钥链 > None；旧数据密钥链里的纯引用仍可解析；
  - 保存净化与**同步落地净化**（`ConnectionStore::from_sync_json`）：非纯引用条目都被丢弃；
  - 启动迁移：引用搬到 JSON、密钥链被删、落盘失败时不删、二次运行幂等；
  - `scope_guard` 样本加入 `credentialRefs` 并更新快照（确认六条 `credentialRefs/*` 均为 `shared`）；
  - 去重搬运：本机重复连接的引用并入云端 id（Cloud / Local 两种策略）；
  - 复制连接：引用型连接的 `credentialRefs` 随连接对象一起复制；
  - 机密流镜像修复的回归测试（重启首轮 + `enable_tier` 两条路径）。
- 前端：
  - `planCredentialWrites`：空/引用/直接值/清除四种输入；
  - 桌面表单：引用不写密钥链、直接值清掉 ref、留空不动、清除两处都删；
  - 手机表单：留空保存不再删除 OTP 种子；
  - 未定义变量提示覆盖凭据输入框。
- 文档：README `README.md:92` 仍写着"机密本期不参与同步"，更新为三档说明 + 引用的行为。

## 风险与权衡

- **同一密码仍可能存两处**：非加密环境变量的值留在 `settings.json`，用户又填了直接值。这是用户
  选择"变量不自动删"的已知代价；需要时在设置页手动删。
- **旧版本客户端**：不认识 `credentialRefs` 的版本（a）保存连接时会丢掉这个字段（serde 忽略未知字段），
  （b）读取时只认密钥链，**引用型连接在旧版本设备上会直接 `needs_password`**。升级所有设备后无此问题；
  本期接受，作为已知限制记录。配置流的 diff 只比较本机代码自己的基线，旧客户端不会把 refs 从镜像里删掉，
  不会产生回环。
- **迁移窗口**：见 4 的副作用说明；最终一致。
- **`credentialRefs` 泄露面**：只有 `${VAR}`，不含值；后端保存时净化，防止被误塞真实密码。

## 改动范围（预估）

Rust：`config/connections.rs`、`config/keychain.rs`（槽位↔kind 映射与纯引用判定）、
`config/env_vars.rs` 或 `commands/ssh.rs`（解析助手）、`commands/ssh.rs`、
`command_exec/sudo.rs`、`commands/connections.rs`（保存净化）、`sync/sources.rs`
（`from_sync_json` 落地净化）、`lib.rs`（迁移）、`commands/keychain.rs`
（复制连接时的引用搬运/校验）、`sync/join.rs` + `sync/streams/config.rs`（去重搬运）、
`sync/scope_guard.rs`、`sync/scope_snapshot.txt`、`sync/streams/sec.rs` + `sync/engine.rs`（镜像修复）。

前端：`lib/types.ts`、`lib/connectionFormModel.ts`、`components/connection/ConnectionForm.tsx`
（含 `onSave` 契约改为可 await）、`mobile/MobileConnectionForm.tsx` 及对应测试。

## 实施顺序

1. 模型 + 纯引用判定 + 保存净化 + 同步落地净化（Rust）。
2. 解析助手与 5 处读取（Rust）+ sudo 借用。
3. 表单写入逻辑（桌面/手机）+ 显示 + `onSave` 可 await + 清除持久化 + 测试
   （同时修手机删种子）。
4. 启动迁移 + 测试。
5. 作用域样本/快照 + 去重搬运 + 复制连接 + 测试。
6. 机密流镜像修复 + 回归测试。
7. README 更新。
