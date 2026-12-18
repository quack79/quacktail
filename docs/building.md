# Building and packaging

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

## Checks

`cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
`cargo test`; cross-target `cargo check --all-targets --target
x86_64-pc-windows-msvc` and `--target x86_64-unknown-linux-gnu`. Measured
before/after comparisons in the [measurements table](design.md#measurements)
re-ran the pre-fix binary (`dc1ce86`) on the same Mac in the same session.

## Windows packaging

`scripts/package.ps1` builds the Windows x64 release and packages it as
`dist/QuackTail-<version>-win-x64.zip` (flat archive: `QuackTail.exe`,
`LICENSE`, `README.md`, `THIRD-PARTY-LICENSES.html`) plus
`dist/SHA256SUMS.txt` with the zip's lowercase SHA-256. `-Tag v<version>` also
checks the tag matches `Cargo.toml` (the release workflow does this), and
`-Exe <path>` packages an existing executable without calling cargo.

```sh
pwsh scripts/package.ps1 -Tag v1.0.0
```

## macOS packaging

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

## Third-party licences

Third-party Rust crate licences and notices are in
[THIRD-PARTY-LICENSES.html](../THIRD-PARTY-LICENSES.html); regenerate them with
`cargo about generate -o THIRD-PARTY-LICENSES.html about.hbs`.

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
docs/install.md       download, first launch on macOS, portable mode
docs/usage.md         features, shortcuts, sessions, settings locations
docs/building.md      build, test logs, checks, packaging scripts
docs/releasing.md     release workflow and dry run
docs/design.md        design notes, measurements, known limits
docs/qa-checklist.md  manual Windows and macOS QA checklist (not yet run for v1.0.0)
build.rs              Windows icon + VERSIONINFO resource embedding (no-op elsewhere)
assets/icon/          QuackTail.ico (16-256 px), quacktail-16..256.png
assets/macos/         QuackTail.icns
```
