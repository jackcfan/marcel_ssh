# 环境变量与连接标签 — 设计文档

日期：2026-11-28
状态：待审批

## 意图（为什么做）

两个互相独立、但同为大「批量连接管理」服务的小功能：

1. **环境变量**：把密码、OTP 种子、域名这类会重复、会轮换的值**定义一处、多处引用**。换值只改一处，所有引用它的连接跟着变。典型场景：生产 / 测试各有一大批堡垒机共用一个 OTP 种子、共用一组密码，换种子时不用逐个连接手改。
2. **标签**：给连接打多个标签，列表里**悬停可见**、**可搜索**，在大批连接里快速定位。

## 目标 / 非目标 / 反目标

**目标（环境变量）**

- 设置 → 应用 新增「环境变量」管理区，字段：键、值、是否加密、备注。
- 加密值进系统钥匙串，**不随跨设备同步走**；非加密值明文进 `settings.json`，随同步走。
- 新建连接对话框里，**除「名称」外，所有键盘输入字段**支持 `${key}` 引用；连接时由 Rust 侧替换成真实值。
- 加密值在界面上不可查看、只能重新修改；界面给出提示「加密字段不能同步」。

**目标（标签）**

- 连接表单「分组」字段后新增「标签」，可配多个（chip 录入）。
- 连接列表悬停到已配标签的连接时，气泡显示标签信息，移开即消失。
- 列表搜索框支持按标签匹配。

**非目标（本期不做）**

- 移动端 UI（本期只做桌面端；数据字段双端共享，移动端界面以后再加）。
- 环境变量嵌套引用（变量值里再 `${}` 引用另一个变量）。
- 专门的标签筛选面板 / 下拉勾选 UI——只做「搜索框能搜到标签」。

**反目标**

- 不把加密值暴露给 WebView（前端只看得到「有没有值」，看不到值）。
- 不破坏既有连接数据：所有新字段带默认值，老数据照常加载。
- 替换失败（引用未定义的 key、端口值非数字）要给出明确、可操作的错误，绝不静默连错。

## 约束（代码现状）

- 应用设置落在 `settings.json`，Rust 侧 `config/settings.rs` 的 `AppSettings`（serde `camelCase`，结构体级 `default`）；前端 `lib/types.ts` + `stores/settingsStore.ts` 同构。
- 密码 / 密钥统一走系统钥匙串，Rust 侧 `config/keychain.rs` 的 `SecretSlot` 枚举是**唯一来源**：`account()` / `tier()` / `describe()` 三个 `match` 穷举，新增变体不补全会编译不过。
- 同步分档：`SecretSlot::tier()` 中 `Secret` = 随「机密同步」走、`Local` = 永不同步。**加密环境变量的值要不随同步走，因此归 `Local` 档**——与现有连接密码的 `Secret` 档刻意不同（密码用户可另开机密同步，环境变量加密值按本次需求恒不同步）。
- `SavedConnection` 双端同构（TS `lib/types.ts` + Rust `config/connections.rs`）；`port` 目前是 `u16` / `number`。
- 连接时装配配置在 Rust `commands/ssh.rs` 的多个函数里完成：`build_saved_connection_config`（普通 / 堡垒机分支）、`build_jump_config`、`build_bastion_connection_config`、`build_connect_auth_method`、`build_private_key_auth`，以及**直接装配的 `ssh_connect_with_saved_password` / `ssh_connect_with_saved_passphrase`**（这两条是「有存过密码 / 密钥密码」时双击连接的主路径）。它们都从 `SavedConnection` + 钥匙串读值、组装 `ConnectionConfig`；`${key}` 替换必须覆盖到每一条，否则最常见的那条连接路径会把字面 `${key}` 发出去。
- 前端连接表单桌面 / 移动共用 `lib/connectionFormModel.ts`（本期只改桌面 UI，但共享的模型函数两端都要对得上）。

## 方案（已选）

### 加密值存哪：选钥匙串，不选明文掩码

- **A（弃）**：值明文存 `settings.json`，只在界面上打码。实现简单，但翻文件即可见，且会随同步上云，跟「存密码」的语义不符。
- **B（选）**：加密值进系统钥匙串，设置里只留「键 / 是否加密 / 备注」。真加密、不随同步走，与现有密码待遇一致。

### 替换时机：选 Rust 侧、连接那一刻，别无可行项

- 保存时替换（弃）：值被固化，改环境变量不再影响已存连接，失去环境变量的意义。
- 前端连接时替换（弃）：加密值在钥匙串，WebView 读不到，替换无从谈起。
- **Rust 侧、连接时替换（选）**：加密值只有 Rust 读得到；连接时才展开，天然实现「改一处处处生效」。

`${key}` 以**字面量**存在 `SavedConnection` 各字段里；密码类字段的钥匙串槽位里存的是字面 `${key}` 引用。连接时 Rust 认出引用、去环境变量商店取真实值。

## 如何做（已定）

### 环境变量存储

- `AppSettings`（Rust + TS）增加 `environment_variables`（`Vec<EnvironmentVariable>` / `EnvironmentVariable[]`）：

  - `key: String`（唯一，命名规则见下）
  - `encrypted: bool`
  - `value: Option<String>`（**仅**非加密时有值；加密时为 `None`，值在钥匙串）
  - `remark: Option<String>`

- 钥匙串新增 `SecretSlot::EnvVarValue(String)`：account `env:{key}`，`tier() = Local`（永不同步），`describe() = "环境变量值"`；并补进带参数变体相关的 `match` / 反查 / 枚举逻辑。
- 新增环境变量加密值的读写命令（前端只 `set` / `has`，**不提供读回加密值的命令**）。

### 替换规则

- 格式 `${key}`；**精确匹配**已定义的环境变量名才替换；未定义则连接时报错（如「环境变量 `${foo}` 未定义」），不静默连错。表单保存时可给软警告，不拦截。
- 替换失败的三种情况都给明确错误：① 引用未定义的 key；② 加密变量**已定义但本机未填值**（跨设备同步后必然出现）→「环境变量 `${x}` 在本设备未设置值，请到设置里填写」；③ 端口变量值不是纯数字字符串。
- key 命名：非空、不含空白、不含 `${` / `}`、不重复。
- 端口：变量值必须是纯数字字符串，连接时解析成 `u16`；否则报错「环境变量 `${x}` 的值不是合法端口」。
- 替换范围 = 除「名称」外所有键盘输入字段：
  - 普通字段：`host` / `username` / `port` / `keyPath` / `jumpHost` / `jumpUsername` / `jumpPort` / `jumpKeyPath` / `bastionHost` / `bastionUsername` / `bastionPort` / `targetAddress` / `targetAccount`。（`group` 只是列表分组标签、无连接时用途，与 `name` 一样排除，不支持 `${key}`。）
  - 密码类字段（对话框内自由输入的密码框，槽位存 `${key}` 引用，连接前展开成真实值再用）：连接密码、私钥 passphrase、跳板机密码、跳板机私钥口令、堡垒机密码、OTP 种子。**sudo 密码不在范围内**：它不在连接对话框里（运行时 sudo 提示时才输入），且槽位存的是 `{host,port,username,password}` JSON 结构而非纯字符串。

### 标签

- `SavedConnection`（Rust + TS）增加 `tags: Vec<String>` / `tags?: string[]`，均带默认值，老数据兼容。
- 表单「分组」后加「标签」chip 输入（回车添加、点 × 删除）。
- 列表：行内 `title` 属性在「上次连接」之后追加标签（如「上次连接：…；标签：生产、堡垒机」）；`filteredConnections` 增加对 `c.tags` 的匹配（小写包含查询）。
- 列表**不**内联常显标签，只在悬停气泡与搜索里出现。

## 实现要点

### 前端

1. `lib/types.ts`：`SavedConnection` 加 `tags?: string[]`；`AppSettings` 加 `environmentVariables: EnvironmentVariable[]`；新增 `EnvironmentVariable` 类型。
2. `connectionFormModel.ts`：`ConnectionFormValues` 加 `tags`；`buildSavedConnection` 落 `tags`；校验里对 `${key}` 引用未定义 key 做软警告。
3. `ConnectionForm.tsx`：加 tags chip 输入（分组后）；密码类字段保持 `type=password`（`${key}` 同样打码）；普通字段不改。
4. `ConnectionList.tsx`：hover title 追加标签；搜索匹配 tags。
5. 设置：新增「环境变量」页挂在「应用」组（`settingsCatalog` 加页 id，`settingsNavigation` / `SettingsContent` 注册新 section），键 / 值 / 是否加密 / 备注的列表编辑；加密项值显示「已设置 · 点击修改」而非明文。
6. `settingsStore.ts`：`DEFAULT_SETTINGS` 加 `environmentVariables: []`，`hydrateSettings` 补默认。

### Rust

1. `config/settings.rs`：`AppSettings` 加 `environment_variables`；新增 `EnvironmentVariable` struct（camelCase + default）。
2. `config/keychain.rs`：新增 `SecretSlot::EnvVarValue(String)`，补 `account()` / `tier()` / `describe()` / 反查 / 枚举。
3. 新增环境变量解析逻辑（可并入 `config` 或新 `env_vars` 模块）：`resolve(input, settings) -> Result<String>`，展开 `${key}`（非加密读 settings、加密读钥匙串），未定义 key 报错。
4. `commands/ssh.rs`：在 `build_saved_connection_config` / `build_jump_config` / `build_bastion_connection_config` / `build_connect_auth_method` / `build_private_key_auth`，以及 `ssh_connect_with_saved_password` / `ssh_connect_with_saved_passphrase` 里，对每个从 `SavedConnection` 与钥匙串读出的字段先 `resolve` 再组装；端口解析成 `u16`。（更稳的做法：让这两条「有存过密码」的命令也改走 `build_saved_connection_config` 的已解析装配，避免两处各写一遍替换。）
5. `config/connections.rs`：`SavedConnection` 加 `tags`（serde default）。
6. 新增 / 调整 tauri 命令：环境变量加密值的 set / has / delete（读回命令不提供）。

## 留给实现者的决定

- **端口数据模型**：`port` 现在是 `u16` / `number`，要支持 `${key}` 需让持久化层能存「数字或引用」（`PortValue` 枚举或存字符串），连接时解析成 `u16`。具体形态与两端序列化一致性由实现者定。
- 环境变量加密值读写命令的命名与签名（遵循现有 `commands/keychain.rs` 风格）。
- `${key}` 替换的边界：`$` 转义、`${}` 嵌套——本期建议均不支持、原文保留，实现者确认后照此落地。
- 设置页「环境变量」的具体 UI（列表 / 表格、新增 / 编辑 / 删除弹层），复用现有 Section / SettingItem 视觉风格。
- 表单保存时「引用未定义 key」软警告的呈现方式（inline 提示 vs 保存后提示）。
