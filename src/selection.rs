// SPDX-License-Identifier: GPL-3.0-only
//! Log-view text selection and copy formatting.
//!
//! A selection is either a range of whole lines (click / Shift+click /
//! Shift+arrows / Ctrl+A) or a word inside one line (double-click). A word
//! selection takes priority when copying.
//!
//! Copied lines are joined with CRLF on Windows (C# `AppendLine`) and LF
//! elsewhere; a word copy has no line terminator.

use std::ops::{Range, RangeInclusive};

/// Maximum number of lines copied in one operation. Larger selections copy
/// this prefix and report that they were capped.
pub const MAX_COPY_LINES: usize = 100_000;
/// Maximum number of text bytes (excluding separators) copied in one operation.
pub const MAX_COPY_BYTES: usize = 64 * 1024 * 1024;

/// Separator inserted between copied lines (CRLF on Windows).
pub const LINE_SEPARATOR: &str = if cfg!(windows) { "\r\n" } else { "\n" };

/// A word selected inside one line, as byte offsets into the line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WordSelection {
    pub row: usize,
    pub range: Range<usize>,
}

/// Line/word selection state for one log view.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Selection {
    anchor: Option<usize>,
    focus: Option<usize>,
    word: Option<WordSelection>,
}

impl Selection {
    pub fn anchor(&self) -> Option<usize> {
        self.anchor
    }

    pub fn focus(&self) -> Option<usize> {
        self.focus
    }

    pub fn word(&self) -> Option<&WordSelection> {
        self.word.as_ref()
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Whether anything (a word or line range) is selected.
    pub fn has_content(&self) -> bool {
        self.word.is_some() || self.line_range().is_some()
    }

    /// Line that currently has the selection focus (word row or line focus).
    pub fn focus_row(&self) -> Option<usize> {
        self.word.as_ref().map(|word| word.row).or(self.focus)
    }

    /// Selects one line (plain click) or extends the anchored range to `row`
    /// (Shift+click).
    pub fn click(&mut self, row: usize, shift: bool) {
        self.word = None;
        if !shift || self.anchor.is_none() {
            self.anchor = Some(row);
        }
        self.focus = Some(row);
    }

    /// Extends (or establishes) the line selection to `row`.
    pub fn extend_to(&mut self, row: usize) {
        self.word = None;
        if self.anchor.is_none() {
            self.anchor = Some(row);
        }
        self.focus = Some(row);
    }

    /// Selects a word inside `row` and drops the whole-line range.
    pub fn click_word(&mut self, row: usize, range: Range<usize>) {
        self.anchor = Some(row);
        self.focus = Some(row);
        self.word = Some(WordSelection { row, range });
    }

    /// Selects all lines; an empty view clears the selection.
    pub fn select_all(&mut self, line_count: usize) {
        self.word = None;
        if line_count == 0 {
            self.anchor = None;
            self.focus = None;
            return;
        }
        self.anchor = Some(0);
        self.focus = Some(line_count - 1);
    }

    /// Inclusive selected line range in ascending order. `None` while a word
    /// selection is active (the whole line is not selected then).
    pub fn line_range(&self) -> Option<RangeInclusive<usize>> {
        if self.word.is_some() {
            return None;
        }
        let (Some(anchor), Some(focus)) = (self.anchor, self.focus) else {
            return None;
        };
        Some(anchor.min(focus)..=anchor.max(focus))
    }

    pub fn is_row_selected(&self, row: usize) -> bool {
        self.line_range().is_some_and(|range| range.contains(&row))
    }

    /// Drops a stale selection after a reload (indices no longer refer to the
    /// same content).
    pub fn retain_in(&mut self, line_count: usize) {
        if line_count == 0 {
            self.clear();
            return;
        }
        let last = line_count - 1;
        if let Some(word) = &self.word {
            if word.row >= line_count {
                self.clear();
                return;
            }
        }
        match (&mut self.anchor, &mut self.focus) {
            (Some(anchor), Some(focus)) => {
                *anchor = (*anchor).min(last);
                *focus = (*focus).min(last);
            }
            _ => self.clear(),
        }
    }
}

/// Result of copying a selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyResult {
    pub text: String,
    /// Number of lines (or 1 word) actually copied.
    pub lines: usize,
    /// True when the selection exceeded the line/byte cap.
    pub capped: bool,
    /// Total number of lines the selection covered before capping.
    pub total_lines: usize,
}

/// Copies `line[start..end]` for a word selection; `None` when the range is
/// empty or out of bounds.
pub fn copy_word_text(line: &str, word: &WordSelection) -> Option<String> {
    let end = word.range.end.min(line.len());
    let start = word.range.start.min(end);
    if start >= end || !line.is_char_boundary(start) || !line.is_char_boundary(end) {
        return None;
    }
    Some(line[start..end].to_owned())
}

/// Copies lines `start..line_count` fetched in chunks with `lines_at`, capping
/// at `max_lines` lines and `max_bytes` text bytes.
pub fn copy_lines(
    start: usize,
    line_count: usize,
    separator: &str,
    max_lines: usize,
    max_bytes: usize,
    mut lines_at: impl FnMut(usize, usize) -> Vec<String>,
) -> CopyResult {
    const CHUNK: usize = 1024;
    let available = line_count.saturating_sub(start);
    let cap_lines = available.min(max_lines);
    let mut text = String::new();
    let mut copied = 0usize;
    let mut stop = false;
    while copied < cap_lines && !stop {
        let take = (cap_lines - copied).min(CHUNK);
        let chunk = lines_at(start + copied, take);
        if chunk.is_empty() {
            break;
        }
        for line in chunk {
            if copied >= cap_lines {
                stop = true;
                break;
            }
            let add = if copied == 0 {
                line.len()
            } else {
                separator.len() + line.len()
            };
            if text.len() + add > max_bytes {
                stop = true;
                break;
            }
            if copied > 0 {
                text.push_str(separator);
            }
            text.push_str(&line);
            copied += 1;
        }
    }
    CopyResult {
        text,
        lines: copied,
        capped: copied < available,
        total_lines: available,
    }
}

/// Returns the byte range of the word (letters, digits, underscore) at
/// `char_index` in `line`, matching C# `TailForm.GetWordAt`.
pub fn word_at_char(line: &str, char_index: usize) -> Option<Range<usize>> {
    let (byte_index, ch) = line.char_indices().nth(char_index)?;
    if !is_word_char(ch) {
        return None;
    }
    let mut start = byte_index;
    for (index, c) in line[..byte_index].char_indices().rev() {
        if is_word_char(c) {
            start = index;
        } else {
            break;
        }
    }
    let after = byte_index + ch.len_utf8();
    let mut end = after;
    for (index, c) in line[after..].char_indices() {
        if is_word_char(c) {
            end = after + index + c.len_utf8();
        } else {
            break;
        }
    }
    Some(start..end)
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn click_shift_click_and_extension_normalize_range() {
        let mut selection = Selection::default();
        assert!(!selection.has_content());

        selection.click(5, false);
        assert_eq!(selection.line_range(), Some(5..=5));
        assert_eq!(selection.focus_row(), Some(5));
        assert!(selection.is_row_selected(5));

        selection.click(2, true);
        assert_eq!(selection.anchor(), Some(5));
        assert_eq!(selection.focus(), Some(2));
        assert_eq!(selection.line_range(), Some(2..=5));

        selection.extend_to(7);
        assert_eq!(selection.line_range(), Some(5..=7));

        selection.click(9, false);
        assert_eq!(selection.line_range(), Some(9..=9));

        selection.clear();
        assert!(!selection.has_content());
        assert_eq!(selection.line_range(), None);
    }

    #[test]
    fn shift_click_without_anchor_selects_that_line() {
        let mut selection = Selection::default();
        selection.click(4, true);
        assert_eq!(selection.line_range(), Some(4..=4));
    }

    #[test]
    fn select_all_and_clear_for_empty() {
        let mut selection = Selection::default();
        selection.select_all(10);
        assert_eq!(selection.line_range(), Some(0..=9));
        selection.select_all(0);
        assert!(!selection.has_content());
        assert_eq!(selection.line_range(), None);
    }

    #[test]
    fn word_selection_replaces_line_range_and_focus_row() {
        let mut selection = Selection::default();
        selection.select_all(10);
        selection.click_word(3, 2..6);
        assert_eq!(selection.line_range(), None);
        assert_eq!(selection.focus_row(), Some(3));
        assert!(selection.has_content());
        assert_eq!(selection.word().map(|w| w.range.clone()), Some(2..6));

        // Any line selection clears the word.
        selection.click(3, false);
        assert!(selection.word().is_none());
        assert_eq!(selection.line_range(), Some(3..=3));
    }

    #[test]
    fn retain_in_clamps_out_of_range_selection() {
        let mut selection = Selection::default();
        selection.click(2, false);
        selection.extend_to(8);
        selection.retain_in(5);
        assert_eq!(selection.line_range(), Some(2..=4));
        selection.retain_in(2);
        assert_eq!(selection.line_range(), Some(1..=1));
        selection.retain_in(0);
        assert!(!selection.has_content());
    }

    #[test]
    fn word_at_char_matches_csharp_rules() {
        // char indices: 0 r, 1 e, 2 q, 3 space, 4 i, 5 d, 6 '=', 7 '4', 8 '2',
        // 9 ',', 10 space, 11 c, 12 a, 13 f, 14 é, 15 '_', 16 x, 17 '!'
        let line = "req id=42, café_x!";
        assert_eq!(&line[word_at_char(line, 2).unwrap()], "req");
        assert_eq!(&line[word_at_char(line, 4).unwrap()], "id");
        assert_eq!(&line[word_at_char(line, 5).unwrap()], "id");
        assert_eq!(&line[word_at_char(line, 7).unwrap()], "42");
        assert_eq!(&line[word_at_char(line, 8).unwrap()], "42");
        assert_eq!(word_at_char(line, 6), None); // '='
        assert_eq!(word_at_char(line, 10), None); // space
        assert_eq!(&line[word_at_char(line, 12).unwrap()], "café_x");
        assert_eq!(word_at_char(line, 999), None);
        // Multi-byte offsets stay on char boundaries.
        for index in [11, 13, 14, 16] {
            let range = word_at_char(line, index).unwrap();
            assert_eq!(&line[range], "café_x");
        }
    }

    #[test]
    fn copy_word_returns_exact_text() {
        let word = WordSelection {
            row: 1,
            range: 2..6,
        };
        assert_eq!(copy_word_text("abcdef", &word).as_deref(), Some("cdef"));
        let bad = WordSelection {
            row: 1,
            range: 99..120,
        };
        assert_eq!(copy_word_text("abcdef", &bad), None);
        let empty = WordSelection {
            row: 1,
            range: 2..2,
        };
        assert_eq!(copy_word_text("abcdef", &empty), None);
        // Rejects ranges that split a multi-byte character.
        let mid = WordSelection {
            row: 0,
            range: 0..2,
        };
        assert_eq!(copy_word_text("€x", &mid), None);
    }

    #[test]
    fn copy_lines_joins_with_separator_and_caps() {
        let lines: Vec<String> = (0..5).map(|i| format!("line {i}")).collect();
        let mut fetched = Vec::new();
        let result = copy_lines(1, 5, "\r\n", 100, 1024, |start, count| {
            fetched.push((start, count));
            lines[start..start + count].to_vec()
        });
        assert_eq!(result.text, "line 1\r\nline 2\r\nline 3\r\nline 4");
        assert_eq!(result.lines, 4);
        assert_eq!(result.total_lines, 4);
        assert!(!result.capped);

        // Line cap reports the full selection size.
        let result = copy_lines(0, 5, "\n", 2, 1024, |start, count| {
            lines[start..start + count].to_vec()
        });
        assert_eq!(result.text, "line 0\nline 1");
        assert_eq!(result.lines, 2);
        assert_eq!(result.total_lines, 5);
        assert!(result.capped);

        // Byte cap stops before exceeding the budget.
        let result = copy_lines(0, 5, "\n", 100, 15, |start, count| {
            lines[start..start + count].to_vec()
        });
        assert_eq!(result.text, "line 0\nline 1");
        assert_eq!(result.lines, 2);
        assert!(result.capped);
    }

    #[test]
    fn line_separator_is_crlf_only_on_windows() {
        assert_eq!(LINE_SEPARATOR, if cfg!(windows) { "\r\n" } else { "\n" });
    }
}
