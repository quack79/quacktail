// SPDX-License-Identifier: GPL-3.0-only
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
pub mod watch;
pub mod wildcard;

use std::fs::{self, File};
use std::io::{self, Read};
#[cfg(not(any(unix, windows)))]
use std::io::{Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use flate2::read::GzDecoder;
use same_file::Handle;

/// Lines between two sparse index checkpoints.
pub const CHECKPOINT_INTERVAL: usize = 1024;

/// Maximum byte span between two checkpoints. A checkpoint is also recorded
/// after any line that spans more than this many bytes, which keeps line
/// loading bounded by bytes even for giant single-line logs.
const MAX_CHECKPOINT_BYTES: u64 = 1024 * 1024;

/// Plain blocks larger than this are streamed line by line instead of being
/// decoded and cached as a whole (a giant line still gets its own block).
const MAX_CACHEABLE_BLOCK_BYTES: u64 = 2 * MAX_CHECKPOINT_BYTES;

/// Maximum original bytes returned per line by [`LogFile::display_lines`] and
/// [`LogFile::display_line`] (a trailing ellipsis marks truncation).
pub const DISPLAY_LINE_MAX_BYTES: usize = 16 * 1024;

/// Maximum decoded bytes delivered per chunk by [`LogFile::stream_lines`].
pub const STREAM_CHUNK_BYTES: usize = 64 * 1024;

/// Maximum number of decoded line blocks kept in memory for plain files.
const MAX_CACHED_BLOCKS: usize = 2;

/// Bytes read from the end of a file to build the initial tail preview.
const TAIL_PREVIEW_BYTES: usize = 256 * 1024;

/// Maximum number of tail preview lines served while lazy indexing is running.
const TAIL_PREVIEW_LINES: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncodingKind {
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
    Windows1252,
    Ascii,
}

impl EncodingKind {
    pub fn label(self) -> &'static str {
        match self {
            EncodingKind::Utf8 => "UTF-8",
            EncodingKind::Utf8Bom => "UTF-8 BOM",
            EncodingKind::Utf16Le => "UTF-16 LE",
            EncodingKind::Utf16Be => "UTF-16 BE",
            EncodingKind::Windows1252 => "Windows-1252 (ANSI)",
            EncodingKind::Ascii => "ASCII",
        }
    }

    /// Parses a display label or common C#/aliases back to an encoding kind.
    /// `Auto`/`Default` and unknown labels return `None`.
    pub fn from_label(label: &str) -> Option<Self> {
        match label.trim().to_ascii_uppercase().as_str() {
            "UTF8" | "UTF-8" => Some(EncodingKind::Utf8),
            "UTF8 BOM" | "UTF-8 BOM" | "UTF-8 WITH BOM" => Some(EncodingKind::Utf8Bom),
            "UNICODE" | "UNICODE (UTF16 LE)" | "UTF16" | "UTF-16" | "UTF-16 LE" | "UTF16LE"
            | "UTF-16LE" => Some(EncodingKind::Utf16Le),
            "UNICODE (UTF16 BE)" | "BIGENDIANUNICODE" | "UTF16BE" | "UTF-16BE" | "UTF-16 BE" => {
                Some(EncodingKind::Utf16Be)
            }
            "WINDOWS-1252"
            | "WINDOWS-1252 (ANSI)"
            | "WINDOWS1252"
            | "1252"
            | "ANSI"
            | "DEFAULT" => Some(EncodingKind::Windows1252),
            "ASCII" => Some(EncodingKind::Ascii),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FileStatus {
    pub path: PathBuf,
    pub encoding: EncodingKind,
    /// Number of lines currently indexed.
    pub line_count: usize,
    /// On-disk size (compressed size for `.gz`).
    pub size_bytes: u64,
    pub is_gzip: bool,
    /// Whether the background initial index is still being built.
    pub indexing: bool,
    /// Progress of the background initial index in `0.0..=1.0` (1.0 when idle).
    pub index_progress: f32,
    /// Last open/read error, if the file is currently unavailable. Old content is kept.
    pub error: Option<String>,
    /// Wildcard monitor with no matching file yet (or all matching files gone).
    pub waiting_for_files: bool,
}

pub struct LogFile {
    path: PathBuf,
    /// Original wildcard pattern when this is a wildcard monitor (`path` is then
    /// the current matched file, or the pattern while waiting for files).
    wildcard_pattern: Option<PathBuf>,
    encoding: EncodingKind,
    /// User-selected encoding override; `None` means auto-detect on open/reload.
    forced_encoding: Option<EncodingKind>,
    file: Option<File>,
    identity: Option<Handle>,
    error: Option<String>,
    content: Content,
    /// Incremented each time the content is reloaded from disk (rotation,
    /// truncation, replacement, recovery, wildcard switch).
    reloads: u64,
    /// Number of indexed lines hidden from the view by Clear.
    display_base: usize,
    /// Clear was requested while the initial background index was running.
    clear_pending: bool,
    /// Throttles directory rescans while a wildcard target is being indexed.
    wildcard_last_check: Instant,
}

enum Content {
    Plain(Plain),
    Gzip(Gzip),
    Loading(Loading),
    Waiting,
}

struct Plain {
    /// Sparse line-start checkpoints: every `CHECKPOINT_INTERVAL`-th line plus
    /// byte-bounded checkpoints (line 0 first).
    checkpoints: Vec<Checkpoint>,
    line_count: usize,
    /// Number of bytes of the current file reflected in the index.
    indexed_len: u64,
    /// Whether the last indexed line currently lacks a terminating newline.
    unterminated_last: bool,
    /// Raw-byte samples across the indexed region, used to notice in-place
    /// rewrites that keep or grow the file length.
    fingerprint: ContentFingerprint,
    /// Modification time of the indexed revision, used to notice same-size
    /// rewrites even when the changed bytes are outside the fingerprint samples.
    modified: Option<SystemTime>,
    cache: BlockCache,
}

/// A line-start checkpoint: zero-based line index and absolute byte offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Checkpoint {
    line: usize,
    offset: u64,
}

/// Bytes sampled at each fingerprint offset.
const FINGERPRINT_BYTES: u64 = 64;

/// Raw-byte samples spread across the indexed region (start, thirds, tail).
/// Checking several regions catches prefix rewrites that keep the tail intact.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct ContentFingerprint {
    samples: Vec<(u64, Vec<u8>)>,
}

impl ContentFingerprint {
    fn read(file: &File, end: u64) -> std::io::Result<Self> {
        if end == 0 {
            return Ok(Self::default());
        }
        let len = end.min(FINGERPRINT_BYTES);
        let span = end - len;
        let mut offsets = vec![0, span / 3, (span / 3) * 2, span];
        offsets.sort_unstable();
        offsets.dedup();
        let mut samples = Vec::with_capacity(offsets.len());
        for offset in offsets {
            let mut bytes = vec![0u8; len as usize];
            read_exact_at(file, offset, &mut bytes)?;
            samples.push((offset, bytes));
        }
        Ok(Self { samples })
    }

    fn matches(&self, file: &File, end: u64) -> std::io::Result<bool> {
        if self.samples.is_empty() {
            return Ok(true);
        }
        let mut bytes = Vec::new();
        for (offset, expected) in &self.samples {
            let len = expected.len() as u64;
            if offset.saturating_add(len) > end || end < len {
                return Ok(false);
            }
            bytes.resize(expected.len(), 0);
            read_exact_at(file, *offset, &mut bytes)?;
            if bytes != *expected {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

/// Reads exactly `buf.len()` bytes at `offset` without changing the shared
/// seek position (multiple cloned readers can share one open file description).
pub(crate) fn read_exact_at(file: &File, offset: u64, buf: &mut [u8]) -> io::Result<()> {
    let mut filled = 0;
    while filled < buf.len() {
        let read = read_some_at(file, offset + filled as u64, &mut buf[filled..])?;
        if read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "failed to fill whole buffer",
            ));
        }
        filled += read;
    }
    Ok(())
}

/// Reads up to `buf.len()` bytes at `offset` without moving the file pointer.
pub(crate) fn read_some_at(file: &File, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
    if buf.is_empty() {
        return Ok(0);
    }
    platform_read_at(file, buf, offset)
}

#[cfg(unix)]
fn platform_read_at(file: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    use std::os::unix::fs::FileExt;
    file.read_at(buf, offset)
}

#[cfg(windows)]
fn platform_read_at(file: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    use std::os::windows::fs::FileExt;
    file.seek_read(buf, offset)
}

#[cfg(not(any(unix, windows)))]
fn platform_read_at(file: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    let mut clone = file.try_clone()?;
    clone.seek(SeekFrom::Start(offset))?;
    clone.read(buf)
}

struct Gzip {
    /// Decompressed lines, kept as a read-only snapshot (documented limitation).
    lines: Vec<String>,
    disk_len: u64,
    mtime: Option<SystemTime>,
}

type IndexOutcome = (Vec<Checkpoint>, usize, bool, u64);
type IndexMessage = Result<IndexOutcome, String>;

struct Loading {
    /// Last decoded lines of the file, served while the index is built.
    tail_lines: Vec<String>,
    /// Current known file length (including appended bytes seen by `poll`).
    file_len: u64,
    /// Length covered by the initial background index pass.
    target_len: u64,
    /// Absolute byte offset scanned so far by the indexer thread.
    progress: Arc<AtomicU64>,
    /// Last progress value reported by `poll`.
    scanned_len: u64,
    receiver: mpsc::Receiver<IndexMessage>,
    failed: bool,
}

struct Loaded {
    encoding: EncodingKind,
    file: File,
    identity: Handle,
    content: Content,
}

#[derive(Default)]
struct BlockCache {
    blocks: Vec<CachedBlock>,
}

struct CachedBlock {
    block: usize,
    lines: Vec<String>,
}

impl BlockCache {
    fn clear(&mut self) {
        self.blocks.clear();
    }

    fn get(&self, block: usize) -> Option<&[String]> {
        self.blocks
            .iter()
            .find(|cached| cached.block == block)
            .map(|cached| cached.lines.as_slice())
    }

    fn insert(&mut self, block: usize, lines: Vec<String>) {
        if self.blocks.iter().any(|cached| cached.block == block) {
            return;
        }
        if self.blocks.len() >= MAX_CACHED_BLOCKS {
            self.blocks.remove(0);
        }
        self.blocks.push(CachedBlock { block, lines });
    }
}

enum PollAction {
    None,
    Reload,
    Extend(u64),
}

impl LogFile {
    /// Opens a plain or `.gz` log file. Builds the sparse line index without keeping
    /// the file contents in memory.
    pub fn open(path: &Path) -> Result<LogFile, String> {
        Self::open_with_encoding(path, None)
    }

    /// Opens a plain or `.gz` log file with an optional encoding override
    /// (`None` auto-detects). Builds the sparse line index without keeping the
    /// file contents in memory.
    pub fn open_with_encoding(
        path: &Path,
        encoding: Option<EncodingKind>,
    ) -> Result<LogFile, String> {
        if wildcard::has_wildcard(path) {
            return Self::open_wildcard(path, encoding, false);
        }
        let loaded = load_path(path, encoding)?;
        Ok(Self::from_loaded(path, loaded, encoding))
    }

    /// Opens a plain log file immediately with a tail preview and builds its sparse
    /// index on a background thread. `.gz` files are loaded synchronously as snapshots.
    pub fn open_lazy(path: &Path) -> Result<LogFile, String> {
        Self::open_lazy_with_encoding(path, None)
    }

    /// Like [`Self::open_lazy`], with an optional encoding override.
    pub fn open_lazy_with_encoding(
        path: &Path,
        encoding: Option<EncodingKind>,
    ) -> Result<LogFile, String> {
        if wildcard::has_wildcard(path) {
            return Self::open_wildcard(path, encoding, true);
        }
        let loaded = load_path_lazy(path, encoding)?;
        Ok(Self::from_loaded(path, loaded, encoding))
    }

    fn open_wildcard(
        pattern: &Path,
        encoding: Option<EncodingKind>,
        lazy: bool,
    ) -> Result<LogFile, String> {
        match wildcard::newest_match(pattern)? {
            Some(path) => {
                let loaded = if lazy {
                    load_path_lazy(&path, encoding)?
                } else {
                    load_path(&path, encoding)?
                };
                let mut log = Self::from_loaded(&path, loaded, encoding);
                log.wildcard_pattern = Some(pattern.to_path_buf());
                Ok(log)
            }
            None => Ok(Self::waiting(pattern, encoding)),
        }
    }

    fn waiting(pattern: &Path, forced_encoding: Option<EncodingKind>) -> LogFile {
        LogFile {
            path: pattern.to_path_buf(),
            wildcard_pattern: Some(pattern.to_path_buf()),
            encoding: forced_encoding.unwrap_or(EncodingKind::Utf8),
            forced_encoding,
            file: None,
            identity: None,
            error: None,
            content: Content::Waiting,
            reloads: 0,
            display_base: 0,
            clear_pending: false,
            wildcard_last_check: Instant::now(),
        }
    }

    fn from_loaded(path: &Path, loaded: Loaded, forced_encoding: Option<EncodingKind>) -> LogFile {
        LogFile {
            path: path.to_path_buf(),
            wildcard_pattern: None,
            encoding: loaded.encoding,
            forced_encoding,
            file: Some(loaded.file),
            identity: Some(loaded.identity),
            error: None,
            content: loaded.content,
            reloads: 0,
            display_base: 0,
            clear_pending: false,
            wildcard_last_check: Instant::now(),
        }
    }

    /// Original wildcard pattern when this is a wildcard monitor.
    pub fn wildcard_pattern(&self) -> Option<&Path> {
        self.wildcard_pattern.as_deref()
    }

    /// Current matched file path, or `None` while waiting for a wildcard match.
    pub fn current_file(&self) -> Option<&Path> {
        if matches!(self.content, Content::Waiting) {
            None
        } else {
            Some(&self.path)
        }
    }

    /// Whether this wildcard monitor currently has no matching file.
    pub fn is_waiting_for_files(&self) -> bool {
        matches!(self.content, Content::Waiting)
    }

    /// The user-selected encoding override, or `None` when auto-detecting.
    pub fn forced_encoding(&self) -> Option<EncodingKind> {
        self.forced_encoding
    }

    /// Changes the encoding override and reloads the file. If the reload fails
    /// the previous content is kept and the error is exposed via [`Self::status`].
    pub fn set_encoding(&mut self, encoding: Option<EncodingKind>) {
        self.forced_encoding = encoding;
        self.reload();
    }

    /// Counter bumped whenever the file is reloaded from disk. Watchers can use
    /// it to re-arm after rotation/replacement.
    pub fn reload_generation(&self) -> u64 {
        self.reloads
    }

    /// Number of indexed lines hidden from the view by [`Self::clear`]; visible
    /// line numbers continue from here.
    pub fn display_base(&self) -> usize {
        self.display_base
    }

    /// Hides the lines currently in the view without rescanning or discarding
    /// the index (C# `TailForm.clearLogToolStripMenuItem_Click`). Lines appended
    /// afterwards appear with continuing line numbers; a reload resets the
    /// offset.
    pub fn clear(&mut self) {
        self.display_base = self.raw_line_count();
        self.clear_pending = matches!(self.content, Content::Loading(_));
    }

    /// Returns an independent reader over the content currently indexed by this
    /// `LogFile`, without rebuilding the index or blocking on file I/O. Used by
    /// background search workers so the UI thread keeps its own reader.
    pub fn clone_for_search(&self) -> Result<LogFile, String> {
        if matches!(self.content, Content::Loading(_)) {
            return Err("still indexing".to_owned());
        }
        let Some(source_file) = &self.file else {
            return Err("no matching file".to_owned());
        };
        let file = source_file
            .try_clone()
            .map_err(|err| format!("clone {} failed: {err}", self.path.display()))?;
        let identity = Handle::from_file(
            file.try_clone()
                .map_err(|err| format!("clone {} failed: {err}", self.path.display()))?,
        )
        .map_err(|err| format!("identity {} failed: {err}", self.path.display()))?;
        let content = match &self.content {
            Content::Plain(plain) => Content::Plain(Plain {
                checkpoints: plain.checkpoints.clone(),
                line_count: plain.line_count,
                indexed_len: plain.indexed_len,
                unterminated_last: plain.unterminated_last,
                fingerprint: plain.fingerprint.clone(),
                modified: plain.modified,
                cache: BlockCache::default(),
            }),
            Content::Gzip(gzip) => Content::Gzip(Gzip {
                lines: gzip.lines.clone(),
                disk_len: gzip.disk_len,
                mtime: gzip.mtime,
            }),
            Content::Loading(_) | Content::Waiting => return Err("no matching file".to_owned()),
        };
        Ok(LogFile {
            path: self.path.clone(),
            wildcard_pattern: self.wildcard_pattern.clone(),
            encoding: self.encoding,
            forced_encoding: self.forced_encoding,
            file: Some(file),
            identity: Some(identity),
            error: None,
            content,
            reloads: 0,
            display_base: self.display_base,
            clear_pending: self.clear_pending,
            wildcard_last_check: Instant::now(),
        })
    }

    /// Cheap status snapshot for the status bar.
    pub fn status(&self) -> FileStatus {
        let (size_bytes, is_gzip) = match &self.content {
            Content::Plain(plain) => (plain.indexed_len, false),
            Content::Gzip(gzip) => (gzip.disk_len, true),
            Content::Loading(loading) => (loading.file_len, false),
            Content::Waiting => (0, false),
        };
        let line_count = self.line_count();
        FileStatus {
            path: self.path.clone(),
            encoding: self.encoding,
            line_count,
            size_bytes,
            is_gzip,
            indexing: self.is_indexing(),
            index_progress: self.index_progress(),
            error: self.error.clone(),
            waiting_for_files: matches!(self.content, Content::Waiting),
        }
    }

    fn raw_line_count(&self) -> usize {
        match &self.content {
            Content::Plain(plain) => plain.line_count,
            Content::Gzip(gzip) => gzip.lines.len(),
            Content::Loading(loading) => loading.tail_lines.len(),
            Content::Waiting => 0,
        }
    }

    /// Total number of lines visible in the view (indexed lines minus any
    /// hidden by [`Self::clear`]).
    pub fn line_count(&self) -> usize {
        if self.clear_pending && matches!(self.content, Content::Loading(_)) {
            return 0;
        }
        self.raw_line_count().saturating_sub(self.display_base)
    }

    /// Whether the initial background index is still being built.
    pub fn is_indexing(&self) -> bool {
        matches!(&self.content, Content::Loading(loading) if !loading.failed)
    }

    /// Progress of the initial background index in `0.0..=1.0`; 1.0 when not indexing.
    pub fn index_progress(&self) -> f32 {
        match &self.content {
            Content::Loading(loading) if !loading.failed => {
                if loading.target_len == 0 {
                    1.0
                } else {
                    let scanned = loading.progress.load(Ordering::Relaxed) as f32;
                    (scanned / loading.target_len as f32).clamp(0.0, 1.0)
                }
            }
            _ => 1.0,
        }
    }

    /// Returns decoded line `index` (0-based, terminator stripped), or `None` when out of range.
    pub fn line(&mut self, index: usize) -> Option<String> {
        self.line_with_cap(index, None)
    }

    /// Like [`Self::line`], but long lines are capped at
    /// [`DISPLAY_LINE_MAX_BYTES`] (with a trailing ellipsis) so painting a log
    /// with a huge single line does not read or allocate the complete line.
    pub fn display_line(&mut self, index: usize) -> Option<String> {
        self.line_with_cap(index, Some(DISPLAY_LINE_MAX_BYTES))
    }

    fn line_with_cap(&mut self, index: usize, cap: Option<usize>) -> Option<String> {
        if index >= self.line_count() {
            return None;
        }
        let absolute = self.display_base.saturating_add(index);
        match &mut self.content {
            Content::Gzip(gzip) => gzip.lines.get(absolute).map(|line| clip_line(line, cap)),
            Content::Loading(loading) => loading
                .tail_lines
                .get(absolute)
                .map(|line| clip_line(line, cap)),
            Content::Waiting => None,
            Content::Plain(plain) => {
                if absolute >= plain.line_count {
                    return None;
                }
                let kind = self.encoding;
                let file = self.file.as_ref()?;
                match plain.read_lines_range(file, kind, absolute, absolute + 1, cap) {
                    Ok(mut lines) => lines.pop(),
                    Err(err) => {
                        self.error = Some(err);
                        None
                    }
                }
            }
        }
    }

    /// Returns up to `count` consecutive lines starting at `start`. Lines past the end
    /// are omitted. Uses the block cache; cheap for windows inside the same block.
    pub fn lines(&mut self, start: usize, count: usize) -> Vec<String> {
        self.lines_with_cap(start, count, None)
    }

    /// Like [`Self::lines`], but each returned line is capped at
    /// [`DISPLAY_LINE_MAX_BYTES`] original bytes (with a trailing ellipsis when
    /// truncated). Intended for painting rows; search, filtering and copy use
    /// [`Self::lines`] for complete line text.
    pub fn display_lines(&mut self, start: usize, count: usize) -> Vec<String> {
        self.lines_with_cap(start, count, Some(DISPLAY_LINE_MAX_BYTES))
    }

    fn lines_with_cap(&mut self, start: usize, count: usize, cap: Option<usize>) -> Vec<String> {
        if count == 0 {
            return Vec::new();
        }
        let visible = self.line_count();
        if start >= visible {
            return Vec::new();
        }
        let end_visible = start.saturating_add(count).min(visible);
        let absolute_start = self.display_base.saturating_add(start);
        let absolute_end = self.display_base.saturating_add(end_visible);
        match &mut self.content {
            Content::Gzip(gzip) => {
                if absolute_start >= gzip.lines.len() {
                    return Vec::new();
                }
                let end = absolute_end.min(gzip.lines.len());
                match cap {
                    Some(cap) => gzip.lines[absolute_start..end]
                        .iter()
                        .map(|line| clip_line(line, Some(cap)))
                        .collect(),
                    None => gzip.lines[absolute_start..end].to_vec(),
                }
            }
            Content::Loading(loading) => {
                if absolute_start >= loading.tail_lines.len() {
                    return Vec::new();
                }
                let end = absolute_end.min(loading.tail_lines.len());
                match cap {
                    Some(cap) => loading.tail_lines[absolute_start..end]
                        .iter()
                        .map(|line| clip_line(line, Some(cap)))
                        .collect(),
                    None => loading.tail_lines[absolute_start..end].to_vec(),
                }
            }
            Content::Waiting => Vec::new(),
            Content::Plain(plain) => {
                if absolute_start >= plain.line_count {
                    return Vec::new();
                }
                let Some(file) = self.file.as_ref() else {
                    return Vec::new();
                };
                let end = absolute_end.min(plain.line_count);
                let kind = self.encoding;
                match plain.read_lines_range(file, kind, absolute_start, end, cap) {
                    Ok(lines) => lines,
                    Err(err) => {
                        self.error = Some(err);
                        Vec::new()
                    }
                }
            }
        }
    }

    /// Streams visible lines `[start, start + count)` in order, calling
    /// `visit(line_index, text, is_last)` with bounded UTF-8 text chunks of each
    /// line. A line ends with a call where `is_last` is true; that final chunk
    /// may be empty for an empty line or when the line ended exactly on a chunk
    /// boundary. Giant single records are decoded incrementally in bounded
    /// chunks instead of allocating the whole line, and returning `true` from
    /// `visit` stops before reading more of the file. Returns `Ok(true)` when
    /// all requested lines were visited, `Ok(false)` when stopped early, or
    /// `Err` after a read error (also recorded in [`Self::status`]).
    pub fn stream_lines<F>(
        &mut self,
        start: usize,
        count: usize,
        mut visit: F,
    ) -> Result<bool, String>
    where
        F: FnMut(usize, &str, bool) -> bool,
    {
        if count == 0 {
            return Ok(true);
        }
        let visible = self.line_count();
        if start >= visible {
            return Ok(true);
        }
        let end_visible = start.saturating_add(count).min(visible);
        let absolute_start = self.display_base.saturating_add(start);
        let absolute_end = self.display_base.saturating_add(end_visible);
        let absolute_count = absolute_end - absolute_start;
        let result: Result<bool, String> = match &mut self.content {
            Content::Gzip(gzip) => {
                if absolute_start >= gzip.lines.len() {
                    Ok(true)
                } else {
                    let end = absolute_start
                        .saturating_add(absolute_count)
                        .min(gzip.lines.len());
                    let mut stopped = false;
                    for (offset, line) in gzip.lines[absolute_start..end].iter().enumerate() {
                        if emit_text_chunks(start + offset, line, &mut visit) {
                            stopped = true;
                            break;
                        }
                    }
                    Ok(!stopped)
                }
            }
            Content::Loading(loading) => {
                if absolute_start >= loading.tail_lines.len() {
                    Ok(true)
                } else {
                    let end = absolute_start
                        .saturating_add(absolute_count)
                        .min(loading.tail_lines.len());
                    let mut stopped = false;
                    for (offset, line) in loading.tail_lines[absolute_start..end].iter().enumerate()
                    {
                        if emit_text_chunks(start + offset, line, &mut visit) {
                            stopped = true;
                            break;
                        }
                    }
                    Ok(!stopped)
                }
            }
            Content::Waiting => Ok(true),
            Content::Plain(plain) => {
                if absolute_start >= plain.line_count {
                    Ok(true)
                } else {
                    let Some(file) = self.file.as_ref() else {
                        return Ok(true);
                    };
                    let end = absolute_end.min(plain.line_count);
                    let kind = self.encoding;
                    let mut index = absolute_start;
                    let mut stopped = false;
                    let mut error: Option<String> = None;
                    while index < end && !stopped {
                        let Some((block, checkpoint, end_offset, end_line)) =
                            plain.block_for(index)
                        else {
                            break;
                        };
                        let span = end_offset.saturating_sub(checkpoint.offset);
                        if span <= MAX_CACHEABLE_BLOCK_BYTES {
                            if plain.cache.get(block).is_none() {
                                match plain.read_block(file, kind, block, checkpoint, end_offset) {
                                    Ok(lines) => plain.cache.insert(block, lines),
                                    Err(err) => {
                                        error = Some(err);
                                        break;
                                    }
                                }
                            }
                            let Some(block_lines) = plain.cache.get(block) else {
                                break;
                            };
                            let local = index.saturating_sub(checkpoint.line);
                            if local >= block_lines.len() {
                                break;
                            }
                            let take = (end - index).min(block_lines.len() - local);
                            for offset in 0..take {
                                let absolute = index + offset;
                                let visible_index = start + (absolute - absolute_start);
                                if emit_text_chunks(
                                    visible_index,
                                    &block_lines[local + offset],
                                    &mut visit,
                                ) {
                                    stopped = true;
                                    break;
                                }
                            }
                            index += take;
                        } else {
                            let local_start = index.saturating_sub(checkpoint.line);
                            let local_end = end.min(end_line).saturating_sub(checkpoint.line);
                            let take = local_end.saturating_sub(local_start);
                            if take == 0 {
                                break;
                            }
                            let mut visible_cursor = start + (index - absolute_start);
                            let mut emitted = 0usize;
                            let mut inner_stopped = false;
                            let stream = encoding::stream_range_lines(
                                file,
                                kind,
                                checkpoint.offset,
                                end_offset,
                                local_start,
                                take,
                                |text, is_last| {
                                    if text.is_empty() {
                                        if !is_last {
                                            return true;
                                        }
                                        let stop = visit(visible_cursor, "", true);
                                        visible_cursor += 1;
                                        emitted += 1;
                                        if stop {
                                            inner_stopped = true;
                                            return false;
                                        }
                                        return true;
                                    }
                                    let mut pos = 0usize;
                                    while pos < text.len() {
                                        let mut cut = (pos + STREAM_CHUNK_BYTES).min(text.len());
                                        while cut < text.len() && !text.is_char_boundary(cut) {
                                            cut -= 1;
                                        }
                                        if cut == pos {
                                            cut = text[pos..]
                                                .char_indices()
                                                .nth(1)
                                                .map_or(text.len(), |(offset, _)| pos + offset);
                                        }
                                        let piece_is_last = is_last && cut == text.len();
                                        let stop =
                                            visit(visible_cursor, &text[pos..cut], piece_is_last);
                                        if piece_is_last {
                                            visible_cursor += 1;
                                            emitted += 1;
                                        }
                                        if stop {
                                            inner_stopped = true;
                                            return false;
                                        }
                                        pos = cut;
                                    }
                                    true
                                },
                            );
                            match stream {
                                Ok(_) => {
                                    if inner_stopped {
                                        stopped = true;
                                        break;
                                    }
                                    index += emitted;
                                    if emitted < take {
                                        break;
                                    }
                                }
                                Err(err) => {
                                    error = Some(format!("read failed: {err}"));
                                    break;
                                }
                            }
                        }
                    }
                    match error {
                        Some(err) => Err(err),
                        None => Ok(!stopped),
                    }
                }
            }
        };
        match result {
            Ok(complete) => Ok(complete),
            Err(err) => {
                self.error = Some(err.clone());
                Err(err)
            }
        }
    }

    /// Polls for appended data, truncation, replacement/rotation, missing files,
    /// and (for wildcard monitors) the newest matching file. Returns `true` when
    /// the view may have changed. Cheap when nothing changed.
    pub fn poll(&mut self) -> bool {
        if self.wildcard_pattern.is_some() {
            return self.poll_wildcard();
        }
        self.poll_file()
    }

    fn poll_wildcard(&mut self) -> bool {
        let Some(pattern) = self.wildcard_pattern.clone() else {
            return self.poll_file();
        };
        if matches!(&self.content, Content::Loading(_)) {
            let now = Instant::now();
            if now.saturating_duration_since(self.wildcard_last_check) < Duration::from_millis(250)
            {
                return self.poll_file();
            }
            self.wildcard_last_check = now;
        }
        let resolved = match wildcard::newest_match(&pattern) {
            Ok(resolved) => resolved,
            Err(err) => {
                let changed = self.error.as_deref() != Some(err.as_str());
                self.error = Some(err);
                return changed;
            }
        };
        match resolved {
            Some(path) => {
                if matches!(&self.content, Content::Waiting) || path != self.path {
                    match load_path_lazy(&path, self.forced_encoding) {
                        Ok(loaded) => {
                            self.path = path;
                            self.apply_loaded(loaded);
                            return true;
                        }
                        Err(err) => {
                            let changed = self.error.as_deref() != Some(err.as_str());
                            self.error = Some(err);
                            return changed;
                        }
                    }
                }
                self.poll_file()
            }
            None => {
                if matches!(&self.content, Content::Waiting) {
                    let changed = self.error.is_some();
                    self.error = None;
                    return changed;
                }
                self.enter_waiting(&pattern);
                true
            }
        }
    }

    fn enter_waiting(&mut self, pattern: &Path) {
        self.path = pattern.to_path_buf();
        self.file = None;
        self.identity = None;
        self.error = None;
        self.encoding = self.forced_encoding.unwrap_or(EncodingKind::Utf8);
        self.content = Content::Waiting;
        self.display_base = 0;
        self.clear_pending = false;
        self.reloads = self.reloads.wrapping_add(1);
    }

    fn poll_file(&mut self) -> bool {
        if matches!(&self.content, Content::Loading(_)) {
            return self.poll_loading();
        }
        if matches!(&self.content, Content::Waiting) {
            return false;
        }

        let metadata = match fs::metadata(&self.path) {
            Ok(metadata) => metadata,
            Err(err) => {
                let message = format!("{}: {}", self.path.display(), err);
                let changed = self.error.as_deref() != Some(message.as_str());
                self.error = Some(message);
                return changed;
            }
        };

        // The file was previously missing or a reload failed: recover by reloading.
        if self.error.is_some() {
            return self.try_reload_and_report();
        }

        let path_handle = match Handle::from_path(&self.path) {
            Ok(handle) => handle,
            Err(err) => {
                self.error = Some(format!("{}: {}", self.path.display(), err));
                return true;
            }
        };
        let Some(current_identity) = &self.identity else {
            return false;
        };
        if path_handle != *current_identity {
            return self.try_reload_and_report();
        }

        let len = metadata.len();
        let modified = metadata.modified().ok();
        let kind = self.encoding;
        let Some(file) = self.file.as_ref() else {
            return false;
        };
        let action = match &self.content {
            Content::Plain(plain) => {
                if len < plain.indexed_len
                    || (len > plain.indexed_len
                        && encoding::is_utf16(kind)
                        && !plain.indexed_len.is_multiple_of(2))
                {
                    PollAction::Reload
                } else if len == plain.indexed_len && modified != plain.modified {
                    // Same-size rewrite: the modification timestamp changed, so
                    // even a rewrite outside the sampled regions is reloaded.
                    PollAction::Reload
                } else {
                    let rewritten = match plain.fingerprint.matches(file, plain.indexed_len) {
                        Ok(same) => !same,
                        Err(_) => true,
                    };
                    if rewritten {
                        PollAction::Reload
                    } else if len > plain.indexed_len {
                        PollAction::Extend(len)
                    } else {
                        PollAction::None
                    }
                }
            }
            Content::Gzip(gzip) => {
                if len != gzip.disk_len || modified != gzip.mtime {
                    PollAction::Reload
                } else {
                    PollAction::None
                }
            }
            Content::Loading(_) | Content::Waiting => PollAction::None,
        };

        match action {
            PollAction::None => false,
            PollAction::Reload => self.try_reload_and_report(),
            PollAction::Extend(new_len) => {
                let result = match &mut self.content {
                    Content::Plain(plain) => plain.extend(file, kind, new_len, modified),
                    Content::Gzip(_) | Content::Loading(_) | Content::Waiting => Ok(()),
                };
                match result {
                    Ok(()) => true,
                    Err(err) => {
                        let changed = self.error.as_deref() != Some(err.as_str());
                        self.error = Some(err);
                        changed
                    }
                }
            }
        }
    }

    fn poll_loading(&mut self) -> bool {
        let metadata = match fs::metadata(&self.path) {
            Ok(metadata) => metadata,
            Err(err) => {
                let message = format!("{}: {}", self.path.display(), err);
                let changed = self.error.as_deref() != Some(message.as_str());
                self.error = Some(message);
                return changed;
            }
        };

        let failed = match &self.content {
            Content::Loading(loading) => loading.failed,
            _ => return false,
        };

        // File reappeared after having been missing; start a fresh lazy load.
        if self.error.is_some() && !failed {
            return self.start_lazy_reload_and_report();
        }

        let path_handle = match Handle::from_path(&self.path) {
            Ok(handle) => handle,
            Err(err) => {
                let message = format!("{}: {}", self.path.display(), err);
                let changed = self.error.as_deref() != Some(message.as_str());
                self.error = Some(message);
                return changed;
            }
        };
        let Some(current_identity) = &self.identity else {
            return false;
        };
        if path_handle != *current_identity {
            return self.start_lazy_reload_and_report();
        }

        let len = metadata.len();
        let file_len = match &self.content {
            Content::Loading(loading) => loading.file_len,
            _ => return false,
        };
        if len < file_len {
            return self.start_lazy_reload_and_report();
        }

        let mut changed = false;
        if len > file_len {
            let kind = self.encoding;
            let Some(file) = self.file.as_mut() else {
                return false;
            };
            let preview = match read_tail_preview(file, kind, len) {
                Ok(lines) => lines,
                Err(err) => {
                    let message = format!("read {} failed: {err}", self.path.display());
                    let changed = self.error.as_deref() != Some(message.as_str());
                    self.error = Some(message);
                    return changed;
                }
            };
            if let Content::Loading(loading) = &mut self.content {
                loading.file_len = len;
                if loading.tail_lines != preview {
                    loading.tail_lines = preview;
                    changed = true;
                }
            }
        }

        if let Content::Loading(loading) = &mut self.content {
            let scanned = loading.progress.load(Ordering::Relaxed);
            if scanned != loading.scanned_len {
                loading.scanned_len = scanned;
                changed = true;
            }
        }

        let modified = metadata.modified().ok();
        let result = match &mut self.content {
            Content::Loading(loading) if !loading.failed => match loading.receiver.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Disconnected) => {
                    Some(Err("background indexer stopped unexpectedly".to_owned()))
                }
                Err(TryRecvError::Empty) => None,
            },
            _ => None,
        };

        if let Some(result) = result {
            match result {
                Ok((checkpoints, line_count, unterminated_last, bytes_covered)) => {
                    let kind = self.encoding;
                    let Some(file) = self.file.as_ref() else {
                        return false;
                    };
                    let mut plain = Plain {
                        checkpoints,
                        line_count,
                        indexed_len: bytes_covered,
                        unterminated_last,
                        fingerprint: ContentFingerprint::read(file, bytes_covered)
                            .unwrap_or_default(),
                        modified: (len == bytes_covered).then_some(modified).flatten(),
                        cache: BlockCache::default(),
                    };
                    if len > bytes_covered {
                        if encoding::is_utf16(kind) && !bytes_covered.is_multiple_of(2) {
                            return self.start_lazy_reload_and_report();
                        }
                        if let Err(err) = plain.extend(file, kind, len, modified) {
                            if self.clear_pending {
                                self.display_base = plain.line_count;
                                self.clear_pending = false;
                            }
                            self.content = Content::Plain(plain);
                            self.error = Some(err);
                            return true;
                        }
                    }
                    if self.clear_pending {
                        self.display_base = plain.line_count;
                        self.clear_pending = false;
                    }
                    self.content = Content::Plain(plain);
                    self.error = None;
                    return true;
                }
                Err(err) => {
                    if let Content::Loading(loading) = &mut self.content {
                        loading.failed = true;
                    }
                    self.error = Some(err);
                    return true;
                }
            }
        }

        changed
    }

    /// Forces a fresh lazy reload (re-detect encoding unless one is forced, new
    /// preview, background re-index).
    pub fn reload(&mut self) {
        if let Some(pattern) = self.wildcard_pattern.clone() {
            self.reload_wildcard(&pattern);
            return;
        }
        match load_path_lazy(&self.path, self.forced_encoding) {
            Ok(loaded) => self.apply_loaded(loaded),
            Err(err) => self.error = Some(err),
        }
    }

    fn reload_wildcard(&mut self, pattern: &Path) {
        match wildcard::newest_match(pattern) {
            Ok(Some(path)) => match load_path_lazy(&path, self.forced_encoding) {
                Ok(loaded) => {
                    self.path = path;
                    self.apply_loaded(loaded);
                }
                Err(err) => self.error = Some(err),
            },
            Ok(None) => self.enter_waiting(pattern),
            Err(err) => self.error = Some(err),
        }
    }

    fn apply_loaded(&mut self, loaded: Loaded) {
        self.encoding = loaded.encoding;
        self.file = Some(loaded.file);
        self.identity = Some(loaded.identity);
        self.content = loaded.content;
        self.error = None;
        self.display_base = 0;
        self.clear_pending = false;
        self.reloads = self.reloads.wrapping_add(1);
    }

    fn try_reload_and_report(&mut self) -> bool {
        let previous_error = self.error.clone();
        match load_path_lazy(&self.path, self.forced_encoding) {
            Ok(loaded) => {
                self.apply_loaded(loaded);
                true
            }
            Err(err) => {
                self.error = Some(err);
                previous_error != self.error
            }
        }
    }

    fn start_lazy_reload_and_report(&mut self) -> bool {
        let previous_error = self.error.clone();
        match load_path_lazy(&self.path, self.forced_encoding) {
            Ok(loaded) => {
                self.apply_loaded(loaded);
                true
            }
            Err(err) => {
                self.error = Some(err);
                previous_error != self.error
            }
        }
    }
}

impl Plain {
    /// Finds the checkpoint interval containing `line`.
    /// Returns `(index, start_checkpoint, end_offset, end_line)`.
    fn block_for(&self, line: usize) -> Option<(usize, Checkpoint, u64, usize)> {
        if line >= self.line_count || self.checkpoints.is_empty() {
            return None;
        }
        let index = self
            .checkpoints
            .partition_point(|checkpoint| checkpoint.line <= line)
            .checked_sub(1)?;
        let start = self.checkpoints[index];
        let (end_offset, end_line) = self
            .checkpoints
            .get(index + 1)
            .map_or((self.indexed_len, self.line_count), |next| {
                (next.offset, next.line)
            });
        Some((index, start, end_offset, end_line))
    }

    fn read_block(
        &self,
        file: &File,
        kind: EncodingKind,
        block: usize,
        start: Checkpoint,
        end_offset: u64,
    ) -> Result<Vec<String>, String> {
        if end_offset < start.offset {
            return Err(format!(
                "invalid block range {}..{end_offset}",
                start.offset
            ));
        }
        let span = end_offset - start.offset;
        if span > MAX_CACHEABLE_BLOCK_BYTES {
            return Err(format!("block {block} is too large to cache"));
        }
        let len = usize::try_from(span).map_err(|_| "block too large to decode".to_owned())?;
        let mut buffer = vec![0u8; len];
        read_exact_at(file, start.offset, &mut buffer)
            .map_err(|err| format!("read failed: {err}"))?;
        Ok(encoding::decode_lines(&buffer, kind))
    }

    /// Reads file lines `[start, end)` (absolute 0-based), capping each line to
    /// `cap` original bytes when given. Normal blocks are decoded once into the
    /// block cache; oversized blocks (a very long record) are streamed in
    /// bounded chunks without allocating the whole block.
    fn read_lines_range(
        &mut self,
        file: &File,
        kind: EncodingKind,
        start: usize,
        end: usize,
        cap: Option<usize>,
    ) -> Result<Vec<String>, String> {
        let mut result = Vec::with_capacity(end.saturating_sub(start));
        let mut index = start;
        while index < end {
            let Some((block, checkpoint, end_offset, end_line)) = self.block_for(index) else {
                break;
            };
            let span = end_offset.saturating_sub(checkpoint.offset);
            if span <= MAX_CACHEABLE_BLOCK_BYTES {
                if self.cache.get(block).is_none() {
                    let lines = self.read_block(file, kind, block, checkpoint, end_offset)?;
                    self.cache.insert(block, lines);
                }
                let Some(block_lines) = self.cache.get(block) else {
                    break;
                };
                let local = index.saturating_sub(checkpoint.line);
                if local >= block_lines.len() {
                    break;
                }
                let take = (end - index).min(block_lines.len() - local);
                match cap {
                    Some(cap) => result.extend(
                        block_lines[local..local + take]
                            .iter()
                            .map(|line| clip_line(line, Some(cap))),
                    ),
                    None => result.extend(block_lines[local..local + take].iter().cloned()),
                }
                index += take;
            } else {
                let local_start = index.saturating_sub(checkpoint.line);
                let local_end = end.min(end_line).saturating_sub(checkpoint.line);
                let take = local_end.saturating_sub(local_start);
                if take == 0 {
                    break;
                }
                let lines = encoding::decode_range_streaming(
                    file,
                    kind,
                    checkpoint.offset,
                    end_offset,
                    local_start,
                    take,
                    cap,
                )
                .map_err(|err| format!("read failed: {err}"))?;
                let got = lines.len();
                result.extend(lines);
                if got == 0 {
                    break;
                }
                index += got;
                if got < take {
                    break;
                }
            }
        }
        Ok(result)
    }

    fn extend(
        &mut self,
        file: &File,
        kind: EncodingKind,
        new_len: u64,
        modified: Option<SystemTime>,
    ) -> Result<(), String> {
        let old_len = self.indexed_len;
        if new_len <= old_len {
            return Ok(());
        }

        let original_checkpoints = self.checkpoints.len();
        let old_unterminated = self.unterminated_last;
        let width = encoding::newline_width(kind);
        let mut count = self.line_count;
        let mut skip_first_newline = old_unterminated;
        let mut last_newline = None;
        let mut checkpoints = std::mem::take(&mut self.checkpoints);

        if !old_unterminated && count.is_multiple_of(CHECKPOINT_INTERVAL) {
            push_checkpoint(&mut checkpoints, count, old_len);
        }

        let scan = encoding::for_each_newline(file, kind, old_len, new_len, |newline| {
            last_newline = Some(newline);
            let next_start = newline + width;
            let next_line = if skip_first_newline {
                skip_first_newline = false;
                count
            } else {
                count += 1;
                count
            };
            let last_offset = checkpoints.last().map_or(old_len, |cp| cp.offset);
            if next_line.is_multiple_of(CHECKPOINT_INTERVAL)
                || next_start.saturating_sub(last_offset) >= MAX_CHECKPOINT_BYTES
            {
                push_checkpoint(&mut checkpoints, next_line, next_start);
            }
        });

        if let Err(err) = scan {
            checkpoints.truncate(original_checkpoints);
            self.checkpoints = checkpoints;
            return Err(format!("read failed: {err}"));
        }

        let ends_with_newline = last_newline
            .map(|offset| offset + width == new_len)
            .unwrap_or(false);
        if !(ends_with_newline || (old_unterminated && last_newline.is_none())) {
            count += 1;
        }

        let fingerprint = match ContentFingerprint::read(file, new_len) {
            Ok(fingerprint) => fingerprint,
            Err(err) => {
                checkpoints.truncate(original_checkpoints);
                self.checkpoints = checkpoints;
                return Err(format!("read failed: {err}"));
            }
        };

        self.checkpoints = checkpoints;
        self.line_count = count;
        self.indexed_len = new_len;
        self.unterminated_last = count > 0 && !ends_with_newline;
        self.fingerprint = fingerprint;
        self.modified = modified;
        self.cache.clear();
        Ok(())
    }
}

/// Feeds one stored line to `visit` in bounded chunks; returns true when
/// `visit` requested an early stop.
fn emit_text_chunks<F>(index: usize, text: &str, visit: &mut F) -> bool
where
    F: FnMut(usize, &str, bool) -> bool,
{
    if text.len() <= STREAM_CHUNK_BYTES {
        return visit(index, text, true);
    }
    let mut pos = 0usize;
    while pos < text.len() {
        let mut end = (pos + STREAM_CHUNK_BYTES).min(text.len());
        while end < text.len() && !text.is_char_boundary(end) {
            end -= 1;
        }
        if end == pos {
            end = text[pos..]
                .char_indices()
                .nth(1)
                .map_or(text.len(), |(offset, _)| pos + offset);
        }
        let is_last = end == text.len();
        if visit(index, &text[pos..end], is_last) {
            return true;
        }
        pos = end;
    }
    false
}

fn push_checkpoint(checkpoints: &mut Vec<Checkpoint>, line: usize, offset: u64) {
    if checkpoints.last().is_some_and(|last| last.offset == offset) {
        return;
    }
    checkpoints.push(Checkpoint { line, offset });
}

/// Caps a line for display at `cap` original bytes on a character boundary,
/// appending an ellipsis when truncated.
fn clip_line(line: &str, cap: Option<usize>) -> String {
    let Some(cap) = cap else {
        return line.to_owned();
    };
    if line.len() <= cap {
        return line.to_owned();
    }
    let mut end = cap.min(line.len());
    while end > 0 && !line.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = String::with_capacity(end + '…'.len_utf8());
    out.push_str(&line[..end]);
    out.push('…');
    out
}

fn read_all_from(file: &File, mut offset: u64) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let read = read_some_at(file, offset, &mut buf)?;
        if read == 0 {
            break;
        }
        out.extend_from_slice(&buf[..read]);
        offset += read as u64;
    }
    Ok(out)
}

fn load_path(path: &Path, forced_encoding: Option<EncodingKind>) -> Result<Loaded, String> {
    let file = File::open(path).map_err(|err| format!("open {} failed: {err}", path.display()))?;
    let metadata = file
        .metadata()
        .map_err(|err| format!("stat {} failed: {err}", path.display()))?;
    let disk_len = metadata.len();
    let modified = metadata.modified().ok();

    let sample =
        read_sample(&file).map_err(|err| format!("read {} failed: {err}", path.display()))?;
    let is_gzip =
        has_gz_extension(path) || (sample.len() >= 2 && sample[0] == 0x1F && sample[1] == 0x8B);

    let identity = Handle::from_file(
        file.try_clone()
            .map_err(|err| format!("clone {} failed: {err}", path.display()))?,
    )
    .map_err(|err| format!("identity {} failed: {err}", path.display()))?;

    if is_gzip {
        let compressed = read_all_from(&file, 0)
            .map_err(|err| format!("read {} failed: {err}", path.display()))?;
        let mut decoder = GzDecoder::new(&compressed[..]);
        let mut decompressed = Vec::new();
        decoder
            .read_to_end(&mut decompressed)
            .map_err(|err| format!("decompress {} failed: {err}", path.display()))?;

        let sample_len = decompressed.len().min(encoding::SAMPLE_BYTES);
        let kind = forced_encoding.unwrap_or_else(|| encoding::detect(&decompressed[..sample_len]));
        let bom = encoding::bom_len_in(&decompressed, kind);
        let lines = encoding::decode_lines_from_start(&decompressed, kind, bom);
        return Ok(Loaded {
            encoding: kind,
            file,
            identity,
            content: Content::Gzip(Gzip {
                lines,
                disk_len,
                mtime: modified,
            }),
        });
    }

    let kind = forced_encoding.unwrap_or_else(|| encoding::detect(&sample));
    let bom_len = (encoding::bom_len_in(&sample, kind) as u64).min(disk_len);
    let (checkpoints, line_count, unterminated_last) = build_index(&file, kind, bom_len, disk_len)
        .map_err(|err| format!("index {} failed: {err}", path.display()))?;
    let fingerprint = ContentFingerprint::read(&file, disk_len)
        .map_err(|err| format!("read {} failed: {err}", path.display()))?;

    Ok(Loaded {
        encoding: kind,
        file,
        identity,
        content: Content::Plain(Plain {
            checkpoints,
            line_count,
            indexed_len: disk_len,
            unterminated_last,
            fingerprint,
            modified,
            cache: BlockCache::default(),
        }),
    })
}

fn load_path_lazy(path: &Path, forced_encoding: Option<EncodingKind>) -> Result<Loaded, String> {
    let file = File::open(path).map_err(|err| format!("open {} failed: {err}", path.display()))?;
    let metadata = file
        .metadata()
        .map_err(|err| format!("stat {} failed: {err}", path.display()))?;
    let disk_len = metadata.len();

    let sample =
        read_sample(&file).map_err(|err| format!("read {} failed: {err}", path.display()))?;
    let is_gzip =
        has_gz_extension(path) || (sample.len() >= 2 && sample[0] == 0x1F && sample[1] == 0x8B);
    if is_gzip {
        return load_path(path, forced_encoding);
    }

    let kind = forced_encoding.unwrap_or_else(|| encoding::detect(&sample));
    let bom_len = (encoding::bom_len_in(&sample, kind) as u64).min(disk_len);
    let identity = Handle::from_file(
        file.try_clone()
            .map_err(|err| format!("clone {} failed: {err}", path.display()))?,
    )
    .map_err(|err| format!("identity {} failed: {err}", path.display()))?;

    let tail_lines = read_tail_preview(&file, kind, disk_len)
        .map_err(|err| format!("read {} failed: {err}", path.display()))?;

    let progress = Arc::new(AtomicU64::new(bom_len));
    let (sender, receiver) = mpsc::channel::<IndexMessage>();
    let thread_path = path.to_path_buf();
    let thread_progress = Arc::clone(&progress);
    let target_len = disk_len;
    let spawn = std::thread::Builder::new()
        .name("quacktail-index".to_owned())
        .spawn(move || {
            let result: IndexMessage = (|| -> Result<IndexOutcome, String> {
                let index_file = File::open(&thread_path)
                    .map_err(|err| format!("open {} failed: {err}", thread_path.display()))?;
                let (checkpoints, line_count, unterminated_last) =
                    build_index_observed(&index_file, kind, bom_len, target_len, |offset| {
                        thread_progress.store(offset, Ordering::Relaxed);
                    })
                    .map_err(|err| format!("index {} failed: {err}", thread_path.display()))?;
                Ok((checkpoints, line_count, unterminated_last, target_len))
            })();
            if result.is_ok() {
                thread_progress.store(target_len, Ordering::Relaxed);
            }
            let _ = sender.send(result);
        });
    spawn.map_err(|err| format!("spawn indexer failed: {err}"))?;

    Ok(Loaded {
        encoding: kind,
        file,
        identity,
        content: Content::Loading(Loading {
            tail_lines,
            file_len: disk_len,
            target_len,
            progress,
            scanned_len: bom_len,
            receiver,
            failed: false,
        }),
    })
}

fn read_tail_preview(
    file: &File,
    kind: EncodingKind,
    file_len: u64,
) -> std::io::Result<Vec<String>> {
    let bom = (read_bom_len(file, kind)? as u64).min(file_len);
    let content_len = file_len - bom;
    let requested = content_len.min(TAIL_PREVIEW_BYTES as u64);
    if requested == 0 {
        return Ok(Vec::new());
    }

    let mut start = file_len - requested;
    let mut read_len = requested;
    if encoding::is_utf16(kind) && start > bom && !start.is_multiple_of(2) {
        start -= 1;
        read_len += 1;
    }

    let len = usize::try_from(read_len).map_err(|_| {
        std::io::Error::new(std::io::ErrorKind::InvalidData, "tail preview too large")
    })?;
    let mut buffer = vec![0u8; len];
    read_exact_at(file, start, &mut buffer)?;

    let mut lines = encoding::decode_lines(&buffer, kind);
    if start > bom && !lines.is_empty() {
        lines.remove(0);
    }
    if lines.len() > TAIL_PREVIEW_LINES {
        let keep_from = lines.len() - TAIL_PREVIEW_LINES;
        lines = lines.split_off(keep_from);
    }
    Ok(lines)
}

/// Reads the first few bytes to determine the BOM length actually present for
/// `kind` (a forced encoding must not skip bytes that are not its BOM).
fn read_bom_len(file: &File, kind: EncodingKind) -> std::io::Result<usize> {
    let mut sample = [0u8; 3];
    let mut filled = 0;
    while filled < sample.len() {
        let read = read_some_at(file, filled as u64, &mut sample[filled..])?;
        if read == 0 {
            break;
        }
        filled += read;
    }
    Ok(encoding::bom_len_in(&sample[..filled], kind))
}

fn read_sample(file: &File) -> std::io::Result<Vec<u8>> {
    let mut sample = vec![0u8; encoding::SAMPLE_BYTES];
    let mut filled = 0;
    while filled < sample.len() {
        let read = read_some_at(file, filled as u64, &mut sample[filled..])?;
        if read == 0 {
            break;
        }
        filled += read;
    }
    sample.truncate(filled);
    Ok(sample)
}

fn build_index(
    file: &File,
    kind: EncodingKind,
    start: u64,
    len: u64,
) -> std::io::Result<(Vec<Checkpoint>, usize, bool)> {
    build_index_observed(file, kind, start, len, |_| {})
}

fn build_index_observed<F>(
    file: &File,
    kind: EncodingKind,
    start: u64,
    len: u64,
    on_progress: F,
) -> std::io::Result<(Vec<Checkpoint>, usize, bool)>
where
    F: FnMut(u64),
{
    let mut checkpoints = vec![Checkpoint {
        line: 0,
        offset: start,
    }];
    let mut line_count = 0usize;
    let mut last_newline = None;
    let width = encoding::newline_width(kind);

    if start < len {
        encoding::for_each_newline_with_progress(
            file,
            kind,
            start,
            len,
            |newline| {
                last_newline = Some(newline);
                line_count += 1;
                let next_start = newline + width;
                let last_offset = checkpoints.last().map_or(start, |cp| cp.offset);
                if line_count.is_multiple_of(CHECKPOINT_INTERVAL)
                    || next_start.saturating_sub(last_offset) >= MAX_CHECKPOINT_BYTES
                {
                    push_checkpoint(&mut checkpoints, line_count, next_start);
                }
            },
            on_progress,
        )?;
    }

    let ends_with_newline = last_newline
        .map(|offset| offset + width == len)
        .unwrap_or(false);
    if start < len && !ends_with_newline {
        line_count += 1;
    }

    Ok((
        checkpoints,
        line_count,
        line_count > 0 && !ends_with_newline,
    ))
}

fn has_gz_extension(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let bytes = name.as_bytes();
    bytes.len() >= 3
        && bytes[bytes.len() - 3] == b'.'
        && bytes[bytes.len() - 2].eq_ignore_ascii_case(&b'g')
        && bytes[bytes.len() - 1].eq_ignore_ascii_case(&b'z')
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;
    use std::sync::atomic::{AtomicU64, Ordering};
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
                "quacktail-engine-{}-{}-{}-{}",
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
        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(path)
            .expect("open for append");
        file.write_all(bytes).expect("append");
        file.flush().expect("flush");
    }

    fn utf16_le(text: &str) -> Vec<u8> {
        let mut out = vec![0xFF, 0xFE];
        for unit in text.encode_utf16() {
            out.extend_from_slice(&unit.to_le_bytes());
        }
        out
    }

    fn utf16_be(text: &str) -> Vec<u8> {
        let mut out = vec![0xFE, 0xFF];
        for unit in text.encode_utf16() {
            out.extend_from_slice(&unit.to_be_bytes());
        }
        out
    }

    #[test]
    fn plain_file_basic_and_crlf() {
        let dir = TempDir::new("basic");
        let path = dir.file("app.log");
        fs::write(&path, b"first\r\nsecond\nthird").unwrap();

        let mut log = LogFile::open(&path).unwrap();
        let status = log.status();
        assert_eq!(status.path, path);
        assert_eq!(status.encoding, EncodingKind::Utf8);
        assert_eq!(status.line_count, 3);
        assert_eq!(status.size_bytes, 19);
        assert!(!status.is_gzip);
        assert_eq!(status.error, None);
        assert_eq!(log.line_count(), 3);
        assert_eq!(log.line(0).as_deref(), Some("first"));
        assert_eq!(log.line(1).as_deref(), Some("second"));
        assert_eq!(log.line(2).as_deref(), Some("third"));
        assert_eq!(log.line(3), None);
        assert_eq!(log.lines(0, 10), vec!["first", "second", "third"]);
        assert_eq!(log.lines(1, 1), vec!["second"]);
        assert!(log.lines(3, 5).is_empty());
        assert!(!log.poll());
    }

    #[test]
    fn plain_empty_and_bom_only() {
        let dir = TempDir::new("empty");
        let path = dir.file("empty.log");
        fs::write(&path, b"").unwrap();
        let mut log = LogFile::open(&path).unwrap();
        assert_eq!(log.line_count(), 0);
        assert_eq!(log.line(0), None);
        assert!(log.lines(0, 4).is_empty());

        let bom_path = dir.file("bom.log");
        fs::write(&bom_path, [0xEF, 0xBB, 0xBF]).unwrap();
        let mut bom_log = LogFile::open(&bom_path).unwrap();
        assert_eq!(bom_log.status().encoding, EncodingKind::Utf8Bom);
        assert_eq!(bom_log.line_count(), 0);
        assert!(bom_log.lines(0, 4).is_empty());
    }

    #[test]
    fn random_access_across_checkpoints() {
        let dir = TempDir::new("random");
        let path = dir.file("many.log");
        let count = 3500usize;
        let mut content = String::new();
        for i in 0..count {
            content.push_str(&format!("line-{i}\n"));
        }
        fs::write(&path, &content).unwrap();

        let mut log = LogFile::open(&path).unwrap();
        assert_eq!(log.line_count(), count);
        assert_eq!(log.line(0).as_deref(), Some("line-0"));
        assert_eq!(log.line(1023).as_deref(), Some("line-1023"));
        assert_eq!(log.line(1024).as_deref(), Some("line-1024"));
        assert_eq!(log.line(2999).as_deref(), Some("line-2999"));
        assert_eq!(log.line(3499).as_deref(), Some("line-3499"));
        assert_eq!(log.line(3500), None);

        let window = log.lines(2040, 20);
        assert_eq!(window.len(), 20);
        assert_eq!(window[0], "line-2040");
        assert_eq!(window[19], "line-2059");

        let tail = log.lines(3488, 100);
        assert_eq!(tail.len(), 12);
        assert_eq!(tail[0], "line-3488");
        assert_eq!(tail[11], "line-3499");
    }

    #[test]
    fn append_lines_and_partial_line() {
        let dir = TempDir::new("append");
        let path = dir.file("follow.log");
        fs::write(&path, b"one\ntwo\n").unwrap();

        let mut log = LogFile::open(&path).unwrap();
        assert_eq!(log.line_count(), 2);
        assert!(!log.poll());

        append(&path, b"three\nfour");
        assert!(log.poll());
        assert_eq!(log.line_count(), 4);
        assert_eq!(log.status().size_bytes, 18);
        assert_eq!(log.lines(0, 10), vec!["one", "two", "three", "four"]);
        assert!(!log.poll());

        // Extend the unterminated last line; the cached block must be invalidated.
        assert_eq!(log.line(3).as_deref(), Some("four"));
        append(&path, b" five");
        assert!(log.poll());
        assert_eq!(log.line_count(), 4);
        assert_eq!(log.line(3).as_deref(), Some("four five"));
        assert!(!log.poll());

        // Complete the last line and add another one.
        append(&path, b"\nsix\n");
        assert!(log.poll());
        assert_eq!(log.line_count(), 5);
        assert_eq!(log.lines(2, 10), vec!["three", "four five", "six"]);
        assert_eq!(log.line(4).as_deref(), Some("six"));

        // Append to a file that ended with a newline starts a new line.
        append(&path, b"seven");
        assert!(log.poll());
        assert_eq!(log.line_count(), 6);
        assert_eq!(log.line(5).as_deref(), Some("seven"));
    }

    #[test]
    fn append_crosses_checkpoint_boundary() {
        let dir = TempDir::new("boundary");
        let path = dir.file("boundary.log");
        let mut content = String::new();
        for i in 0..1023 {
            content.push_str(&format!("{i}\n"));
        }
        fs::write(&path, content).unwrap();

        let mut log = LogFile::open(&path).unwrap();
        assert_eq!(log.line_count(), 1023);
        append(&path, b"1023\n");
        assert!(log.poll());
        assert_eq!(log.line_count(), 1024);
        assert_eq!(log.line(1023).as_deref(), Some("1023"));
        append(&path, b"1024\n");
        assert!(log.poll());
        assert_eq!(log.line_count(), 1025);
        assert_eq!(log.line(1024).as_deref(), Some("1024"));
        assert_eq!(log.line(1023).as_deref(), Some("1023"));
    }

    #[test]
    fn truncation_reloads() {
        let dir = TempDir::new("truncate");
        let path = dir.file("truncate.log");
        fs::write(&path, b"alpha\nbeta\ngamma\ndelta\n").unwrap();

        let mut log = LogFile::open(&path).unwrap();
        assert_eq!(log.line_count(), 4);
        assert!(!log.poll());

        fs::write(&path, b"new\n").unwrap();
        assert!(log.poll());
        wait_until_indexed(&mut log);
        assert_eq!(log.line_count(), 1);
        assert_eq!(log.status().size_bytes, 4);
        assert_eq!(log.line(0).as_deref(), Some("new"));
        assert_eq!(log.line(1), None);
        assert!(!log.poll());
    }

    #[test]
    fn same_size_rewrite_reloads() {
        let dir = TempDir::new("rewrite-same");
        let path = dir.file("rewrite.log");
        fs::write(&path, b"old-one\nold-two\n").unwrap();

        let mut log = LogFile::open(&path).unwrap();
        assert_eq!(log.reload_generation(), 0);
        assert!(!log.poll());

        fs::write(&path, b"new-one\nnew-two\n").unwrap();
        assert!(log.poll());
        wait_until_indexed(&mut log);
        assert_eq!(log.reload_generation(), 1);
        assert_eq!(log.line_count(), 2);
        assert_eq!(log.lines(0, 5), vec!["new-one", "new-two"]);
        assert!(!log.poll());
    }

    #[test]
    fn larger_rewrite_reloads_instead_of_extending() {
        let dir = TempDir::new("rewrite-larger");
        let path = dir.file("rewrite.log");
        fs::write(&path, b"old-one\nold-two\n").unwrap();

        let mut log = LogFile::open(&path).unwrap();
        assert!(!log.poll());

        fs::write(&path, b"new-one\nnew-two\nnew-three\n").unwrap();
        assert!(log.poll());
        wait_until_indexed(&mut log);
        assert_eq!(log.reload_generation(), 1);
        assert_eq!(log.line_count(), 3);
        assert_eq!(log.lines(0, 5), vec!["new-one", "new-two", "new-three"]);
        assert!(!log.poll());
    }

    #[test]
    fn rotation_reloads_new_file() {
        let dir = TempDir::new("rotate");
        let path = dir.file("rotate.log");
        fs::write(&path, b"old-one\nold-two\n").unwrap();

        let mut log = LogFile::open(&path).unwrap();
        assert_eq!(log.lines(0, 5), vec!["old-one", "old-two"]);

        let moved = dir.file("rotate.log.1");
        fs::rename(&path, &moved).unwrap();
        fs::write(&path, b"new-one\nnew-two\nnew-three\n").unwrap();

        assert!(log.poll());
        wait_until_indexed(&mut log);
        assert_eq!(log.line_count(), 3);
        assert_eq!(log.lines(0, 5), vec!["new-one", "new-two", "new-three"]);
        assert!(!log.poll());

        // The renamed file is still available through a fresh open.
        let old_log = LogFile::open(&moved).unwrap();
        assert_eq!(old_log.line_count(), 2);
    }

    fn write_with_mtime(path: &Path, contents: &[u8], seconds: u64) {
        fs::write(path, contents).unwrap();
        let file = fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(UNIX_EPOCH + Duration::from_secs(seconds))
            .unwrap();
    }

    #[test]
    fn wildcard_waits_then_switches_to_newest_file() {
        let dir = TempDir::new("wildcard");
        let pattern = dir.file("service-*.log");
        let mut log = LogFile::open_lazy(&pattern).unwrap();
        assert!(log.is_waiting_for_files());
        assert_eq!(log.wildcard_pattern(), Some(pattern.as_path()));
        assert_eq!(log.current_file(), None);
        let status = log.status();
        assert!(status.waiting_for_files);
        assert_eq!(status.line_count, 0);
        assert_eq!(status.error, None);
        assert_eq!(log.line_count(), 0);
        assert_eq!(log.line(0), None);
        assert!(!log.poll());

        let first = dir.file("service-1.log");
        write_with_mtime(&first, b"first-one\nfirst-two\n", 100);
        assert!(log.poll());
        wait_until_indexed(&mut log);
        assert!(!log.is_waiting_for_files());
        assert_eq!(log.current_file(), Some(first.as_path()));
        assert_eq!(log.lines(0, 5), vec!["first-one", "first-two"]);

        // A newer matching file takes over the monitor.
        let second = dir.file("service-2.log");
        write_with_mtime(&second, b"second-one\n", 200);
        assert!(log.poll());
        wait_until_indexed(&mut log);
        assert_eq!(log.current_file(), Some(second.as_path()));
        assert_eq!(log.lines(0, 5), vec!["second-one"]);
        assert_eq!(log.status().path, second);

        // Non-matching files are ignored.
        let other = dir.file("other.txt");
        write_with_mtime(&other, b"nope\n", 300);
        assert!(!log.poll());
        assert_eq!(log.current_file(), Some(second.as_path()));

        // Removing every matching file returns to the waiting state.
        fs::remove_file(&first).unwrap();
        fs::remove_file(&second).unwrap();
        assert!(log.poll());
        assert!(log.is_waiting_for_files());
        assert_eq!(log.line_count(), 0);
        assert_eq!(log.status().error, None);
    }

    #[test]
    fn wildcard_follows_appends_in_current_file() {
        let dir = TempDir::new("wildcard-append");
        let pattern = dir.file("app-?.log");
        let current = dir.file("app-a.log");
        write_with_mtime(&current, b"one\n", 100);
        let mut log = LogFile::open(&pattern).unwrap();
        assert_eq!(log.current_file(), Some(current.as_path()));
        assert_eq!(log.lines(0, 5), vec!["one"]);

        append(&current, b"two\n");
        assert!(log.poll());
        assert_eq!(log.lines(0, 5), vec!["one", "two"]);

        // In-place rewrite of the current file still reloads through the monitor.
        fs::write(&current, b"rewritten\n").unwrap();
        assert!(log.poll());
        wait_until_indexed(&mut log);
        assert_eq!(log.lines(0, 5), vec!["rewritten"]);
    }

    #[test]
    fn missing_file_transitions_and_recovery() {
        let dir = TempDir::new("missing");
        let path = dir.file("gone.log");
        fs::write(&path, b"kept\n").unwrap();

        let mut log = LogFile::open(&path).unwrap();
        assert_eq!(log.line(0).as_deref(), Some("kept"));

        fs::remove_file(&path).unwrap();
        assert!(log.poll());
        assert!(log.status().error.is_some());
        assert_eq!(log.line_count(), 1);
        assert_eq!(log.line(0).as_deref(), Some("kept"));
        assert!(!log.poll());

        fs::write(&path, b"recovered\nsecond\n").unwrap();
        assert!(log.poll());
        wait_until_indexed(&mut log);
        assert_eq!(log.status().error, None);
        assert_eq!(log.line_count(), 2);
        assert_eq!(log.line(1).as_deref(), Some("second"));
        assert!(!log.poll());
    }

    #[test]
    fn gzip_snapshot_and_reload() {
        use flate2::write::GzEncoder;
        use flate2::Compression;

        let dir = TempDir::new("gzip");
        let path = dir.file("archive.gz");

        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(b"first\r\nsecond\n").unwrap();
        let compressed = encoder.finish().unwrap();
        fs::write(&path, &compressed).unwrap();

        let mut log = LogFile::open(&path).unwrap();
        let status = log.status();
        assert!(status.is_gzip);
        assert_eq!(status.encoding, EncodingKind::Utf8);
        assert_eq!(status.line_count, 2);
        assert_eq!(status.size_bytes, compressed.len() as u64);
        assert_eq!(log.line_count(), 2);
        assert_eq!(log.line(0).as_deref(), Some("first"));
        assert_eq!(log.line(1).as_deref(), Some("second"));
        assert_eq!(log.lines(0, 5), vec!["first", "second"]);
        assert!(!log.poll());

        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder
            .write_all(b"replacement line one\nreplacement line two\n")
            .unwrap();
        let second = encoder.finish().unwrap();
        fs::write(&path, &second).unwrap();
        assert!(log.poll());
        assert_eq!(log.line_count(), 2);
        assert_eq!(log.line(0).as_deref(), Some("replacement line one"));
        assert_eq!(log.line(1).as_deref(), Some("replacement line two"));
        assert_eq!(log.status().size_bytes, second.len() as u64);
        assert!(!log.poll());
    }

    #[test]
    fn gzip_detected_by_magic_without_extension() {
        use flate2::write::GzEncoder;
        use flate2::Compression;

        let dir = TempDir::new("gzip-magic");
        let path = dir.file("payload.bin");
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(b"magic\n").unwrap();
        let compressed = encoder.finish().unwrap();
        fs::write(&path, compressed).unwrap();

        let mut log = LogFile::open(&path).unwrap();
        assert!(log.status().is_gzip);
        assert_eq!(log.line(0).as_deref(), Some("magic"));
    }

    #[test]
    fn encoding_utf8_without_bom() {
        let dir = TempDir::new("enc-utf8");
        let path = dir.file("utf8.log");
        fs::write(&path, "héllo\nwörld\n".as_bytes()).unwrap();

        let mut log = LogFile::open(&path).unwrap();
        assert_eq!(log.status().encoding, EncodingKind::Utf8);
        assert_eq!(log.status().encoding.label(), "UTF-8");
        assert_eq!(log.line(0).as_deref(), Some("héllo"));
        assert_eq!(log.line(1).as_deref(), Some("wörld"));
    }

    #[test]
    fn encoding_utf8_bom() {
        let dir = TempDir::new("enc-utf8-bom");
        let path = dir.file("bom.log");
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice("bom line\r\nsecond".as_bytes());
        fs::write(&path, bytes).unwrap();

        let mut log = LogFile::open(&path).unwrap();
        assert_eq!(log.status().encoding, EncodingKind::Utf8Bom);
        assert_eq!(log.line_count(), 2);
        assert_eq!(log.line(0).as_deref(), Some("bom line"));
        assert_eq!(log.line(1).as_deref(), Some("second"));
    }

    #[test]
    fn encoding_utf16_le_bom() {
        let dir = TempDir::new("enc-utf16le");
        let path = dir.file("le.log");
        fs::write(&path, utf16_le("alpha\r\nbeta\nγ")).unwrap();

        let mut log = LogFile::open(&path).unwrap();
        assert_eq!(log.status().encoding, EncodingKind::Utf16Le);
        assert_eq!(log.status().encoding.label(), "UTF-16 LE");
        assert_eq!(log.line_count(), 3);
        assert_eq!(log.line(0).as_deref(), Some("alpha"));
        assert_eq!(log.line(1).as_deref(), Some("beta"));
        assert_eq!(log.line(2).as_deref(), Some("γ"));
        assert_eq!(log.lines(0, 10), vec!["alpha", "beta", "γ"]);

        let fragment = utf16_le("\r\nδ");
        append(&path, &fragment[2..]);
        assert!(log.poll());
        assert_eq!(log.line_count(), 4);
        assert_eq!(log.line(2).as_deref(), Some("γ"));
        assert_eq!(log.line(3).as_deref(), Some("δ"));
    }

    #[test]
    fn encoding_utf16_be_bom() {
        let dir = TempDir::new("enc-utf16be");
        let path = dir.file("be.log");
        fs::write(&path, utf16_be("one\ntwo\r\nthree\n")).unwrap();

        let mut log = LogFile::open(&path).unwrap();
        assert_eq!(log.status().encoding, EncodingKind::Utf16Be);
        assert_eq!(log.status().encoding.label(), "UTF-16 BE");
        assert_eq!(log.line_count(), 3);
        assert_eq!(log.line(0).as_deref(), Some("one"));
        assert_eq!(log.line(1).as_deref(), Some("two"));
        assert_eq!(log.line(2).as_deref(), Some("three"));
    }

    #[test]
    fn encoding_invalid_utf8_falls_back_to_windows_1252() {
        let dir = TempDir::new("enc-1252");
        let path = dir.file("cp1252.log");
        fs::write(&path, b"caf\xe9\nna\xefve\n").unwrap();

        let mut log = LogFile::open(&path).unwrap();
        assert_eq!(log.status().encoding, EncodingKind::Windows1252);
        assert_eq!(log.status().encoding.label(), "Windows-1252 (ANSI)");
        assert_eq!(log.line_count(), 2);
        assert_eq!(log.line(0).as_deref(), Some("café"));
        assert_eq!(log.line(1).as_deref(), Some("naïve"));
    }

    #[test]
    fn encoding_labels_round_trip() {
        use crate::engine::encoding::ENCODING_CHOICES;
        for choice in ENCODING_CHOICES.into_iter().flatten() {
            assert_eq!(EncodingKind::from_label(choice.label()), Some(choice));
        }
        assert_eq!(EncodingKind::from_label("UTF8"), Some(EncodingKind::Utf8));
        assert_eq!(
            EncodingKind::from_label("Unicode (UTF16 LE)"),
            Some(EncodingKind::Utf16Le)
        );
        assert_eq!(
            EncodingKind::from_label("Default"),
            Some(EncodingKind::Windows1252)
        );
        assert_eq!(EncodingKind::from_label("Auto"), None);
    }

    #[test]
    fn forced_utf16_le_without_bom() {
        let dir = TempDir::new("forced-utf16le");
        let path = dir.file("le-no-bom.log");
        let mut bytes = Vec::new();
        for unit in "alpha\nbeta\r\nγ".encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        fs::write(&path, bytes).unwrap();

        let mut log = LogFile::open_with_encoding(&path, Some(EncodingKind::Utf16Le)).unwrap();
        assert_eq!(log.forced_encoding(), Some(EncodingKind::Utf16Le));
        assert_eq!(log.status().encoding, EncodingKind::Utf16Le);
        assert_eq!(log.line_count(), 3);
        assert_eq!(log.lines(0, 5), vec!["alpha", "beta", "γ"]);
        assert!(!log.poll());

        append(&path, &0x000Au16.to_le_bytes());
        append(&path, &0x0064u16.to_le_bytes());
        append(&path, &0x000Au16.to_le_bytes());
        assert!(log.poll());
        assert_eq!(log.lines(0, 10), vec!["alpha", "beta", "γ", "d"]);
    }

    #[test]
    fn forced_utf16_be_without_bom() {
        let dir = TempDir::new("forced-utf16be");
        let path = dir.file("be-no-bom.log");
        let mut bytes = Vec::new();
        for unit in "one\ntwo\n".encode_utf16() {
            bytes.extend_from_slice(&unit.to_be_bytes());
        }
        fs::write(&path, bytes).unwrap();

        let mut log = LogFile::open_with_encoding(&path, Some(EncodingKind::Utf16Be)).unwrap();
        assert_eq!(log.status().encoding, EncodingKind::Utf16Be);
        assert_eq!(log.lines(0, 5), vec!["one", "two"]);
    }

    #[test]
    fn set_encoding_override_reloads_and_keeps_choice() {
        let dir = TempDir::new("set-encoding");
        let path = dir.file("utf16-no-bom.log");
        let mut bytes = Vec::new();
        for unit in "first\nsecond\n".encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        fs::write(&path, bytes).unwrap();

        let mut log = LogFile::open(&path).unwrap();
        assert_eq!(log.forced_encoding(), None);
        assert_eq!(log.status().encoding, EncodingKind::Utf8);

        log.set_encoding(Some(EncodingKind::Utf16Le));
        assert_eq!(log.forced_encoding(), Some(EncodingKind::Utf16Le));
        wait_until_indexed(&mut log);
        assert_eq!(log.status().encoding, EncodingKind::Utf16Le);
        assert_eq!(log.lines(0, 5), vec!["first", "second"]);

        log.set_encoding(None);
        assert_eq!(log.forced_encoding(), None);
        wait_until_indexed(&mut log);
        assert_eq!(log.status().encoding, EncodingKind::Utf8);
    }

    #[test]
    fn forced_ascii_replaces_high_bytes() {
        let dir = TempDir::new("forced-ascii");
        let path = dir.file("ascii.log");
        fs::write(&path, b"caf\xe9\nok\n").unwrap();

        let mut log = LogFile::open_with_encoding(&path, Some(EncodingKind::Ascii)).unwrap();
        assert_eq!(log.status().encoding, EncodingKind::Ascii);
        assert_eq!(log.lines(0, 5), vec!["caf?", "ok"]);
    }

    #[test]
    fn reload_redetects_encoding() {
        let dir = TempDir::new("reload");
        let path = dir.file("reload.log");
        fs::write(&path, b"ascii\n").unwrap();

        let mut log = LogFile::open(&path).unwrap();
        assert_eq!(log.status().encoding, EncodingKind::Utf8);
        assert_eq!(log.line(0).as_deref(), Some("ascii"));

        fs::write(&path, utf16_le("new\ncontent\n")).unwrap();
        log.reload();
        assert_eq!(log.status().error, None);
        assert_eq!(log.status().encoding, EncodingKind::Utf16Le);
        assert_eq!(log.line_count(), 2);
        assert_eq!(log.line(0).as_deref(), Some("new"));
        assert_eq!(log.line(1).as_deref(), Some("content"));
    }

    #[test]
    fn reload_failure_keeps_old_content() {
        let dir = TempDir::new("reload-fail");
        let path = dir.file("keep.log");
        fs::write(&path, b"original\n").unwrap();

        let mut log = LogFile::open(&path).unwrap();
        fs::remove_file(&path).unwrap();
        log.reload();
        assert!(log.status().error.is_some());
        assert_eq!(log.line_count(), 1);
        assert_eq!(log.line(0).as_deref(), Some("original"));
    }

    fn wait_until_indexed(log: &mut LogFile) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while log.is_indexing() {
            assert!(
                Instant::now() < deadline,
                "background indexing did not finish"
            );
            log.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn lazy_open_preview_and_background_index() {
        let dir = TempDir::new("lazy-big");
        let path = dir.file("big.log");
        let total = 3500usize;
        let mut content = String::new();
        let mut expected = Vec::with_capacity(total);
        for i in 0..total {
            let line = format!("line-{i:05}-{}", "x".repeat(70));
            content.push_str(&line);
            content.push('\n');
            expected.push(line);
        }
        assert!(content.len() > TAIL_PREVIEW_BYTES);
        fs::write(&path, &content).unwrap();

        let mut log = LogFile::open_lazy(&path).unwrap();
        assert!(log.is_indexing());
        assert_eq!(log.line_count(), TAIL_PREVIEW_LINES);
        assert_eq!(log.lines(0, TAIL_PREVIEW_LINES), expected[total - 200..]);
        assert_eq!(log.line(199), Some(expected[total - 1].clone()));
        assert_eq!(log.line(200), None);
        let status = log.status();
        assert!(status.indexing);
        assert!((0.0..=1.0).contains(&status.index_progress));
        assert_eq!(status.line_count, TAIL_PREVIEW_LINES);
        assert_eq!(status.size_bytes, content.len() as u64);
        assert!(!status.is_gzip);

        wait_until_indexed(&mut log);
        assert!(!log.is_indexing());
        assert_eq!(log.line_count(), total);
        assert!(!log.status().indexing);
        assert_eq!(log.index_progress(), 1.0);
        assert_eq!(log.line(0).as_deref(), Some(expected[0].as_str()));
        assert_eq!(log.line(1023), Some(expected[1023].clone()));
        assert_eq!(log.line(2048), Some(expected[2048].clone()));
        assert_eq!(log.line(3499), Some(expected[3499].clone()));
        assert_eq!(log.line(3500), None);
        assert_eq!(log.lines(1500, 5), expected[1500..1505]);
    }

    #[test]
    fn lazy_open_append_after_indexing() {
        let dir = TempDir::new("lazy-append");
        let path = dir.file("append.log");
        fs::write(&path, b"a\nb\n").unwrap();

        let mut log = LogFile::open_lazy(&path).unwrap();
        wait_until_indexed(&mut log);
        assert_eq!(log.line_count(), 2);
        assert_eq!(log.lines(0, 5), vec!["a", "b"]);

        append(&path, b"c\nd\n");
        assert!(log.poll());
        assert_eq!(log.line_count(), 4);
        assert_eq!(log.lines(0, 5), vec!["a", "b", "c", "d"]);
        assert!(!log.poll());
    }

    #[test]
    fn clear_hides_visible_lines_and_continues_numbering() {
        let dir = TempDir::new("clear");
        let path = dir.file("clear.log");
        fs::write(&path, b"one\ntwo\nthree\n").unwrap();

        let mut log = LogFile::open(&path).unwrap();
        assert_eq!(log.display_base(), 0);
        log.clear();
        assert_eq!(log.display_base(), 3);
        assert_eq!(log.line_count(), 0);
        assert_eq!(log.line(0), None);
        assert!(log.lines(0, 5).is_empty());
        assert_eq!(log.status().line_count, 0);

        append(&path, b"four\nfive\n");
        assert!(log.poll());
        assert_eq!(log.line_count(), 2);
        assert_eq!(log.line(0).as_deref(), Some("four"));
        assert_eq!(log.lines(0, 5), vec!["four", "five"]);
        assert_eq!(log.status().line_count, 2);

        // A reload (rotation/Reopen) resets the hidden offset.
        log.reload();
        assert_eq!(log.display_base(), 0);
        assert_eq!(log.line_count(), 5);
        assert_eq!(log.line(0).as_deref(), Some("one"));
    }

    #[test]
    fn clear_during_lazy_indexing_hides_the_rest_of_the_file() {
        let dir = TempDir::new("clear-lazy");
        let path = dir.file("clear-lazy.log");
        let mut content = String::new();
        for i in 0..4000 {
            content.push_str(&format!("row-{i}\n"));
        }
        fs::write(&path, content).unwrap();

        let mut log = LogFile::open_lazy(&path).unwrap();
        assert!(log.is_indexing());
        log.clear();
        assert_eq!(log.line_count(), 0);
        wait_until_indexed(&mut log);
        assert_eq!(log.line_count(), 0);
        assert_eq!(log.display_base(), 4000);

        append(&path, b"fresh\n");
        assert!(log.poll());
        assert_eq!(log.line_count(), 1);
        assert_eq!(log.line(0).as_deref(), Some("fresh"));
    }

    #[test]
    fn clear_on_rotation_restarts_from_zero() {
        let dir = TempDir::new("clear-rotate");
        let path = dir.file("clear-rotate.log");
        fs::write(&path, b"old-one\nold-two\n").unwrap();
        let mut log = LogFile::open_lazy(&path).unwrap();
        wait_until_indexed(&mut log);
        log.clear();
        assert_eq!(log.line_count(), 0);

        let moved = dir.file("clear-rotate.log.1");
        fs::rename(&path, &moved).unwrap();
        fs::write(&path, b"new-one\nnew-two\nnew-three\n").unwrap();
        assert!(log.poll());
        wait_until_indexed(&mut log);
        assert_eq!(log.display_base(), 0);
        assert_eq!(log.line_count(), 3);
        assert_eq!(log.lines(0, 5), vec!["new-one", "new-two", "new-three"]);
    }

    #[test]
    fn clear_on_gzip_snapshot_hides_all_lines() {
        use flate2::write::GzEncoder;
        use flate2::Compression;

        let dir = TempDir::new("clear-gzip");
        let path = dir.file("clear.gz");
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(b"g-one\ng-two\n").unwrap();
        fs::write(&path, encoder.finish().unwrap()).unwrap();

        let mut log = LogFile::open(&path).unwrap();
        assert_eq!(log.line_count(), 2);
        log.clear();
        assert_eq!(log.display_base(), 2);
        assert_eq!(log.line_count(), 0);
        assert_eq!(log.line(0), None);
        assert!(log.lines(0, 5).is_empty());
    }

    #[test]
    fn lazy_open_append_during_loading_is_picked_up() {
        let dir = TempDir::new("lazy-append-loading");
        let path = dir.file("loading.log");
        let mut content = String::new();
        for i in 0..5000 {
            content.push_str(&format!("row-{i}\n"));
        }
        fs::write(&path, content).unwrap();

        let mut log = LogFile::open_lazy(&path).unwrap();
        assert!(log.is_indexing());
        append(&path, b"tail-one\ntail-two\n");
        wait_until_indexed(&mut log);
        assert_eq!(log.line_count(), 5002);
        assert_eq!(log.line(4999).as_deref(), Some("row-4999"));
        assert_eq!(log.line(5000).as_deref(), Some("tail-one"));
        assert_eq!(log.line(5001).as_deref(), Some("tail-two"));
        assert_eq!(log.line(5002), None);
    }

    #[test]
    fn lazy_open_rotation_while_loading_and_after() {
        let dir = TempDir::new("lazy-rotate");
        let path = dir.file("rotate.log");
        fs::write(&path, b"old-one\nold-two\n").unwrap();

        let mut log = LogFile::open_lazy(&path).unwrap();
        let moved = dir.file("rotate.log.1");
        fs::rename(&path, &moved).unwrap();
        fs::write(&path, b"new-one\nnew-two\nnew-three\n").unwrap();
        assert!(log.poll());
        wait_until_indexed(&mut log);
        assert_eq!(log.line_count(), 3);
        assert_eq!(log.lines(0, 5), vec!["new-one", "new-two", "new-three"]);

        let moved_again = dir.file("rotate.log.2");
        fs::rename(&path, &moved_again).unwrap();
        fs::write(&path, b"final-one\nfinal-two\n").unwrap();
        assert!(log.poll());
        wait_until_indexed(&mut log);
        assert_eq!(log.line_count(), 2);
        assert_eq!(log.lines(0, 5), vec!["final-one", "final-two"]);
    }

    #[test]
    fn lazy_open_gzip_snapshot() {
        use flate2::write::GzEncoder;
        use flate2::Compression;

        let dir = TempDir::new("lazy-gzip");
        let path = dir.file("snapshot.gz");
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(b"g-one\r\ng-two\n").unwrap();
        let compressed = encoder.finish().unwrap();
        fs::write(&path, compressed).unwrap();

        let mut log = LogFile::open_lazy(&path).unwrap();
        assert!(!log.is_indexing());
        assert_eq!(log.index_progress(), 1.0);
        assert!(!log.status().indexing);
        assert!(log.status().is_gzip);
        assert_eq!(log.line_count(), 2);
        assert_eq!(log.lines(0, 5), vec!["g-one", "g-two"]);
        assert!(!log.poll());
    }

    #[test]
    fn reload_starts_lazy_indexing() {
        let dir = TempDir::new("lazy-reload");
        let path = dir.file("reload.log");
        let total = 3500usize;
        let mut content = String::new();
        let mut expected = Vec::with_capacity(total);
        for i in 0..total {
            let line = format!("reload-{i:05}-{}", "y".repeat(70));
            content.push_str(&line);
            content.push('\n');
            expected.push(line);
        }
        assert!(content.len() > TAIL_PREVIEW_BYTES);
        fs::write(&path, &content).unwrap();

        let mut log = LogFile::open(&path).unwrap();
        assert!(!log.is_indexing());
        assert_eq!(log.line_count(), total);

        log.reload();
        assert!(log.is_indexing());
        assert_eq!(log.line_count(), TAIL_PREVIEW_LINES);
        assert_eq!(log.line(0).as_deref(), Some(expected[total - 200].as_str()));
        assert_eq!(log.line(199).as_deref(), Some(expected[total - 1].as_str()));
        wait_until_indexed(&mut log);
        assert_eq!(log.line_count(), total);
        assert_eq!(log.line(3499).as_deref(), Some(expected[3499].as_str()));
        assert_eq!(log.index_progress(), 1.0);
    }

    #[test]
    fn concurrent_cloned_readers_return_correct_lines() {
        fn expected(index: usize) -> String {
            format!("line-{index:05}-{}", "z".repeat(40))
        }
        let dir = TempDir::new("concurrent");
        let path = dir.file("many.log");
        let total = CHECKPOINT_INTERVAL * 6 + 17;
        let mut content = String::new();
        for i in 0..total {
            content.push_str(&expected(i));
            content.push('\n');
        }
        fs::write(&path, &content).unwrap();

        let mut log = LogFile::open(&path).unwrap();
        let mut reader = log.clone_for_search().unwrap();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                for round in 0..40usize {
                    for block in (0..6).rev() {
                        let start =
                            block * CHECKPOINT_INTERVAL + (round + block) % CHECKPOINT_INTERVAL;
                        let count = CHECKPOINT_INTERVAL.min(total - start);
                        let lines = reader.lines(start, count);
                        assert_eq!(lines.len(), count);
                        assert_eq!(lines[0], expected(start));
                        assert_eq!(lines[count - 1], expected(start + count - 1));
                    }
                    assert!(!reader.poll(), "unchanged file poll must be quiet");
                }
            });
            for round in 0..40usize {
                for block in 0..6 {
                    let start =
                        block * CHECKPOINT_INTERVAL + (round * 7 + block) % CHECKPOINT_INTERVAL;
                    let count = CHECKPOINT_INTERVAL.min(total - start);
                    let lines = log.lines(start, count);
                    assert_eq!(lines.len(), count);
                    assert_eq!(lines[0], expected(start));
                    assert_eq!(lines[count - 1], expected(start + count - 1));
                }
                assert!(!log.poll());
            }
        });
    }

    #[test]
    fn rotation_to_large_file_reloads_lazily() {
        let dir = TempDir::new("rotate-lazy");
        let path = dir.file("rotate.log");
        fs::write(&path, b"old\n").unwrap();
        let mut log = LogFile::open(&path).unwrap();

        let moved = dir.file("rotate.log.1");
        fs::rename(&path, &moved).unwrap();
        let total = 100_000usize;
        let mut content = String::new();
        for i in 0..total {
            content.push_str(&format!("new-{i:05}-{}\n", "q".repeat(80)));
        }
        fs::write(&path, content).unwrap();

        assert!(log.poll());
        assert!(
            log.is_indexing(),
            "rotation must start a lazy background index instead of reindexing in poll"
        );
        assert_eq!(log.line_count(), TAIL_PREVIEW_LINES);
        assert_eq!(
            log.display_line(TAIL_PREVIEW_LINES - 1).as_deref(),
            Some(format!("new-{:05}-{}", total - 1, "q".repeat(80)).as_str())
        );
        wait_until_indexed(&mut log);
        assert_eq!(log.line_count(), total);
        assert_eq!(
            log.line(0).as_deref(),
            Some(format!("new-00000-{}", "q".repeat(80)).as_str())
        );
        assert_eq!(
            log.line(total - 1).as_deref(),
            Some(format!("new-{:05}-{}", total - 1, "q".repeat(80)).as_str())
        );
    }

    #[test]
    fn same_size_prefix_rewrite_with_unchanged_tail_reloads() {
        let dir = TempDir::new("rewrite-prefix");
        let path = dir.file("prefix.log");
        let mut old = b"first\nsecond\n".to_vec();
        old.extend_from_slice(&[b'x'; 200]);
        fs::write(&path, &old).unwrap();

        let mut log = LogFile::open(&path).unwrap();
        assert_eq!(log.line_count(), 3);
        let mtime = fs::metadata(&path).unwrap().modified().unwrap();

        // Replace the first newline with a non-newline of the same length while
        // keeping the entire suffix (including the old 64-byte tail) identical.
        let mut new = b"firstXsecond\n".to_vec();
        new.extend_from_slice(&[b'x'; 200]);
        assert_eq!(new.len(), old.len());
        fs::write(&path, &new).unwrap();
        let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_modified(mtime).unwrap();

        assert!(log.poll());
        wait_until_indexed(&mut log);
        assert_eq!(log.line_count(), 2);
        assert_eq!(log.line(0).as_deref(), Some("firstXsecond"));
        assert_eq!(log.line(1).as_deref(), Some("x".repeat(200).as_str()));
    }

    #[test]
    fn larger_rewrite_with_unchanged_tail_reloads_instead_of_extending() {
        let dir = TempDir::new("rewrite-prefix-larger");
        let path = dir.file("prefix-larger.log");
        let mut old = b"old-line\n".to_vec();
        old.extend_from_slice(&[b'x'; 200]);
        old.push(b'\n');
        fs::write(&path, &old).unwrap();

        let mut log = LogFile::open(&path).unwrap();
        assert_eq!(log.line_count(), 2);

        // Same length prefix changed and an appended tail, while the last 64
        // bytes of the old range stay identical.
        let mut new = b"new-line\n".to_vec();
        new.extend_from_slice(&[b'x'; 200]);
        new.extend_from_slice(b"\nextra\n");
        fs::write(&path, &new).unwrap();

        assert!(log.poll());
        wait_until_indexed(&mut log);
        assert_eq!(log.line_count(), 3);
        assert_eq!(log.line(0).as_deref(), Some("new-line"));
        assert_eq!(log.line(1).as_deref(), Some("x".repeat(200).as_str()));
        assert_eq!(log.line(2).as_deref(), Some("extra"));
    }

    #[test]
    fn display_lines_caps_large_line_and_streams_oversized_blocks() {
        let dir = TempDir::new("display-cap");
        let path = dir.file("one-line.log");
        let long_len = (2 * MAX_CHECKPOINT_BYTES + 4096) as usize;
        let mut content = vec![b'a'; long_len];
        content.push(b'\n');
        content.extend_from_slice(b"second\r\nthird");
        fs::write(&path, content).unwrap();

        let mut log = LogFile::open(&path).unwrap();
        assert_eq!(log.line_count(), 3);
        if let Content::Plain(plain) = &log.content {
            assert!(
                plain.checkpoints.len() >= 2,
                "giant line must add a checkpoint"
            );
            assert!(
                plain.checkpoints[1].offset > MAX_CACHEABLE_BLOCK_BYTES,
                "test must exercise the streaming oversized-block path"
            );
        }

        let displayed = log.display_line(0).unwrap();
        assert!(displayed.ends_with('…'));
        assert!(displayed.len() <= DISPLAY_LINE_MAX_BYTES + '…'.len_utf8());
        assert_eq!(
            log.display_lines(0, 3),
            vec![displayed, "second".to_owned(), "third".to_owned()]
        );

        let full = log.line(0).unwrap();
        assert_eq!(full.len(), long_len);
        assert_eq!(
            log.lines(0, 3),
            vec![full, "second".to_owned(), "third".to_owned()]
        );
    }

    #[test]
    fn streaming_utf16_oversized_block_caps_display_line() {
        let dir = TempDir::new("display-cap-utf16");
        let path = dir.file("utf16-large.log");
        let long_chars = (MAX_CACHEABLE_BLOCK_BYTES as usize / 2) + 2048;
        let mut bytes = utf16_le("first\r\n");
        for _ in 0..long_chars {
            bytes.extend_from_slice(&0x0061u16.to_le_bytes());
        }
        for unit in "\nsecond\r\n".encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        fs::write(&path, bytes).unwrap();

        let mut log = LogFile::open(&path).unwrap();
        assert_eq!(log.status().encoding, EncodingKind::Utf16Le);
        assert_eq!(log.line_count(), 3);
        let displayed = log.display_lines(0, 3);
        assert_eq!(displayed.len(), 3);
        assert_eq!(displayed[0], "first");
        assert!(displayed[1].ends_with('…'));
        assert!(displayed[1].len() <= DISPLAY_LINE_MAX_BYTES + '…'.len_utf8());
        assert_eq!(displayed[2], "second");
    }

    #[test]
    fn stream_lines_chunks_giant_line_and_stops_early() {
        let dir = TempDir::new("stream-chunks");
        let path = dir.file("giant.log");
        let giant_len = (2 * MAX_CHECKPOINT_BYTES + 4096) as usize;
        let mut content = String::with_capacity(giant_len + 128);
        content.push_str(&"a".repeat(giant_len));
        content.push_str("NEEDLE");
        content.push_str(&"b".repeat(100));
        content.push('\n');
        content.push_str("tail\n");
        fs::write(&path, content).unwrap();

        let mut log = LogFile::open(&path).unwrap();
        assert_eq!(log.line_count(), 2);

        let mut chunks: Vec<(usize, usize, bool)> = Vec::new();
        let complete = log
            .stream_lines(0, 2, |line, text, is_last| {
                chunks.push((line, text.len(), is_last));
                false
            })
            .unwrap();
        assert!(complete);
        let line0: Vec<_> = chunks.iter().filter(|chunk| chunk.0 == 0).collect();
        assert!(line0.len() > 2, "giant line must stream in multiple chunks");
        assert!(
            chunks.iter().all(|chunk| chunk.1 <= STREAM_CHUNK_BYTES),
            "chunks must stay bounded"
        );
        assert!(line0[..line0.len() - 1].iter().all(|chunk| !chunk.2));
        assert!(line0.last().unwrap().2);
        assert_eq!(
            line0.iter().map(|chunk| chunk.1).sum::<usize>(),
            giant_len + "NEEDLE".len() + 100
        );
        let line1: Vec<_> = chunks.iter().filter(|chunk| chunk.0 == 1).collect();
        assert_eq!(line1.len(), 1);
        assert!(line1[0].2);

        let mut visited = 0usize;
        let complete = log
            .stream_lines(0, 2, |line, text, _is_last| {
                visited += 1;
                assert_eq!(line, 0);
                assert!(!text.is_empty());
                true
            })
            .unwrap();
        assert!(!complete);
        assert_eq!(visited, 1, "stopping on the first chunk must skip the rest");
    }

    #[test]
    fn stream_lines_streams_giant_utf16_line() {
        let dir = TempDir::new("stream-utf16");
        let path = dir.file("giant-utf16.log");
        let long_chars = (MAX_CACHEABLE_BLOCK_BYTES as usize / 2) + 4096;
        let mut bytes = utf16_le("first\r\n");
        for _ in 0..long_chars {
            bytes.extend_from_slice(&0x0061u16.to_le_bytes());
        }
        for unit in "NEEDLE\r\ntail\r\n".encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        fs::write(&path, bytes).unwrap();

        let mut log = LogFile::open(&path).unwrap();
        assert_eq!(log.status().encoding, EncodingKind::Utf16Le);
        assert_eq!(log.line_count(), 3);
        let mut line_lens = [0usize; 3];
        let mut max_chunk = 0usize;
        let mut line1_chunks = 0usize;
        let complete = log
            .stream_lines(0, 3, |line, text, _is_last| {
                line_lens[line] += text.len();
                max_chunk = max_chunk.max(text.len());
                if line == 1 {
                    line1_chunks += 1;
                }
                false
            })
            .unwrap();
        assert!(complete);
        assert_eq!(line_lens[0], "first".len());
        assert_eq!(line_lens[1], long_chars + "NEEDLE".len());
        assert_eq!(line_lens[2], "tail".len());
        assert!(line1_chunks > 1);
        assert!(max_chunk <= STREAM_CHUNK_BYTES);
    }
}
