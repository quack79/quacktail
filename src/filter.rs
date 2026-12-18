// SPDX-License-Identifier: GPL-3.0-only
//! Filtered line index for the quick keyword bar.
//!
//! [`FilterIndex::start`] builds a display-row -> file-line map in a background
//! thread. Each matching line costs 4 bytes (`u32` file line number). The UI
//! wakes the worker after polling the active log; the worker tests appended
//! lines and appends their indices to the map, and rebuilds on rotation,
//! truncation and in-place rewrites. Frames never block on scanning a large
//! file: poll [`FilterIndex::progress`] / [`FilterIndex::is_building`] for
//! progress.
//!
//! ```ignore
//! let filter = FilterIndex::start(&tab.log, FilterSpec::keyword("error", false, false))?;
//! let display_rows = filter.len();
//! let file_line = filter.display_to_file(row);
//! ```

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

use regex::{Regex, RegexBuilder};

use crate::engine::LogFile;

/// Lines streamed per batch while scanning; keeps progress smooth and locks short.
const SCAN_BATCH_LINES: usize = 2048;

/// Sliding window used to evaluate a compiled regex over a giant single line
/// without buffering the whole record. Bounded memory and prompt cancellation
/// matter more than matching patterns spanning more than this many bytes.
const FILTER_STREAM_WINDOW_BYTES: usize = 256 * 1024;

fn prefix_table(needle: &[u8]) -> Vec<usize> {
    let mut table = vec![0usize; needle.len()];
    let mut len = 0usize;
    for index in 1..needle.len() {
        let byte = needle[index];
        while len > 0 && needle[len] != byte {
            len = table[len - 1];
        }
        if needle[len] == byte {
            len += 1;
        }
        table[index] = len;
    }
    table
}

fn feed_kmp(needle: &[u8], failure: &[usize], matched: &mut usize, bytes: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    for &byte in bytes {
        while *matched > 0 && needle[*matched] != byte {
            *matched = failure[*matched - 1];
        }
        if needle[*matched] == byte {
            *matched += 1;
            if *matched == needle.len() {
                return true;
            }
        }
    }
    false
}

/// Match criteria for a filtered line index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilterSpec {
    pub pattern: String,
    pub is_regex: bool,
    pub case_sensitive: bool,
    pub invert: bool,
}

impl FilterSpec {
    /// Plain substring filter (case-insensitive unless `case_sensitive`).
    pub fn keyword(pattern: impl Into<String>, case_sensitive: bool, invert: bool) -> Self {
        Self {
            pattern: pattern.into(),
            is_regex: false,
            case_sensitive,
            invert,
        }
    }

    /// Regular-expression filter; compile errors are reported by [`Self::compile`].
    pub fn regex(pattern: impl Into<String>, case_sensitive: bool, invert: bool) -> Self {
        Self {
            pattern: pattern.into(),
            is_regex: true,
            case_sensitive,
            invert,
        }
    }

    /// Compiles the pattern. An invalid regular expression returns a message.
    pub fn compile(&self) -> Result<LineMatcher, String> {
        let source = if self.is_regex {
            self.pattern.clone()
        } else {
            regex::escape(&self.pattern)
        };
        let regex = RegexBuilder::new(&source)
            .case_insensitive(!self.case_sensitive)
            .build()
            .map_err(|err| format!("invalid filter pattern {:?}: {err}", self.pattern))?;
        let keyword = if self.is_regex {
            None
        } else {
            let needle = if self.case_sensitive {
                self.pattern.clone()
            } else {
                self.pattern.to_lowercase()
            };
            let failure = prefix_table(needle.as_bytes());
            Some(KeywordMatcher {
                needle,
                failure,
                case_sensitive: self.case_sensitive,
            })
        };
        Ok(LineMatcher {
            regex,
            invert: self.invert,
            keyword,
        })
    }
}

#[derive(Debug, Clone)]
struct KeywordMatcher {
    needle: String,
    failure: Vec<usize>,
    case_sensitive: bool,
}

/// Compiled line predicate used by [`FilterIndex`].
#[derive(Debug, Clone)]
pub struct LineMatcher {
    regex: Regex,
    invert: bool,
    keyword: Option<KeywordMatcher>,
}

impl LineMatcher {
    /// Whether `line` should be displayed under the filter (`invert` negates
    /// the pattern match).
    pub fn matches(&self, line: &str) -> bool {
        self.regex.is_match(line) != self.invert
    }

    fn matches_streamed(&self, keyword: &KeywordMatcher, kmp: &mut usize, text: &str) -> bool {
        if keyword.needle.is_empty() {
            return true;
        }
        if keyword.case_sensitive {
            feed_kmp(
                keyword.needle.as_bytes(),
                &keyword.failure,
                kmp,
                text.as_bytes(),
            )
        } else {
            let lowered = text.to_lowercase();
            feed_kmp(
                keyword.needle.as_bytes(),
                &keyword.failure,
                kmp,
                lowered.as_bytes(),
            )
        }
    }
}

enum ChunkDecision {
    NeedMore,
    /// Final chunk of the line; payload says whether the line passes the filter.
    LineDone(bool),
    /// A match (or inverted non-match) was proven before the line ended; payload
    /// says whether the line passes the filter.
    Early(bool),
}

struct FilterLineState {
    line: Option<usize>,
    multi: bool,
    kmp: usize,
    window: String,
    at_line_start: bool,
}

impl FilterLineState {
    fn new() -> Self {
        Self {
            line: None,
            multi: false,
            kmp: 0,
            window: String::new(),
            at_line_start: true,
        }
    }
}

fn regex_window_matches(regex: &Regex, window: &str, at_line_start: bool, is_final: bool) -> bool {
    if at_line_start {
        for found in regex.find_iter(window) {
            if is_final || found.end() < window.len() {
                return true;
            }
        }
        return false;
    }
    let mut hay = String::with_capacity(window.len() + 1);
    hay.push('\0');
    hay.push_str(window);
    for found in regex.find_iter(&hay) {
        if found.start() == 0 {
            // Starting at the sentinel would be a false `^` at a mid-line window.
            continue;
        }
        if is_final || found.end() < hay.len() {
            return true;
        }
    }
    false
}

fn feed_filter_chunk(
    matcher: &LineMatcher,
    state: &mut FilterLineState,
    line: usize,
    text: &str,
    is_last: bool,
) -> ChunkDecision {
    if state.line != Some(line) {
        state.line = Some(line);
        state.multi = false;
        state.kmp = 0;
        state.window.clear();
        state.at_line_start = true;
    }
    if !state.multi {
        if is_last {
            return ChunkDecision::LineDone(matcher.matches(text));
        }
        state.multi = true;
    }
    if let Some(keyword) = &matcher.keyword {
        let pattern_matched = matcher.matches_streamed(keyword, &mut state.kmp, text);
        if pattern_matched {
            let passes = !matcher.invert;
            if is_last {
                return ChunkDecision::LineDone(passes);
            }
            return ChunkDecision::Early(passes);
        }
        if is_last {
            return ChunkDecision::LineDone(matcher.invert);
        }
        return ChunkDecision::NeedMore;
    }

    state.window.push_str(text);
    if state.window.len() > FILTER_STREAM_WINDOW_BYTES {
        let mut cut = state.window.len() - FILTER_STREAM_WINDOW_BYTES;
        while cut < state.window.len() && !state.window.is_char_boundary(cut) {
            cut += 1;
        }
        state.window.drain(..cut);
        state.at_line_start = false;
    }
    if regex_window_matches(&matcher.regex, &state.window, state.at_line_start, is_last) {
        let passes = !matcher.invert;
        if is_last {
            return ChunkDecision::LineDone(passes);
        }
        return ChunkDecision::Early(passes);
    }
    if is_last {
        return ChunkDecision::LineDone(matcher.invert);
    }
    ChunkDecision::NeedMore
}

struct MapState {
    /// File line numbers of matching lines, in display order. 4 bytes/match.
    matches: Vec<u32>,
    /// Number of file lines from the start of the file reflected in `matches`.
    source_lines: usize,
    error: Option<String>,
}

struct Shared {
    map: Mutex<MapState>,
    /// Progress in `0.0..=1.0` stored as `f32` bits.
    progress: AtomicU32,
    building: AtomicBool,
    stop: AtomicBool,
    paused: AtomicBool,
}

impl Shared {
    fn new() -> Self {
        Self {
            map: Mutex::new(MapState {
                matches: Vec::new(),
                source_lines: 0,
                error: None,
            }),
            progress: AtomicU32::new(0.0f32.to_bits()),
            building: AtomicBool::new(true),
            stop: AtomicBool::new(false),
            paused: AtomicBool::new(false),
        }
    }

    fn map(&self) -> MutexGuard<'_, MapState> {
        self.map
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn set_progress(&self, progress: f32) {
        self.progress
            .store(progress.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    fn clear_for_rebuild(&self) {
        let mut map = self.map();
        map.matches.clear();
        map.source_lines = 0;
        map.error = None;
        self.building.store(true, Ordering::Release);
        self.set_progress(0.0);
    }
}

/// Background display-row -> file-line map for one filter spec.
pub struct FilterIndex {
    spec: FilterSpec,
    /// Log generation the map was started from (rotation / reload / encoding).
    origin_generation: u64,
    /// Clear offset the map's indices are relative to.
    origin_display_base: usize,
    shared: Arc<Shared>,
    trigger: mpsc::Sender<()>,
    worker: Option<JoinHandle<()>>,
}

impl FilterIndex {
    /// Starts building a filtered index for `log`.
    ///
    /// Fails with `Err` when `spec` is an invalid regex, when the file is still
    /// being indexed (`log.is_indexing()`), or when the worker cannot start.
    /// The scan runs on a background thread; this call does not read the log.
    pub fn start(log: &LogFile, spec: FilterSpec) -> Result<FilterIndex, String> {
        let matcher = spec.compile()?;
        if log.is_indexing() {
            return Err("file is still indexing".to_owned());
        }
        let origin_generation = log.reload_generation();
        let origin_display_base = log.display_base();
        let source = log.clone_for_search()?;
        let shared = Arc::new(Shared::new());
        let (trigger, trigger_rx) = mpsc::channel::<()>();
        let worker_shared = Arc::clone(&shared);
        let worker = std::thread::Builder::new()
            .name("quacktail-filter".to_owned())
            .spawn(move || worker_loop(source, matcher, worker_shared, trigger_rx))
            .map_err(|err| format!("spawn filter worker failed: {err}"))?;
        Ok(FilterIndex {
            spec,
            origin_generation,
            origin_display_base,
            shared,
            trigger,
            worker: Some(worker),
        })
    }

    /// The filter criteria used for this index.
    pub fn spec(&self) -> &FilterSpec {
        &self.spec
    }

    /// Number of matching display rows currently in the map.
    pub fn len(&self) -> usize {
        self.shared.map().matches.len()
    }

    /// Number of matching display rows whose file line is below `limit`.
    /// Clamps rows to the active log's visible line count.
    pub fn len_up_to(&self, limit: usize) -> usize {
        let map = self.shared.map();
        map.matches.partition_point(|&line| (line as usize) < limit)
    }

    /// Whether no lines match the filter so far.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Maps a filtered display row to its 0-based file line number.
    pub fn display_to_file(&self, display_row: usize) -> Option<usize> {
        self.shared
            .map()
            .matches
            .get(display_row)
            .map(|&line| line as usize)
    }

    /// Maps a 0-based file line number to its filtered display row.
    pub fn file_to_display(&self, file_line: usize) -> Option<usize> {
        let key = u32::try_from(file_line).ok()?;
        self.shared.map().matches.binary_search(&key).ok()
    }

    /// Whether this map was built from the same log generation and Clear
    /// coordinate space as `log`.
    pub fn matches_log(&self, log: &LogFile) -> bool {
        self.origin_generation == log.reload_generation()
            && self.origin_display_base == log.display_base()
    }

    /// Freezes or resumes following the source; while paused the worker never
    /// polls the file, so appended lines cannot change the map.
    pub fn set_paused(&self, paused: bool) {
        let was = self.shared.paused.swap(paused, Ordering::AcqRel);
        if was && !paused {
            self.trigger();
        }
    }

    /// Build progress in `0.0..=1.0`; `1.0` when the current build is complete.
    pub fn progress(&self) -> f32 {
        f32::from_bits(self.shared.progress.load(Ordering::Relaxed))
    }

    /// Whether an initial or rebuild scan is still running.
    pub fn is_building(&self) -> bool {
        self.shared.building.load(Ordering::Acquire)
    }

    /// Number of file lines from the start of the file currently represented in
    /// the map (kept up to date as appended lines are processed).
    pub fn source_lines(&self) -> usize {
        self.shared.map().source_lines
    }

    /// Last fatal filter error (for example a read failure), if any.
    pub fn error(&self) -> Option<String> {
        self.shared.map().error.clone()
    }

    /// Wakes the background worker to poll its source for changes. The UI calls
    /// this after polling the active log.
    pub fn trigger(&self) {
        let _ = self.trigger.send(());
    }
}

impl Drop for FilterIndex {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        let _ = self.trigger.send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn worker_loop(
    mut source: LogFile,
    matcher: LineMatcher,
    shared: Arc<Shared>,
    trigger_rx: mpsc::Receiver<()>,
) {
    let mut generation = source.reload_generation();
    let mut synced_lines = 0usize;
    let mut ok = full_rebuild(&mut source, &matcher, &shared, &mut synced_lines, 0.0);

    while ok && !shared.stop.load(Ordering::Acquire) {
        // Polling is driven by the UI after it polls the active log, so the
        // worker cannot advance ahead of the view (or observe a rotation the
        // view has not applied yet).
        match trigger_rx.recv() {
            Ok(()) => {}
            Err(_) => break,
        }
        if shared.stop.load(Ordering::Acquire) {
            break;
        }
        if shared.paused.load(Ordering::Acquire) {
            continue;
        }
        let changed = source.poll();
        if shared.stop.load(Ordering::Acquire) {
            break;
        }

        if source.reload_generation() != generation {
            generation = source.reload_generation();
            shared.clear_for_rebuild();
            synced_lines = 0;
            let waited = wait_for_source_index(&mut source, &shared);
            if shared.stop.load(Ordering::Acquire) {
                break;
            }
            ok = full_rebuild(
                &mut source,
                &matcher,
                &shared,
                &mut synced_lines,
                if waited { 0.5 } else { 0.0 },
            );
        } else if source.line_count() < synced_lines {
            shared.clear_for_rebuild();
            synced_lines = 0;
            ok = full_rebuild(&mut source, &matcher, &shared, &mut synced_lines, 0.0);
        } else if changed || source.line_count() > synced_lines {
            if source.is_indexing() {
                shared.clear_for_rebuild();
                synced_lines = 0;
                let waited = wait_for_source_index(&mut source, &shared);
                if shared.stop.load(Ordering::Acquire) {
                    break;
                }
                ok = full_rebuild(
                    &mut source,
                    &matcher,
                    &shared,
                    &mut synced_lines,
                    if waited { 0.5 } else { 0.0 },
                );
            } else {
                let target = source.line_count();
                let mut progressed = false;
                let mut usable = true;
                if changed {
                    // The previously final line may have been unterminated and
                    // completed (or grown) in place at the same index.
                    if rescan_last_line(&mut source, &matcher, &shared, synced_lines) {
                        progressed = true;
                    } else {
                        usable = false;
                    }
                }
                if usable
                    && scan_range(
                        &mut source,
                        &matcher,
                        &shared,
                        &mut synced_lines,
                        target,
                        None,
                    )
                {
                    progressed = true;
                }
                if progressed {
                    shared.set_progress(1.0);
                }
            }
        }
    }

    shared.building.store(false, Ordering::Release);
    if ok {
        shared.set_progress(1.0);
    }
}

/// Waits for a lazily reloaded source to finish its background index, reporting
/// the first half of the progress bar from the indexer.
fn wait_for_source_index(source: &mut LogFile, shared: &Shared) -> bool {
    let mut waited = false;
    while source.is_indexing() {
        if shared.stop.load(Ordering::Acquire) {
            return waited;
        }
        waited = true;
        source.poll();
        if !source.is_indexing() {
            break;
        }
        shared.set_progress(source.index_progress() * 0.5);
        std::thread::sleep(Duration::from_millis(10));
    }
    waited
}

/// Clears the map and scans the whole source into it. Returns `false` on a
/// fatal read error or when the worker is stopped.
fn full_rebuild(
    source: &mut LogFile,
    matcher: &LineMatcher,
    shared: &Shared,
    synced_lines: &mut usize,
    progress_base: f32,
) -> bool {
    shared.clear_for_rebuild();
    shared.set_progress(progress_base);
    *synced_lines = 0;
    let target = source.line_count();
    let ok = scan_range(
        source,
        matcher,
        shared,
        synced_lines,
        target,
        Some((progress_base, 1.0)),
    );
    shared.building.store(false, Ordering::Release);
    if ok {
        shared.set_progress(1.0);
    }
    ok
}

/// Re-evaluates the last scanned line at `synced_lines - 1`, replacing its
/// match if the line changed in place (an unterminated final line completed).
fn rescan_last_line(
    source: &mut LogFile,
    matcher: &LineMatcher,
    shared: &Shared,
    synced_lines: usize,
) -> bool {
    if synced_lines == 0 {
        return true;
    }
    let index = synced_lines - 1;
    let Ok(index_u32) = u32::try_from(index) else {
        shared.map().error = Some("file has too many lines to filter".to_owned());
        return false;
    };
    let mut state = FilterLineState::new();
    let mut decided: Option<bool> = None;
    let mut cancelled = false;
    let result = source.stream_lines(index, 1, |line, text, is_last| {
        if shared.stop.load(Ordering::Acquire) {
            cancelled = true;
            return true;
        }
        match feed_filter_chunk(matcher, &mut state, line, text, is_last) {
            ChunkDecision::NeedMore => false,
            ChunkDecision::LineDone(passes) => {
                decided = Some(passes);
                false
            }
            ChunkDecision::Early(passes) => {
                decided = Some(passes);
                true
            }
        }
    });
    if cancelled {
        return false;
    }
    if result.is_err() {
        let message = source
            .status()
            .error
            .unwrap_or_else(|| "filter source is unavailable".to_owned());
        shared.map().error = Some(message);
        return false;
    }
    let Some(matched) = decided else {
        let message = source
            .status()
            .error
            .unwrap_or_else(|| "filter source is unavailable".to_owned());
        shared.map().error = Some(message);
        return false;
    };
    let mut map = shared.map();
    if map.matches.last().copied() == Some(index_u32) {
        map.matches.pop();
    }
    if matched {
        map.matches.push(index_u32);
    }
    map.error = None;
    true
}

/// Streams lines `[*synced_lines, target)` in batches, appending matches to the
/// shared map. Long single lines are matched chunk by chunk; a proven match
/// stops reading the rest of the record and resumes at the following line.
/// `progress_range` maps scan completion onto a slice of the progress bar;
/// `None` leaves progress at `1.0` for small appends.
fn scan_range(
    source: &mut LogFile,
    matcher: &LineMatcher,
    shared: &Shared,
    synced_lines: &mut usize,
    target: usize,
    progress_range: Option<(f32, f32)>,
) -> bool {
    let mut cursor = *synced_lines;
    if cursor > target {
        return false;
    }
    while cursor < target {
        if shared.stop.load(Ordering::Acquire) {
            return false;
        }
        let batch_len = (target - cursor).min(SCAN_BATCH_LINES);
        let batch_start = cursor;
        let mut matched: Vec<u32> = Vec::new();
        let mut error: Option<String> = None;
        let mut cancelled = false;
        let mut early_next: Option<usize> = None;
        let mut state = FilterLineState::new();
        let result = source.stream_lines(batch_start, batch_len, |line, text, is_last| {
            if shared.stop.load(Ordering::Acquire) {
                cancelled = true;
                return true;
            }
            match feed_filter_chunk(matcher, &mut state, line, text, is_last) {
                ChunkDecision::NeedMore => false,
                ChunkDecision::LineDone(passes) => {
                    if passes {
                        match u32::try_from(line) {
                            Ok(index) => matched.push(index),
                            Err(_) => {
                                error = Some("file has too many lines to filter".to_owned());
                                return true;
                            }
                        }
                    }
                    false
                }
                ChunkDecision::Early(passes) => {
                    if passes {
                        match u32::try_from(line) {
                            Ok(index) => matched.push(index),
                            Err(_) => {
                                error = Some("file has too many lines to filter".to_owned());
                                return true;
                            }
                        }
                    }
                    early_next = Some(line.saturating_add(1));
                    true
                }
            }
        });
        if cancelled {
            return false;
        }
        if let Some(message) = error {
            shared.map().error = Some(message);
            return false;
        }
        if result.is_err() {
            let message = source
                .status()
                .error
                .unwrap_or_else(|| "filter source is unavailable".to_owned());
            shared.map().error = Some(message);
            return false;
        }
        let next_cursor = early_next.map_or(batch_start + batch_len, |next| next.min(target));
        {
            let mut map = shared.map();
            map.matches.extend(matched);
            map.source_lines = next_cursor;
            map.error = None;
        }
        cursor = next_cursor;
        *synced_lines = cursor;
        if let Some((base, span)) = progress_range {
            if target > 0 {
                let ratio = cursor as f32 / target as f32;
                shared.set_progress(base + (span - base) * ratio);
            }
        }
        if early_next.is_some() {
            continue;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, OpenOptions};
    use std::io::Write as _;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::AtomicU64;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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
                "quacktail-filter-{}-{}-{}-{}",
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

    fn wait_for<F>(filter: &FilterIndex, timeout: Duration, mut done: F)
    where
        F: FnMut(&FilterIndex) -> bool,
    {
        let deadline = Instant::now() + timeout;
        loop {
            if done(filter) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "filter did not reach expected state (building={}, len={}, source_lines={}, error={:?})",
                filter.is_building(),
                filter.len(),
                filter.source_lines(),
                filter.error()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn rows(filter: &FilterIndex) -> Vec<usize> {
        (0..filter.len())
            .filter_map(|row| filter.display_to_file(row))
            .collect()
    }

    #[test]
    fn matcher_keyword_regex_case_and_invert() {
        let insensitive = FilterSpec::keyword("error", false, false)
            .compile()
            .unwrap();
        assert!(insensitive.matches("ERROR: boom"));
        assert!(insensitive.matches("an error here"));
        assert!(!insensitive.matches("info: all good"));

        let sensitive = FilterSpec::keyword("Error", true, false).compile().unwrap();
        assert!(sensitive.matches("Error"));
        assert!(!sensitive.matches("error"));

        let inverted = FilterSpec::keyword("error", false, true).compile().unwrap();
        assert!(!inverted.matches("ERROR: boom"));
        assert!(inverted.matches("info: all good"));

        let regex = FilterSpec::regex(r"^warn\d+:", true, false)
            .compile()
            .unwrap();
        assert!(regex.matches("warn42: something"));
        assert!(!regex.matches("WARN42: something"));
        assert!(!regex.matches("x warn1: nope"));

        let empty = FilterSpec::keyword("", false, false).compile().unwrap();
        assert!(empty.matches("anything"));
        let inverted_empty = FilterSpec::keyword("", false, true).compile().unwrap();
        assert!(!inverted_empty.matches("anything"));

        assert!(FilterSpec::regex("((", false, false).compile().is_err());
    }

    #[test]
    fn builds_map_with_progress_and_display_mapping() {
        let dir = TempDir::new("map");
        let path = dir.file("app.log");
        fs::write(
            &path,
            b"info one\nerror one\nwarn two\nerror two\ninfo three\n",
        )
        .unwrap();
        let log = LogFile::open(&path).unwrap();

        let filter = FilterIndex::start(&log, FilterSpec::keyword("error", false, false)).unwrap();
        wait_for(&filter, Duration::from_secs(5), |filter| {
            !filter.is_building()
        });
        assert_eq!(filter.error(), None);
        assert_eq!(filter.progress(), 1.0);
        assert_eq!(filter.source_lines(), 5);
        assert_eq!(filter.len(), 2);
        assert_eq!(filter.display_to_file(0), Some(1));
        assert_eq!(filter.display_to_file(1), Some(3));
        assert_eq!(filter.display_to_file(2), None);
        assert_eq!(rows(&filter), vec![1, 3]);
    }

    #[test]
    fn follows_appended_lines_while_running() {
        let dir = TempDir::new("append");
        let path = dir.file("app.log");
        fs::write(&path, b"info one\nerror one\n").unwrap();
        let log = LogFile::open(&path).unwrap();

        let filter = FilterIndex::start(&log, FilterSpec::keyword("error", false, false)).unwrap();
        wait_for(&filter, Duration::from_secs(5), |filter| {
            !filter.is_building()
        });
        assert_eq!(rows(&filter), vec![1]);

        append(&path, b"info two\nerror two\nerror three\n");
        filter.trigger();
        wait_for(&filter, Duration::from_secs(5), |filter| {
            filter.len() == 3 && filter.source_lines() == 5
        });
        assert_eq!(rows(&filter), vec![1, 3, 4]);
        assert_eq!(filter.progress(), 1.0);
    }

    #[test]
    fn rebuilds_on_same_size_rewrite_and_truncation() {
        let dir = TempDir::new("rewrite");
        let path = dir.file("app.log");
        fs::write(&path, b"error one\ninfo two\n").unwrap();
        let log = LogFile::open(&path).unwrap();

        let filter = FilterIndex::start(&log, FilterSpec::keyword("error", false, false)).unwrap();
        wait_for(&filter, Duration::from_secs(5), |filter| {
            !filter.is_building()
        });
        assert_eq!(rows(&filter), vec![0]);

        // Same-size in-place rewrite: old match moves to line 1.
        fs::write(&path, b"info one\nerror two\n").unwrap();
        filter.trigger();
        wait_for(&filter, Duration::from_secs(5), |filter| {
            !filter.is_building() && rows(filter) == vec![1]
        });

        // Truncation to a shorter file with no matches.
        fs::write(&path, b"info only\n").unwrap();
        filter.trigger();
        wait_for(&filter, Duration::from_secs(5), |filter| {
            !filter.is_building() && filter.is_empty() && filter.source_lines() == 1
        });
        assert_eq!(filter.source_lines(), 1);
    }

    #[test]
    fn rebuilds_on_rotation() {
        let dir = TempDir::new("rotate");
        let path = dir.file("app.log");
        fs::write(&path, b"error one\ninfo two\n").unwrap();
        let log = LogFile::open(&path).unwrap();

        let filter = FilterIndex::start(&log, FilterSpec::keyword("error", false, false)).unwrap();
        wait_for(&filter, Duration::from_secs(5), |filter| {
            !filter.is_building()
        });
        assert_eq!(rows(&filter), vec![0]);

        let moved = dir.file("app.log.1");
        fs::rename(&path, &moved).unwrap();
        fs::write(&path, b"info one\ninfo two\nerror three\n").unwrap();
        filter.trigger();
        wait_for(&filter, Duration::from_secs(5), |filter| {
            !filter.is_building() && rows(filter) == vec![2]
        });
        assert_eq!(filter.source_lines(), 3);
    }

    #[test]
    fn large_file_scans_in_background() {
        let dir = TempDir::new("large");
        let path = dir.file("large.log");
        let mut content = String::new();
        let total = 120_000usize;
        for i in 0..total {
            if i % 1000 == 0 {
                content.push_str(&format!("line {i} ERROR marker\n"));
            } else {
                content.push_str(&format!("line {i} info text\n"));
            }
        }
        fs::write(&path, content).unwrap();
        let log = LogFile::open(&path).unwrap();

        let filter = FilterIndex::start(&log, FilterSpec::keyword("error", false, false)).unwrap();
        wait_for(&filter, Duration::from_secs(20), |filter| {
            !filter.is_building()
        });
        assert_eq!(filter.len(), total / 1000);
        assert_eq!(filter.display_to_file(0), Some(0));
        assert_eq!(filter.display_to_file(1), Some(1000));
        assert_eq!(filter.source_lines(), total);
        assert_eq!(filter.progress(), 1.0);
    }

    #[test]
    fn completes_unterminated_last_line_match() {
        let dir = TempDir::new("partial-complete");
        let path = dir.file("app.log");
        fs::write(&path, b"info one\nERR").unwrap();
        let log = LogFile::open(&path).unwrap();

        let filter = FilterIndex::start(&log, FilterSpec::keyword("error", false, false)).unwrap();
        wait_for(&filter, Duration::from_secs(5), |filter| {
            !filter.is_building()
        });
        assert!(rows(&filter).is_empty());

        append(&path, b"OR\n");
        filter.trigger();
        wait_for(&filter, Duration::from_secs(5), |filter| {
            rows(filter) == vec![1]
        });
        assert_eq!(filter.source_lines(), 2);
    }

    #[test]
    fn removes_match_when_unterminated_last_line_changes() {
        let dir = TempDir::new("partial-change");
        let path = dir.file("app.log");
        fs::write(&path, b"ERROR").unwrap();
        let log = LogFile::open(&path).unwrap();

        let filter = FilterIndex::start(&log, FilterSpec::regex("^ERROR$", true, false)).unwrap();
        wait_for(&filter, Duration::from_secs(5), |filter| {
            !filter.is_building()
        });
        assert_eq!(rows(&filter), vec![0]);

        // The first line becomes "ERRORx" (no longer a match); a new matching
        // line follows it.
        append(&path, b"x\nERROR\n");
        filter.trigger();
        wait_for(&filter, Duration::from_secs(5), |filter| {
            rows(filter) == vec![1]
        });
        assert_eq!(filter.source_lines(), 2);
    }

    #[test]
    fn maps_file_lines_both_directions_and_tracks_log_state() {
        let dir = TempDir::new("state");
        let path = dir.file("app.log");
        fs::write(
            &path,
            b"info one\nerror one\nwarn two\nerror two\ninfo three\n",
        )
        .unwrap();
        let mut log = LogFile::open(&path).unwrap();
        let filter = FilterIndex::start(&log, FilterSpec::keyword("error", false, false)).unwrap();
        wait_for(&filter, Duration::from_secs(5), |filter| {
            !filter.is_building()
        });
        assert_eq!(filter.file_to_display(1), Some(0));
        assert_eq!(filter.file_to_display(2), None);
        assert_eq!(filter.file_to_display(3), Some(1));
        assert_eq!(filter.file_to_display(4), None);
        assert_eq!(filter.len_up_to(2), 1);
        assert_eq!(filter.len_up_to(4), 2);
        assert!(filter.matches_log(&log));

        // Clear changes the coordinate space the map's indices describe.
        log.clear();
        assert!(!filter.matches_log(&log));

        // Rotation bumps the log generation without changing the origin stamp.
        let rotated = FilterIndex::start(&log, FilterSpec::keyword("error", false, false)).unwrap();
        wait_for(&rotated, Duration::from_secs(5), |filter| {
            !filter.is_building()
        });
        assert!(rotated.matches_log(&log));
        let moved = dir.file("app.log.1");
        fs::rename(&path, &moved).unwrap();
        fs::write(&path, b"info\nerror new\n").unwrap();
        assert!(log.poll());
        assert!(!rotated.matches_log(&log));
    }

    #[test]
    fn paused_filter_does_not_advance() {
        let dir = TempDir::new("pause");
        let path = dir.file("app.log");
        fs::write(&path, b"error one\n").unwrap();
        let log = LogFile::open(&path).unwrap();
        let filter = FilterIndex::start(&log, FilterSpec::keyword("error", false, false)).unwrap();
        wait_for(&filter, Duration::from_secs(5), |filter| {
            !filter.is_building()
        });
        assert_eq!(rows(&filter), vec![0]);

        filter.set_paused(true);
        append(&path, b"error two\n");
        filter.trigger();
        std::thread::sleep(Duration::from_millis(120));
        assert_eq!(rows(&filter), vec![0]);

        filter.set_paused(false);
        wait_for(&filter, Duration::from_secs(5), |filter| {
            rows(filter) == vec![0, 1]
        });
    }

    #[test]
    fn start_rejects_invalid_regex_and_indexing_source() {
        let dir = TempDir::new("errors");
        let path = dir.file("app.log");
        fs::write(&path, b"one\ntwo\n").unwrap();
        let log = LogFile::open(&path).unwrap();
        assert!(FilterIndex::start(&log, FilterSpec::regex("(", false, false)).is_err());

        let lazy = LogFile::open_lazy(&path).unwrap();
        let result = FilterIndex::start(&lazy, FilterSpec::keyword("one", false, false));
        if lazy.is_indexing() {
            assert!(result.is_err());
        }
    }

    #[test]
    fn giant_single_line_filters_stream_and_handle_anchors() {
        let dir = TempDir::new("giant-stream");
        let path = dir.file("giant.log");
        let mut content = String::new();
        content.push_str(&"x".repeat(32_766));
        content.push_str("NEEDLE");
        content.push_str(&"y".repeat(2 * 1024 * 1024 + 1024));
        content.push_str("ERROR\n");
        content.push_str("ERROR\n");
        content.push_str("info\n");
        fs::write(&path, content).unwrap();
        let log = LogFile::open(&path).unwrap();
        assert_eq!(log.line_count(), 3);

        // Keyword needle spans the streaming chunk boundary; a proven match on
        // the giant line stops reading the rest of that record.
        let filter = FilterIndex::start(&log, FilterSpec::keyword("needle", false, false)).unwrap();
        wait_for(&filter, Duration::from_secs(5), |filter| {
            !filter.is_building()
        });
        assert_eq!(rows(&filter), vec![0]);
        assert_eq!(filter.source_lines(), 3);
        assert_eq!(filter.error(), None);

        // Inverted keyword: the matched giant line is skipped early and the next
        // lines resume normally.
        let filter = FilterIndex::start(&log, FilterSpec::keyword("needle", false, true)).unwrap();
        wait_for(&filter, Duration::from_secs(5), |filter| {
            !filter.is_building()
        });
        assert_eq!(rows(&filter), vec![1, 2]);
        assert_eq!(filter.source_lines(), 3);

        // Regex on a multi-chunk line: unanchored and end-anchored matches work;
        // start/end anchors don't falsely match mid-window boundaries.
        let filter = FilterIndex::start(&log, FilterSpec::regex("ERROR$", true, false)).unwrap();
        wait_for(&filter, Duration::from_secs(5), |filter| {
            !filter.is_building()
        });
        assert_eq!(rows(&filter), vec![0, 1]);

        let filter = FilterIndex::start(&log, FilterSpec::regex("^ERROR$", true, false)).unwrap();
        wait_for(&filter, Duration::from_secs(5), |filter| {
            !filter.is_building()
        });
        assert_eq!(rows(&filter), vec![1]);

        let filter = FilterIndex::start(&log, FilterSpec::regex("ERROR", true, false)).unwrap();
        wait_for(&filter, Duration::from_secs(5), |filter| {
            !filter.is_building()
        });
        assert_eq!(rows(&filter), vec![0, 1]);
    }
}
