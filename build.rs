// SPDX-License-Identifier: GPL-3.0-only
//! Embeds the Windows executable icon and VERSIONINFO resource on Windows targets.
//!
//! On other platforms this is a no-op. The resource script is generated into
//! `OUT_DIR` so the version numbers and strings come from `Cargo.toml`.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

const FILE_DESCRIPTION: &str = "QuackTail";
const PRODUCT_NAME: &str = "QuackTail";
const COMPANY_NAME: &str = "QuackTail";
const LEGAL_COPYRIGHT: &str = "Copyright (c) 2015-2026 Rolf Kristensen (SnakeTail) - http://snakenest.com/snaketail/\\nQuackTail Copyright (c) 2026 quack79 - https://github.com/quack79/quacktail";
const ORIGINAL_FILENAME: &str = "QuackTail.exe";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/icon/QuackTail.ico");
    println!("cargo:rerun-if-env-changed=CARGO_PKG_VERSION");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let version = env::var("CARGO_PKG_VERSION").expect("CARGO_PKG_VERSION");
    let icon = manifest_dir
        .join("assets")
        .join("icon")
        .join("QuackTail.ico");

    let rc_path = out_dir.join("quacktail.rc");
    fs::write(&rc_path, render_rc(&icon, &version))
        .expect("failed to write Windows resource script");

    embed_resource::compile_for(&rc_path, ["QuackTail"], embed_resource::NONE)
        .manifest_optional()
        .expect("failed to embed Windows resources");
}

/// Splits a Cargo version into `MAJOR,MINOR,PATCH,BUILD` integers for `FILEVERSION`.
fn version_quad(version: &str) -> [u32; 4] {
    let core = version.split(['-', '+']).next().unwrap_or(version);
    let mut parts = core.split('.').map(|part| part.parse::<u32>().unwrap_or(0));
    [
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    ]
}

fn render_rc(icon: &Path, version: &str) -> String {
    let [major, minor, patch, build] = version_quad(version);
    // Forward slashes work with rc.exe, windres and llvm-rc.
    let icon = icon.to_string_lossy().replace('\\', "/");
    format!(
        r#"1 ICON "{icon}"

1 VERSIONINFO
FILEVERSION {major},{minor},{patch},{build}
PRODUCTVERSION {major},{minor},{patch},{build}
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "CompanyName", "{COMPANY_NAME}"
      VALUE "FileDescription", "{FILE_DESCRIPTION}"
      VALUE "FileVersion", "{version}"
      VALUE "InternalName", "{PRODUCT_NAME}"
      VALUE "LegalCopyright", "{LEGAL_COPYRIGHT}"
      VALUE "OriginalFilename", "{ORIGINAL_FILENAME}"
      VALUE "ProductName", "{PRODUCT_NAME}"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    )
}
