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

/// Searches `range` (forward, ascending) for the first line containing the query.
pub fn find_in_range(log: &mut LogFile, query: &SearchQuery, range: Range<usize>) -> Option<usize> {
    let _ = (log, query, range);
    todo!()
}

/// Searches from `start` (inclusive) toward the end (forward) or toward line 0
/// (backward). Does not wrap around. Returns the 0-based matching line index.
pub fn find_match(
    log: &mut LogFile,
    query: &SearchQuery,
    start: usize,
    direction: SearchDirection,
) -> Option<usize> {
    let _ = (log, query, start, direction);
    todo!()
}

/// Parses a 1-based line number typed by the user into a 0-based line index.
/// Returns `None` for non-numeric input, 0, or numbers greater than `line_count`.
pub fn parse_line_number(input: &str, line_count: usize) -> Option<usize> {
    let _ = (input, line_count);
    todo!()
}
