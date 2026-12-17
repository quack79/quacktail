# QuackTail (Rust prototype)

A small Rust + egui/eframe prototype of QuackTail, the Windows log-tail viewer
(C#/WinForms), built to find out whether a Rust rewrite would feel better with
huge log files: fast to open, smooth to scroll, light on memory.

This repository is standalone and unrelated to the main QuackTail source tree.

## Run

```sh
cargo build --release
./target/release/quacktail-rs logs/big-1gb.log          # any number of files open as tabs
```

Generate test logs with the `genlog` binary:

```sh
cargo run --release --bin genlog -- gen logs/big-1gb.log --lines 10000000   # ~1.06 GB
cargo run --release --bin genlog -- gen logs/small.log --lines 4000
cargo run --release --bin genlog -- gen logs/old.log.gz --lines 2000 --gzip
cargo run --release --bin genlog -- append logs/big-1gb.log --rate 1000 --duration 60
```

Set `QUACKTAIL_TIMING=1` to print timing traces to stderr: process start to
first frame, open time, indexing completion, and per-frame UI work.

### Keys and controls

| Action | Shortcut / place |
| --- | --- |
| Open file | File > Open…, Ctrl/Cmd+O, or Open… in the tab bar; files can also be dropped on the window |
| Find (next / previous) | Ctrl/Cmd+F; Enter = next, Shift+Enter = previous, Esc closes |
| Go to line | Ctrl/Cmd+G (1-based line number) |
| Follow toggle | Toolbar `Follow`, or scroll to the bottom; scrolling up pauses it |
| Highlight rules | View > Highlighting… or the toolbar button |
| Dark / light theme | View > Dark / Light, toolbar `Theme`, or Ctrl/Cmd+T (persisted) |

## What is in the prototype

- **Tail engine** (`src/engine/`): sparse byte-offset index (one checkpoint per
  1024 lines), lazy block reads, instant tail preview with background indexing,
  follow-appends, truncation and rotation/replacement detection, missing-file
  recovery, `.gz` snapshots, UTF-8/UTF-16 LE/BE BOM detection with Windows-1252
  fallback (via `encoding_rs`).
- **UI** (`src/app.rs`, `src/main.rs`): eframe 0.36 (glow) window, multiple
  tabs, virtualised log view (`ScrollArea::show_rows`) with 10M rows, follow
  with scroll-up pause, status bar (line count / size / encoding / gzip /
  following / indexing progress), dark and light themes, native open dialog
  (`rfd`), drag-and-drop.
- **Highlighting and search** (`src/highlight.rs`, `src/search.rs`): ordered
  text or regex rules → line colour with defaults ERROR (red), WARN (amber),
  INFO (normal); rule editor with enable/disable, text/regex, case sensitivity,
  colour picker, validation, Up/Down reordering. Find next/previous with
  wrap-around, hit-row highlight, jump-to-line.
- **Bench tool** (`src/bin/genlog.rs`): deterministic log generator (`gen
  --lines` / `--size`, optional `--gzip`) and real-time appender (`append
  --rate --duration`).

## Out of scope

Plugin system, installer, settings database/config migration, event log
viewer, tray icon, monitors/notifications, external tools, MRU, bookmarks,
text selection/copy, line wrapping, background search, regex search. The
prototype has no CLI flags other than the file paths.

## Design notes

- **Opening**: `LogFile::open_lazy` reads the first 64 KiB for encoding detection,
  decodes the last ≤256 KiB into a preview of the last 200 lines, and returns in
  ~10 ms. A background thread builds the checkpoint index in one streaming pass
  (no file contents retained). `poll()` drains progress and adopts the index;
  `is_indexing()` / `index_progress()` drive the status bar. The synchronous
  `LogFile::open` used by tests and tools builds the same index inline.
- **Random access**: `line(n)` / `lines(n, k)` seek to checkpoint
  `n / 1024 * 1024` and decode forward into a 2-block cache (≤1024 lines per
  block). Index memory is 8 bytes per 1024 lines (~78 KB for 10M lines);
  the decoded window is fetched once per frame.
- **Follow / rotation**: `poll()` is a stat + file-identity check; growth scans
  only the new bytes; a different file identity (replacement/rotation) or a
  shorter length (truncation) triggers a fresh lazy load. A missing file keeps
  the last content and shows the error in the status bar.
- **Encodings**: UTF-8 BOM, UTF-16 LE/BE BOM, strict-UTF-8 sample detection, and
  Windows-1252 fallback; CRLF is stripped. UTF-8 line offsets are byte offsets;
  UTF-16 scans 2-byte code units.
- **Gzip**: `.gz` extension or magic bytes; decompressed into memory as a
  read-only snapshot and reloaded when the archive changes.
- **Highlight rules**: first enabled matching rule wins. A rule with no colour
  (`None`, e.g. the default INFO rule) yields normal text and stops later
  rules, so new rules are inserted at the top and can be moved with Up/Down.

## Measurements

Environment: macOS 24.6 (arm64), 16 GB RAM, 1920×1080 display, Rust 1.96.1,
release build. Test volume `/Volumes/Ext` is a slow external volume: writing
the 1 GB test file took 25.6 s (≈41 MB/s) and cold reads run at ≈40 MB/s.
Test file: 10,000,000 lines, 1,060,019,963 bytes (1010.9 MiB, ≈106 B/line).
Numbers come from `QUACKTAIL_TIMING=1` traces, `ps` RSS and a release-mode
probe using `LogFile` / `search` directly.

| Measurement | Result |
| --- | --- |
| Startup, empty window | first frame 133 ms; RSS 72 MB (`phys_footprint` 64 MB) — the egui/glow baseline |
| Open 1 GB file (lazy) | preview (last 200 lines) in **9.6–10.9 ms**; first frame 150–167 ms after process start |
| Full 10M-line index, cold cache on this volume | completes at **t = 26.6 s** in the background; window shows the tail immediately, status bar shows progress (9% → 72% → 100%), UI work 0.15–0.30 ms/frame meanwhile |
| Full 10M-line index, warm page cache | 218–238 ms (`LogFile::open` probe; synchronous) |
| Memory with 1 GB / 10M-line log open | RSS **67–78 MB** across the session; the empty-window baseline is already 72 MB RSS (64 MB `phys_footprint`), so the engine itself adds only a few MB (78 KB index + ≤2 decoded blocks) |
| Follow at 1000 lines/s (25 s, 25,000 appended) | view pinned to the newest line; line count matches `wc -l` (25,400); 5.3–6.6% CPU of one core (10 Hz poll repaint); RSS 79–88 MB with 3 tabs open |
| Scrolling / jumping 10M rows | UI work avg **0.28–0.55 ms/frame**, max 5–7 ms (frame that decodes a new 1024-line block); 1000× visible-window fetch = 1.28 ms (1.3 µs each); jump to line 5,000,000 lands correctly |
| Search hit near the viewport | 0.16–0.18 ms in the engine probe ("ERROR": line 4 from top, line 9,999,963 from end) |
| Search miss over 10M lines | 1.39 s forward / 1.99 s backward in the probe; the UI blocks for **1.39 s** on that frame (no-match search) — search is synchronous |
| Rotation / truncation | rename + recreate and shorter overwrite are picked up within ~1 s; line count and content reload |
| Gzip | 2,000-line archive (31.3 KB on disk) loads as a snapshot in <1 ms |

## Known limits

- Search is synchronous: a full-file miss on 1 GB freezes the window for
  ~1.4 s. A worker thread with progress/cancel is required before this is
  shippable.
- `.gz` files are decompressed into memory (not streamed like the C# version),
  and are read-only snapshots.
- A file rewritten in place to the same or a larger size between two polls is
  not detected (identity and shrink checks only); appends to an existing file
  are.
- Lines longer than the viewport are truncated, not wrapped or horizontally
  scrollable; text cannot be selected or copied.
- The scroll offset is `f32` (egui): at 10M rows × 18 px the bottom tolerance is
  scaled to compensate for 16 px steps; no visual glitches were observed.
- Built and tested on macOS only. The code uses cross-platform APIs (`std`,
  `same-file`, `encoding_rs`, `flate2`, `memchr`, `regex`, `rfd`, eframe) but
  has not been compiled on Windows or Linux yet.
- No C# QuackTail was run for comparison (WinForms is Windows-only); the
  comparison above is architectural, from reading `LogFileStream.cs`,
  `LogFileCache.cs` and `LogFileGZipStream.cs`.

## Layout

```
src/lib.rs          library root (engine, highlight, search, app)
src/main.rs         eframe entry point
src/app.rs          egui UI
src/engine/mod.rs   LogFile: index, lazy open, follow, rotation, gzip, tests
src/engine/encoding.rs  detection and line scanning/decoding, tests
src/highlight.rs    keyword rules, tests
src/search.rs       find forward/backward, jump-to-line parsing, tests
src/bin/genlog.rs   log generator and real-time appender
```

Checks: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
`cargo test` (50 tests: engine, highlight, search, genlog).
