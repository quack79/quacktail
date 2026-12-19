# QuackTail Windows and macOS QA Checklist

**Not yet run for v1.0.0 (owner decision 2026-12-18). Windows QA was skipped by
owner decision, and the macOS manual runtime checklist has not been run either.
CI covers fmt/clippy/unit tests on Linux, Windows, and macOS and builds both
release zips, but it does not replace these hands-on checks.** For macOS,
x86_64/Intel Macs, macOS 11, and Gatekeeper behavior of browser-downloaded
quarantined copies remain untested.

Manual runtime checks for the Windows 10/11 portable build
(`QuackTail-<version>-win-x64.zip`, `QuackTail.exe`) and the macOS universal
build (`QuackTail-<version>-macos-universal.zip`, `QuackTail.app`, minimum
macOS 11). Run the Windows sections on both Windows 10 and Windows 11, and the
macOS section on macOS 11+ (Apple silicon and, when available, Intel); record
the OS build, date, and result for each item. File blockers as beads and link
them here.

Test logs can be generated with the `genlog` helper (the same commands work on
macOS with forward-slash paths):

```powershell
cargo run --release --bin genlog -- gen logs\big-1gb.log --lines 10000000   # ~1.06 GB
cargo run --release --bin genlog -- gen logs\small.log --lines 4000
cargo run --release --bin genlog -- gen logs\old.log.gz --lines 2000 --gzip
cargo run --release --bin genlog -- append logs\big-1gb.log --rate 1000 --duration 60
```

## 1. Open 1 GB log

1. Extract the zip to a local folder and start `QuackTail.exe`.
2. Open `big-1gb.log` with File > Open… (Ctrl+O).

Expected: the last ~200 lines appear immediately (no white/frozen window);
the status bar shows indexing progress, then 10,000,000 lines and ~1 GB; the
UI stays responsive while indexing finishes; memory stays well below the file
size (roughly 66–80 MB RSS after opening).

## 2. Follow at 1,000 lines/s

1. With `big-1gb.log` open and Follow on (toolbar `Follow`, scroll to bottom),
   run the `genlog append ... --rate 1000 --duration 60` command.
2. Watch the view, status bar line count, and Task Manager CPU.
3. Scroll up once, then scroll back to the bottom.

Expected: the view stays pinned to the newest line while following, line
count keeps increasing, CPU stays low (a few percent, not a core saturated),
scrolling up pauses follow and scrolling to the bottom resumes it.

## 3. Rotation and truncation

1. With a log open and Follow on, rename the file and create a new file at the
   same path (`Move-Item app.log app.log.1; Set-Content app.log 'new line'`).
2. Replace the file with a shorter file (truncate or overwrite).
3. Rewrite the file in place with different content of the same or larger
   size.

Expected: within about 1 s the tab reloads and shows the new file's content
and line count; no stale rows from the old file remain; errors are shown in
the status bar if the file is missing, and the view recovers when it returns.

## 4. Gzip logs (.gz)

1. Open `old.log.gz` via File > Open… (also test by dropping it on the
   window).
2. While it is open, replace it with a newly generated `.gz` file.

Expected: the archive decompresses and displays its lines; the status bar
indicates gzip; the view reloads when the archive changes. It is a read-only
snapshot and does not follow appends.

## 5. Drag and drop

1. Drag one log file from Explorer onto the QuackTail window.
2. Drag several files at once, including a `.gz` and a `.qtsession` file.

Expected: each file opens in a new tab (sessions restore their views);
existing tabs stay open; the window does not open as a shell drop target
error.

## 6. Sessions

1. Open two or three logs, set per-tab options (title, colors, keyword rules,
   quick filter, follow state) and a tiled layout.
2. File > Save Session… to `test.qtsession`.
3. Close all tabs, then File > Open Session… and pick `test.qtsession`.
4. Close QuackTail and start it again with no arguments.
5. Also launch `QuackTail.exe test.qtsession`.

Expected: tabs, titles, view options, keyword rules, quick filter, layout,
active tab, and Always on top are restored; the last session restores on
startup; missing log files are skipped with a clear message; relative log paths
resolve against the session file's folder. No C# 3.x `.xml` sessions are
imported (v1.0 starts fresh).

## 7. Single instance and named-pipe forwarding

1. With QuackTail already open, start a second `QuackTail.exe` with a file
   path, a relative path, a wildcard pattern, and a `.qtsession` file.
2. Repeat from a different working directory for the relative path.
3. Check that only one QuackTail window/process remains.

Expected: the second launch exits quickly and hands its arguments to the
running window; the files/sessions/wildcards open there (or the existing tab is
activated), the window is restored/focused, and relative paths resolve in the
second process's working directory. Only authenticated local connections are
accepted; no console window flashes.

## 8. Quick filter

1. Open `small.log` and type a keyword in the quick keyword bar; tick
   `Filter`.
2. Tick `Invert`; then untick and retick `Filter`; clear the keyword.
3. With Follow on, append matching and non-matching lines at a low rate.
4. Open the 1 GB log and filter it.

Expected: only matching lines are shown (Invert shows non-matching lines);
the filtered line count is shown; building shows a progress bar and finishes
without blocking the UI; appended lines are tested and added while following;
Find, Go to line, and selection work on the displayed rows.

## 9. Bookmarks

1. Click a line, press Ctrl+F2 to toggle a bookmark; add several bookmarks.
2. Press F2 / Shift+F2 to move between them, and use Edit > Clear Bookmarks.
3. Append lines while following and confirm bookmark positions stay on their
   lines; rotate/reopen and confirm bookmarks clear.

Expected: bookmarked lines use the configured bookmark colors and gutter
marker; next/previous wrap around; bookmarks persist across follow appends
and clear on reload/rotation/Reopen/Clear.

## 10. Tiling and tabs

1. Open four 1 GB logs as tabs.
2. Window > Tile Horizontally, then Window > Tile Vertically, then Window >
   Tabs.
3. In a tiled layout, scroll, follow, find, and select text in two panes.
4. Close a tab (Ctrl+F4, tab menu), reopen, reorder a tab by dragging, and try
   Window > Close All.

Expected: all open views tile side by side or stacked and each pane keeps its
own follow, find, selection, and scroll state; the UI stays smooth (<8 ms
frame work with four tiled 1 GB views); tab context menu offers Open Folder,
Copy Path, and Close; inactive tabs show unread markers when new lines arrive;
Close All closes every tab.

## 11. Theme

1. View > Light, View > Dark, then View > Follow system.
2. While in Follow system, change the Windows app theme (Settings >
   Personalization > Colors).
3. Restart QuackTail.

Expected: the UI switches immediately; Follow system tracks the OS change
while running; the choice is persisted in `quacktail.json` and restored on
start; the default is Follow system.

## 12. Portable mode

1. Extract the zip to a new folder; start `QuackTail.exe`, change a setting,
   and confirm settings are written to `%LOCALAPPDATA%\QuackTail\quacktail.json`
   (the zip has no `portable` marker).
2. Close QuackTail, create an empty file named `portable` next to
   `QuackTail.exe`, and start it again. Change a setting and save a session.
3. Move the whole folder to another location and run it again.
4. Also test deleting `portable` and placing a `quacktail.json` next to the exe.

Expected: with the marker, `quacktail.json`, sessions, and `logs\` are read
and written in the exe's folder instead of `%LOCALAPPDATA%\QuackTail`; the
folder is self-contained and leaves no state behind when removed; without the
marker, settings stay in `%LOCALAPPDATA%\QuackTail`.

## 13. Executable icon and version info

1. In Explorer, check the `QuackTail.exe` icon (all sizes / large icons view)
   and the taskbar/window icon.
2. Right-click `QuackTail.exe` > Properties > Details.
3. Right-click the exe in the zip before extraction as well.

Expected: the QuackTail icon appears in Explorer, the window, and the taskbar;
Details shows ProductName/FileDescription `QuackTail`, FileVersion and
ProductVersion `1.0.0`, OriginalFilename `QuackTail.exe`, and the copyright
string including SnakeTail and QuackTail.

## 14. Hidden console window

1. Launch `QuackTail.exe` from Explorer, and from a terminal
   (`.\QuackTail.exe small.log`).
2. Run `QuackTail.exe --version` and `QuackTail.exe --help` from
   `cmd.exe` and PowerShell.
3. Check that no console window appears behind the GUI.

Expected: the release GUI build opens no console window of its own; `--help`
and `--version` print to the parent console (including when output is
redirected to a file) and exit with status 0; launching with files shows no
console.

## 15. Check for updates

1. Help > Check for Updates…, online and offline (disable the adapter).
2. Verify the dialog shows checking, then either "up to date", an update with
   a button that opens the releases page, or a readable network error.
3. Check the request does not freeze the UI and returns within 15 s offline.

Expected: the check runs in the background without blocking the window; a
newer release is offered with a link to
`https://github.com/quack79/quacktail/releases`; no releases, network errors,
and parse errors show clear messages; repeated clicks do not spawn duplicate
checks.

## 16. Core viewer features (regression pass)

| Check | Steps | Expected |
| --- | --- | --- |
| Status bar | Open a normal and a `.gz` log | Line count, size, encoding, gzip flag, follow state, and indexing progress are correct |
| Go to line | Ctrl+G, enter `5000000` in the 1 GB log | Jumps to line 5,000,000 |
| Find | Ctrl+F, find miss near end, then Find next/previous (F3/Shift+F3), toggle Match case and Wrap | Background search with progress; Esc cancels; "Not found" is inline; wrap works |
| Encoding override | Pick UTF-8, UTF-16 LE/BE, Windows-1252 (ANSI), ASCII in the status bar | Tab reloads with that encoding and keeps the choice in sessions |
| Wildcard monitor | File > Open Wildcard Monitor… (Ctrl+Shift+O), pattern with `*`/`?` | Tab title shows pattern → current file; waiting state when no match; switches to a newer file |
| Highlighting | View > Highlighting… add text/regex rule, colours, whole line, alert, hit counter; Alt+Down/Alt+Up; invalid regex | Rule spans/whole-line colours and left marker render; Ctrl+F2 etc. unaffected; invalid regex blocks save; navigation jumps between matching lines; title shows `Hits=N` |
| Selection and copy | Click, Shift+click, Shift+arrows, Ctrl+A, Ctrl+C, double-click word | Selected text copies with CRLF on Windows; double-click copies the word; huge selection cap warns |
| Quick actions | Ctrl+L Clear (while growing), Ctrl+R Reopen, Edit > Pause Window, right-click menu | Clear stops at current end and keeps reading; Reopen reloads; Pause stops updates; context menu entries and shortcuts work |
| Long lines | Open a log with a very long line and scroll horizontally | Line can be scrolled horizontally; no wrap |
| App log / crash log | Check `logs\YYYY-MM-DD.log` after startup; force a crash in a test build if possible | Daily app log written; crash log written and dialog shown; logs rotate and old logs are pruned |
| About | Help > About QuackTail | Shows QuackTail, version 1.0.0, copyright, GPL-3.0 link (no SnakeTail text in About) |
| Window state / Always on top | Resize/move/maximize, toggle File > Always on top, restart | Window geometry restored and clamped to a monitor; Always on top restored |

## macOS manual checks (macOS 11+)

Manual runtime checks for the macOS universal build
(`QuackTail-<version>-macos-universal.zip`, `QuackTail.app`). Use a local
extracted copy and a separate test folder for portable/non-portable checks.
Record the Mac model, architecture, macOS build, date, and result for each
item.

### M1. Zip extraction and bundle layout

1. List the zip contents (`unzip -l QuackTail-<version>-macos-universal.zip`)
   and extract with Finder Archive Utility or `ditto -x -k <zip> <folder>`.
2. Inspect the extracted folder and `QuackTail.app/Contents/`.
3. Check the bundle keys with
   `/usr/libexec/PlistBuddy -c "Print" QuackTail.app/Contents/Info.plist`.

Expected: `QuackTail.app` is at the zip root with `LICENSE`, `README.md`, and
`THIRD-PARTY-LICENSES.html` beside it (no wrapper folder around the app);
`Contents/MacOS/QuackTail`, `Contents/Info.plist`, and
`Contents/Resources/QuackTail.icns` exist; Info.plist shows `CFBundleName`
`QuackTail`, `CFBundleIdentifier` `io.github.quack79.quacktail`,
`CFBundleShortVersionString`/`CFBundleVersion` `1.0.0`,
`NSHighResolutionCapable` true, and icon `QuackTail.icns`.

### M2. Ad-hoc signature and notarization status

1. Run:
   ```sh
   codesign -dv --verbose=4 QuackTail.app
   codesign --verify --deep --strict --verbose=2 QuackTail.app
   spctl -a -vv QuackTail.app
   xcrun stapler validate QuackTail.app
   ```
2. Confirm the app is ad-hoc signed only and not notarized/no Developer ID
   before testing first launch.

Expected: `codesign -dv` reports an ad-hoc signature (no Developer ID
authority/team), `codesign --verify --deep --strict` succeeds, `spctl` rejects
the app (expected: not notarized/no Developer ID), and `stapler validate`
reports no notarization ticket.

### M3. Universal architecture and minimum macOS 11

1. Run `lipo -archs QuackTail.app/Contents/MacOS/QuackTail`.
2. Thin each slice and inspect its build version:
   ```sh
   lipo -thin arm64 QuackTail.app/Contents/MacOS/QuackTail -output /tmp/qt-arm64
   lipo -thin x86_64 QuackTail.app/Contents/MacOS/QuackTail -output /tmp/qt-x86_64
   otool -l /tmp/qt-arm64 | grep -A4 LC_BUILD_VERSION
   otool -l /tmp/qt-x86_64 | grep -A4 LC_BUILD_VERSION
   ```

Expected: architectures include both `arm64` and `x86_64`; both slices report
`minos 11.0` (minimum macOS 11).

### M4. First launch of an unsigned/downloaded copy

1. Test a quarantined copy (download via a browser, or apply a quarantine
   attribute to a copy of the extracted app) on first launch.
2. Try double-clicking `QuackTail.app` first and note the system dialog/text.
3. Right-click `QuackTail.app` > **Open** > **Open** (or, on macOS 15+ / if
   right-click Open is unavailable, **System Settings > Privacy & Security >
   Open Anyway**).
4. Quit and reopen the app normally.

Expected: the first launch is blocked/warned because the app is ad-hoc signed
and not notarized; right-click Open or Privacy & Security > Open Anyway allows
it to launch; subsequent launches open normally without the prompt. Record
exact Gatekeeper wording and whether either flow fails on this macOS version.

### M5. Cmd shortcuts and Mac labels

1. Check menu items, tab/context menus, and tooltips: File, Edit, View, Window,
   and Help menus, tab context menu, and toolbar buttons.
2. Exercise the primary shortcuts, including Cmd+O (Open), Cmd+Shift+O (Open
   Wildcard Monitor), Cmd+F (Find), Cmd+G (Go to line), Cmd+C (Copy), Cmd+A
   (Select all), Cmd+F2 (toggle bookmark), Cmd+L (Clear), Cmd+R (Reopen),
   Cmd+F4 (Close tab), and Cmd+T (theme).
3. Confirm no Windows/Linux `Ctrl+...` labels are shown in the macOS UI.

Expected: labels show `Cmd` (e.g. Cmd+O, Cmd+F, Cmd+C, Cmd+Shift+O, Cmd+F2) and
bindings use Cmd where Windows/Linux use Ctrl; every shortcut triggers its
corresponding action; context menus and tooltips match the menu labels.

### M6. Open files via `open -a` and command line

1. Launch with `open -a /path/to/QuackTail.app --args /path/to/small.log`
   (quote paths with spaces).
2. Launch the binary directly with
   `/path/to/QuackTail.app/Contents/MacOS/QuackTail /path/to/small.log` and
   test multiple files and a wildcard pattern.
3. Run `/path/to/QuackTail.app/Contents/MacOS/QuackTail --version` and `--help`
   from Terminal.
4. Double-click `QuackTail.app` in Finder with no arguments.

Expected: each supplied log/file opens in its own tab and the window comes to
the front; `--help` and `--version` print to the terminal and exit with status
0; a Finder launch opens the normal window and restores the last session/window
state.

### M7. Single instance from Finder/open and Terminal

1. Launch QuackTail from Finder or `open`; then, from Terminal, run
   `open -a /path/to/QuackTail.app --args /path/to/small.log` and also
   `/path/to/QuackTail.app/Contents/MacOS/QuackTail logs/other.log` from a
   different working directory (use a relative path).
2. Repeat in the reverse order: start from Terminal, then forward with `open`.
3. Pass a `.qtsession` file and a wildcard pattern from the second launch.
4. Check running processes with `pgrep -fl QuackTail` and inspect
   `~/Library/Application Support/QuackTail/` for the Unix domain socket while
   running.

Expected: only one QuackTail process/window remains; the second launch exits
quickly and forwards its arguments over the Unix domain socket in the app's
state directory even when started via Finder/`open`; files/sessions/wildcards
open as tabs in the running window (or activate the existing tab), the window
is restored and focused, and relative paths resolve against the second
process's working directory.

### M8. Settings and logs in Application Support

1. With no portable marker, launch, change settings (theme, window state,
   reopen last session), and quit.
2. Inspect `~/Library/Application Support/QuackTail/`.
3. Restart and confirm settings are restored.
4. Optionally corrupt `quacktail.json` and restart.

Expected: `~/Library/Application Support/QuackTail/quacktail.json` is created
and updated, `~/Library/Application Support/QuackTail/logs/` holds the app logs,
settings restore on restart, and corrupt settings are moved aside to
`quacktail.json.bad` without blocking startup.

### M9. Portable mode beside app vs inside Contents/MacOS

1. Extract a fresh copy to a new folder and launch it; change a setting and
   confirm settings go to `~/Library/Application Support/QuackTail/` (the zip
   has no `portable` marker).
2. Quit, create an empty file named `portable` beside `QuackTail.app` (in the
   folder containing the app), launch, change a setting, and save a session.
3. Move the whole folder elsewhere and launch again.
4. Remove `portable`; instead place `quacktail.json` beside `QuackTail.app` and
   relaunch.
5. Using a copy of the app, place an empty `portable` file inside
   `QuackTail.app/Contents/MacOS/` (this modifies the bundle; use a throwaway
   copy) with no marker beside the app, and launch.

Expected: with the marker beside the app, `quacktail.json`, sessions, and
`logs/` live in that folder and not in Application Support; the folder is
self-contained when moved or deleted; a `quacktail.json` beside the app enables
portable mode too; a `portable` file inside `QuackTail.app/Contents/MacOS/` (or
anywhere inside the bundle) is ignored and settings stay in Application
Support.

### M10. Drag and drop

1. Drag one log file from Finder onto the QuackTail window.
2. Drag several files at once, including a `.gz` and a `.qtsession` file.
3. Drop files while another tab is open and following.

Expected: each file opens in a new tab (sessions restore their views); existing
tabs stay open; `.gz` opens as a snapshot; the window accepts the drop without
errors.

### M11. Open Containing Folder reveals in Finder

1. Open a log from a known folder.
2. Right-click the tab (or use the tab context menu) and choose **Open
   Containing Folder**.
3. Also use Copy Path and confirm the copied path is correct.

Expected: Finder opens (via `open -R`) showing the log's folder with the log
file revealed/selected; Copy Path copies the absolute path; errors, if the file
was moved, are shown as a readable status message.

### M12. About, version, and icon in Finder/Dock

1. Select `QuackTail.app` in Finder and press Cmd+I (Get Info); check the name,
   icon, and version.
2. Launch the app and check the Dock, Cmd+Tab switcher, and window icon.
3. Open Help > About QuackTail.

Expected: Finder Get Info shows QuackTail, version 1.0.0, and the QuackTail
icon; the same icon appears in the Dock and window; About shows QuackTail,
version 1.0.0, copyright, and the GPL-3.0 link (no SnakeTail text in About).

### M13. Check for Updates

1. With network access, use Help > Check for Updates….
2. Repeat offline (disable Wi-Fi/Ethernet) and check the response time.
3. If an update is offered, click the button that opens the releases page.

Expected: the check runs in the background without freezing the window and
returns within 15 s offline; the dialog shows checking, then "up to date", an
update with a link to `https://github.com/quack79/quacktail/releases` opening in
the default browser, or a readable network/parse error; repeated clicks do not
spawn duplicate checks.

### M14. App log and crash log

1. After startup and some activity, inspect
   `~/Library/Application Support/QuackTail/logs/YYYY-MM-DD.log`.
2. If a test build can be forced to crash, trigger a crash and restart the app;
   also check a portable-mode copy writes logs in its marker folder.
3. Inspect log rotation/pruning after old log dates exist.

Expected: a daily app log is written in `logs/` (or in the portable folder when
the marker is used); a crash writes a crash log and shows the crash dialog; old
logs rotate and are pruned.

### M15. Window state and Always on top

1. Resize, move, and maximize the window; toggle File > Always on top; quit and
   restart.
2. Disconnect or rearrange an external display so the previous position is
   off-screen, then relaunch.

Expected: window geometry and Always on top are restored after restart;
restored geometry is clamped to a visible monitor; Always on top stays above
other windows while enabled and releases when disabled.

### M16. Core viewer features (macOS regression pass)

| Check | Steps | Expected |
| --- | --- | --- |
| Open 1 GB log | File > Open… / Cmd+O, open `big-1gb.log` | Tail preview appears immediately; status bar shows indexing progress then 10,000,000 lines; UI stays responsive; memory stays far below file size |
| Follow | With Follow on, run `genlog append ... --rate 1000 --duration 60`; scroll up then back to bottom | View stays pinned to newest line, line count increases, CPU stays low; scrolling up pauses follow and returning to bottom resumes |
| Rotation/truncation | Rename + recreate, shorten, and rewrite in place while following | Tab reloads to new content/line count within ~1 s; missing file shows status error and recovers when it returns |
| Find / Go to line | Cmd+F find miss and hit, F3/Shift+F3, Cmd+G `5000000` in the 1 GB log | Background search with progress, Esc cancels, inline "Not found"; jump lands on line 5,000,000 |
| Highlighting | View > Highlighting… add rules/colors; Alt+Down / Alt+Up | Matches render and navigate; hit counter updates; invalid regex blocks save |
| Selection / copy | Click, Shift+click, Shift+arrows, Cmd+A, Cmd+C, double-click word | Selection copies; double-click copies the word; huge-selection cap warns |
| Encoding / gzip | Open `.gz`; change encoding in status bar | `.gz` shows decompressed lines with gzip flag and reloads when archive changes; encoding override reloads tab |
| Sessions / wildcard monitor | Save/Open Session; File > Open Wildcard Monitor… (Cmd+Shift+O) with `*`/`?` | Sessions restore tabs, options, and layout; wildcard tab shows pattern → current file and switches to newer matches |
| Theme | View > Light / Dark / Follow system; change macOS appearance; restart | UI switches immediately; Follow system tracks while running; choice persists |
| Quick filter | Enter keyword in quick keyword bar, tick Filter/Invert, follow appends | Matching/non-matching lines only shown as configured; progress is non-blocking; appended lines are tested |

### M17. Finder Open With and Dock icon drop

1. Quit QuackTail. In Finder, right-click a `.log` file, a `.gz` file, a
   `.qtsession` file, and a file with another extension, and check **Open
   With**: QuackTail is listed as an alternate (not the default), and the
   other file type is reachable through **Open With > Other**.
2. Choose QuackTail for each file type to launch it.
3. With QuackTail already running, repeat **Open With** for a `.log`, a `.gz`,
   and a `.qtsession`.
4. Drag one `.log`, one `.gz`, and one `.qtsession` onto the QuackTail Dock
   icon (with QuackTail running and while closed).

Expected: at launch, each file opens in the first window (logs as tabs, `.gz`
as snapshots, `.qtsession` restoring its views); while running, each opens as a
new tab in the existing instance (including single instance forwarding); Dock
drops behave the same way. QuackTail does not become the default handler for
any file type.

### M18. Quit Apple Event and default-handler registration

1. With QuackTail running, run
   `osascript -e 'tell application "QuackTail" to quit'` from Terminal and
   confirm the command succeeds, the process exits, and no crash log appears.
2. Check `defaults read` / Finder Get Info (**Open with**) for a `.log` and a
   `.txt` file and confirm the default app has not been changed to QuackTail.
3. Optionally verify the document type keys with
   `/usr/libexec/PlistBuddy -c "Print :CFBundleDocumentTypes" \
   QuackTail.app/Contents/Info.plist` and
   `... :UTExportedTypeDeclarations`.

Expected: the Apple Event quit closes QuackTail cleanly; QuackTail remains an
alternate handler (`LSHandlerRank` Alternate; generic `public.data` is `None`)
and never becomes the default for logs, text, `.gz`, or `.qtsession` files;
Info.plist declares the log/text, gzip, `.qtsession`, and generic data document
types plus the exported `io.github.quack79.quacktail.session` type.

## Sign-off

| OS | Version / build | Date | Tester | Result / bead links |
| --- | --- | --- | --- | --- |
| Windows 10 | | | | |
| Windows 11 | | | | |
| macOS (Apple silicon) | | | | |
| macOS 11 | | | | |
| macOS (Intel, if available) | | | | |
