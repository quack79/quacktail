# QuackTail Windows QA Checklist

**Not yet run for v1.0.0 (skipped by owner decision 2026-12-18); CI covers unit tests and Windows build.**

Manual runtime checks for the Windows 10/11 portable build
(`QuackTail-<version>-win-x64.zip`, `QuackTail.exe`). Run the whole list on
both Windows 10 and Windows 11, and record the OS build, date, and result for
each item. File blockers as beads and link them here.

Test logs can be generated with the `genlog` helper:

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

## Sign-off

| OS | Version / build | Date | Tester | Result / bead links |
| --- | --- | --- | --- | --- |
| Windows 10 | | | | |
| Windows 11 | | | | |
