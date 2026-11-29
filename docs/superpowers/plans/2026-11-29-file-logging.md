# 文件日志实现计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让 GUI 与 MCP 无头模式都把日志写到 exe 同级 `log/marcel-ssh_YYYY-MM-DD.log`，保留 31 天并严格按文件名清理。

**Architecture:** 新增 `logging` 模块集中处理目录解析（含 LocalAppData 回退）、严格文件名解析、过期清理和两条 logger 初始化路径。GUI 用 `tauri-plugin-log` 的 `Dispatch` target 接 `fern::DateBased` 按天写文件；MCP 无头模式直接用 fern 组装 stderr + 同一 `DateBased`。清理在启动时同步执行，之后后台线程每小时按本地日期再执行一次。

**Tech Stack:** Rust、Tauri 2、`tauri-plugin-log` 2.9.x、`fern` 0.7（`date-based`）、`chrono`、`log`、`tempfile`（测试）。

**Spec:** `docs/superpowers/specs/2026-11-29-file-logging-design.md`

## Global Constraints

- **不要执行 `git commit` / `git add` 之外的提交动作。** 用户自行提交；每个任务结束只保留工作区改动。
- 日志文件名必须严格为 `marcel-ssh_YYYY-MM-DD.log`（本地时间，日期补零）。
- 保留 31 个自然日：保留今天及之前 30 天，删除日期早于 `today - 30` 的文件。
- 只删除**严格匹配**上述文件名、且为普通文件（`DirEntry::file_type()?.is_file()`）的项；目录、符号链接、任何变体名一律不碰。
- 文件日志只在 `desktop` 编译；移动端保持 `tauri-plugin-log` 默认 targets，不写自定义目录。
- MCP 无头模式的 stdout 是 JSON-RPC 协议通道，任何日志只能写 stderr 或文件。
- 最终移除 `env_logger` 依赖；GUI 与 MCP 两条路径不得同时初始化全局 logger。

## Review Focus

1. **exe 目录不可写**（装到 Program Files / log 路径被文件占用）：必须回退到 `%LOCALAPPDATA%\com.marcel.ssh\logs`，应用照常启动；回退也失败则不写文件但不崩溃。
2. **不严格匹配的文件名**：`.bak`、非补零日期、其他前缀、大写扩展名、目录，绝不能被删除。
3. **31 天边界与未来日期**：今天-30 保留，今天-31 删除；未来日期文件保留。
4. **MCP stdout 纯净**：`logging` 与 MCP 启动路径不得出现 `println!` 或写 stdout 的日志 target。
5. **双重 logger / 插件顺序**：GUI 的 `env_logger` 初始化必须删除；日志插件必须排在 `single-instance` 之后注册。

---

### Task 1: 日志核心（严格文件名解析 + 清理 + 级别）

**Files:**
- Create: `src-tauri/src/logging.rs`
- Modify: `src-tauri/src/lib.rs:39`（在模块树末尾加 `pub(crate) mod logging;`）
- Test: `src-tauri/src/logging.rs` 内 `#[cfg(test)] mod tests`

**Interfaces:**
- Produces:
  - `pub(crate) const LOG_FILE_PREFIX: &str = "marcel-ssh_";`
  - `pub(crate) const LOG_FILE_SUFFIX: &str = ".log";`
  - `pub(crate) const LOG_KEEP_DAYS: u32 = 31;`
  - `pub(crate) fn parse_level(value: Option<&str>) -> log::LevelFilter`
  - `pub(crate) fn level_from_env() -> log::LevelFilter`
  - `pub(crate) fn parse_log_file_date(name: &str) -> Option<chrono::NaiveDate>`
  - `pub(crate) fn cleanup_old_logs(dir: &std::path::Path, keep_days: u32, today: chrono::NaiveDate) -> Vec<std::path::PathBuf>`

- [ ] **Step 1: 写失败测试**

在 `src-tauri/src/logging.rs` 底部写：

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;
    use tempfile::tempdir;

    fn date(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    #[test]
    fn parse_log_file_date_accepts_strict_daily_name() {
        assert_eq!(
            parse_log_file_date("marcel-ssh_2026-11-29.log"),
            Some(date(2026, 11, 29))
        );
    }

    #[test]
    fn parse_log_file_date_rejects_every_non_strict_variant() {
        for name in [
            "marcel-ssh_2026-1-01.log",
            "marcel-ssh_2026-11-29.log.bak",
            "marcel-ssh_2026-11-29.LOG",
            "marcel-ssh_2026-11-29",
            "marcel-ssh_2026-11-29.log ",
            "marcel-ssh_26-11-29.log",
            "marcel-ssh_2026-02-30.log",
            "other_2026-11-29.log",
            "2026-11-29.log",
            "marcel-ssh_2026-11-29.log/",
        ] {
            assert_eq!(parse_log_file_date(name), None, "{name}");
        }
    }

    #[test]
    fn cleanup_keeps_31_days_and_only_strict_regular_files() {
        let td = tempdir().unwrap();
        let today = date(2026, 11, 29);
        let keep_edge = td.path().join("marcel-ssh_2026-10-30.log"); // today - 30：保留
        let too_old = td.path().join("marcel-ssh_2026-10-29.log"); // today - 31：删除
        let future = td.path().join("marcel-ssh_2026-12-01.log");
        let other = td.path().join("other_2026-10-01.log");
        let bak = td.path().join("marcel-ssh_2026-10-01.log.bak");
        for path in [&keep_edge, &too_old, &future, &other, &bak] {
            std::fs::write(path, b"x").unwrap();
        }
        let dir_like = td.path().join("marcel-ssh_2026-10-01.log");
        std::fs::create_dir(&dir_like).unwrap();

        let removed = cleanup_old_logs(td.path(), 31, today);

        assert_eq!(removed, vec![too_old.clone()]);
        assert!(keep_edge.exists());
        assert!(!too_old.exists());
        assert!(future.exists());
        assert!(other.exists());
        assert!(bak.exists());
        assert!(dir_like.is_dir());
    }

    #[test]
    fn parse_level_accepts_plain_names_and_defaults_to_info() {
        assert_eq!(parse_level(Some("debug")), log::LevelFilter::Debug);
        assert_eq!(parse_level(Some("WARN")), log::LevelFilter::Warn);
        assert_eq!(parse_level(Some(" trace ")), log::LevelFilter::Trace);
        assert_eq!(parse_level(Some("off")), log::LevelFilter::Off);
        assert_eq!(parse_level(None), log::LevelFilter::Info);
        assert_eq!(parse_level(Some("marcel_ssh=debug")), log::LevelFilter::Info);
    }
}
```

- [ ] **Step 2: 运行测试确认失败**

Run（工作目录 `src-tauri`）：`cargo test --lib logging::`

Expected: 编译失败，提示 `cannot find function 'parse_log_file_date'`（或同类未定义符号）。

- [ ] **Step 3: 实现最小代码**

`src-tauri/src/logging.rs` 顶部（测试模块之前）实现：

```rust
//! 应用日志：stderr + exe 同级 log/ 按天文件，31 天保留。

use std::path::{Path, PathBuf};

use chrono::{Days, NaiveDate};
use log::LevelFilter;

pub(crate) const LOG_FILE_PREFIX: &str = "marcel-ssh_";
pub(crate) const LOG_FILE_SUFFIX: &str = ".log";
pub(crate) const LOG_KEEP_DAYS: u32 = 31;

pub(crate) fn parse_level(value: Option<&str>) -> LevelFilter {
    value
        .and_then(|v| v.trim().to_ascii_lowercase().parse::<LevelFilter>().ok())
        .unwrap_or(LevelFilter::Info)
}

pub(crate) fn level_from_env() -> LevelFilter {
    parse_level(std::env::var("RUST_LOG").ok().as_deref())
}

pub(crate) fn parse_log_file_date(name: &str) -> Option<NaiveDate> {
    let date = name
        .strip_prefix(LOG_FILE_PREFIX)?
        .strip_suffix(LOG_FILE_SUFFIX)?;
    if date.len() != 10 {
        return None;
    }
    let parsed = NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?;
    // 回写比较，拒绝 2026-1-01 这类非补零变体。
    (parsed.format("%Y-%m-%d").to_string() == date).then_some(parsed)
}

pub(crate) fn cleanup_old_logs(dir: &Path, keep_days: u32, today: NaiveDate) -> Vec<PathBuf> {
    let keep_back = u64::from(keep_days.saturating_sub(1));
    let Some(cutoff) = today.checked_sub_days(Days::new(keep_back)) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };

    let mut removed = Vec::new();
    for entry in entries.flatten() {
        // file_type() 不跟随符号链接；目录一律跳过。
        if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        let file_name = entry.file_name();
        let Some(file_name) = file_name.to_str() else {
            continue;
        };
        let Some(date) = parse_log_file_date(file_name) else {
            continue;
        };
        if date < cutoff && std::fs::remove_file(entry.path()).is_ok() {
            removed.push(entry.path());
        }
    }
    removed
}
```

在 `src-tauri/src/lib.rs` 模块树末尾（`pub mod updater;` 之后）加：

```rust
// 文件日志：exe 同级 log/ 按天落盘 + 31 天严格清理，GUI 与 MCP 共用。
pub(crate) mod logging;
```

- [ ] **Step 4: 运行测试确认通过**

Run：`cargo test --lib logging::`

Expected: 4 个测试全部 PASS。

---

### Task 2: 目录解析、回退与按天文件目标

**Files:**
- Modify: `src-tauri/Cargo.toml:30-31`（新增依赖）
- Modify: `src-tauri/src/logging.rs`（追加桌面实现与测试）

**Interfaces:**
- Consumes: Task 1 的常量与 `cleanup_old_logs`。
- Produces:
  - `#[cfg(desktop)] fn ensure_writable_dir(dir: &Path) -> Option<PathBuf>`
  - `#[cfg(desktop)] fn resolve_log_dir_from(exe_dir: Option<&Path>, fallback_root: Option<&Path>) -> Option<PathBuf>`
  - `#[cfg(desktop)] pub(crate) fn prepare_log_dir() -> Option<PathBuf>`
  - `#[cfg(desktop)] pub(crate) fn date_based(dir: &Path) -> tauri_plugin_log::fern::DateBased`
  - `fn format_record(out: fern::FormatCallback<'_>, message: &std::fmt::Arguments<'_>, record: &log::Record<'_>)`

- [ ] **Step 1: 写失败测试**

在 `logging.rs` 的 `mod tests` 后追加：

```rust
#[cfg(all(test, desktop))]
mod desktop_tests {
    use super::*;
    use chrono::Local;
    use tempfile::tempdir;

    #[test]
    fn prefers_exe_sibling_log_dir_when_writable() {
        let td = tempdir().unwrap();
        let exe_dir = td.path().join("exe");
        let fallback = td.path().join("localappdata");
        std::fs::create_dir_all(&exe_dir).unwrap();
        std::fs::create_dir_all(&fallback).unwrap();

        assert_eq!(
            resolve_log_dir_from(Some(&exe_dir), Some(&fallback)),
            Some(exe_dir.join("log"))
        );
    }

    #[test]
    fn falls_back_when_exe_log_path_is_not_a_directory() {
        let td = tempdir().unwrap();
        let exe_dir = td.path().join("exe");
        let fallback = td.path().join("localappdata");
        std::fs::create_dir_all(&exe_dir).unwrap();
        std::fs::create_dir_all(&fallback).unwrap();
        // 用普通文件占住 exe/log，让 create_dir_all 失败。
        std::fs::write(exe_dir.join("log"), b"occupied").unwrap();

        assert_eq!(
            resolve_log_dir_from(Some(&exe_dir), Some(&fallback)),
            Some(fallback.join("com.marcel.ssh").join("logs"))
        );
    }

    #[test]
    fn returns_none_when_neither_location_is_writable() {
        let td = tempdir().unwrap();
        let exe_dir = td.path().join("exe");
        std::fs::create_dir_all(&exe_dir).unwrap();
        std::fs::write(exe_dir.join("log"), b"occupied").unwrap();

        assert_eq!(resolve_log_dir_from(Some(&exe_dir), None), None);
    }

    #[test]
    fn date_based_writes_to_daily_file() {
        let td = tempdir().unwrap();
        let (_max, logger) = fern::Dispatch::new()
            .format(format_record)
            .chain(date_based(td.path()))
            .into_log();

        logger.log(
            &log::Record::builder()
                .args(format_args!("hello-file-log"))
                .level(log::Level::Info)
                .target("logging_test")
                .build(),
        );
        logger.flush();

        let expected = td
            .path()
            .join(format!("marcel-ssh_{}.log", Local::now().format("%Y-%m-%d")));
        let content = std::fs::read_to_string(&expected).unwrap();
        assert!(content.contains("hello-file-log"), "{content}");
    }
}
```

- [ ] **Step 2: 运行测试确认失败**

Run：`cargo test --lib logging::`

Expected: 编译失败，提示 `cannot find function 'resolve_log_dir_from'` / `date_based` / `format_record`。

- [ ] **Step 3: 新增依赖**

在 `src-tauri/Cargo.toml` 的 `[dependencies]` 中、`log = "^0.4"` 之后加：

```toml
# 文件日志：tauri-plugin-log 提供 log facade 与 targets；fern 的 DateBased 按天切文件。
tauri-plugin-log = "^2"
fern = { version = "0.7", features = ["date-based"] }
```

Run：`cargo check`，Expected: 通过。若 Cargo.lock 解析到需要 rustc 1.90 的 `tauri-plugin-log 2.10.x`，把依赖改为 `tauri-plugin-log = "=2.9.2"` 后重新 `cargo check`。

- [ ] **Step 4: 实现桌面目录、清理线程与按天目标**

在 `logging.rs` 的 `mod tests` 之前追加：

```rust
#[cfg(desktop)]
fn ensure_writable_dir(dir: &Path) -> Option<PathBuf> {
    std::fs::create_dir_all(dir).ok()?;
    let probe = dir.join(format!(
        "{}{}{}",
        LOG_FILE_PREFIX,
        chrono::Local::now().format("%Y-%m-%d"),
        LOG_FILE_SUFFIX
    ));
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(probe)
        .ok()?;
    Some(dir.to_path_buf())
}

#[cfg(desktop)]
fn resolve_log_dir_from(exe_dir: Option<&Path>, fallback_root: Option<&Path>) -> Option<PathBuf> {
    if let Some(dir) = exe_dir.and_then(|parent| ensure_writable_dir(&parent.join("log"))) {
        return Some(dir);
    }
    let root = fallback_root?;
    ensure_writable_dir(&root.join("com.marcel.ssh").join("logs"))
}

/// 解析目录、启动时清理一次、启动后台每小时清理线程。
#[cfg(desktop)]
pub(crate) fn prepare_log_dir() -> Option<PathBuf> {
    let dir = resolve_log_dir_from(
        std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf))
            .as_deref(),
        dirs::data_local_dir().as_deref(),
    )?;
    cleanup_old_logs(&dir, LOG_KEEP_DAYS, chrono::Local::now().date_naive());
    spawn_cleanup_thread(dir.clone());
    Some(dir)
}

#[cfg(desktop)]
fn spawn_cleanup_thread(dir: PathBuf) {
    let spawned = std::thread::Builder::new()
        .name("marcel-log-cleanup".into())
        .spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_secs(60 * 60));
            cleanup_old_logs(&dir, LOG_KEEP_DAYS, chrono::Local::now().date_naive());
        });
    if let Err(e) = spawned {
        log::warn!("logging: 过期日志清理线程启动失败（{e}），下次启动时会再清理");
    }
}

#[cfg(desktop)]
pub(crate) fn date_based(dir: &Path) -> tauri_plugin_log::fern::DateBased {
    tauri_plugin_log::fern::DateBased::new(dir.join(LOG_FILE_PREFIX), "%Y-%m-%d.log")
}

fn format_record(
    out: fern::FormatCallback<'_>,
    message: &std::fmt::Arguments<'_>,
    record: &log::Record<'_>,
) {
    out.finish(format_args!(
        "[{}][{}][{}] {}",
        chrono::Local::now().format("%Y-%m-%d][%H:%M:%S"),
        record.level(),
        record.target(),
        message
    ));
}
```

- [ ] **Step 5: 运行测试确认通过**

Run：`cargo test --lib logging::`

Expected: Task 1 的 4 个 + Task 2 的 4 个测试全部 PASS。

---

### Task 3: 接线 GUI / MCP 并移除 env_logger

**Files:**
- Modify: `src-tauri/Cargo.toml:31`（删除 `env_logger`）
- Modify: `src-tauri/src/logging.rs`（追加 `tauri_plugin` 与 `init_headless`）
- Modify: `src-tauri/src/lib.rs:924`（删除 env_logger 初始化）
- Modify: `src-tauri/src/lib.rs:946-952`（注册日志插件）
- Modify: `src-tauri/src/mcp_server/cli.rs:37-47`（改用 `init_headless`）
- Modify: `docs/mcp-server.md:35-36`（文档说明）

**Interfaces:**
- Consumes: Task 2 的 `prepare_log_dir` / `date_based` / `format_record`。
- Produces:
  - `pub(crate) fn tauri_plugin<R: tauri::Runtime>() -> tauri::plugin::TauriPlugin<R>`
  - `pub(crate) fn init_headless()`

- [ ] **Step 1: 实现两条初始化路径**

在 `logging.rs` 中、`format_record` 之后追加：

```rust
pub(crate) fn tauri_plugin<R: tauri::Runtime>() -> tauri::plugin::TauriPlugin<R> {
    let builder = tauri_plugin_log::Builder::new()
        .level(level_from_env())
        .timezone_strategy(tauri_plugin_log::TimezoneStrategy::UseLocal);

    #[cfg(desktop)]
    let builder = {
        let mut builder = builder
            .clear_targets()
            .target(tauri_plugin_log::Target::new(
                tauri_plugin_log::TargetKind::Stderr,
            ));
        if let Some(dir) = prepare_log_dir() {
            builder = builder.target(tauri_plugin_log::Target::new(
                tauri_plugin_log::TargetKind::Dispatch(
                    tauri_plugin_log::fern::Dispatch::new().chain(date_based(&dir)),
                ),
            ));
        }
        builder
    };

    builder.build()
}

/// MCP 无头模式的日志：stderr + 同一套按天文件。stdout 永远不写。
pub(crate) fn init_headless() {
    let dispatch = tauri_plugin_log::fern::Dispatch::new()
        .format(format_record)
        .level(level_from_env());

    #[cfg(desktop)]
    let dispatch = {
        let mut dispatch =
            dispatch.chain(tauri_plugin_log::fern::Output::stderr("\n"));
        if let Some(dir) = prepare_log_dir() {
            dispatch = dispatch.chain(date_based(&dir));
        }
        dispatch
    };
    #[cfg(not(desktop))]
    let dispatch = dispatch.chain(tauri_plugin_log::fern::Output::stderr("\n"));

    if let Err(e) = dispatch.apply() {
        eprintln!("[Marcel SSH] 日志初始化失败：{e}");
    }
}
```

- [ ] **Step 2: 接线 GUI**

在 `src-tauri/src/lib.rs`：

1. 删除 `run()` 里的这一行：
   ```rust
   env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
   ```
2. 在 single-instance 的 `let builder = ...` 之后、`builder.plugin(tauri_plugin_shell::init())` 之前注册日志插件：
   ```rust
   builder
       .plugin(crate::logging::tauri_plugin())
       .plugin(tauri_plugin_shell::init())
   ```

- [ ] **Step 3: 接线 MCP**

`src-tauri/src/mcp_server/cli.rs`：

1. 把文档注释里的 `env_logger` 说明改为「日志走 stderr 与 exe 同级 log/ 按天文件」。
2. 用下面一行替换原来的 env_logger 初始化（原 46-47 行）：
   ```rust
   crate::logging::init_headless();
   ```

- [ ] **Step 4: 移除 env_logger**

从 `src-tauri/Cargo.toml` 删除：
```toml
env_logger = "^0.11"
```

Run：`cargo check`

Expected: 通过，无 `env_logger` 未解析错误。

- [ ] **Step 5: 更新 MCP 文档**

把 `docs/mcp-server.md:35-36` 改为：

```markdown
进程进入无头模式：**不启动 GUI**，从 stdin 读 JSON-RPC、往 stdout 写结果，
日志走 stderr，并同时写入 exe 同级 `log/marcel-ssh_YYYY-MM-DD.log`
（保留最近 31 天，过期文件自动删除）。
```

- [ ] **Step 6: 运行单元测试**

Run：`cargo test --lib logging::`

Expected: 8 个测试全部 PASS。

- [ ] **Step 7: 检查 stdout 纯净与 env_logger 彻底移除**

Run：
```bash
grep -rn "println!" src-tauri/src/logging.rs src-tauri/src/mcp_server/cli.rs
grep -rn "env_logger" src-tauri/src src-tauri/Cargo.toml
```

Expected: 两条命令都无输出。

- [ ] **Step 8: 端到端验证（MCP 模式）**

Run（工作目录 `src-tauri`，PowerShell）：
```powershell
cargo build
"" | .\target\debug\marcel-ssh.exe --mcp-server
Test-Path .\target\debug\log\marcel-ssh_$(Get-Date -Format yyyy-MM-dd).log
```

Expected: MCP 进程退出；`Test-Path` 输出 `True`。检查 `target\debug\log\` 下只有 `marcel-ssh_YYYY-MM-DD.log` 这一种命名，`jobs_temp` 等非匹配文件不受影响。

- [ ] **Step 9: 结束，不提交**

把改动留在工作区，向用户汇报测试与验证结果；由用户自行提交。
