# QuackTail

[![CI](https://github.com/quack79/quacktail/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/quack79/quacktail/actions/workflows/ci.yml)

QuackTail v1.0 is a full rewrite in Rust + egui/eframe of QuackTail, the
desktop log-tail viewer. It replaces the C#/WinForms QuackTail 3.x line and is
designed for huge log files: fast to open, smooth to follow and scroll, light on
memory. See [CHANGELOG.md](CHANGELOG.md) for the v1.0.0 release notes.

QuackTail v1.0 ships as portable zips for Windows x64 and macOS universal
(aarch64 + x86_64, minimum macOS 11); there is no installer. Settings start
fresh (`quacktail.json`) and C# 3.x settings/sessions are not imported.

## Run

```sh
cargo build --release
./target/release/QuackTail logs/big-1gb.log          # any number of files open as tabs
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

### Downloads and portable zip

Release builds are published on the
[Releases page](https://github.com/quack79/quacktail/releases) as two zips
plus one combined `SHA256SUMS.txt`:

- `QuackTail-<version>-win-x64.zip` — Windows x64; flat archive with
  `QuackTail.exe`, `LICENSE`, `README.md`, `THIRD-PARTY-LICENSES.html`. Extract
  it to any folder and run `QuackTail.exe`; no installer is involved.
- `QuackTail-<version>-macos-universal.zip` — macOS universal (aarch64 +
  x86_64, minimum macOS 11); contains `QuackTail.app` at the zip root with
  `LICENSE`, `README.md`, `THIRD-PARTY-LICENSES.html` beside it. Extract it and
  open `QuackTail.app`; no installer is involved.

`SHA256SUMS.txt` is a single combined file in the release containing the
lowercase SHA-256 line for each zip.

#### Windows packaging

`scripts/package.ps1` builds the Windows x64 release and packages it as
`dist/QuackTail-<version>-win-x64.zip` (flat archive: `QuackTail.exe`,
`LICENSE`, `README.md`, `THIRD-PARTY-LICENSES.html`) plus
`dist/SHA256SUMS.txt` with the zip's lowercase SHA-256. `-Tag v<version>` also
checks the tag matches `Cargo.toml` (the release workflow does this), and
`-Exe <path>` packages an existing executable without calling cargo.

```sh
pwsh scripts/package.ps1 -Tag v1.0.0
```

#### macOS packaging

`scripts/package-macos.sh` builds both Rust targets with `--release --locked`,
lipo-joins them into a universal binary, assembles and ad-hoc signs
`dist/QuackTail-<version>-macos-universal/QuackTail.app`, and zips it with
`ditto -c -k --keepParent` to `dist/QuackTail-<version>-macos-universal.zip`
(`QuackTail.app` at the zip root plus `LICENSE`, `README.md`,
`THIRD-PARTY-LICENSES.html` beside it). It appends the zip's lowercase SHA-256
line to `dist/SHA256SUMS.txt` and verifies the zip contents. `--tag v<version>`
fails unless the tag matches `Cargo.toml` (mirroring `scripts/package.ps1`).

```sh
scripts/package-macos.sh --tag v1.0.0
```

The macOS bundle's `Info.plist` uses `CFBundleName` QuackTail,
`CFBundleIdentifier` `io.github.quack79.quacktail`,
`CFBundleShortVersionString`/`CFBundleVersion` `1.0.0`, and
`NSHighResolutionCapable`, with icon `QuackTail.icns` generated from the
`assets/icon/` PNGs by `scripts/generate-icns.sh` and committed at
`assets/macos/QuackTail.icns`.

#### First launch on macOS (ad-hoc signed, not notarized)

The macOS app is **ad-hoc code signed only** (`codesign --force --deep -s -`);
it is **not notarized** and has no Developer ID. On first launch of a
downloaded copy, right-click `QuackTail.app` > **Open** (then confirm Open), or
use **System Settings > Privacy & Security > Open Anyway** (macOS 15+, or if
right-click Open is unavailable). After that it opens normally.

### Settings and portable mode

Settings live in `%LOCALAPPDATA%\QuackTail\quacktail.json` on Windows,
`~/Library/Application Support/QuackTail/` on macOS (with `quacktail.json` and
`logs/` there) and `$XDG_CONFIG_HOME/QuackTail/` (or `~/.config/QuackTail/`)
elsewhere; logs go in the `logs/` subfolder there (corrupt settings are moved
aside to `quacktail.json.bad`).

Portable mode: put an empty file named `portable` (or a `quacktail.json`)
next to `QuackTail.exe` on Windows, or **beside `QuackTail.app`** (in the folder
containing the app, not inside the `.app` bundle) on macOS. Settings, sessions
and logs then live in that folder instead of `%LOCALAPPDATA%\QuackTail` (or
`~/Library/Application Support/QuackTail`).

The portable zips do not include the `portable` marker, so an extracted copy
keeps settings in the platform default until you create the empty `portable`
file (or a `quacktail.json`) next to `QuackTail.exe` (Windows) or beside
`QuackTail.app` (macOS). With the marker the whole folder is self-contained
and can be moved or deleted without leaving state behind.

### Keys and controls

Shortcut labels use **Cmd** on macOS (e.g. `Cmd+O`, `Cmd+F`, `Cmd+C`,
`Cmd+Shift+O`, `Cmd+F2`) and **Ctrl** on Windows/Linux; the table's `Ctrl/Cmd`
means Cmd on macOS and Ctrl elsewhere. Menu items, context menus and tooltips
show the platform's label.

| Action | Shortcut / place |
| --- | --- |
| Open file | File > Open…, Ctrl/Cmd+O, or Open… in the tab bar; files can also be dropped on the window |
| Open wildcard monitor | File > Open Wildcard Monitor…, Ctrl/Cmd+Shift+O |
| Close tab | Ctrl/Cmd+F4, or the tab context menu |
| Sessions | File > Open Session… / Save Session… / Close Session (`*.qtsession`) |
| Find (next / previous) | Ctrl/Cmd+F; Enter = next, Shift+Enter = previous, F3 = next, Shift+F3 = previous; Esc cancels a running search (otherwise closes) |
| Go to line | Ctrl/Cmd+G (1-based line number) |
| Follow toggle | Toolbar `Follow`, or scroll to the bottom; scrolling up pauses it |
| Highlight rules | View > Highlighting… or the toolbar button |
| Next / previous highlight | Alt+Down / Alt+Up |
| Quick keyword bar | Toolbar per tab: keyword, Highlight + colour, Filter, Invert |
| Bookmarks | Ctrl/Cmd+F2 toggle, F2 next, Shift/Cmd+F2 previous, Edit > Clear Bookmarks |
| Copy / select all | Ctrl/Cmd+C / Ctrl/Cmd+A; double-click selects a word |
| Clear / Reopen / Pause | Ctrl/Cmd+L / Ctrl/Cmd+R / Edit > Pause Window |
| View options | View > View Options… (per tab, Apply to All, Save as Default) |
| Tiling | Window > Tabs, Tile Horizontally, Tile Vertically, Close All |
| Dark / light / system theme | View > Light / Dark / Follow system, or Ctrl/Cmd+T (persisted) |
| Always on top | File > Always on top |

## Features in v1.0

- **Tail engine** (`src/engine/`): sparse byte-offset index (one checkpoint per
  1024 lines), lazy block reads, instant tail preview with background indexing,
  follow-appends, truncation, rotation/replacement and in-place rewrite
  detection, missing-file recovery, `.gz` snapshots, UTF-8/UTF-16 LE/BE BOM
  detection with Windows-1252 fallback (via `encoding_rs`) and a per-file
  encoding picker in the status bar.
- **UI** (`src/app.rs`, `src/main.rs`, `src/ui/`): eframe 0.36 (glow) window,
  multiple tabs, virtualised log view (`ScrollArea::show_rows`) with 10M rows,
  horizontal scrolling for long lines, text selection/copy, bookmarks, follow
  with scroll-up pause, status bar (line count / size / encoding / gzip /
  following / indexing progress), Light/Dark/Follow system themes, split and
  tiled layouts, non-blocking native open dialog (`rfd::AsyncFileDialog` on a
  worker thread), drag-and-drop, sessions, per-tab View Options, AccessKit
  accessibility exposed for the window, tabs, menus and visible rows.
- **Highlighting and search** (`src/highlight.rs`, `src/search.rs`,
  `src/filter.rs`): ordered text or regex rules with keyword-only or whole-line
  colouring, text/background colours, alert marker, hit counter, defaults
  ERROR (red), WARN (amber), INFO (normal); rule editor with enable/disable,
  text/regex, case sensitivity, colour picker, validation, Up/Down reordering.
  Quick keyword bar for highlight, filter and invert; Goto Next/Previous
  Highlight; Find next/previous with match case, wrap-around, hit-row
  highlight, jump-to-line; search runs on a cancellable worker thread with
  progress (`Searching… N%`).
- **Shell and platform** (`src/platform/`, `src/settings/`): command line
  (files, `.qtsession` sessions, wildcards, `--help`, `--version`), single
  instance forwarding paths to the running window over an authenticated local
  channel (named pipe on Windows, Unix domain socket on macOS), recent files and
  sessions, wildcard monitor, app log and crash log, Check for Updates, About
  dialog, portable mode, window state and Always on top.
- **Follow watcher** (`src/engine/watch.rs`): `notify` file-change notifications
  (kqueue on macOS, ReadDirectoryChangesW on Windows, inotify on Linux) with
  200 ms batch coalescing, per-row galley caching and low-frequency fallback
  polling.
- **Windows shell** (`src/main.rs`, `build.rs`, `assets/`): release builds use
  the Windows GUI subsystem (no console window), embed `assets/icon/QuackTail.ico`
  plus a VERSIONINFO resource (generated in `build.rs` from `Cargo.toml`) in the
  executable and set the eframe window icon from the 256 px PNG.
- **macOS bundle** (`assets/macos/QuackTail.icns`, `scripts/package-macos.sh`):
  universal (aarch64 + x86_64, minimum macOS 11) `QuackTail.app` with
  Info.plist identity `io.github.quack79.quacktail`, committed `.icns` icon,
  ad-hoc signing performed by the packaging script, and Cmd-based shortcut
  labels/menu items. Settings and logs live under
  `~/Library/Application Support/QuackTail/`; portable mode uses a marker
  beside the app.
- **Bench tool** (`src/bin/genlog.rs`): deterministic log generator (`gen
  --lines` / `--size`, optional `--gzip`) and real-time appender (`append
  --rate --duration`).

## Not in v1.0

Plugin system, installer, settings/session import from QuackTail 3.x, event log
viewer, tray icon, monitors/notifications, external tools, regex search in
Find, line wrapping, detached OS windows (views stay in the main window as tabs
or tiled panes), ARM64 Windows, 32-bit builds, Linux builds, and macOS
notarization/Developer ID signing.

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
  [docs/qa-checklist.md](docs/qa-checklist.md) has not been run either. CI runs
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

## Layout

```
src/lib.rs            library root (engine, highlight, search, app)
src/main.rs           eframe entry point
src/app.rs            eframe App glue over UiState
src/actions.rs        action registry, shortcuts, menu placement
src/config.rs         settings/session/view config model
src/filter.rs         filtered line index for quick filter
src/highlight.rs      keyword rules, spans, hit counters
src/search.rs         find forward/backward, background SearchJob, jump-to-line
src/selection.rs      text selection model
src/bookmarks.rs      per-tab bookmarks
src/session.rs        .qtsession save/open/restore
src/recent.rs         recent files and sessions
src/engine/           LogFile index/lazy open/follow/rotation/gzip, encoding, watcher, wildcard
src/ui/               tabs, view, toolbar, find, status, menu, dialogs, theme, layout, window
src/platform/         CLI, single instance (named pipe / Unix socket), update check, logging
src/settings/         settings paths/portable mode and store
src/bin/genlog.rs     log generator and real-time appender
scripts/package.ps1   Windows x64 zip (QuackTail-<version>-win-x64.zip) + SHA256SUMS.txt
scripts/package-macos.sh  universal macOS zip (QuackTail-<version>-macos-universal.zip), ad-hoc signed app, SHA256SUMS.txt
scripts/generate-icns.sh  generates assets/macos/QuackTail.icns from assets/icon PNGs
.github/workflows/    ci.yml (fmt/clippy/test on Linux, Windows, macOS), release.yml (both zips + combined SHA256SUMS draft release)
docs/qa-checklist.md  manual Windows and macOS QA checklist (not yet run for v1.0.0)
build.rs              Windows icon + VERSIONINFO resource embedding (no-op elsewhere)
assets/icon/          QuackTail.ico (16-256 px), quacktail-16..256.png
assets/macos/         QuackTail.icns
```

Checks: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
`cargo test`; cross-target `cargo check --all-targets --target
x86_64-pc-windows-msvc` and `--target x86_64-unknown-linux-gnu`. Measured
before/after comparisons in the table re-ran the pre-fix binary (`dc1ce86`) on
the same Mac in the same session.

## Releasing

Release notes live in [CHANGELOG.md](CHANGELOG.md). The v1.0.0 notes match the
version in `Cargo.toml`; v1.0.0 ships as portable zips for Windows (x64) and
macOS (universal, minimum macOS 11). CI (`.github/workflows/ci.yml`) runs
`cargo fmt --check` on Linux and clippy/tests on Linux, Windows and macOS.

`.github/workflows/release.yml` builds both zips in separate jobs, combines
their checksums into one combined `SHA256SUMS.txt`, and creates **one draft**
GitHub Release with both zips and `SHA256SUMS.txt` attached; publishing the
draft is a manual step via the Releases page. On a `v*` tag pushed to
`quack79/quacktail` it:

- fails the job unless the tag is exactly `v` plus the `version` in
  `Cargo.toml` (e.g. `v1.0.0` for `version = "1.0.0"`),
- runs `scripts/package.ps1 -Tag <tag>` to build and package
  `QuackTail-<version>-win-x64.zip`,
- runs `scripts/package-macos.sh --tag <tag>` to build and package
  `QuackTail-<version>-macos-universal.zip`,
- uploads each zip as a workflow artifact (`quacktail-<version>-win-x64`,
  `quacktail-<version>-macos-universal`),
- combines the checksums into one `SHA256SUMS.txt` and attaches both zips plus
  `SHA256SUMS.txt` to the single **draft** GitHub Release; publishing the draft
  is manual.

Dry run on a test tag: dispatch the workflow by hand; it validates the tag,
builds, packages and uploads the artifacts, but creates no release.

```sh
gh workflow run release.yml -R quack79/quacktail --ref main -f tag=v1.0.0
gh run download -R quack79/quacktail -n quacktail-1.0.0-win-x64
gh run download -R quack79/quacktail -n quacktail-1.0.0-macos-universal
```

Dispatching with a mismatched tag (e.g. `-f tag=v0.9.9`) fails at the version
check in `scripts/package.ps1` / `scripts/package-macos.sh`.

Before tagging, run `cargo fmt --check`, `cargo clippy --all-targets -- -D
warnings`, and `cargo test`. The manual runtime QA checklist
([docs/qa-checklist.md](docs/qa-checklist.md)) was not run for v1.0.0 (owner
decision 2026-12-18; Windows QA skipped); CI covers unit tests on Linux,
Windows and macOS, and the release workflow builds both zips.

## Licence and credits

QuackTail is licensed under the GNU General Public License v3.0 only
(GPL-3.0-only); see [LICENSE](LICENSE) for the full text.

QuackTail is a fork of [SnakeTail](https://github.com/snakefoot/snaketail-net)
by Rolf Kristensen (snakefoot), by way of
[sunnybug/snaketail-net](https://github.com/sunnybug/snaketail-net). The Rust
rewrite follows the C# QuackTail 3.1.1 source, so the SnakeTail and C#
QuackTail copyrights and GPL-3.0-only terms apply.

Third-party Rust crate licences and notices are in
[THIRD-PARTY-LICENSES.html](THIRD-PARTY-LICENSES.html); regenerate them with
`cargo about generate -o THIRD-PARTY-LICENSES.html about.hbs`.
