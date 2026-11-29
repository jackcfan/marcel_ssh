# 文件日志设计（tauri-plugin-log + 按天文件 + 31 天保留）

日期：2026-11-29
状态：待批准

## 目标

打包后的 Marcel SSH 在运行时把 `log` crate 的日志同时写到：

- 控制台 `stderr`（保持现有排查方式）
- exe 同级目录的 `log/` 下，按本地日期一天一个文件
- 文件名形如 `marcel-ssh_2026-11-29.log`
- 启动时清理超过保留期的日志：保留今天及之前 30 天（共 31 个自然日）

MCP 无头模式（`--mcp-server`）也写同一套文件日志。

## 非目标

- 不做设置页开关、不做日志上传/导出按钮
- 不接入前端 `@tauri-apps/plugin-log` JS API
- 不改变 MCP 的 stdout 协议通道（stdout 永远不写日志）
- 不调整现有日志级别与日志内容

## 约束

- `tauri-plugin-log` 自带的文件目标只能按大小轮转（默认 40KB），轮转名带时分秒，做不到按天分文件。它底层使用 `fern`；`fern` 的 `DateBased` 输出按 date 格式自动切换文件，正是需要的语义。
- GUI 的日志初始化发生在 Tauri 插件 setup 阶段；`tauri-plugin-single-instance` 官方要求最先注册，日志插件必须排在它之后。
- release 是 `windows_subsystem = "windows"`，没有控制台时 stderr 写入会被丢弃，所以文件日志是发布版唯一可留存的日志。
- 安装方式为 NSIS `currentUser`，正常安装目录可写；但不排除用户把 exe 放到只读目录。
- 工程同时编译 Android/iOS，文件日志的目录解析必须只在桌面启用。

## 方案选择

考虑过两种按天写文件的方式：

1. **fern `DateBased` + 自己的清理**（已选）
   - 通过 `tauri-plugin-log` 的 `TargetKind::Dispatch` 挂一个 `fern::Dispatch`，chain 到 `fern::DateBased`。
   - 按天切换、追加写、线程安全都由 fern 负责；我们只负责目录解析和过期清理。
2. 自己实现按日期切换的 `Write`
   - 命名、切换、清理集中在一处，但要自己处理并发锁、跨天切换、写入失败，代码量和测试量明显更大。

选择 1：复用经过验证的按日期写入，清理逻辑独立且可单测。

## 设计

### 依赖

- `Cargo.toml` 新增：
  - `tauri-plugin-log = "^2"`（当前 rust-version 1.77.2 下解析为 2.9.2）
  - `fern = { version = "0.7", features = ["date-based"] }`
- 移除 `env_logger`（GUI 与 MCP 两条路径都不再使用）。

### 新增模块 `src-tauri/src/logging.rs`

职责：

1. `resolve_log_dir() -> Option<PathBuf>`
   - 桌面：`current_exe()?.parent()?.join("log")`。
   - `create_dir_all` 后用 `OpenOptions::append(true).create(true)` 探测当天文件可写。
   - 不可写时回退到 `dirs::data_local_dir()?/com.marcel.ssh/logs`（对应 Tauri `app_log_dir` 的 Windows 位置），同样探测。
   - 两级都失败返回 `None`：不写文件，应用照常启动。

2. `parse_log_file_date(name: &str) -> Option<NaiveDate>`
   - 严格匹配 `marcel-ssh_YYYY-MM-DD.log`：
     - 必须以前缀 `marcel-ssh_` 开头、`.log` 结尾；
     - 中间日期必须恰好 10 个字符；
     - `NaiveDate::parse_from_str(..., "%Y-%m-%d")` 成功后，再按 `%Y-%m-%d` 格式化回写并逐字节比较，拒绝 `2026-1-01` 之类的变体。
   - 任何不满足的文件名返回 `None`，永不删除。

3. `cleanup_old_logs(dir, keep_days, today) -> Vec<PathBuf>`
   - `cutoff = today - (keep_days - 1)`；删除日期 `< cutoff` 的文件。
   - 只处理 `DirEntry::file_type()?.is_file()`（不跟随符号链接，目录一律跳过）。
   - 删除失败只记 warn，不影响启动。
   - `keep_days = 31` → 保留今天及之前 30 天。

4. `spawn_cleanup_thread(dir)`
   - 启动时先同步清理一次。
   - 之后后台线程每小时按当前本地日期再清理一次；长时间不重启也不会无限堆积。
   - 目录扫描只有几十个文件，代价可忽略；删除失败的文件下一轮再试。

5. `level_from_env() -> LevelFilter`
   - `RUST_LOG` 若为单个级别名（`trace/debug/info/warn/error/off`，大小写不敏感）则采用，否则 `Info`。
   - 不支持 `RUST_LOG=模块=级别` 这类指令（现有代码实际只用级别名；需要时再扩展）。

6. `tauri_plugin<R: Runtime>() -> TauriPlugin<R>`（GUI）
   - `tauri_plugin_log::Builder::new()`
     - `.level(level_from_env())`
     - `.timezone_strategy(TimezoneStrategy::UseLocal)`（时间与文件名都用本地时间）
     - 桌面：`.clear_targets()` 后加
       - `TargetKind::Stderr`（保持原有控制台输出；无控制台时写入被忽略）
       - `TargetKind::Dispatch(fern::Dispatch::new().chain(fern::DateBased::new(log_dir.join("marcel-ssh_"), "%Y-%m-%d.log")))`
     - 移动端：不清理默认 targets，保持原有平台行为，不写自定义目录。
   - 模块在桌面才会解析目录并启动清理线程。

7. `init_headless()`（MCP 无头模式）
   - 不经过 Tauri，直接用 fern：
     - 格式与插件一致：`[YYYY-MM-DD][HH:MM:SS][LEVEL][target] message`
     - 级别取自 `level_from_env()`
     - chain `Output::stderr("\n")` + `DateBased`
     - `apply()` 安装全局 logger（失败只 eprintln，不中断启动）
   - 启动时清理 + 后台每小时清理，与 GUI 共用同一套函数。

### 接线

- `src-tauri/src/lib.rs`
  - 模块树加 `pub(crate) mod logging;`
  - 删除 `run()` 开头的 `env_logger::Builder...init()`。
  - 在 single-instance 插件之后、其他插件之前注册 `.plugin(logging::tauri_plugin())`。
- `src-tauri/src/mcp_server/cli.rs`
  - 用 `crate::logging::init_headless()` 替换 env_logger 初始化；保留现有 `eprintln!` 启动信息。
- `docs/mcp-server.md`
  - 把"日志走 stderr"更新为"stderr + exe 同级 `log/marcel-ssh_YYYY-MM-DD.log`（31 天保留）"。

### 测试

新增 `logging.rs` 内单元测试（使用已有 `tempfile` dev-dependency）：

- `parse_log_file_date`：合法名、非补零日期、错误前缀/后缀、多字符后缀、目录名。
- `cleanup_old_logs`：
  - 31 天边界：今天-30 保留，今天-31 删除；
  - 未来日期保留；
  - 不匹配文件（例如 `other.log`、`marcel-ssh_2026-11-29.log.bak`）保留；
  - 同名目录保留；
  - 只返回实际删除的匹配文件。

## 风险与处理

- **exe 目录只读**：探测失败回退 LocalAppData；再失败则不写文件，应用不崩。
- **插件注册顺序**：日志插件排在 single-instance 之后，避免破坏单实例语义。
- **双重 logger**：GUI 删除 env_logger；MCP 只走 `init_headless()`，两条路径互斥。
- **跨天/时钟变化**：fern `DateBased` 每条日志都会重算本地日期并切换文件；清理线程按当前日期计算，未来日期文件不删。
- **移动端**：文件日志与目录解析只在 `desktop` 编译，移动端行为不变。
