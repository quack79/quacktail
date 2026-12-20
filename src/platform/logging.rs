// SPDX-License-Identifier: GPL-3.0-only
//! Application and crash logging.
//!
//! Daily entries are appended to `<logs_dir>/YYYY-MM-DD.log` and fatal crash
//! reports to `<logs_dir>/YYYY-MM-DD_crash.log`. Logging is best-effort: when
//! the logs directory cannot be determined or written, calls become no-ops and
//! never panic or recurse. Log files older than 14 days are pruned.

use std::cell::Cell;
use std::fs;
use std::io::{self, Write};
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, Once};
use std::time::{Duration, SystemTime};

use time::{Date, Month, OffsetDateTime};

/// Log level used for diagnostic messages.
pub const LEVEL_DEBUG: &str = "DEBUG";
/// Log level used for informational messages.
pub const LEVEL_INFO: &str = "INFO";
/// Log level used for recoverable warnings.
pub const LEVEL_WARN: &str = "WARN";
/// Log level used for errors.
pub const LEVEL_ERR: &str = "ERR";
/// Log level used for fatal crashes.
pub const LEVEL_FATAL: &str = "FATAL";

/// Log files modified longer ago than this are pruned.
const MAX_LOG_AGE: Duration = Duration::from_secs(14 * 24 * 60 * 60);

/// Serializes appends so concurrent threads do not interleave lines.
static APPEND_LOCK: Mutex<()> = Mutex::new(());
/// Prevents a panic inside the panic hook from recursing.
static PANIC_HOOK_ACTIVE: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// Set on threads whose panic is caught and handled by the worker itself.
    static PANIC_HOOK_SUPPRESSED: Cell<bool> = const { Cell::new(false) };
}

struct PanicHookSuppression(bool);

impl Drop for PanicHookSuppression {
    fn drop(&mut self) {
        PANIC_HOOK_SUPPRESSED.with(|suppressed| suppressed.set(self.0));
    }
}

/// Runs `f` with the process panic hook suppressed on the current thread.
///
/// Background workers that catch panics themselves use this so a contained
/// panic can be logged as a warning instead of a fatal crash report and dialog.
pub fn suppress_panic_hook_while<T>(f: impl FnOnce() -> T) -> T {
    let previous = PANIC_HOOK_SUPPRESSED.with(|suppressed| suppressed.replace(true));
    let _guard = PanicHookSuppression(previous);
    f()
}

fn lock_appends() -> MutexGuard<'static, ()> {
    APPEND_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn local_now() -> OffsetDateTime {
    OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc())
}

fn format_timestamp(now: OffsetDateTime) -> String {
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        now.year(),
        u8::from(now.month()),
        now.day(),
        now.hour(),
        now.minute(),
        now.second()
    )
}

fn source_basename(source_file: &str) -> &str {
    let trimmed = source_file.trim();
    if trimmed.is_empty() {
        return "?";
    }
    trimmed
        .rsplit(['/', '\\'])
        .next()
        .filter(|part| !part.is_empty())
        .unwrap_or("?")
}

fn format_line(
    level: &str,
    source_file: &str,
    source_line: u32,
    message: &str,
    now: OffsetDateTime,
) -> String {
    format!(
        "[{}] [{}] [{}:{}] [{}]",
        format_timestamp(now),
        level,
        source_basename(source_file),
        source_line,
        message
    )
}

fn daily_file_name(date: Date) -> String {
    format!(
        "{:04}-{:02}-{:02}.log",
        date.year(),
        u8::from(date.month()),
        date.day()
    )
}

fn crash_file_name(date: Date) -> String {
    format!(
        "{:04}-{:02}-{:02}_crash.log",
        date.year(),
        u8::from(date.month()),
        date.day()
    )
}

fn is_log_file_name(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".log") else {
        return false;
    };
    let stem = stem.strip_suffix("_crash").unwrap_or(stem);
    if stem.len() != 10 || !stem.is_ascii() {
        return false;
    }
    let bytes = stem.as_bytes();
    if bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    let (Ok(year), Ok(month), Ok(day)) = (
        stem[0..4].parse::<i32>(),
        stem[5..7].parse::<u8>(),
        stem[8..10].parse::<u8>(),
    ) else {
        return false;
    };
    let Ok(month) = Month::try_from(month) else {
        return false;
    };
    Date::from_calendar_date(year, month, day).is_ok()
}

fn prune_dir(dir: &Path, now: SystemTime, max_age: Duration) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !is_log_file_name(name) {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        let Ok(modified) = metadata.modified() else {
            continue;
        };
        let age = now.duration_since(modified).unwrap_or(Duration::ZERO);
        if age > max_age {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn prune_once() {
    static PRUNE: Once = Once::new();
    PRUNE.call_once(|| {
        if let Some(dir) = crate::settings::paths::logs_dir() {
            prune_dir(&dir, SystemTime::now(), MAX_LOG_AGE);
        }
    });
}

fn append_text(path: &Path, content: &str) -> io::Result<()> {
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    file.write_all(content.as_bytes())
}

fn append_line_in(
    dir: &Path,
    now: OffsetDateTime,
    level: &str,
    source_file: &str,
    source_line: u32,
    message: &str,
) -> io::Result<()> {
    let _guard = lock_appends();
    fs::create_dir_all(dir)?;
    let mut content = format_line(level, source_file, source_line, message, now);
    content.push('\n');
    let path = dir.join(daily_file_name(now.date()));
    append_text(&path, &content)
}

fn push_section(block: &mut String, text: &str) {
    if text.is_empty() {
        return;
    }
    block.push_str(text);
    if !text.ends_with('\n') {
        block.push('\n');
    }
}

#[allow(clippy::too_many_arguments)]
fn append_crash_in(
    dir: &Path,
    now: OffsetDateTime,
    source_file: &str,
    source_line: u32,
    message: &str,
    details: &str,
    context: Option<&str>,
) -> io::Result<()> {
    let _guard = lock_appends();
    fs::create_dir_all(dir)?;
    let mut block = format_line(LEVEL_FATAL, source_file, source_line, message, now);
    block.push('\n');
    push_section(&mut block, details);
    if let Some(context) = context {
        push_section(&mut block, context);
    }
    let path = dir.join(crash_file_name(now.date()));
    append_text(&path, &block)
}

/// Writes a line at `level` to today's daily log.
///
/// The logs directory comes from [`crate::settings::paths::logs_dir`]; when it
/// is unavailable or I/O fails, the entry is silently dropped.
pub fn log(level: &str, source_file: &str, source_line: u32, message: &str) {
    prune_once();
    let Some(dir) = crate::settings::paths::logs_dir() else {
        return;
    };
    let now = local_now();
    let _ = append_line_in(&dir, now, level, source_file, source_line, message);
}

/// Logs a debug message with source `app:0`.
pub fn debug(message: &str) {
    log(LEVEL_DEBUG, "app", 0, message);
}

/// Logs an informational message with source `app:0`.
pub fn info(message: &str) {
    log(LEVEL_INFO, "app", 0, message);
}

/// Logs a warning with source `app:0`.
pub fn warn(message: &str) {
    log(LEVEL_WARN, "app", 0, message);
}

/// Logs an error with source `app:0`.
pub fn error(message: &str) {
    log(LEVEL_ERR, "app", 0, message);
}

/// Appends a fatal crash entry, its details and optional context to today's
/// crash log.
pub fn append_crash(message: &str, details: &str, context: Option<&str>) {
    prune_once();
    let Some(dir) = crate::settings::paths::logs_dir() else {
        return;
    };
    let now = local_now();
    let _ = append_crash_in(&dir, now, "app", 0, message, details, context);
}

fn panic_payload(info: &PanicHookInfo<'_>) -> String {
    if let Some(text) = info.payload().downcast_ref::<&str>() {
        (*text).to_owned()
    } else if let Some(text) = info.payload().downcast_ref::<String>() {
        text.clone()
    } else {
        "unknown panic payload".to_owned()
    }
}

fn record_panic(info: &PanicHookInfo<'_>) -> Option<PathBuf> {
    let dir = crate::settings::paths::logs_dir()?;
    let message = panic_payload(info);
    let (file, line, column) = info
        .location()
        .map(|loc| (loc.file(), loc.line(), loc.column()))
        .unwrap_or(("<unknown>", 0, 0));
    let thread = std::thread::current();
    let thread_name = thread.name().unwrap_or("<unnamed>");
    let backtrace = std::backtrace::Backtrace::force_capture();
    let details = format!(
        "thread '{thread_name}' panicked at {file}:{line}:{column}\n\
         message: {message}\n\
         backtrace:\n{backtrace}"
    );
    let context = format!(
        "thread: {thread_name}\nversion: {}",
        crate::platform::VERSION
    );
    let now = local_now();
    let _ = append_crash_in(&dir, now, file, line, &message, &details, Some(&context));
    Some(dir.join(crash_file_name(now.date())))
}

fn show_crash_dialog(crash_log: Option<&Path>, message: &str) {
    let body = match crash_log {
        Some(path) => format!(
            "QuackTail encountered an unexpected error and needs to close.\n\n\
             Message: {message}\n\n\
             Crash details were written to:\n{}",
            path.display()
        ),
        None => format!(
            "QuackTail encountered an unexpected error and needs to close.\n\n\
             Message: {message}\n\n\
             Crash logging is unavailable."
        ),
    };
    let _ = rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("QuackTail - Unexpected Error")
        .set_description(body)
        .set_buttons(rfd::MessageButtons::Ok)
        .show();
}

struct HookGuard;

impl Drop for HookGuard {
    fn drop(&mut self) {
        PANIC_HOOK_ACTIVE.store(false, Ordering::SeqCst);
    }
}

/// Installs the process panic hook that writes a crash log, notifies the user
/// with a native message box and chains to the previous hook.
pub fn install_panic_hook() {
    prune_once();
    static INSTALLED: Once = Once::new();
    INSTALLED.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if PANIC_HOOK_SUPPRESSED.with(Cell::get) {
                return;
            }
            if PANIC_HOOK_ACTIVE.swap(true, Ordering::SeqCst) {
                return;
            }
            let _guard = HookGuard;
            let crash_log = record_panic(info);
            let message = panic_payload(info);
            show_crash_dialog(crash_log.as_deref(), &message);
            previous(info);
        }));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "quacktail-logging-{}-{label}-{id}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn sample_time() -> OffsetDateTime {
        Date::from_calendar_date(2026, Month::December, 18)
            .unwrap()
            .with_hms(9, 5, 3)
            .unwrap()
            .assume_utc()
    }

    #[test]
    fn format_line_matches_reference() {
        let line = format_line(
            "INFO",
            "/home/user/project/src/main.rs",
            42,
            "hello",
            sample_time(),
        );
        assert_eq!(line, "[2026-12-18 09:05:03] [INFO] [main.rs:42] [hello]");
    }

    #[test]
    fn format_line_handles_windows_paths_and_empty_source() {
        let line = format_line(
            "ERR",
            r"C:\work\QuackTail\src\lib.rs",
            7,
            "bad",
            sample_time(),
        );
        assert_eq!(line, "[2026-12-18 09:05:03] [ERR] [lib.rs:7] [bad]");

        let empty = format_line("WARN", "", 0, "nothing", sample_time());
        assert_eq!(empty, "[2026-12-18 09:05:03] [WARN] [?:0] [nothing]");
    }

    #[test]
    fn file_names_use_iso_date() {
        let date = Date::from_calendar_date(2026, Month::December, 18).unwrap();
        assert_eq!(daily_file_name(date), "2026-12-18.log");
        assert_eq!(crash_file_name(date), "2026-12-18_crash.log");
    }

    #[test]
    fn append_line_in_creates_directory_file_and_appends() {
        let root = TempDir::new("append");
        let dir = root.path().join("logs");
        let now = sample_time();

        append_line_in(&dir, now, LEVEL_INFO, "src/app.rs", 1, "first").unwrap();
        append_line_in(&dir, now, LEVEL_WARN, "src/app.rs", 2, "second").unwrap();

        let path = dir.join("2026-12-18.log");
        let content = fs::read_to_string(path).unwrap();
        assert_eq!(
            content,
            "[2026-12-18 09:05:03] [INFO] [app.rs:1] [first]\n\
             [2026-12-18 09:05:03] [WARN] [app.rs:2] [second]\n"
        );
    }

    #[test]
    fn append_crash_in_writes_fatal_line_details_and_context() {
        let root = TempDir::new("crash");
        let dir = root.path().join("logs");
        let now = sample_time();

        append_crash_in(
            &dir,
            now,
            "src/main.rs",
            12,
            "boom",
            "stack line one\nstack line two",
            Some("extra context"),
        )
        .unwrap();

        let path = dir.join("2026-12-18_crash.log");
        let content = fs::read_to_string(path).unwrap();
        assert_eq!(
            content,
            "[2026-12-18 09:05:03] [FATAL] [main.rs:12] [boom]\n\
             stack line one\n\
             stack line two\n\
             extra context\n"
        );

        append_crash_in(&dir, now, "app", 0, "second", "", None).unwrap();
        let content = fs::read_to_string(dir.join("2026-12-18_crash.log")).unwrap();
        assert!(content.ends_with("[2026-12-18 09:05:03] [FATAL] [app:0] [second]\n"));
    }

    #[test]
    fn prune_dir_removes_old_log_files_only() {
        let root = TempDir::new("prune");
        let dir = root.path();
        let now = SystemTime::now();
        let old = now - Duration::from_secs(15 * 24 * 60 * 60);
        let recent = now - Duration::from_secs(2 * 24 * 60 * 60);

        let make_file = |name: &str, modified: SystemTime| {
            let path = dir.join(name);
            fs::write(&path, "entry\n").unwrap();
            fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(modified)
                .unwrap();
            path
        };

        let old_log = make_file("2026-12-01.log", old);
        let old_crash = make_file("2026-12-01_crash.log", old);
        let recent_log = make_file("2026-12-18.log", recent);
        let recent_crash = make_file("2026-12-18_crash.log", recent);
        let unrelated = make_file("notes.txt", old);
        let invalid_name = make_file("2026-13-40.log", old);
        let backup = make_file("2026-12-01.log.bak", old);

        prune_dir(dir, now, MAX_LOG_AGE);

        assert!(!old_log.exists());
        assert!(!old_crash.exists());
        assert!(recent_log.exists());
        assert!(recent_crash.exists());
        assert!(unrelated.exists());
        assert!(invalid_name.exists());
        assert!(backup.exists());
    }
}
