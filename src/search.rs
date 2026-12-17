//! Find-in-log over a `LogFile`, plus jump-to-line parsing.
//!
//! Contract (do not change without updating `src/app.rs`):
//! - `find_match` scans line by line through `LogFile` without loading whole file.
//! - Forward search starts at `start` (inclusive) and searches up to the last line.
//! - Backward search starts at `start` (inclusive) and searches down to line 0.
//! - The caller handles skipping the current hit and wrapping around.
//! - Empty query text never matches.

use std::ops::Range;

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

/// Number of lines fetched per `LogFile::lines` call while scanning.
const SCAN_WINDOW: usize = 1024;

struct LineMatcher {
    needle: String,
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
        Some(LineMatcher {
            needle,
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
    let mut pos = start;
    while pos < end {
        let count = (end - pos).min(SCAN_WINDOW);
        let lines = log.lines(pos, count);
        if lines.is_empty() {
            break;
        }
        for (offset, line) in lines.iter().enumerate() {
            if matcher.matches(line) {
                return Some(pos + offset);
            }
        }
        pos += lines.len();
    }
    None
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
        SearchDirection::Forward => scan_forward(log, &matcher, start, line_count),
        SearchDirection::Backward => scan_backward(log, &matcher, start),
    }
}

fn scan_forward(
    log: &mut LogFile,
    matcher: &LineMatcher,
    start: usize,
    line_count: usize,
) -> Option<usize> {
    let mut pos = start;
    while pos < line_count {
        let count = (line_count - pos).min(SCAN_WINDOW);
        let lines = log.lines(pos, count);
        if lines.is_empty() {
            break;
        }
        for (offset, line) in lines.iter().enumerate() {
            if matcher.matches(line) {
                return Some(pos + offset);
            }
        }
        pos += lines.len();
    }
    None
}

fn scan_backward(log: &mut LogFile, matcher: &LineMatcher, start: usize) -> Option<usize> {
    let mut end = start + 1;
    while end > 0 {
        let chunk_start = end.saturating_sub(SCAN_WINDOW);
        let lines = log.lines(chunk_start, end - chunk_start);
        if lines.is_empty() {
            break;
        }
        for (offset, line) in lines.iter().enumerate().rev() {
            if matcher.matches(line) {
                return Some(chunk_start + offset);
            }
        }
        end = chunk_start;
    }
    None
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
}
