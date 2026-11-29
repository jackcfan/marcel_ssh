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
        if date < cutoff {
            match std::fs::remove_file(entry.path()) {
                Ok(()) => removed.push(entry.path()),
                Err(e) => {
                    log::warn!("logging: 删除过期日志 {} 失败：{e}", entry.path().display())
                }
            }
        }
    }
    removed
}

#[cfg(desktop)]
fn ensure_writable_dir(dir: &Path) -> Option<PathBuf> {
    std::fs::create_dir_all(dir).ok()?;
    // 用一次性的探针文件验证可写，避免每次启动都凭空生成当天的空日志。
    let probe = dir.join(format!(".marcel-log-probe-{}", std::process::id()));
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&probe)
        .ok()?;
    let _ = std::fs::remove_file(&probe);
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
        // 此时全局 logger 尚未安装（prepare_log_dir 早于插件 apply），只能走 stderr。
        eprintln!("[Marcel SSH] logging: 过期日志清理线程启动失败（{e}），下次启动时会再清理");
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
        let mut dispatch = dispatch.chain(tauri_plugin_log::fern::Output::stderr("\n"));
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

#[cfg(all(test, desktop))]
mod desktop_tests {
    use super::*;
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
    fn writable_probe_does_not_create_a_daily_log_file() {
        let td = tempdir().unwrap();
        let exe_dir = td.path().join("exe");
        std::fs::create_dir_all(&exe_dir).unwrap();

        assert_eq!(
            resolve_log_dir_from(Some(&exe_dir), None),
            Some(exe_dir.join("log"))
        );

        let daily: Vec<_> = std::fs::read_dir(exe_dir.join("log"))
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| {
                entry
                    .file_name()
                    .to_str()
                    .and_then(parse_log_file_date)
                    .is_some()
            })
            .collect();
        assert!(daily.is_empty(), "probe left daily logs: {daily:?}");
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

        // 不按“写入后的当前日期”算期望文件名——跨午夜会 flake。
        // 只要求目录里恰好有一个严格命名的日志文件，且内容包含本条日志。
        let mut files: Vec<_> = std::fs::read_dir(td.path())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| {
                entry
                    .file_name()
                    .to_str()
                    .and_then(parse_log_file_date)
                    .is_some()
            })
            .collect();
        assert_eq!(files.len(), 1, "expected exactly one daily log: {files:?}");
        let content = std::fs::read_to_string(files.pop().unwrap().path()).unwrap();
        assert!(content.contains("hello-file-log"), "{content}");
    }
}
