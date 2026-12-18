# Design notes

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
- **Open dialog**: `pick_and_open` creates `rfd::AsyncFileDialog::pick_file()`
  inside a named worker thread, awaits it with `pollster`, drops the
  `FileHandle` after taking its path, sends the result over an `mpsc` channel
  and requests a repaint. The UI polls the channel non-blockingly and joins the
  worker once the dialog closes/cancels.
- **Follow / rotation**: `LogWatcher` watches the file's parent directory (plus
  the file itself on macOS kqueue) and wakes egui only when events arrive,
  coalescing bursts into at most one wake per 200 ms slot (the first event after
  idle wakes immediately). Pending events are drained as one `LogFile::poll()`
  batch; a fallback poll runs every 2 s while following/indexing and every 5 s
  idle for network drives where notifications do not arrive. `poll()` is a stat
  + file-identity check; growth scans only the new bytes; a different file
  identity (replacement/rotation) or a shorter length (truncation) triggers a
  fresh lazy load and bumps `reload_generation()`, which re-arms the watcher. A
  missing file keeps the last content and shows the error in the status bar.
- **Row rendering cache**: each tab caches visible rows as one combined
  line-number + text galley with the highlight colour (plus the raw line for
  change checks). Rows that persist between frames skip highlighting,
  truncation and layout; the cache is invalidated by width/theme/highlighter/
  scale changes, a font-atlas canary, reloads and a 120-frame age cap.
- **Background search**: `SearchJob::start` clones a reader from the indexed
  `LogFile` (`checkpoints` + duplicated file handle; no re-indexing) and scans
  1024-line windows on a `quacktail-search` worker with an atomic cancel flag
  and line-progress counter. The UI polls it non-blockingly, shows
  `Searching… N%`, cancels on Esc/close/edit and joins on drop. Lines appended
  during a search are not part of that search's snapshot.
- **Accessibility / Windows**: eframe's `accesskit` feature is enabled; only
  rows laid out by `ScrollArea::show_rows` get a `Label` AccessKit node (with
  `Line N: text`), so the full multi-million-row log is never exposed. Tab close
  buttons get descriptive labels. `#![cfg_attr(not(debug_assertions),
  windows_subsystem = "windows")]` hides the release console; `build.rs`
  generates and embeds the icon/VERSIONINFO resource via `embed-resource`
  (no-op off Windows), and `main.rs` loads `assets/icon/quacktail-256.png` as
  the window icon.
  `rust-version = "1.95"` matches eframe 0.36's declared MSRV.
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
| Startup, empty window | first frame 89–284 ms across runs (window/font init varies); RSS ~67 MB |
| Open 1 GB file (lazy) | preview (last 200 lines) in **10–23 ms** on this external volume; first frame ~150–400 ms after process start |
| Full 10M-line index, cold cache on this volume | completes at **t = 26.5 s** in the background; window shows the tail immediately, status bar shows progress (9% → 72% → 100%), UI work 0.25–0.35 ms/frame meanwhile |
| Full 10M-line index, warm page cache | 218–238 ms (`LogFile::open` probe; synchronous) |
| Memory with 1 GB / 10M-line log open | RSS **66–80 MB** across the session; the engine itself adds only a few MB (78 KB index + ≤2 decoded blocks) |
| Idle CPU with a log open, no changes (follow on) | **0.0–1.5% CPU** instantaneous samples (mean ≈0.6% of one core: one frame per 2 s fallback tick, 6–7 threads); previous 10 Hz poll was 3.9–4.6% (mean ≈4.3%) |
| Follow at 1000 lines/s (12 s, 12,000 appended) | view pinned to the newest line; line count matches `wc -l` (112,000); **2.2–4.2% CPU** across runs (mean ≈3–3.7%; old 10 Hz poll re-measured 7.5–8.5%, earlier README run 5.3–6.6%); UI work **3.0–3.5 ms/frame**, max 7.7–11.4 ms, 0 frames >16 ms; ~5 batched updates/s (200 ms slots); RSS 73–80 MB |
| Scrolling / jumping 10M rows | UI work avg **0.28–0.55 ms/frame**, max 5–7 ms (frame that decodes a new 1024-line block); 1000× visible-window fetch = 1.28 ms (1.3 µs each); jump to line 5,000,000 lands correctly |
| Search hit near the viewport | 0.16–0.18 ms in the engine probe ("ERROR": line 4 from top, line 9,999,963 from end) |
| Search miss over 10M lines | worker thread scans outside the UI (warm probe: 1.39 s forward / 1.99 s backward; can be longer when the file is not in page cache); **UI stays responsive**: during a miss, 150 frames over ~9 s took 36 ms total (**0.24 ms/frame avg**) and no >16 ms frame was added by the search (previous synchronous version blocked the UI for 1.39 s); status shows `Searching… N%`, Esc cancels |
| Open dialog | worker thread (`AsyncFileDialog`); on macOS with the Open sheet open and 1000 lines/s appending, UI work was 3.19 ms/frame avg, max 6.85 ms; thread count 9 → 10 → 9 after cancel (previous synchronous dialog blocked the UI) |
| Rotation / truncation | watcher events trigger poll immediately on rename+recreate and shorter overwrite (fallback poll 2 s following / 5 s idle); line count and content reload |
| Gzip | 2,000-line archive (31.3 KB on disk) loads as a snapshot in <1 ms |

## Known limits

- **Manual runtime QA was not run for v1.0.0** (owner decision 2026-12-18):
  Windows QA was skipped, and the macOS manual checklist in
  [docs/qa-checklist.md](qa-checklist.md) has not been run either. CI runs
  fmt on Linux and clippy/unit tests on Linux, Windows and macOS; the release
  workflow builds both release zips. The macOS app is ad-hoc signed only and
  not notarized (no Developer
  ID), so first launch of a downloaded copy needs right-click Open or Privacy &
  Security > Open Anyway; x86_64/Intel Macs, macOS 11, and Gatekeeper behavior
  of browser-downloaded quarantined copies remain untested.
- Background search runs against a reader snapshot cloned when the search
  starts, so lines appended while it runs are not included until the next
  search. Cancelling stops at the next 1024-line chunk boundary (typically a
  few ms, bounded by one disk read).
- `.gz` files are decompressed into memory (not streamed like the C# version),
  and are read-only snapshots.
- Quick Filter regex matching across more than 256 KiB of a single giant line
  is approximate: the filter engine streams oversized lines in a 256 KiB
  sliding window, so a match spanning more than that window inside one line may
  be missed.
- Find searches plain text, not regular expressions.
- Settings and sessions use the v1.0 JSON format; C# 3.x `xQuackTail.db`
  settings and `.xml` sessions are not imported.
- Sessions save each log's path as an absolute path, so a saved session keeps
  working when opened from another folder (missing logs are skipped with a
  message).
- The scroll offset is `f32` (egui): at 10M rows × 18 px the bottom tolerance is
  scaled to compensate for 16 px steps; no visual glitches were observed.
- macOS uses notify's kqueue backend (watches both the file and its parent
  directory): FSEvents does not report writes to a still-open file until close.
  On network drives without reliable notifications the 2 s/5 s fallback poll
  still updates the view, at the cost of that latency.
- No C# QuackTail was run for comparison (WinForms is Windows-only); the
  comparison above is architectural, from reading `LogFileStream.cs`,
  `LogFileCache.cs` and `LogFileGZipStream.cs`.
