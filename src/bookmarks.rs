// SPDX-License-Identifier: GPL-3.0-only
//! Per-tab bookmarks for log lines (C# `TailForm._bookmarks`).
//!
//! Bookmarks are line indices kept across follow appends and cleared whenever
//! the file is reloaded (rotation, Reopen, Clear).

use std::collections::BTreeSet;

use crate::config::{BookmarkColors, HexColor};
use crate::highlight::Rgb;

/// C# `TailForm` defaults: `Color.Yellow` text on `Color.Green` background.
pub const DEFAULT_BOOKMARK_TEXT: Rgb = [255, 255, 0];
pub const DEFAULT_BOOKMARK_BACKGROUND: Rgb = [0, 128, 0];

/// Resolved colours for bookmarked lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BookmarkStyle {
    pub text: Rgb,
    pub background: Rgb,
}

impl BookmarkStyle {
    /// Uses `BookmarkColors` from the view config, falling back to the C#
    /// yellow-on-green defaults for unset fields.
    pub fn from_config(colors: &BookmarkColors) -> Self {
        Self {
            text: colors
                .text
                .map(HexColor::rgb)
                .unwrap_or(DEFAULT_BOOKMARK_TEXT),
            background: colors
                .background
                .map(HexColor::rgb)
                .unwrap_or(DEFAULT_BOOKMARK_BACKGROUND),
        }
    }
}

/// Sorted set of bookmarked line indices (0-based).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Bookmarks {
    rows: BTreeSet<usize>,
}

impl Bookmarks {
    pub fn contains(&self, row: usize) -> bool {
        self.rows.contains(&row)
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        self.rows.iter().copied()
    }

    /// Adds or removes `row`; returns `true` when the row is now bookmarked.
    pub fn toggle(&mut self, row: usize) -> bool {
        if self.rows.remove(&row) {
            false
        } else {
            self.rows.insert(row);
            true
        }
    }

    pub fn add(&mut self, row: usize) {
        self.rows.insert(row);
    }

    pub fn remove(&mut self, row: usize) -> bool {
        self.rows.remove(&row)
    }

    pub fn clear(&mut self) {
        self.rows.clear();
    }

    /// Next bookmark after `after` (or the first with no focus), wrapping to
    /// the first bookmark when nothing follows.
    pub fn next(&self, after: Option<usize>) -> Option<usize> {
        if self.rows.is_empty() {
            return None;
        }
        let first = self.rows.first().copied();
        match after {
            Some(row) => {
                let after_row = row
                    .checked_add(1)
                    .and_then(|start| self.rows.range(start..).next().copied());
                after_row.or(first)
            }
            None => first,
        }
    }

    /// Previous bookmark before `after` (or the last with no focus), wrapping
    /// to the last bookmark when nothing precedes.
    pub fn previous(&self, after: Option<usize>) -> Option<usize> {
        if self.rows.is_empty() {
            return None;
        }
        let last = self.rows.last().copied();
        match after {
            Some(row) => self.rows.range(..row).next_back().copied().or(last),
            None => last,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_adds_and_removes_rows() {
        let mut bookmarks = Bookmarks::default();
        assert!(!bookmarks.contains(3));
        assert!(bookmarks.toggle(3));
        assert!(bookmarks.contains(3));
        assert_eq!(bookmarks.len(), 1);
        assert!(bookmarks.toggle(7));
        assert_eq!(bookmarks.iter().collect::<Vec<_>>(), vec![3, 7]);
        assert!(!bookmarks.toggle(3));
        assert!(!bookmarks.contains(3));
        bookmarks.clear();
        assert!(bookmarks.is_empty());
    }

    #[test]
    fn next_and_previous_wrap_around() {
        let mut bookmarks = Bookmarks::default();
        assert_eq!(bookmarks.next(None), None);
        assert_eq!(bookmarks.previous(None), None);
        for row in [10, 3, 20] {
            bookmarks.add(row);
        }
        assert_eq!(bookmarks.next(None), Some(3));
        assert_eq!(bookmarks.next(Some(0)), Some(3));
        assert_eq!(bookmarks.next(Some(3)), Some(10));
        assert_eq!(bookmarks.next(Some(15)), Some(20));
        assert_eq!(bookmarks.next(Some(20)), Some(3)); // wraps
        assert_eq!(bookmarks.previous(None), Some(20));
        assert_eq!(bookmarks.previous(Some(25)), Some(20));
        assert_eq!(bookmarks.previous(Some(20)), Some(10));
        assert_eq!(bookmarks.previous(Some(4)), Some(3));
        assert_eq!(bookmarks.previous(Some(3)), Some(20)); // wraps
        assert_eq!(bookmarks.previous(Some(0)), Some(20));
    }

    #[test]
    fn single_bookmark_wraps_to_itself() {
        let mut bookmarks = Bookmarks::default();
        bookmarks.add(5);
        assert_eq!(bookmarks.next(Some(5)), Some(5));
        assert_eq!(bookmarks.previous(Some(5)), Some(5));
    }

    #[test]
    fn style_uses_config_or_csharp_defaults() {
        let defaults = BookmarkStyle::from_config(&BookmarkColors::default());
        assert_eq!(defaults.text, [255, 255, 0]);
        assert_eq!(defaults.background, [0, 128, 0]);

        let colors = BookmarkColors {
            text: Some(HexColor::new([1, 2, 3])),
            background: Some(HexColor::new([4, 5, 6])),
        };
        let style = BookmarkStyle::from_config(&colors);
        assert_eq!(style.text, [1, 2, 3]);
        assert_eq!(style.background, [4, 5, 6]);
    }
}
