# Releasing

Release notes live in [CHANGELOG.md](../CHANGELOG.md). The v1.0.1 notes match
the version in `Cargo.toml`; v1.0.1 ships as portable zips for Windows (x64) and
macOS (universal, minimum macOS 11). CI (`.github/workflows/ci.yml`) runs
`cargo fmt --check` on Linux and clippy/tests on Linux, Windows and macOS.

`.github/workflows/release.yml` builds both zips in separate jobs, combines
their checksums into one combined `SHA256SUMS.txt`, and creates **one draft**
GitHub Release with both zips and `SHA256SUMS.txt` attached; publishing the
draft is a manual step via the Releases page. On a `v*` tag pushed to
`quack79/quacktail` it:

- fails the job unless the tag is exactly `v` plus the `version` in
  `Cargo.toml` (e.g. `v1.0.1` for `version = "1.0.1"`),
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
gh workflow run release.yml -R quack79/quacktail --ref main -f tag=v1.0.1
gh run download -R quack79/quacktail -n quacktail-1.0.1-win-x64
gh run download -R quack79/quacktail -n quacktail-1.0.1-macos-universal
```

Dispatching with a mismatched tag (e.g. `-f tag=v0.9.9`) fails at the version
check in `scripts/package.ps1` / `scripts/package-macos.sh`.

Before tagging, run `cargo fmt --check`, `cargo clippy --all-targets -- -D
warnings`, and `cargo test`. The manual runtime QA checklist
([docs/qa-checklist.md](qa-checklist.md)) was not run for v1.0.0 (owner
decision 2026-12-18; Windows QA skipped); CI covers unit tests on Linux,
Windows and macOS, and the release workflow builds both zips.
