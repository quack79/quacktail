#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Build the universal macOS zip and its SHA-256 checksum:
#   dist/QuackTail-<version>-macos-universal.zip
#     (QuackTail.app/..., LICENSE, README.md, THIRD-PARTY-LICENSES.html)
#   dist/SHA256SUMS.txt (<sha256>  QuackTail-<version>-macos-universal.zip)
# The optional --tag must be exactly v<Cargo.toml version> or packaging fails.
set -euo pipefail

usage() {
    cat <<'EOF'
Usage: scripts/package-macos.sh [--tag <tag>]

Build the universal (arm64 + x86_64) macOS app bundle zip and SHA-256 checksum:
  dist/QuackTail-<version>-macos-universal.zip
  dist/SHA256SUMS.txt

Options:
  --tag <tag>    Release tag to validate; must equal v<Cargo.toml version>
  --tag=<tag>    Same as --tag <tag>
  -h, --help     Show this help

Environment:
  GITHUB_OUTPUT  When set, append version, zip_name and sha256 outputs.
EOF
}

die() {
    printf 'error: %s\n' "$*" >&2
    exit 1
}

usage_error() {
    printf 'error: %s\n' "$*" >&2
    usage >&2
    exit 2
}

tag=""
while [[ $# -gt 0 ]]; do
    case "$1" in
        --tag)
            [[ $# -ge 2 ]] || usage_error "--tag requires a value"
            tag="$2"
            shift 2
            ;;
        --tag=*)
            tag="${1#--tag=}"
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            usage_error "Unknown argument: $1"
            ;;
    esac
done

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd -- "$script_dir/.." && pwd)"
cargo_toml="$repo_root/Cargo.toml"

[[ "$(uname -s)" == "Darwin" ]] || die "This script must be run on macOS (Darwin)."

missing_tools=()
for tool in cargo rustc lipo otool codesign ditto unzip shasum plutil zip; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        missing_tools+=("$tool")
    fi
done
if [[ ${#missing_tools[@]} -gt 0 ]]; then
    die "Required tools not found: ${missing_tools[*]} (install Xcode Command Line Tools with 'xcode-select --install')"
fi

version=""
if [[ -f "$cargo_toml" ]]; then
    version="$(sed -n 's/^version[[:space:]]*=[[:space:]]*"\([^"]*\)"[[:space:]]*$/\1/p' "$cargo_toml" | head -n 1)"
fi
[[ -n "$version" ]] || die "Could not read package version from $cargo_toml"
if [[ ! "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+([-.+][0-9A-Za-z.-]+)?$ ]]; then
    die "Unexpected package version in ${cargo_toml}: $version"
fi
if [[ -n "$tag" && "$tag" != "v$version" ]]; then
    die "Tag '$tag' does not match Cargo.toml version '$version' (expected 'v$version')"
fi

plist_template="$repo_root/assets/macos/Info.plist"
[[ -f "$plist_template" ]] || die "Required Info.plist template missing: $plist_template"

icns_source="$repo_root/assets/macos/QuackTail.icns"
if [[ ! -f "$icns_source" ]]; then
    die "Required app icon missing: $icns_source (run scripts/generate-icns.sh to generate it)"
fi

documents=(LICENSE README.md THIRD-PARTY-LICENSES.html)
for name in "${documents[@]}"; do
    source_file="$repo_root/$name"
    [[ -f "$source_file" ]] || die "Required release file missing: $source_file"
done

targets=(aarch64-apple-darwin x86_64-apple-darwin)
if command -v rustup >/dev/null 2>&1; then
    installed_targets="$(rustup target list --installed 2>/dev/null || true)"
    for target in "${targets[@]}"; do
        if ! grep -qx "$target" <<<"$installed_targets"; then
            die "Rust target '$target' is not installed. Install both with: rustup target add aarch64-apple-darwin x86_64-apple-darwin"
        fi
    done
else
    for target in "${targets[@]}"; do
        target_libdir="$(rustc --print target-libdir --target "$target" 2>/dev/null || true)"
        if [[ -z "$target_libdir" || ! -d "$target_libdir" ]]; then
            die "Rust target '$target' is not installed. Install both with: rustup target add aarch64-apple-darwin x86_64-apple-darwin"
        fi
    done
fi

for target in "${targets[@]}"; do
    printf 'Building QuackTail for %s...\n' "$target"
    MACOSX_DEPLOYMENT_TARGET=11.0 cargo build --release --locked --target "$target" --bin QuackTail
done

arm_binary="$repo_root/target/aarch64-apple-darwin/release/QuackTail"
x86_binary="$repo_root/target/x86_64-apple-darwin/release/QuackTail"
[[ -f "$arm_binary" ]] || die "Built executable not found: $arm_binary"
[[ -f "$x86_binary" ]] || die "Built executable not found: $x86_binary"

dist_dir="$repo_root/dist"
stage_name="QuackTail-$version-macos-universal"
stage_dir="$dist_dir/$stage_name"
app_dir="$stage_dir/QuackTail.app"
app_binary="$app_dir/Contents/MacOS/QuackTail"
zip_name="QuackTail-$version-macos-universal.zip"
zip_path="$dist_dir/$zip_name"
sums_path="$dist_dir/SHA256SUMS.txt"

mkdir -p "$dist_dir"
rm -rf -- "$stage_dir"
mkdir -p "$app_dir/Contents/MacOS" "$app_dir/Contents/Resources"

lipo -create -output "$app_binary" "$arm_binary" "$x86_binary"
chmod 0755 "$app_binary"

archs="$(lipo -archs "$app_binary" | tr -s '[:space:]' ' ')"
for arch in arm64 x86_64; do
    case " $archs " in
        *" $arch "*) ;;
        *) die "Universal binary is missing architecture '$arch': lipo -archs reported [$archs]" ;;
    esac
done

minos_values="$(otool -l "$app_binary" | awk '
    /cmd LC_BUILD_VERSION/ { kind = "build"; next }
    /cmd LC_VERSION_MIN_MACOSX/ { kind = "min"; next }
    /cmd / { kind = "" }
    kind == "build" && $1 == "minos" { print $2; kind = ""; next }
    kind == "min" && $1 == "version" { print $2; kind = ""; next }
')"
[[ -n "$minos_values" ]] || die "Could not determine minimum macOS version from $app_binary"
while IFS= read -r minos; do
    [[ -n "$minos" ]] || continue
    [[ "$minos" == "11.0" ]] || die "Universal binary minimum macOS version is '$minos', expected '11.0'"
done <<<"$minos_values"

info_plist="$app_dir/Contents/Info.plist"
sed "s|__VERSION__|${version}|g" "$plist_template" > "$info_plist"
plutil -lint "$info_plist" >/dev/null || die "Info.plist failed plutil -lint: $info_plist"

cp "$icns_source" "$app_dir/Contents/Resources/QuackTail.icns"

for name in "${documents[@]}"; do
    cp "$repo_root/$name" "$stage_dir/$name"
done

codesign --force --deep --sign - "$app_dir"
codesign --verify --deep --strict "$app_dir"

rm -f -- "$zip_path"
# --norsrc avoids AppleDouble ._* entries from xattrs (e.g. com.apple.provenance).
(cd "$stage_dir" && ditto -c -k --keepParent --norsrc QuackTail.app "$zip_path")
(cd "$stage_dir" && zip -q -r "$zip_path" "${documents[@]}")

verify_root="$(mktemp -d "${TMPDIR:-/tmp}/QuackTail-zip.XXXXXX")"
actual_list="$verify_root/actual-files.txt"
expected_list="$verify_root/expected-files.txt"
cleanup() {
    rm -rf -- "$verify_root"
}
trap cleanup EXIT

expected_files=(
    "QuackTail.app/Contents/Info.plist"
    "QuackTail.app/Contents/MacOS/QuackTail"
    "QuackTail.app/Contents/Resources/QuackTail.icns"
)
if [[ -f "$app_dir/Contents/_CodeSignature/CodeResources" ]]; then
    expected_files+=("QuackTail.app/Contents/_CodeSignature/CodeResources")
fi
expected_files+=("${documents[@]}")

: > "$actual_list"
while IFS= read -r entry; do
    [[ -n "$entry" ]] || continue
    if [[ "$entry" == */ ]]; then
        case "$entry" in
            QuackTail.app/) ;;
            QuackTail.app/*) ;;
            *) die "Unexpected directory entry in zip: $entry" ;;
        esac
    else
        case "$entry" in
            QuackTail.app/*) ;;
            LICENSE|README.md|THIRD-PARTY-LICENSES.html) ;;
            *) die "Unexpected zip entry at root: $entry" ;;
        esac
        printf '%s\n' "$entry" >> "$actual_list"
    fi
done < <(unzip -Z1 "$zip_path")

printf '%s\n' "${expected_files[@]}" | sort > "$expected_list"
sort -o "$actual_list" "$actual_list"
if ! diff -u "$expected_list" "$actual_list" >/dev/null; then
    printf 'Unexpected zip contents (expected vs actual):\n' >&2
    diff -u "$expected_list" "$actual_list" >&2 || true
    die "Zip contents did not match the expected release layout: $zip_path"
fi
if [[ -n "$(uniq -d "$actual_list")" ]]; then
    die "Zip contains duplicate entries: $zip_path"
fi

unzip -q "$zip_path" -d "$verify_root/unzipped"
unzipped_app="$verify_root/unzipped/QuackTail.app"
codesign --verify --deep --strict "$unzipped_app"
unzipped_archs="$(lipo -archs "$unzipped_app/Contents/MacOS/QuackTail" | tr -s '[:space:]' ' ')"
for arch in arm64 x86_64; do
    case " $unzipped_archs " in
        *" $arch "*) ;;
        *) die "Packaged executable is missing architecture '$arch': lipo -archs reported [$unzipped_archs]" ;;
    esac
done
plist_version="$(plutil -extract CFBundleShortVersionString raw "$unzipped_app/Contents/Info.plist")"
[[ "$plist_version" == "$version" ]] || die "Packaged Info.plist version is '$plist_version', expected '$version'"

sha256="$(shasum -a 256 "$zip_path" | awk '{print $1}')"
sha256="$(printf '%s' "$sha256" | tr 'A-F' 'a-f')"
[[ "$sha256" =~ ^[0-9a-f]{64}$ ]] || die "Unexpected sha256 output for $zip_path: $sha256"

sums_tmp="$(mktemp "$dist_dir/.SHA256SUMS.txt.XXXXXX")"
cleanup_sums() {
    rm -f -- "$sums_tmp"
}
trap 'cleanup; cleanup_sums' EXIT
if [[ -f "$sums_path" ]]; then
    awk -v name="$zip_name" '
        NF >= 2 {
            file = $2
            sub(/^\*/, "", file)
            if (file == name) next
        }
        { print }
    ' "$sums_path" > "$sums_tmp"
fi
printf '%s  %s\n' "$sha256" "$zip_name" >> "$sums_tmp"
chmod 0644 "$sums_tmp"
mv -f -- "$sums_tmp" "$sums_path"

printf 'Packaged %s\n' "$zip_path"
printf 'Checksum %s (%s)\n' "$sums_path" "$sha256"

if [[ -n "${GITHUB_OUTPUT:-}" ]]; then
    {
        printf 'version=%s\n' "$version"
        printf 'zip_name=%s\n' "$zip_name"
        printf 'sha256=%s\n' "$sha256"
    } >> "$GITHUB_OUTPUT"
fi
