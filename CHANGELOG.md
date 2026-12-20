# Changelog

## v1.0.1 — 2026-12-20

### Fixed

- Fixed a crash in the update check on startup.

## v1.0.0 — 2026-12-18

QuackTail v1.0 is a full rewrite in Rust (egui/eframe), replacing the C#
QuackTail 3.x line. It is still the same small log-tail viewer for huge log
files, now with a lightweight, responsive UI and portable zips for Windows x64
and macOS universal (aarch64 + x86_64, minimum macOS 11) instead of an
installer.

### Performance

- Opening a 1 GB (10M-line) log shows the tail preview in about 10–23 ms and
  indexes the rest in the background while the view stays responsive. Memory
  stays around 66–80 MB with the 1 GB file open.
- Low idle CPU: about 0.6% on average with a log open and follow on (the old
  10 Hz polling used about 4.3%).
- Cheap follow: following a log growing at 1,000 lines/s uses about 2–4% CPU,
  with UI work around 3 ms per frame and no dropped frames.
- Find runs on a background thread with progress and cancel, so searching a
  10M-line log does not freeze the window.
- Four tiled 1 GB views stay smooth (well under 8 ms per frame).

### Highlights

- **Tail and follow:** descriptor-based file opening (text and `.gz`
  snapshots), event-driven follow with scroll-up pause, rotation, truncation,
  in-place rewrites, missing-file recovery, and encoding detection
  (UTF-8, UTF-8 BOM, UTF-16 LE/BE, ASCII, Windows-1252 fallback) with a
  per-file encoding picker in the status bar.
- **Views:** multiple tabs, split/tiled layouts (Window > Tabs, Tile
  Horizontally, Tile Vertically, Close All), tab context menu (Open Folder,
  Copy Path, Close), Ctrl/Cmd+F4 close, drag-to-reorder, unread marker, and
  Always on top.
- **Reading and copying:** virtualised log view with horizontal scrolling for
  long lines, text selection and copy (including double-click word copy),
  Clear (Ctrl/Cmd+L), Reopen (Ctrl/Cmd+R), Pause Window, and the status bar
  (line count, size, encoding, gzip, following, indexing progress).
- **Search and highlighting:** Find with match case, wrap, direction,
  F3/Shift+F3 and an inline "Not found"; Go to line (Ctrl/Cmd+G); full keyword
  rule model (text/regex, case, text and background colours, whole-line or
  keyword-only colouring, alert marker, hit counter) with a rule editor saved
  per view; quick keyword bar for highlight, filter, and invert; Goto
  Next/Previous Highlight (Alt+Down / Alt+Up); title hit counter and alert
  marker.
- **Bookmarks:** per-tab bookmarks (Ctrl/Cmd+F2 toggle, F2 next, Shift+F2
  previous, Clear Bookmarks) with configurable colours and a gutter marker.
- **Sessions and history:** Save/Open/Close Session as `.qtsession` JSON,
  restore last session at startup, Recent files and sessions, wildcard monitor
  (File > Open Wildcard Monitor… / Ctrl/Cmd+Shift+O) that tails the newest
  matching file, and per-tab View Options with Apply to All and Save as
  Default.
- **Shell and platform:** command line (files, `.qtsession` sessions, wildcard
  patterns, `--help`, `--version`), single instance that forwards files,
  sessions, and wildcards to the running window over an authenticated local
  channel (named pipe on Windows, Unix domain socket on macOS), Cmd shortcut
  labels and menu items on macOS, Light/Dark/Follow system theme, window state
  restore, app log and crash log, Check for Updates, About QuackTail, and
  portable mode (place an empty `portable` file or a `quacktail.json` next to
  `QuackTail.exe` on Windows, or beside `QuackTail.app` on macOS).

### Windows packaging

- Windows portable zip: `QuackTail-1.0.0-win-x64.zip` (Windows x64), containing
  `QuackTail.exe`, `LICENSE`, `README.md`, and `THIRD-PARTY-LICENSES.html`.
  The release also ships one combined `SHA256SUMS.txt` covering both platform
  zips. No installer.
- The executable embeds the QuackTail icon and Windows VERSIONINFO, and the
  release build is a GUI-subsystem executable (no console window behind it).
- Packaged by `scripts/package.ps1` (`-Tag v<version>` checks the tag against
  `Cargo.toml`); `-Exe <path>` packages an existing executable without cargo.
- Accessibility: AccessKit is enabled for screen readers on the visible rows,
  tabs, menus, and controls.

### macOS packaging

- Universal macOS app (`QuackTail.app`): aarch64 + x86_64 joined with `lipo`,
  minimum macOS 11, packaged as `QuackTail-1.0.0-macos-universal.zip`.
- Ad-hoc code signed only (`codesign --force --deep -s -`), **not notarized**
  and no Developer ID. First launch of a downloaded copy requires right-click
  `QuackTail.app` > Open, or System Settings > Privacy & Security > Open
  Anyway (macOS 15+ / if right-click Open is unavailable); afterwards it opens
  normally.
- `Info.plist` identity: `CFBundleName` QuackTail, `CFBundleIdentifier`
  `io.github.quack79.quacktail`, `CFBundleShortVersionString` and
  `CFBundleVersion` `1.0.0`, `NSHighResolutionCapable`, and icon
  `QuackTail.icns` (generated from the `assets/icon/` PNGs by
  `scripts/generate-icns.sh` and committed at `assets/macos/QuackTail.icns`).
- Finder **Open With**, double-click (when QuackTail is the chosen app), and
  dropping logs, `.gz`, or `.qtsession` files onto the Dock icon are supported:
  `kAEOpenDocuments` forwards files to the first window at launch and as new
  tabs in the running instance (including single instance forwarding), and
  `osascript -e 'tell application "QuackTail" to quit'` works via
  `kAEQuitApplication`. `Info.plist` declares `CFBundleDocumentTypes`
  (`public.log`/`public.plain-text`/`public.text`, `org.gnu.gnu-zip-archive`,
  `io.github.quack79.quacktail.session` as Viewer/Alternate, and generic
  `public.data` with `LSHandlerRank` None for Open With > Other) and
  `UTExportedTypeDeclarations` for the exported
  `io.github.quack79.quacktail.session` type (`.qtsession`, conforming to
  `public.data`), so QuackTail never steals the default app.
- Zip contents: `QuackTail.app` at the zip root plus `LICENSE`, `README.md`,
  and `THIRD-PARTY-LICENSES.html` beside it.
- Packaged by `scripts/package-macos.sh`: builds both Rust targets with
  `--release --locked`, lipo-joins them, assembles and signs
  `dist/QuackTail-<version>-macos-universal/QuackTail.app`, zips with
  `ditto -c -k --keepParent`, appends the zip's lowercase SHA-256 line to
  `dist/SHA256SUMS.txt`, verifies the zip contents, and fails `--tag v<version>`
  unless the tag matches `Cargo.toml`. The combined `SHA256SUMS.txt` is
  attached alongside both zips in the single draft GitHub Release.

### Settings and compatibility

- **Fresh settings:** v1.0 uses its own `quacktail.json` in
  `%LOCALAPPDATA%\QuackTail\` on Windows and
  `~/Library/Application Support/QuackTail/` on macOS (with `logs/` there for
  app/crash logs). Settings, recent files, and sessions from QuackTail 3.x
  (`xQuackTail.db`, `.xml` sessions) are **not imported** — the C# 3.x data is
  never read, imported, or modified. Configure v1.0 fresh.
- **Shortcuts:** Windows/Linux use Ctrl; macOS uses Cmd where Windows/Linux use
  Ctrl (e.g. Cmd+O, Cmd+F, Cmd+C, Cmd+Shift+O, Cmd+F2), and menu items,
  context menus, and tooltips show the platform's label.
- Portable mode: put an empty `portable` file (or a `quacktail.json`) next to
  `QuackTail.exe` on Windows, or **beside `QuackTail.app`** on macOS (in the
  folder containing the app, not inside the `.app` bundle); settings,
  sessions, and logs then live in that folder instead of
  `%LOCALAPPDATA%\QuackTail` / `~/Library/Application Support/QuackTail`.

### Known limitations / untested

- **Windows runtime was not manually QA'd for v1.0.0.** CI builds and tests on
  Windows, macOS and Linux (unit tests, clippy, fmt on Linux), but the hands-on
  Windows 10/11 QA pass was skipped for this release. The checklist is kept in
  `docs/qa-checklist.md` for a later pass.
- **macOS manual runtime QA was not run for v1.0.0.** The app is ad-hoc signed
  only and not notarized; Intel (x86_64) Macs, macOS 11, and Gatekeeper behavior
  of browser-downloaded quarantined copies remain untested. CI runs unit tests
  and clippy on macOS (fmt on Linux), and the release workflow builds the
  universal zip on macOS; the manual checklist is in `docs/qa-checklist.md` for
  a later pass.
- Quick Filter regex matching across more than 256 KiB of a single giant line
  is approximate: the filter engine streams oversized lines in a 256 KiB
  window, so a match spanning more than that window inside one line may be
  missed.
- Find searches plain text (not regex); regex is available in highlight rules
  and the filter engine.
- `.gz` files are decompressed into memory as read-only snapshots (no follow
  or streaming).
- Sessions and settings use the new v1.0 format; C# 3.x sessions are not
  imported.
- Detached OS windows are not in v1.0: views stay in the main window as tabs
  or tiled panes.
- Windows x64 and macOS universal; no installer, ARM64 Windows, 32-bit, or
  Linux build is shipped (the macOS app is not notarized and has no Developer
  ID signing).
- No plugin system, event log viewer, tray icon, monitors/notifications, or
  external tools in v1.0.

### Credits and licence

QuackTail is a fork of [SnakeTail](https://github.com/snakefoot/snaketail-net)
by Rolf Kristensen (snakefoot). This Rust rewrite follows the C# QuackTail 3.x
line, so the SnakeTail and C# QuackTail copyrights apply. Licensed under
GPL-3.0-only; see `LICENSE` and `THIRD-PARTY-LICENSES.html`.
