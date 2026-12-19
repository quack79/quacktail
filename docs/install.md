# Install and run

QuackTail v1.0 ships as portable zips for Windows x64 and macOS universal
(aarch64 + x86_64, minimum macOS 11); there is no installer. Settings start
fresh (`quacktail.json`) and C# 3.x settings/sessions are not imported.

## Download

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

## First launch on macOS (ad-hoc signed, not notarized)

The macOS app is **ad-hoc code signed only** (`codesign --force --deep -s -`);
it is **not notarized** and has no Developer ID. On first launch of a
downloaded copy, right-click `QuackTail.app` > **Open** (then confirm Open), or
use **System Settings > Privacy & Security > Open Anyway** (macOS 15+, or if
right-click Open is unavailable). After that it opens normally.

## Opening files on macOS

QuackTail handles Finder **Open With**, double-click when QuackTail is the
chosen app, and dropping log, `.gz`, or `.qtsession` files onto the
`QuackTail.app` Dock icon. Files open in the first window when QuackTail is
launched this way, and as new tabs in the already-running instance (including
via single instance forwarding). QuackTail is registered with
`LSHandlerRank` **Alternate**, so it never steals the default app: choose it
via Finder > **Open With** (or **Open With > Other** for other file types).
To quit from a script or Terminal, run
`osascript -e 'tell application "QuackTail" to quit'`.

## Portable mode

Put an empty file named `portable` (or a `quacktail.json`) next to
`QuackTail.exe` on Windows, or **beside `QuackTail.app`** (in the folder
containing the app, not inside the `.app` bundle) on macOS. Settings, sessions
and logs then live in that folder instead of `%LOCALAPPDATA%\QuackTail` (or
`~/Library/Application Support/QuackTail`). See
[Settings locations](usage.md#settings-locations) for the default paths.

The portable zips do not include the `portable` marker, so an extracted copy
keeps settings in the platform default until you create the empty `portable`
file (or a `quacktail.json`) next to `QuackTail.exe` (Windows) or beside
`QuackTail.app` (macOS). With the marker the whole folder is self-contained
and can be moved or deleted without leaving state behind.
