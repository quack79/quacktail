# Usage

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
- **macOS bundle** (`assets/macos/Info.plist`, `assets/macos/QuackTail.icns`,
  `scripts/package-macos.sh`): universal (aarch64 + x86_64, minimum macOS 11)
  `QuackTail.app` with Info.plist identity `io.github.quack79.quacktail`,
  committed `.icns` icon, ad-hoc signing performed by the packaging script,
  and Cmd-based shortcut labels/menu items. Settings and logs live under
  `~/Library/Application Support/QuackTail/`; portable mode uses a marker
  beside the app. Finder **Open With**, double-click when QuackTail is the
  chosen app, and dropping logs, `.gz`, or `.qtsession` files on the Dock icon
  are supported: files open in the first window at launch and as new tabs in
  the running instance. QuackTail registers as `LSHandlerRank` Alternate (never
  the default app), and `osascript -e 'tell application "QuackTail" to quit'`
  quits it via the standard Apple Event.
- **Bench tool** (`src/bin/genlog.rs`): deterministic log generator (`gen
  --lines` / `--size`, optional `--gzip`) and real-time appender (`append
  --rate --duration`).

## Not in v1.0

Plugin system, installer, settings/session import from QuackTail 3.x, event log
viewer, tray icon, monitors/notifications, external tools, regex search in
Find, line wrapping, detached OS windows (views stay in the main window as tabs
or tiled panes), ARM64 Windows, 32-bit builds, Linux builds, and macOS
notarization/Developer ID signing.

## Keys and controls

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

## Sessions and settings

Sessions are saved with File > Open Session… / Save Session… / Close Session
as `*.qtsession`. Sessions save each log's path as an absolute path, so a
saved session keeps working when opened from another folder (missing logs are
skipped with a message).

### Settings locations

Settings live in `%LOCALAPPDATA%\QuackTail\quacktail.json` on Windows,
`~/Library/Application Support/QuackTail/` on macOS (with `quacktail.json` and
`logs/` there) and `$XDG_CONFIG_HOME/QuackTail/` (or `~/.config/QuackTail/`)
elsewhere; logs go in the `logs/` subfolder there (corrupt settings are moved
aside to `quacktail.json.bad`).

Portable mode keeps settings, sessions and logs beside `QuackTail.exe` or
`QuackTail.app`; see [Portable mode](install.md#portable-mode).
