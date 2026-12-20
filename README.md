<p align="center">
  <img src="assets/logo.svg" alt="QuackTail logo" width="128" height="128">
</p>

# QuackTail

[![CI](https://github.com/quack79/quacktail/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/quack79/quacktail/actions/workflows/ci.yml)

A fast log tail viewer for Windows and macOS, written in Rust. Built for huge
log files: fast to open, smooth to follow and scroll, light on memory.

- **Huge logs, fast**: sparse byte-offset index, instant tail preview,
  background indexing and lazy block reads (1 GB / 10M-line log at 66–80 MB RSS).
- **Follow and reload**: event-driven follow with scroll-up pause, truncation,
  rotation/replacement, in-place rewrite and missing-file recovery; `.gz`
  snapshots.
- **Reading**: tabs, split/tiled layouts, bookmarks, selection/copy,
  horizontal scrolling, Light/Dark/system themes, Always on top, sessions and
  recent files.
- **Search and highlighting**: ordered text/regex rules with colours, alert
  marker and hit counter; quick keyword bar for highlight/filter/invert; Find
  and Go to line; background search with progress and cancel.
- **Encodings and platform**: UTF-8/UTF-16 BOM detection with Windows-1252
  fallback and a status-bar picker; Cmd/Ctrl shortcuts, single instance,
  wildcard monitor, portable mode.
- **Portable zips**: Windows x64 and macOS universal (aarch64 + x86_64, macOS
  11+), no installer.

QuackTail v1.0 is a full rewrite in Rust + egui/eframe of the C#/WinForms
QuackTail 3.x; see [CHANGELOG.md](CHANGELOG.md) for the v1.0.0 release notes.

## Download

Download the portable zip from the
[Releases page](https://github.com/quack79/quacktail/releases); there is no
installer.

## Documentation

- [Install and run](docs/install.md): Windows/macOS install, first launch of
  the unsigned Mac app, portable mode.
- [Usage](docs/usage.md): features, shortcuts, sessions, settings locations.
- [Building and packaging](docs/building.md): build, test logs, checks,
  packaging scripts.
- [Releasing](docs/releasing.md): release workflow and dry run.
- [Design and measurements](docs/design.md): architecture notes, performance
  measurements, known limits.
- [QA checklist](docs/qa-checklist.md): manual Windows and macOS runtime checks.
- [Changelog](CHANGELOG.md): release notes.

## License and credits

QuackTail is licensed under the GNU General Public License v3.0 only
(GPL-3.0-only); see [LICENSE](LICENSE). Third-party Rust crate licences and
notices are in [THIRD-PARTY-LICENSES.html](THIRD-PARTY-LICENSES.html).

QuackTail is a fork of [SnakeTail](https://github.com/snakefoot/snaketail-net)
by Rolf Kristensen (snakefoot), by way of
[sunnybug/snaketail-net](https://github.com/sunnybug/snaketail-net). The Rust
rewrite follows the C# QuackTail 3.1.1 source, so the SnakeTail and C#
QuackTail copyrights and GPL-3.0-only terms apply.
