# CLAUDE.md

## 强制约束（违反即错）

- **禁止**自动执行 `git add` / `git commit` / `git push`——用户明确说”帮我提交”才执行


## 项目概况

Marcel SSH（玛瑟尔 SSH）是一款 AI 原生 SSH 客户端：Tauri 2 应用，Rust 后端 + React/TypeScript 前端，发布 Windows（NSIS）与 Android（APK）。同一份代码同时支撑桌面与移动两套 UI 外壳。

版本号在 `package.json`、`src-tauri/Cargo.toml`、`src-tauri/tauri.conf.json` 三处保持一致；发版时还要更新 `latest.json`。依赖用 pnpm（`packageManager` 已锁定版本）。

## 常用命令

- `pnpm install` — 安装依赖（`scripts/install.cmd` 等价）
- `pnpm tauri dev` — 完整应用：Vite + 编译并启动 Rust，首次编译需 1–2 分钟（`scripts/dev.cmd`）
- `pnpm dev` — 只跑前端 `http://localhost:1420`。纯 UI 模式，SSH / Agent 不可用
- `pnpm dev:mobile` / `pnpm tauri:dev:mobile` — 强制手机 UI（`VITE_FORCE_PLATFORM=mobile`）
- `pnpm build` — 同步模型目录 → `tsc` → `vite build`；CI 用它做类型检查 + 构建
- `pnpm exec tsc --noEmit` — 只做类型检查（会检查 `*.test.ts(x)`，测试类型过时同样会失败）
- `pnpm test` — 全部 vitest（即 `vitest run`）
- `pnpm vitest run src/lib/foo.test.ts` — 跑单个前端测试
- `pnpm exec eslint src --quiet` — 只看 error，存量 warning 不拦
- `cd src-tauri && cargo test --locked` — Rust 全部测试；单个用 `cargo test <名字>`
- `cd src-tauri && cargo clippy --locked --all-targets` — lint（CI 只在 error 时失败）
- `cd src-tauri && cargo fmt` — 格式化（CI 仅提示，不拦）
- `pnpm eval` — 启动评测台（需要 Docker Desktop，见 `evals/README.md`）
- `cargo test --lib updater::update_gate` — 无感更新门控；改过 `updater/` 必跑。`pnpm run verify:update-gate` 会逐条改坏生产代码自检门控本身

发布流程（版本号、构建、签名、打 tag、GitHub Release、上传安装包）在 `release` skill 里，`.claude` / `.opencode` / `.trae` 三份拷贝必须同步；不要手搓发版步骤。发布构建前需 `MARCEL_ZCODE_SYNC_REQUIRED=1`。Android 构建需要 `ANDROID_HOME` 与 `NDK_HOME`（NDK 27），命令见 README / release skill。

CI（`.github/workflows/ci.yml`）在 Windows 上跑两个并行 job：前端（build / markdown worker 自检 / vitest / eslint）与 Rust（cargo test / clippy / rustfmt 仅提示），Rust 工具链钉死 `1.95.0`。

## 前端架构

- 入口 `src/main.tsx` 判定平台后二选一：桌面渲染 `src/App.tsx`，移动渲染 `src/mobile/App.tsx`。两套外壳共用 `src/stores`、`src/lib` 与同一套后端命令——改功能时默认要同时考虑两端。
- 平台判定在 `src/platform/`，可用 `VITE_FORCE_PLATFORM`、`?platform=mobile`、`localStorage.marcel.forcePlatform` 强制。
- 所有后端 IPC 集中在 `src/lib/tauri.ts`（唯一的 `invoke` 出口），类型在 `src/lib/types.ts`。
- 状态管理用 zustand，store 在 `src/stores/`。启动时 `src/lib/bootstrap.ts` 用一次聚合 IPC 填充首屏数据（失败会降级为各 store 独立加载）。
- 插件前端在 `src/plugins/`：区域注入、插件 IPC、独立 webview 池。

## 后端架构

- 入口 `src-tauri/src/main.rs`：先判断无头 MCP Server 模式（stdio，不启动 GUI），否则进入 `lib.rs::run()`。
- **所有自定义命令必须在 `lib.rs` 的 `plugin_guarded_handler!` 中注册**。该宏让每次 IPC 先过 `plugins::guard`：Tauri v2 对自定义命令没有 ACL，插件页面与主窗口共用 IPC，权限判定只能在统一入口做。
- `AppState`（`lib.rs`）持有全部共享状态：SSH manager、Agent 任务表、五份 JSON 配置的 `JsonStore`、SQLite 对话库、MCP、同步等。异步任务跨 `.await` 持锁时用 `tokio::sync::RwLock`，其余用 `parking_lot`。
- 持久化数据有强约束（`src-tauri/src/data/`）：
  - 每份落盘数据（文件 / 目录 / 虚拟源）都必须在 `DataSourceId` 登记（`data/mod.rs`），属性集中在一个不写 `_ =>` 的 `match` 里，漏补编译不过；路径只能经 `DataSourceId::path()` 取。
  - `JsonStore` 是 settings / connections / quick_commands / skills / mcp_servers 五份 JSON 的**唯一写盘出口**。写走 `mutate` / `replace`，读用 `read()`；**不要持有 `read()` 守卫时去写**（会自锁死）。
  - 成功写盘后经 `DataChangeBus` 广播，同步引擎订阅它。
- 主要子系统：
  - `ssh/` — russh 连接管理、认证、加密私钥库、known_hosts、堡垒机（JumpServer + TOTP）、SFTP。
  - `agent/` — 主循环（`agent_loop/`）、工具（`tools/`、`tool_dispatcher`）、上下文压缩（`context/`）、SQLite 对话（`conversation/`）、审批与阻塞交互（`approval` / `interaction`）、风险评估（`risk/`：灾难性命令直接拒绝、系统级操作强制审批）。
  - `llm/` — OpenAI 兼容的模型提供商与请求。
  - `mcp/` — MCP **client**（接入外部 MCP Server）；`mcp_server/` — MCP **server**（把 Marcel 的 SSH / SFTP 工具暴露给外部 Agent，支持 stdio 无头与 HTTP，审批用独立 webview）。
  - `sync/` — 跨设备同步：`core` 是纯逻辑（HLC / LWW 叶子合并），`storage` 是 WebDAV / SFTP 适配器，`manager` 是 actor。数据分档见 `data::SyncTier`（Config / Conversation / Secret / Local）。
  - `plugins/`、`skills/`、`memory/`、`port_forward/`、`updater/`。
- 加密与凭据：私钥用 AES-256-GCM 落盘（主密钥在系统凭据库），密码 / 环境变量加密值 / API Key 走系统凭据存储；认证在本机完成。

## 约定

- 注释、设计文档、提交信息以中文为主，注释重点写「为什么」。较大的功能改动先在 `docs/superpowers/specs/` 写设计、`docs/superpowers/plans/` 写计划。
- 前端测试与源码同目录（`*.test.ts` / `*.test.tsx`）。默认 vitest 环境是 `node`；需要 DOM 的文件在首行加 `// @vitest-environment jsdom`。
- Rust 测试以模块内 `#[cfg(test)]` 为主，完整算法 / 集成测试在 `src-tauri/tests/`。
- 平台差异用 `cfg(desktop)` / `cfg(mobile)`（Rust）和 `src/platform`（前端）隔离；桌面专属能力（插件、本机工具、MCP client）不应阻塞 Android 编译。
- `.cargo/config.toml` 把 crates.io 指向 USTC 镜像；CI 会先删掉它走官方源。
