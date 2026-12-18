// SPDX-License-Identifier: GPL-3.0-only
//! Find-in-log over a `LogFile`, plus jump-to-line parsing.
//!
//! Contract (do not change without updating `src/app.rs`):
//! - `find_match` scans line by line through `LogFile` without loading whole file.
//! - Forward search starts at `start` (inclusive) and searches up to the last line.
//! - Backward search starts at `start` (inclusive) and searches down to line 0.
//! - The caller handles skipping the current hit and wrapping around.
//! - Empty query text never matches.

use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::thread::JoinHandle;

use crate::engine::LogFile;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchQuery {
    pub text: String,
    /// Case-insensitive when `false`.
    pub match_case: bool,
}

impl SearchQuery {
    pub fn new(text: impl Into<String>) -> SearchQuery {
        SearchQuery {
            text: text.into(),
            match_case: false,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchDirection {
    Forward,
    Backward,
}

/// Number of lines streamed per scan window.
const SCAN_WINDOW: usize = 1024;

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

struct LineMatcher {
    needle: String,
    failure: Vec<usize>,
    case_sensitive: bool,
}

impl LineMatcher {
    fn new(query: &SearchQuery) -> Option<LineMatcher> {
        if query.is_empty() {
            return None;
        }
        let needle = if query.match_case {
            query.text.clone()
        } else {
            query.text.to_lowercase()
        };
        let failure = prefix_table(needle.as_bytes());
        Some(LineMatcher {
            needle,
            failure,
            case_sensitive: query.match_case,
        })
    }

    fn matches(&self, line: &str) -> bool {
        if self.case_sensitive {
            line.contains(self.needle.as_str())
        } else {
            line.to_lowercase().contains(self.needle.as_str())
        }
    }

    /// Feeds one chunk of a long line, returning true as soon as the needle is
    /// found across chunk boundaries (KMP state in `matched`).
    fn feed_stream(&self, matched: &mut usize, text: &str) -> bool {
        let needle = self.needle.as_bytes();
        if self.case_sensitive {
            feed_kmp(needle, &self.failure, matched, text.as_bytes())
        } else {
            let lowered = text.to_lowercase();
            feed_kmp(needle, &self.failure, matched, lowered.as_bytes())
        }
    }
}

struct ChunkLineState {
    line: Option<usize>,
    multi: bool,
    matched: usize,
    hit: bool,
}

impl ChunkLineState {
    fn new() -> Self {
        Self {
            line: None,
            multi: false,
            matched: 0,
            hit: false,
        }
    }
}

/// Feeds one streamed chunk; returns true when the current line is known to
/// match (either on a single-chunk line or as soon as a long line hits).
fn line_chunk_match(
    matcher: &LineMatcher,
    state: &mut ChunkLineState,
    line: usize,
    text: &str,
    is_last: bool,
) -> bool {
    if state.line != Some(line) {
        state.line = Some(line);
        state.multi = false;
        state.matched = 0;
        state.hit = false;
    }
    if !state.multi {
        if is_last {
            state.hit = matcher.matches(text);
            return state.hit;
        }
        state.multi = true;
    }
    if !state.hit {
        state.hit = matcher.feed_stream(&mut state.matched, text);
    }
    state.hit
}

fn is_cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|flag| flag.load(Ordering::Relaxed))
}

/// Scans `[start, end)` forward over streamed chunks, stopping promptly on a
/// hit, cancellation, or read failure. `Err(())` means cancelled.
fn scan_forward_streaming(
    log: &mut LogFile,
    matcher: &LineMatcher,
    start: usize,
    end: usize,
    cancel: Option<&AtomicBool>,
    progress: Option<&AtomicU64>,
) -> Result<Option<usize>, ()> {
    let mut pos = start;
    while pos < end {
        if is_cancelled(cancel) {
            return Err(());
        }
        let count = (end - pos).min(SCAN_WINDOW);
        let mut state = ChunkLineState::new();
        let mut hit = None;
        let mut cancelled = false;
        let result = log.stream_lines(pos, count, |line, text, is_last| {
            if is_cancelled(cancel) {
                cancelled = true;
                return true;
            }
            if line_chunk_match(matcher, &mut state, line, text, is_last) {
                hit = Some(line);
                return true;
            }
            if is_last {
                if let Some(progress) = progress {
                    progress.fetch_add(1, Ordering::Relaxed);
                }
            }
            false
        });
        if result.is_err() {
            break;
        }
        if let Some(hit) = hit {
            return Ok(Some(hit));
        }
        if cancelled || is_cancelled(cancel) {
            return Err(());
        }
        pos += count;
    }
    Ok(None)
}

/// Scans backward from `start` over streamed chunks in ascending windows,
/// returning the highest matching line in the nearest window. `Err(())` means
/// cancelled.
fn scan_backward_streaming(
    log: &mut LogFile,
    matcher: &LineMatcher,
    start: usize,
    cancel: Option<&AtomicBool>,
    progress: Option<&AtomicU64>,
) -> Result<Option<usize>, ()> {
    let mut end = start.saturating_add(1);
    while end > 0 {
        if is_cancelled(cancel) {
            return Err(());
        }
        let chunk_start = end.saturating_sub(SCAN_WINDOW);
        let mut state = ChunkLineState::new();
        let mut last_hit = None;
        let mut cancelled = false;
        let result = log.stream_lines(chunk_start, end - chunk_start, |line, text, is_last| {
            if is_cancelled(cancel) {
                cancelled = true;
                return true;
            }
            if line_chunk_match(matcher, &mut state, line, text, is_last) {
                last_hit = Some(line);
            }
            if is_last {
                if let Some(progress) = progress {
                    progress.fetch_add(1, Ordering::Relaxed);
                }
            }
            false
        });
        if result.is_err() {
            break;
        }
        if cancelled || is_cancelled(cancel) {
            return Err(());
        }
        if let Some(hit) = last_hit {
            return Ok(Some(hit));
        }
        end = chunk_start;
    }
    Ok(None)
}

/// Searches `range` (forward, ascending) for the first line containing the query.
pub fn find_in_range(log: &mut LogFile, query: &SearchQuery, range: Range<usize>) -> Option<usize> {
    let matcher = LineMatcher::new(query)?;
    let line_count = log.line_count();
    let start = range.start;
    let end = range.end.min(line_count);
    if start >= end {
        return None;
    }
    scan_forward_streaming(log, &matcher, start, end, None, None)
        .ok()
        .flatten()
}

/// Searches from `start` (inclusive) toward the end (forward) or toward line 0
/// (backward). Does not wrap around. Returns the 0-based matching line index.
pub fn find_match(
    log: &mut LogFile,
    query: &SearchQuery,
    start: usize,
    direction: SearchDirection,
) -> Option<usize> {
    let matcher = LineMatcher::new(query)?;
    let line_count = log.line_count();
    if start >= line_count {
        return None;
    }
    match direction {
        SearchDirection::Forward => {
            scan_forward_streaming(log, &matcher, start, line_count, None, None)
                .ok()
                .flatten()
        }
        SearchDirection::Backward => scan_backward_streaming(log, &matcher, start, None, None)
            .ok()
            .flatten(),
    }
}

/// Result of a completed background search. `wrapped` is true when the hit came
/// from the wrap-around scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchOutcome {
    pub hit: Option<usize>,
    pub wrapped: bool,
}

/// A search running on a worker thread with cancellation and progress.
///
/// `Drop` cancels the worker and joins it, so dropping the job lets the worker
/// finish at most the chunk it is currently reading.
pub struct SearchJob {
    cancel: Arc<AtomicBool>,
    progress: Arc<AtomicU64>,
    total_lines: usize,
    receiver: Receiver<SearchOutcome>,
    worker: Option<JoinHandle<()>>,
}

impl SearchJob {
    /// Starts searching a snapshot reader for `log`. The scan starts after the
    /// current hit (or at the edge of the file when there is none) and, when
    /// `wrap` is true, wraps once if the primary scan misses, matching the UI's
    /// find-next semantics.
    pub fn start(
        log: &LogFile,
        query: SearchQuery,
        current: Option<usize>,
        line_count: usize,
        direction: SearchDirection,
        wrap: bool,
    ) -> Result<SearchJob, String> {
        let mut reader = log.clone_for_search()?;
        let matcher = LineMatcher::new(&query);
        let current = current.filter(|&hit| hit < line_count);
        let (start, wrapping) = match direction {
            SearchDirection::Forward => match current {
                Some(hit) if hit + 1 < line_count => (hit + 1, false),
                Some(_) => (0, true),
                None => (0, false),
            },
            SearchDirection::Backward => match current {
                Some(hit) if hit > 0 => (hit - 1, false),
                Some(_) => (line_count.saturating_sub(1), true),
                None => (line_count.saturating_sub(1), false),
            },
        };
        // At the edge of the file with wrap off there is nothing left to scan.
        let exhausted = wrapping && !wrap;
        let wrap_possible = wrap && current.is_some() && !wrapping && line_count > 0;
        let primary_lines = if exhausted {
            0
        } else {
            match direction {
                SearchDirection::Forward => line_count.saturating_sub(start),
                SearchDirection::Backward => start.saturating_add(1).min(line_count),
            }
        };
        let total_lines = primary_lines + if wrap_possible { line_count } else { 0 };

        let spec = SearchSpec {
            start,
            line_count,
            direction,
            current,
            wrapping,
            wrap,
            exhausted,
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(AtomicU64::new(0));
        let thread_cancel = Arc::clone(&cancel);
        let thread_progress = Arc::clone(&progress);
        let (sender, receiver) = mpsc::channel::<SearchOutcome>();

        let worker = std::thread::Builder::new()
            .name("quacktail-search".to_owned())
            .spawn(move || {
                let outcome = match matcher {
                    Some(matcher) if spec.line_count > 0 => run_search(
                        &mut reader,
                        &matcher,
                        &spec,
                        &thread_cancel,
                        &thread_progress,
                    ),
                    _ => SearchOutcome {
                        hit: None,
                        wrapped: false,
                    },
                };
                thread_progress.store(total_lines as u64, Ordering::Relaxed);
                let _ = sender.send(outcome);
            })
            .map_err(|err| format!("spawn search worker failed: {err}"))?;

        Ok(SearchJob {
            cancel,
            progress,
            total_lines,
            receiver,
            worker: Some(worker),
        })
    }

    /// Progress in `0.0..=1.0`. Monotonic while running and `1.0` once finished.
    pub fn progress(&self) -> f32 {
        if self.total_lines == 0 {
            return 1.0;
        }
        let scanned = self.progress.load(Ordering::Relaxed) as f32;
        (scanned / self.total_lines as f32).clamp(0.0, 1.0)
    }

    /// Returns the outcome if the worker has finished, without blocking.
    pub fn try_finish(&mut self) -> Option<SearchOutcome> {
        match self.receiver.try_recv() {
            Ok(outcome) => {
                self.progress
                    .store(self.total_lines as u64, Ordering::Relaxed);
                self.join_worker();
                Some(outcome)
            }
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                self.progress
                    .store(self.total_lines as u64, Ordering::Relaxed);
                self.join_worker();
                Some(SearchOutcome {
                    hit: None,
                    wrapped: false,
                })
            }
        }
    }

    /// Asks the worker to stop at the next chunk boundary.
    pub fn cancel(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    fn join_worker(&mut self) {
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for SearchJob {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.join_worker();
    }
}

struct SearchSpec {
    start: usize,
    line_count: usize,
    direction: SearchDirection,
    current: Option<usize>,
    wrapping: bool,
    wrap: bool,
    exhausted: bool,
}

fn run_search(
    reader: &mut LogFile,
    matcher: &LineMatcher,
    spec: &SearchSpec,
    cancel: &AtomicBool,
    progress: &AtomicU64,
) -> SearchOutcome {
    let SearchSpec {
        start,
        line_count,
        direction,
        current,
        wrapping,
        wrap,
        exhausted,
    } = *spec;
    if exhausted || cancel.load(Ordering::Relaxed) {
        return SearchOutcome {
            hit: None,
            wrapped: false,
        };
    }
    let primary = match direction {
        SearchDirection::Forward => {
            scan_forward_job(reader, matcher, start, line_count, cancel, progress)
        }
        SearchDirection::Backward => scan_backward_job(reader, matcher, start, cancel, progress),
    };
    let primary_hit = match primary {
        Ok(hit) => hit,
        Err(()) => {
            return SearchOutcome {
                hit: None,
                wrapped: false,
            }
        }
    };
    let mut wrapped = wrapping;
    let hit = match primary_hit {
        Some(hit) => Some(hit),
        None => {
            if wrap && current.is_some() && !wrapping && line_count > 0 {
                if cancel.load(Ordering::Relaxed) {
                    return SearchOutcome {
                        hit: None,
                        wrapped: false,
                    };
                }
                wrapped = true;
                let wrap_start = match direction {
                    SearchDirection::Forward => 0,
                    SearchDirection::Backward => line_count - 1,
                };
                let scan = match direction {
                    SearchDirection::Forward => {
                        scan_forward_job(reader, matcher, wrap_start, line_count, cancel, progress)
                    }
                    SearchDirection::Backward => {
                        scan_backward_job(reader, matcher, wrap_start, cancel, progress)
                    }
                };
                match scan {
                    Ok(hit) => hit,
                    Err(()) => {
                        return SearchOutcome {
                            hit: None,
                            wrapped: false,
                        }
                    }
                }
            } else {
                None
            }
        }
    };
    SearchOutcome {
        hit,
        wrapped: hit.is_some() && wrapped,
    }
}

fn scan_forward_job(
    log: &mut LogFile,
    matcher: &LineMatcher,
    start: usize,
    line_count: usize,
    cancel: &AtomicBool,
    progress: &AtomicU64,
) -> Result<Option<usize>, ()> {
    scan_forward_streaming(
        log,
        matcher,
        start,
        line_count,
        Some(cancel),
        Some(progress),
    )
}

fn scan_backward_job(
    log: &mut LogFile,
    matcher: &LineMatcher,
    start: usize,
    cancel: &AtomicBool,
    progress: &AtomicU64,
) -> Result<Option<usize>, ()> {
    scan_backward_streaming(log, matcher, start, Some(cancel), Some(progress))
}

/// Parses a 1-based line number typed by the user into a 0-based line index.
/// Returns `None` for non-numeric input, 0, or numbers greater than `line_count`.
pub fn parse_line_number(input: &str, line_count: usize) -> Option<usize> {
    let trimmed = input.trim();
    if trimmed.is_empty() || line_count == 0 {
        return None;
    }
    let number: usize = trimmed.parse().ok()?;
    if number == 0 || number > line_count {
        return None;
    }
    Some(number - 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    struct TempLog {
        dir: PathBuf,
        path: PathBuf,
    }

    impl TempLog {
        fn new(contents: &str) -> TempLog {
            let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "quacktail_search_test_{}_{}",
                std::process::id(),
                id
            ));
            fs::create_dir_all(&dir).expect("create temp dir");
            let path = dir.join("sample.log");
            fs::write(&path, contents).expect("write temp log");
            TempLog { dir, path }
        }

        fn open(&self) -> LogFile {
            LogFile::open(&self.path).expect("open temp log")
        }
    }

    impl Drop for TempLog {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    const SAMPLE: &str = "alpha INFO\nBeta WARN\nERROR gamma\nbeta delta\nALPHA end\n";

    fn query(text: &str, match_case: bool) -> SearchQuery {
        SearchQuery {
            text: text.to_string(),
            match_case,
        }
    }

    #[test]
    fn forward_find_case_sensitive_and_insensitive() {
        let temp = TempLog::new(SAMPLE);
        let mut log = temp.open();
        assert_eq!(
            find_match(&mut log, &query("beta", true), 0, SearchDirection::Forward),
            Some(3)
        );
        assert_eq!(
            find_match(&mut log, &query("beta", false), 0, SearchDirection::Forward),
            Some(1)
        );
        assert_eq!(
            find_match(&mut log, &query("ERROR", true), 0, SearchDirection::Forward),
            Some(2)
        );
        assert_eq!(
            find_match(&mut log, &query("error", true), 0, SearchDirection::Forward),
            None
        );
    }

    #[test]
    fn backward_find_case_sensitive_and_insensitive() {
        let temp = TempLog::new(SAMPLE);
        let mut log = temp.open();
        assert_eq!(
            find_match(&mut log, &query("beta", true), 4, SearchDirection::Backward),
            Some(3)
        );
        assert_eq!(
            find_match(
                &mut log,
                &query("ALPHA", true),
                4,
                SearchDirection::Backward
            ),
            Some(4)
        );
        assert_eq!(
            find_match(
                &mut log,
                &query("alpha", false),
                4,
                SearchDirection::Backward
            ),
            Some(4)
        );
        assert_eq!(
            find_match(
                &mut log,
                &query("alpha", false),
                3,
                SearchDirection::Backward
            ),
            Some(0)
        );
    }

    #[test]
    fn forward_skipping_and_sequential_hits() {
        let temp = TempLog::new(SAMPLE);
        let mut log = temp.open();
        let q = query("alpha", false);
        let first = find_match(&mut log, &q, 0, SearchDirection::Forward);
        assert_eq!(first, Some(0));
        let next = find_match(&mut log, &q, first.unwrap() + 1, SearchDirection::Forward);
        assert_eq!(next, Some(4));
        assert_eq!(
            find_match(&mut log, &q, next.unwrap() + 1, SearchDirection::Forward),
            None
        );
    }

    #[test]
    fn start_is_inclusive_both_directions() {
        let temp = TempLog::new(SAMPLE);
        let mut log = temp.open();
        let q = query("gamma", true);
        assert_eq!(
            find_match(&mut log, &q, 2, SearchDirection::Forward),
            Some(2)
        );
        assert_eq!(
            find_match(&mut log, &q, 2, SearchDirection::Backward),
            Some(2)
        );
    }

    #[test]
    fn backward_skipping_and_boundaries() {
        let temp = TempLog::new(SAMPLE);
        let mut log = temp.open();
        let q = query("alpha", false);
        let first = find_match(&mut log, &q, 4, SearchDirection::Backward);
        assert_eq!(first, Some(4));
        let next = find_match(&mut log, &q, first.unwrap() - 1, SearchDirection::Backward);
        assert_eq!(next, Some(0));
        assert_eq!(
            find_match(
                &mut log,
                &query("alpha", true),
                4,
                SearchDirection::Backward
            ),
            Some(0)
        );
        assert_eq!(
            find_match(
                &mut log,
                &query("ALPHA", true),
                3,
                SearchDirection::Backward
            ),
            None
        );
        assert_eq!(
            find_match(
                &mut log,
                &query("missing", false),
                4,
                SearchDirection::Backward
            ),
            None
        );
        assert_eq!(
            find_match(
                &mut log,
                &query("missing", false),
                0,
                SearchDirection::Forward
            ),
            None
        );
    }

    #[test]
    fn start_out_of_range_returns_none() {
        let temp = TempLog::new(SAMPLE);
        let mut log = temp.open();
        let q = query("alpha", false);
        assert_eq!(find_match(&mut log, &q, 5, SearchDirection::Forward), None);
        assert_eq!(find_match(&mut log, &q, 5, SearchDirection::Backward), None);
        assert_eq!(
            find_match(&mut log, &q, 100, SearchDirection::Forward),
            None
        );
    }

    #[test]
    fn empty_query_never_matches() {
        let temp = TempLog::new(SAMPLE);
        let mut log = temp.open();
        let q = query("", false);
        assert!(q.is_empty());
        assert_eq!(find_match(&mut log, &q, 0, SearchDirection::Forward), None);
        assert_eq!(find_match(&mut log, &q, 4, SearchDirection::Backward), None);
        assert_eq!(find_in_range(&mut log, &q, 0..5), None);
    }

    #[test]
    fn find_in_range_respects_and_clamps_bounds() {
        let temp = TempLog::new(SAMPLE);
        let mut log = temp.open();
        let q = query("ERROR", true);
        assert_eq!(find_in_range(&mut log, &q, 0..5), Some(2));
        assert_eq!(find_in_range(&mut log, &q, 2..3), Some(2));
        assert_eq!(find_in_range(&mut log, &q, 2..100), Some(2));
        assert_eq!(find_in_range(&mut log, &q, 0..2), None);
        assert_eq!(
            find_in_range(&mut log, &q, Range { start: 3, end: 2 }),
            None
        );
        assert_eq!(find_in_range(&mut log, &q, 50..60), None);
        assert_eq!(
            find_in_range(&mut log, &query("ALPHA", false), 3..5),
            Some(4)
        );
    }

    #[test]
    fn forward_and_backward_scan_across_multiple_windows() {
        let mut contents = String::new();
        for i in 0..2500 {
            if i == 1500 {
                contents.push_str("target line\n");
            } else {
                contents.push_str(&format!("filler line {i}\n"));
            }
        }
        let temp = TempLog::new(&contents);
        let mut log = temp.open();
        let q = query("TARGET", false);
        assert_eq!(
            find_match(&mut log, &q, 0, SearchDirection::Forward),
            Some(1500)
        );
        assert_eq!(
            find_match(&mut log, &q, 2499, SearchDirection::Backward),
            Some(1500)
        );
        assert_eq!(find_in_range(&mut log, &q, 0..2500), Some(1500));
        assert_eq!(
            find_match(&mut log, &q, 1501, SearchDirection::Forward),
            None
        );
        assert_eq!(
            find_match(&mut log, &q, 1499, SearchDirection::Backward),
            None
        );
    }

    #[test]
    fn empty_file_has_no_matches() {
        let temp = TempLog::new("");
        let mut log = temp.open();
        let q = query("anything", false);
        assert_eq!(find_match(&mut log, &q, 0, SearchDirection::Forward), None);
        assert_eq!(find_match(&mut log, &q, 0, SearchDirection::Backward), None);
        assert_eq!(find_in_range(&mut log, &q, 0..10), None);
    }

    #[test]
    fn parse_line_number_cases() {
        assert_eq!(parse_line_number("1", 5), Some(0));
        assert_eq!(parse_line_number("5", 5), Some(4));
        assert_eq!(parse_line_number("  3  ", 5), Some(2));
        assert_eq!(parse_line_number("0", 5), None);
        assert_eq!(parse_line_number("6", 5), None);
        assert_eq!(parse_line_number("abc", 5), None);
        assert_eq!(parse_line_number("", 5), None);
        assert_eq!(parse_line_number("   ", 5), None);
        assert_eq!(parse_line_number("-1", 5), None);
        assert_eq!(parse_line_number("1", 0), None);
        assert_eq!(parse_line_number("1.5", 5), None);
    }

    fn finish_job(job: &mut SearchJob) -> SearchOutcome {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(outcome) = job.try_finish() {
                return outcome;
            }
            assert!(
                Instant::now() < deadline,
                "background search did not finish"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn background_search_matches_sync_semantics_and_wraps() {
        let temp = TempLog::new(SAMPLE);
        let log = temp.open();

        let mut job = SearchJob::start(
            &log,
            query("alpha", false),
            None,
            5,
            SearchDirection::Forward,
            true,
        )
        .unwrap();
        assert_eq!(
            finish_job(&mut job),
            SearchOutcome {
                hit: Some(0),
                wrapped: false
            }
        );
        assert_eq!(job.progress(), 1.0);

        // Next from the first hit.
        let mut job = SearchJob::start(
            &log,
            query("alpha", false),
            Some(0),
            5,
            SearchDirection::Forward,
            true,
        )
        .unwrap();
        assert_eq!(
            finish_job(&mut job),
            SearchOutcome {
                hit: Some(4),
                wrapped: false
            }
        );

        // Forward from the last hit wraps to the first.
        let mut job = SearchJob::start(
            &log,
            query("alpha", false),
            Some(4),
            5,
            SearchDirection::Forward,
            true,
        )
        .unwrap();
        assert_eq!(
            finish_job(&mut job),
            SearchOutcome {
                hit: Some(0),
                wrapped: true
            }
        );

        // The primary scan misses after the current hit, then the wrap scan finds it.
        let mut job = SearchJob::start(
            &log,
            query("beta", true),
            Some(3),
            5,
            SearchDirection::Forward,
            true,
        )
        .unwrap();
        assert_eq!(
            finish_job(&mut job),
            SearchOutcome {
                hit: Some(3),
                wrapped: true
            }
        );

        // Backward from the first hit wraps to the last.
        let mut job = SearchJob::start(
            &log,
            query("alpha", false),
            Some(0),
            5,
            SearchDirection::Backward,
            true,
        )
        .unwrap();
        assert_eq!(
            finish_job(&mut job),
            SearchOutcome {
                hit: Some(4),
                wrapped: true
            }
        );

        // Backward with no current hit starts at the last line.
        let mut job = SearchJob::start(
            &log,
            query("alpha", false),
            None,
            5,
            SearchDirection::Backward,
            true,
        )
        .unwrap();
        assert_eq!(
            finish_job(&mut job),
            SearchOutcome {
                hit: Some(4),
                wrapped: false
            }
        );

        let mut job = SearchJob::start(
            &log,
            query("missing", false),
            Some(0),
            5,
            SearchDirection::Forward,
            true,
        )
        .unwrap();
        assert_eq!(
            finish_job(&mut job),
            SearchOutcome {
                hit: None,
                wrapped: false
            }
        );
        assert_eq!(job.progress(), 1.0);

        let mut job = SearchJob::start(
            &log,
            query("", false),
            None,
            5,
            SearchDirection::Forward,
            true,
        )
        .unwrap();
        assert_eq!(
            finish_job(&mut job),
            SearchOutcome {
                hit: None,
                wrapped: false
            }
        );
    }

    #[test]
    fn background_search_without_wrap_stops_at_file_edges() {
        let temp = TempLog::new(SAMPLE);
        let log = temp.open();

        // Forward from the last line with wrap off finds nothing.
        let mut job = SearchJob::start(
            &log,
            query("alpha", false),
            Some(4),
            5,
            SearchDirection::Forward,
            false,
        )
        .unwrap();
        assert_eq!(
            finish_job(&mut job),
            SearchOutcome {
                hit: None,
                wrapped: false
            }
        );
        assert_eq!(job.progress(), 1.0);

        // Backward from the first line with wrap off finds nothing.
        let mut job = SearchJob::start(
            &log,
            query("alpha", false),
            Some(0),
            5,
            SearchDirection::Backward,
            false,
        )
        .unwrap();
        assert_eq!(
            finish_job(&mut job),
            SearchOutcome {
                hit: None,
                wrapped: false
            }
        );

        // A primary miss does not wrap when wrap is off.
        let mut job = SearchJob::start(
            &log,
            query("beta", true),
            Some(3),
            5,
            SearchDirection::Forward,
            false,
        )
        .unwrap();
        assert_eq!(
            finish_job(&mut job),
            SearchOutcome {
                hit: None,
                wrapped: false
            }
        );

        // Primary scans still work in both directions without wrapping.
        let mut job = SearchJob::start(
            &log,
            query("beta", true),
            Some(1),
            5,
            SearchDirection::Forward,
            false,
        )
        .unwrap();
        assert_eq!(
            finish_job(&mut job),
            SearchOutcome {
                hit: Some(3),
                wrapped: false
            }
        );
        let mut job = SearchJob::start(
            &log,
            query("alpha", false),
            Some(4),
            5,
            SearchDirection::Backward,
            false,
        )
        .unwrap();
        assert_eq!(
            finish_job(&mut job),
            SearchOutcome {
                hit: Some(0),
                wrapped: false
            }
        );
    }

    #[test]
    fn background_search_scans_multiple_windows() {
        let mut contents = String::new();
        for i in 0..2500 {
            if i == 1500 {
                contents.push_str("target line\n");
            } else {
                contents.push_str(&format!("filler line {i}\n"));
            }
        }
        let temp = TempLog::new(&contents);
        let log = temp.open();
        let q = query("TARGET", false);

        let mut job =
            SearchJob::start(&log, q.clone(), None, 2500, SearchDirection::Forward, true).unwrap();
        assert_eq!(
            finish_job(&mut job),
            SearchOutcome {
                hit: Some(1500),
                wrapped: false
            }
        );
        assert_eq!(job.progress(), 1.0);

        let mut job =
            SearchJob::start(&log, q.clone(), None, 2500, SearchDirection::Backward, true).unwrap();
        assert_eq!(
            finish_job(&mut job),
            SearchOutcome {
                hit: Some(1500),
                wrapped: false
            }
        );

        // Starting just after the only match scans to the end and wraps back to it.
        let mut job =
            SearchJob::start(&log, q, Some(1500), 2500, SearchDirection::Forward, true).unwrap();
        assert_eq!(
            finish_job(&mut job),
            SearchOutcome {
                hit: Some(1500),
                wrapped: true
            }
        );
    }

    #[test]
    fn background_search_cancel_is_prompt_and_joins_worker() {
        let mut contents = String::new();
        for i in 0..200_000 {
            contents.push_str(&format!("filler line {i}\n"));
        }
        let temp = TempLog::new(&contents);
        let log = temp.open();
        let line_count = log.line_count();
        let q = query("missing-needle", false);

        // Cancel while the scan is in flight; the job must finish promptly with no hit.
        let mut job = SearchJob::start(
            &log,
            q.clone(),
            None,
            line_count,
            SearchDirection::Forward,
            true,
        )
        .unwrap();
        let wait_started = Instant::now();
        while job.progress() == 0.0 && wait_started.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(1));
        }
        job.cancel();
        let cancel_at = Instant::now();
        let outcome = finish_job(&mut job);
        assert!(
            cancel_at.elapsed() < Duration::from_secs(2),
            "cancelled search took {:?}",
            cancel_at.elapsed()
        );
        assert_eq!(
            outcome,
            SearchOutcome {
                hit: None,
                wrapped: false
            }
        );
        assert!(job.worker.is_none());

        // Dropping a job cancels and joins the worker before returning.
        let mut job =
            SearchJob::start(&log, q, None, line_count, SearchDirection::Forward, true).unwrap();
        let progress = job.progress.clone();
        let total = job.total_lines as u64;
        job.cancel();
        let drop_at = Instant::now();
        drop(job);
        assert!(
            drop_at.elapsed() < Duration::from_secs(2),
            "dropping a cancelled search took {:?}",
            drop_at.elapsed()
        );
        assert_eq!(progress.load(Ordering::Relaxed), total);
    }

    #[test]
    fn giant_single_line_search_streams_and_cancels() {
        let mut contents = String::new();
        contents.push_str(&"x".repeat(32_766));
        contents.push_str("NEEDLE");
        contents.push_str(&"y".repeat(2 * 1024 * 1024 + 1024));
        contents.push_str("\ntail line\n");
        let temp = TempLog::new(&contents);
        let mut log = temp.open();
        assert_eq!(log.line_count(), 2);

        // The needle spans the 32 KiB streaming chunk boundary inside a >2 MiB
        // single line; both directions must find it without full-line reads.
        assert_eq!(
            find_match(
                &mut log,
                &query("needle", false),
                0,
                SearchDirection::Forward
            ),
            Some(0)
        );
        assert_eq!(
            find_match(
                &mut log,
                &query("NEEDLE", true),
                1,
                SearchDirection::Backward
            ),
            Some(0)
        );
        assert_eq!(
            find_match(&mut log, &query("tail", true), 0, SearchDirection::Forward),
            Some(1)
        );
        assert_eq!(
            find_in_range(&mut log, &query("missing", false), 0..2),
            None
        );

        // Cancelling/dropping a job scanning a giant record joins promptly.
        let line_count = log.line_count();
        let mut job = SearchJob::start(
            &log,
            query("missing", false),
            None,
            line_count,
            SearchDirection::Forward,
            true,
        )
        .unwrap();
        let cancel_at = Instant::now();
        job.cancel();
        let outcome = finish_job(&mut job);
        assert_eq!(
            outcome,
            SearchOutcome {
                hit: None,
                wrapped: false
            }
        );
        assert!(
            cancel_at.elapsed() < Duration::from_secs(1),
            "cancelled giant-line search took {:?}",
            cancel_at.elapsed()
        );

        let job = SearchJob::start(
            &log,
            query("missing", false),
            None,
            line_count,
            SearchDirection::Forward,
            true,
        )
        .unwrap();
        let drop_at = Instant::now();
        drop(job);
        assert!(
            drop_at.elapsed() < Duration::from_secs(1),
            "dropping giant-line search took {:?}",
            drop_at.elapsed()
        );
    }
}
