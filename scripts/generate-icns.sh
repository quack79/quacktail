#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Generate assets/macos/QuackTail.icns from the PNG artwork in assets/icon/.
# Maps the existing 16/32/64/128/256 px icons to the iconset slots and
# upscales the 256 px artwork to 512 and 1024 px for the @2x slots.
set -euo pipefail

die() {
    printf 'error: %s\n' "$*" >&2
    exit 1
}

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd -- "$script_dir/.." && pwd)"
icon_dir="$repo_root/assets/icon"
out_dir="$repo_root/assets/macos"
out_icns="$out_dir/QuackTail.icns"

for tool in sips iconutil; do
    command -v "$tool" >/dev/null 2>&1 || die "Required tool not found: $tool (macOS only)"
done

for size in 16 32 64 128 256; do
    source_png="$icon_dir/quacktail-$size.png"
    [[ -f "$source_png" ]] || die "Required icon source missing: $source_png"
done

tmp_root="$(mktemp -d "${TMPDIR:-/tmp}/QuackTail.XXXXXX")"
tmp_icns=""
cleanup() {
    rm -rf -- "$tmp_root"
    if [[ -n "$tmp_icns" ]]; then
        rm -f -- "$tmp_icns"
    fi
}
trap cleanup EXIT

iconset="$tmp_root/QuackTail.iconset"
mkdir -p "$iconset"

cp "$icon_dir/quacktail-16.png" "$iconset/icon_16x16.png"
cp "$icon_dir/quacktail-32.png" "$iconset/icon_16x16@2x.png"
cp "$icon_dir/quacktail-32.png" "$iconset/icon_32x32.png"
cp "$icon_dir/quacktail-64.png" "$iconset/icon_32x32@2x.png"
cp "$icon_dir/quacktail-128.png" "$iconset/icon_128x128.png"
cp "$icon_dir/quacktail-256.png" "$iconset/icon_128x128@2x.png"
cp "$icon_dir/quacktail-256.png" "$iconset/icon_256x256.png"

# The source artwork tops out at 256 px; upscale it for the remaining slots.
sips -z 512 512 "$icon_dir/quacktail-256.png" --out "$iconset/icon_256x256@2x.png" >/dev/null
sips -z 512 512 "$icon_dir/quacktail-256.png" --out "$iconset/icon_512x512.png" >/dev/null
sips -z 1024 1024 "$icon_dir/quacktail-256.png" --out "$iconset/icon_512x512@2x.png" >/dev/null

mkdir -p "$out_dir"
tmp_icns="$out_dir/.QuackTail.tmp.$$.icns"
iconutil -c icns "$iconset" -o "$tmp_icns"
chmod 0644 "$tmp_icns"
mv -f -- "$tmp_icns" "$out_icns"
tmp_icns=""

printf 'Generated %s\n' "$out_icns"
