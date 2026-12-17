//! Tail engine: sparse line index + lazy line loading, follow, rotation/truncation
//! reload, gzip snapshots and encoding detection.
//!
//! Contract (do not change without updating `src/app.rs`):
//! - `LogFile::open` never keeps file contents in memory. For plain files it builds a
//!   sparse checkpoint index (one byte offset per `CHECKPOINT_INTERVAL` lines) while
//!   streaming through the file, and reads line text lazily on demand with a small
//!   block cache.
//! - A line ends at `\n`. One trailing `\r` before the `\n` is stripped. A non-empty
//!   trailing segment without a final newline counts as a line. An empty file has 0 lines.
//! - `poll()` picks up appended data (including a growing, not-yet-terminated last
//!   line) and reloads on truncation or replacement/rotation. It returns `true` when
//!   the caller's view may have changed.
//! - `.gz` files are read-only snapshots: decompressed and indexed as lines, and
//!   reloaded when the archive changes.

pub mod encoding;

use std::path::{Path, PathBuf};

/// Lines between two sparse index checkpoints.
pub const CHECKPOINT_INTERVAL: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncodingKind {
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
    Windows1252,
}

impl EncodingKind {
    pub fn label(self) -> &'static str {
        match self {
            EncodingKind::Utf8 => "UTF-8",
            EncodingKind::Utf8Bom => "UTF-8 BOM",
            EncodingKind::Utf16Le => "UTF-16 LE",
            EncodingKind::Utf16Be => "UTF-16 BE",
            EncodingKind::Windows1252 => "Windows-1252",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileStatus {
    pub path: PathBuf,
    pub encoding: EncodingKind,
    /// Number of lines currently indexed.
    pub line_count: usize,
    /// On-disk size (compressed size for `.gz`).
    pub size_bytes: u64,
    pub is_gzip: bool,
    /// Last open/read error, if the file is currently unavailable. Old content is kept.
    pub error: Option<String>,
}

pub struct LogFile {
    _private: (),
}

impl LogFile {
    /// Opens a plain or `.gz` log file. Builds the sparse line index without keeping
    /// the file contents in memory.
    pub fn open(path: &Path) -> Result<LogFile, String> {
        let _ = path;
        todo!()
    }

    /// Cheap status snapshot for the status bar.
    pub fn status(&self) -> FileStatus {
        todo!()
    }

    /// Total number of indexed lines.
    pub fn line_count(&self) -> usize {
        todo!()
    }

    /// Returns decoded line `index` (0-based, terminator stripped), or `None` when out of range.
    pub fn line(&mut self, index: usize) -> Option<String> {
        let _ = index;
        todo!()
    }

    /// Returns up to `count` consecutive lines starting at `start`. Lines past the end
    /// are omitted. Uses the block cache; cheap for windows inside the same block.
    pub fn lines(&mut self, start: usize, count: usize) -> Vec<String> {
        let _ = (start, count);
        todo!()
    }

    /// Polls for appended data, truncation, replacement/rotation, and missing files.
    /// Returns `true` when the view may have changed (new/updated lines, reload,
    /// recovered or newly lost file). Cheap when nothing changed.
    pub fn poll(&mut self) -> bool {
        todo!()
    }

    /// Forces a full reload (re-detect encoding, re-index, re-read line count).
    pub fn reload(&mut self) {
        todo!()
    }
}
