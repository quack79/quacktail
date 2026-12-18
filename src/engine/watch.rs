// SPDX-License-Identifier: GPL-3.0-only
//! Event-driven file-change notification for followed log files.
//!
//! A [`LogWatcher`] watches the log file's parent directory non-recursively and
//! reports changes to the target file name (and to the watched directory itself,
//! so rename/replacement is seen). The notify callback runs on a background
//! thread: it sets an atomic pending flag and wakes the UI through a callback.
//!
//! Events are coalesced: the first event after idle wakes the UI immediately,
//! and further events within [`BATCH_INTERVAL`] schedule a wake at the next
//! batch boundary instead of repainting on every event.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};

/// Minimum time between wakeups while events keep arriving (bursts of appends are
/// batched into at most ~5 updates/s).
pub const BATCH_INTERVAL: Duration = Duration::from_millis(200);

/// Interval of the Windows polling fallback. Windows directory notifications
/// (`ReadDirectoryChangesW`) can defer reporting writes made through a still-open
/// file handle until the handle is closed, so a periodic recheck keeps follow
/// working for logs that stay open.
#[cfg(target_os = "windows")]
pub const POLL_FALLBACK_INTERVAL: Duration = Duration::from_millis(500);

/// Watches one log file for changes and wakes the UI when it may need to poll.
pub struct LogWatcher {
    watcher: Option<RecommendedWatcher>,
    pending: Arc<AtomicBool>,
    #[cfg(target_os = "windows")]
    fallback: Option<FallbackPoll>,
}

#[cfg(target_os = "windows")]
struct FallbackPoll {
    stop: std::sync::mpsc::Sender<()>,
    thread: std::thread::JoinHandle<()>,
}

#[cfg(target_os = "windows")]
fn start_fallback_poll<F>(pending: Arc<AtomicBool>, wake: Arc<F>) -> Option<FallbackPoll>
where
    F: Fn(Duration) + Send + Sync + 'static,
{
    let (stop, stop_rx) = std::sync::mpsc::channel::<()>();
    let thread = std::thread::Builder::new()
        .name("quacktail-watch-poll".to_owned())
        .spawn(move || loop {
            match stop_rx.recv_timeout(POLL_FALLBACK_INTERVAL) {
                Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    pending.store(true, Ordering::Release);
                    wake(Duration::ZERO);
                }
            }
        })
        .ok()?;
    Some(FallbackPoll { stop, thread })
}

impl LogWatcher {
    /// Starts watching `path` (on macOS, where notify uses kqueue) and its
    /// parent directory.
    ///
    /// `wake` is invoked with `Duration::ZERO` for an immediate repaint, or with
    /// a non-zero delay until the next coalesced wake slot. It must return
    /// quickly; it is called from notify's background thread.
    ///
    /// Returns `Err` if the parent directory cannot be watched; the caller can
    /// fall back to periodic polling.
    pub fn new<F>(path: &Path, wake: F) -> Result<LogWatcher, String>
    where
        F: Fn(Duration) + Send + Sync + 'static,
    {
        let target_name = path
            .file_name()
            .map(OsStr::to_os_string)
            .ok_or_else(|| format!("{} has no file name", path.display()))?;
        let watch_dir = match path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
            _ => PathBuf::from("."),
        };

        let pending = Arc::new(AtomicBool::new(false));
        let scheduler = Arc::new(Mutex::new(WakeScheduler::default()));
        let wake = Arc::new(wake);

        let callback_pending = Arc::clone(&pending);
        let callback_scheduler = Arc::clone(&scheduler);
        let callback_wake = Arc::clone(&wake);
        let callback_dir = watch_dir.clone();
        let callback_name = target_name;
        let mut watcher = notify::recommended_watcher(move |result: notify::Result<Event>| {
            let relevant = match &result {
                Ok(event) => event_relevant(event, &callback_name, &callback_dir),
                Err(_) => true,
            };
            if !relevant {
                return;
            }
            callback_pending.store(true, Ordering::Release);
            let delay = callback_scheduler
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .next_delay(Instant::now());
            if let Some(delay) = delay {
                callback_wake(delay);
            }
        })
        .map_err(|err| format!("watch {}: {err}", watch_dir.display()))?;
        watcher
            .watch(&watch_dir, RecursiveMode::NonRecursive)
            .map_err(|err| format!("watch {}: {err}", watch_dir.display()))?;
        // On macOS notify uses kqueue: the directory watch sees rotation and
        // replacement, while a direct file watch reports writes appended through
        // a still-open file handle (which FSEvents only reports on close).
        #[cfg(target_os = "macos")]
        watcher
            .watch(path, RecursiveMode::NonRecursive)
            .map_err(|err| format!("watch {}: {err}", path.display()))?;

        #[cfg(target_os = "windows")]
        let fallback = start_fallback_poll(Arc::clone(&pending), Arc::clone(&wake));

        Ok(LogWatcher {
            watcher: Some(watcher),
            pending,
            #[cfg(target_os = "windows")]
            fallback,
        })
    }

    /// Whether at least one relevant event has arrived since the last
    /// [`Self::take_pending`].
    pub fn has_pending(&self) -> bool {
        self.pending.load(Ordering::Acquire)
    }

    /// Clears the pending flag and returns whether events were pending.
    ///
    /// The UI drains all pending events in one batch and polls the log once.
    pub fn take_pending(&self) -> bool {
        self.pending.swap(false, Ordering::AcqRel)
    }
}

impl Drop for LogWatcher {
    fn drop(&mut self) {
        // Dropping the notify watcher stops its backend thread.
        drop(self.watcher.take());
        #[cfg(target_os = "windows")]
        if let Some(fallback) = self.fallback.take() {
            drop(fallback.stop);
            let _ = fallback.thread.join();
        }
    }
}

#[derive(Default)]
struct WakeScheduler {
    /// Planned time of the next batch wake (or `None` before the first event).
    next_slot: Option<Instant>,
    /// Whether a delayed wake has already been requested for `next_slot`.
    wake_scheduled: bool,
}

impl WakeScheduler {
    /// Returns `Some(delay)` when the event should request a wake (`ZERO` for an
    /// immediate repaint, otherwise a delayed repaint at the next batch slot), or
    /// `None` when this event is coalesced into a wake that is already requested.
    ///
    /// At most one wake is requested per `BATCH_INTERVAL`, so bursts never turn
    /// into more than ~5 frames/s.
    fn next_delay(&mut self, now: Instant) -> Option<Duration> {
        match self.next_slot {
            None => {
                self.next_slot = Some(now + BATCH_INTERVAL);
                self.wake_scheduled = false;
                Some(Duration::ZERO)
            }
            Some(slot) if now < slot => {
                if self.wake_scheduled {
                    None
                } else {
                    self.wake_scheduled = true;
                    Some(slot - now)
                }
            }
            Some(slot) => {
                let next = slot + BATCH_INTERVAL;
                if now >= next {
                    // Idle for at least a full batch: wake immediately.
                    self.next_slot = Some(now + BATCH_INTERVAL);
                    self.wake_scheduled = false;
                    Some(Duration::ZERO)
                } else {
                    self.next_slot = Some(next);
                    self.wake_scheduled = true;
                    Some(next - now)
                }
            }
        }
    }
}

/// Whether an event can affect `target_name` in `watch_dir`.
fn event_relevant(event: &Event, target_name: &OsStr, watch_dir: &Path) -> bool {
    if matches!(event.kind, EventKind::Access(_)) {
        // Directory watches report opens of the log itself (including our own
        // polls/reads). Access events are not content changes and waking on them
        // would feed back into another poll.
        return false;
    }
    if event.paths.is_empty() {
        return true;
    }
    let watch_dir_name = watch_dir.file_name();
    let target_pattern = target_name
        .to_str()
        .filter(|name| name.contains(['*', '?']));
    event.paths.iter().any(|path| {
        let matches_target = match target_pattern {
            Some(pattern) => path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| crate::engine::wildcard::matches_filename(pattern, name)),
            None => path.file_name() == Some(target_name),
        };
        matches_target
            || path.as_path() == watch_dir
            || (watch_dir_name.is_some() && path.file_name() == watch_dir_name)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::LogFile;
    use notify::event::{AccessKind, AccessMode, CreateKind, ModifyKind};
    use std::fs::{self, OpenOptions};
    use std::io::Write as _;
    use std::sync::atomic::AtomicU64;
    use std::sync::mpsc;
    use std::time::{SystemTime, UNIX_EPOCH};

    static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(tag: &str) -> TempDir {
            let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0);
            let path = std::env::temp_dir().join(format!(
                "quacktail-watch-{}-{}-{}-{}",
                tag,
                std::process::id(),
                nanos,
                id
            ));
            fs::create_dir_all(&path).expect("create temp dir");
            TempDir { path }
        }

        fn file(&self, name: &str) -> PathBuf {
            self.path.join(name)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn append(path: &Path, bytes: &[u8]) {
        let mut file = OpenOptions::new()
            .append(true)
            .open(path)
            .expect("open for append");
        file.write_all(bytes).expect("append");
        file.flush().expect("flush");
    }

    /// Gives notify's backend a moment to finish starting its stream before the
    /// test modifies the file.
    fn settle() {
        std::thread::sleep(Duration::from_millis(150));
    }

    #[test]
    fn watcher_wakes_on_append_and_poll_reads_lines() {
        let dir = TempDir::new("append");
        let path = dir.file("app.log");
        fs::write(&path, "one\ntwo\n").unwrap();
        let mut log = LogFile::open(&path).unwrap();

        let (tx, rx) = mpsc::channel();
        let watcher = LogWatcher::new(&path, move |delay| {
            let _ = tx.send(delay);
        })
        .unwrap();
        settle();

        append(&path, b"three\nfour\n");

        let delay = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("append should wake the watcher");
        assert_eq!(delay, Duration::ZERO, "idle append wakes immediately");
        assert!(watcher.has_pending());
        assert!(watcher.take_pending());
        assert!(!watcher.has_pending());

        assert!(log.poll());
        assert_eq!(log.line_count(), 4);
        assert_eq!(log.lines(0, 4), vec!["one", "two", "three", "four"]);
    }

    #[test]
    fn watcher_wakes_on_append_while_file_stays_open() {
        let dir = TempDir::new("append-open");
        let path = dir.file("app.log");
        fs::write(&path, "one\n").unwrap();
        let mut log = LogFile::open(&path).unwrap();

        let (tx, rx) = mpsc::channel();
        let watcher = LogWatcher::new(&path, move |delay| {
            let _ = tx.send(delay);
        })
        .unwrap();
        settle();

        let mut file = OpenOptions::new().append(true).open(&path).unwrap();
        writeln!(file, "two").unwrap();
        file.flush().unwrap();

        let delay = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("append through an open file handle should wake the watcher");
        assert_eq!(delay, Duration::ZERO);
        assert!(watcher.take_pending());
        assert!(log.poll());
        assert_eq!(log.line_count(), 2);
        assert_eq!(log.lines(0, 2), vec!["one", "two"]);
        drop(file);
    }

    #[test]
    fn watcher_wakes_on_rotation_and_poll_reloads() {
        let dir = TempDir::new("rotate");
        let path = dir.file("app.log");
        fs::write(&path, "old-1\nold-2\n").unwrap();
        let mut log = LogFile::open(&path).unwrap();

        let (tx, rx) = mpsc::channel();
        let watcher = LogWatcher::new(&path, move |delay| {
            let _ = tx.send(delay);
        })
        .unwrap();
        settle();

        fs::rename(&path, dir.file("app.log.1")).unwrap();
        fs::write(&path, "new-1\nnew-2\nnew-3\n").unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut reloaded = false;
        while Instant::now() < deadline {
            if rx.recv_timeout(Duration::from_millis(250)).is_ok() {
                watcher.take_pending();
                if log.poll() && log.line(0).as_deref() == Some("new-1") {
                    reloaded = true;
                    break;
                }
            }
        }
        assert!(reloaded, "rotation should wake the watcher and reload");
        assert_eq!(log.line_count(), 3);
        assert_eq!(log.lines(0, 3), vec!["new-1", "new-2", "new-3"]);
    }

    #[test]
    fn scheduler_coalesces_bursts_into_batch_slots() {
        let mut scheduler = WakeScheduler::default();
        let start = Instant::now();

        // First event after idle wakes immediately and opens a batch slot.
        assert_eq!(scheduler.next_delay(start), Some(Duration::ZERO));
        // Burst events schedule one delayed wake for the slot, then coalesce.
        assert_eq!(
            scheduler.next_delay(start + Duration::from_millis(10)),
            Some(BATCH_INTERVAL - Duration::from_millis(10))
        );
        assert_eq!(
            scheduler.next_delay(start + Duration::from_millis(20)),
            None
        );
        // At the slot, the previous delayed wake fires; the next event schedules
        // the following slot instead of requesting a duplicate immediate wake.
        assert_eq!(
            scheduler.next_delay(start + BATCH_INTERVAL),
            Some(BATCH_INTERVAL)
        );
        assert_eq!(
            scheduler.next_delay(start + BATCH_INTERVAL + Duration::from_millis(25)),
            None
        );
        assert_eq!(
            scheduler.next_delay(start + BATCH_INTERVAL * 2),
            Some(BATCH_INTERVAL)
        );
        // After a quiet period a new event wakes immediately again.
        assert_eq!(
            scheduler.next_delay(start + BATCH_INTERVAL * 10),
            Some(Duration::ZERO)
        );
    }

    #[test]
    fn event_filter_matches_only_target_or_watched_directory() {
        let dir = Path::new("/logs");
        let name = OsStr::new("app.log");
        let modify = || EventKind::Modify(ModifyKind::Any);

        let target_abs = Event::new(modify()).add_path(PathBuf::from("/logs/app.log"));
        assert!(event_relevant(&target_abs, name, dir));

        let target_rel = Event::new(modify()).add_path(PathBuf::from("app.log"));
        assert!(event_relevant(&target_rel, name, dir));

        let sibling = Event::new(modify()).add_path(PathBuf::from("/logs/other.log"));
        assert!(!event_relevant(&sibling, name, dir));

        let dir_event = Event::new(modify()).add_path(PathBuf::from("/logs"));
        assert!(event_relevant(&dir_event, name, dir));

        let no_paths = Event::new(EventKind::Create(CreateKind::Any));
        assert!(event_relevant(&no_paths, name, dir));

        let access = Event::new(EventKind::Access(AccessKind::Open(AccessMode::Read)))
            .add_path(PathBuf::from("/logs/app.log"));
        assert!(!event_relevant(&access, name, dir));

        let wildcard = OsStr::new("service-*.log");
        let created = Event::new(EventKind::Create(CreateKind::Any))
            .add_path(PathBuf::from("/logs/service-2026.LOG"));
        assert!(event_relevant(&created, wildcard, dir));
        let unrelated = Event::new(EventKind::Create(CreateKind::Any))
            .add_path(PathBuf::from("/logs/other.txt"));
        assert!(!event_relevant(&unrelated, wildcard, dir));
    }
}
