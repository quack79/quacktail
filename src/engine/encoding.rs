// SPDX-License-Identifier: GPL-3.0-only
//! Encoding detection (owned by the tail engine piece; see `engine/mod.rs`).

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};

use super::EncodingKind;

/// Bytes inspected when auto-detecting the encoding of a file or archive.
pub(crate) const SAMPLE_BYTES: usize = 64 * 1024;

const SCAN_BUF_BYTES: usize = 64 * 1024;

/// Detects the encoding from the start of a file.
///
/// BOMs win; otherwise the sample is validated as strict UTF-8 (a multibyte
/// sequence truncated at the end of the sample is tolerated) and Windows-1252
/// is used as the fallback.
pub fn detect(sample: &[u8]) -> EncodingKind {
    if sample.starts_with(&[0xEF, 0xBB, 0xBF]) {
        EncodingKind::Utf8Bom
    } else if sample.starts_with(&[0xFF, 0xFE]) {
        EncodingKind::Utf16Le
    } else if sample.starts_with(&[0xFE, 0xFF]) {
        EncodingKind::Utf16Be
    } else if is_valid_utf8_sample(sample) {
        EncodingKind::Utf8
    } else {
        EncodingKind::Windows1252
    }
}

/// Byte length of the BOM consumed from the start of the file for `kind`.
pub fn bom_len(kind: EncodingKind) -> usize {
    match kind {
        EncodingKind::Utf8Bom => 3,
        EncodingKind::Utf16Le | EncodingKind::Utf16Be => 2,
        EncodingKind::Utf8 | EncodingKind::Windows1252 | EncodingKind::Ascii => 0,
    }
}

/// Choice list for the status-bar encoding picker (`None` = auto-detect).
pub const ENCODING_CHOICES: [Option<EncodingKind>; 7] = [
    None,
    Some(EncodingKind::Utf8),
    Some(EncodingKind::Utf8Bom),
    Some(EncodingKind::Utf16Le),
    Some(EncodingKind::Utf16Be),
    Some(EncodingKind::Windows1252),
    Some(EncodingKind::Ascii),
];

/// Display label for an encoding picker choice (`Auto` for `None`).
pub fn choice_label(choice: Option<EncodingKind>) -> &'static str {
    match choice {
        Some(kind) => kind.label(),
        None => "Auto",
    }
}

/// Length of the BOM actually present at the start of `sample` when decoded as
/// `kind`. Unlike [`bom_len`], forcing an encoding on a BOM-less file must not
/// skip bytes that are not a BOM.
pub fn bom_len_in(sample: &[u8], kind: EncodingKind) -> usize {
    match kind {
        EncodingKind::Utf8 | EncodingKind::Utf8Bom => {
            if sample.starts_with(&[0xEF, 0xBB, 0xBF]) {
                3
            } else {
                0
            }
        }
        EncodingKind::Utf16Le => {
            if sample.starts_with(&[0xFF, 0xFE]) {
                2
            } else {
                0
            }
        }
        EncodingKind::Utf16Be => {
            if sample.starts_with(&[0xFE, 0xFF]) {
                2
            } else {
                0
            }
        }
        EncodingKind::Windows1252 | EncodingKind::Ascii => 0,
    }
}

/// Whether lines in `kind` are split on two-byte newline code units.
pub fn is_utf16(kind: EncodingKind) -> bool {
    matches!(kind, EncodingKind::Utf16Le | EncodingKind::Utf16Be)
}

/// Width in bytes of a newline sequence for `kind`.
pub fn newline_width(kind: EncodingKind) -> u64 {
    if is_utf16(kind) {
        2
    } else {
        1
    }
}

fn is_valid_utf8_sample(sample: &[u8]) -> bool {
    match std::str::from_utf8(sample) {
        Ok(_) => true,
        // `error_len() == None` means the sample ended in the middle of an
        // otherwise valid multibyte sequence, which is expected at a cutoff.
        Err(err) => err.error_len().is_none(),
    }
}

/// Visits the absolute offset of every newline in `[from, to)` in `file`,
/// streaming the range in bounded buffers.
///
/// For UTF-16 encodings only 2-byte aligned code units are considered and
/// `from` must be even.
pub fn for_each_newline<F>(
    file: &mut File,
    kind: EncodingKind,
    from: u64,
    to: u64,
    on_newline: F,
) -> io::Result<()>
where
    F: FnMut(u64),
{
    for_each_newline_with_progress(file, kind, from, to, on_newline, |_| {})
}

/// Like [`for_each_newline`], also reporting the absolute offset reached after
/// each streamed chunk so callers can display indexing progress.
pub fn for_each_newline_with_progress<F, P>(
    file: &mut File,
    kind: EncodingKind,
    from: u64,
    to: u64,
    mut on_newline: F,
    mut on_progress: P,
) -> io::Result<()>
where
    F: FnMut(u64),
    P: FnMut(u64),
{
    if to <= from {
        return Ok(());
    }

    file.seek(SeekFrom::Start(from))?;
    let mut remaining = to - from;
    let buf_len = remaining.min(SCAN_BUF_BYTES as u64) as usize;
    let mut buf = vec![0u8; buf_len.max(1)];
    let mut chunk_start = from;

    if is_utf16(kind) {
        debug_assert_eq!(from % 2, 0, "UTF-16 scan must start on a code unit");
        let little_endian = matches!(kind, EncodingKind::Utf16Le);
        let mut carry: Option<u8> = None;

        while remaining > 0 {
            let want = remaining.min(buf.len() as u64) as usize;
            let n = file.read(&mut buf[..want])?;
            if n == 0 {
                break;
            }
            remaining -= n as u64;

            let mut slice = &buf[..n];
            let mut offset = chunk_start;
            if let Some(previous) = carry.take() {
                if let Some((&first, rest)) = slice.split_first() {
                    if newline_pair(previous, first, little_endian) {
                        on_newline(offset.saturating_sub(1));
                    }
                    slice = rest;
                    offset += 1;
                }
            }

            let pairs = slice.len() / 2;
            for i in 0..pairs {
                let lo = slice[2 * i];
                let hi = slice[2 * i + 1];
                if newline_pair(lo, hi, little_endian) {
                    on_newline(offset + (2 * i) as u64);
                }
            }

            if slice.len() % 2 == 1 {
                carry = Some(slice[slice.len() - 1]);
            }
            chunk_start += n as u64;
            on_progress(chunk_start);
        }
    } else {
        while remaining > 0 {
            let want = remaining.min(buf.len() as u64) as usize;
            let n = file.read(&mut buf[..want])?;
            if n == 0 {
                break;
            }
            remaining -= n as u64;

            for idx in memchr::memchr_iter(b'\n', &buf[..n]) {
                on_newline(chunk_start + idx as u64);
            }
            chunk_start += n as u64;
            on_progress(chunk_start);
        }
    }

    Ok(())
}

fn newline_pair(lo: u8, hi: u8, little_endian: bool) -> bool {
    if little_endian {
        lo == 0x0A && hi == 0x00
    } else {
        lo == 0x00 && hi == 0x0A
    }
}

/// Splits and decodes a byte region that starts at a line boundary (after any
/// BOM) and ends at a checkpoint, the end of the file, or the end of a line.
///
/// Line terminators are stripped, as is one `\r` immediately before a `\n`. A
/// non-empty trailing segment without a newline is returned as a line.
pub fn decode_lines(bytes: &[u8], kind: EncodingKind) -> Vec<String> {
    match kind {
        EncodingKind::Utf16Le | EncodingKind::Utf16Be => decode_utf16_lines(bytes, kind),
        EncodingKind::Utf8
        | EncodingKind::Utf8Bom
        | EncodingKind::Windows1252
        | EncodingKind::Ascii => decode_byte_lines(bytes, kind),
    }
}

/// Decodes an entire byte buffer from the start of a file, skipping the BOM
/// for `kind` before splitting lines.
pub fn decode_lines_from_start(bytes: &[u8], kind: EncodingKind, bom: usize) -> Vec<String> {
    if bom >= bytes.len() {
        return Vec::new();
    }
    decode_lines(&bytes[bom..], kind)
}

fn decode_byte_lines(bytes: &[u8], kind: EncodingKind) -> Vec<String> {
    let mut lines = Vec::new();
    let mut pos = 0;

    while pos < bytes.len() {
        match memchr::memchr(b'\n', &bytes[pos..]) {
            Some(relative) => {
                let newline = pos + relative;
                let mut end = newline;
                if end > pos && bytes[end - 1] == b'\r' {
                    end -= 1;
                }
                lines.push(decode_raw(kind, &bytes[pos..end]));
                pos = newline + 1;
            }
            None => {
                lines.push(decode_raw(kind, &bytes[pos..]));
                break;
            }
        }
    }

    lines
}

fn decode_utf16_lines(bytes: &[u8], kind: EncodingKind) -> Vec<String> {
    let little_endian = matches!(kind, EncodingKind::Utf16Le);
    let unit_at = |offset: usize| -> u16 {
        let lo = bytes[offset];
        let hi = bytes[offset + 1];
        if little_endian {
            u16::from(lo) | (u16::from(hi) << 8)
        } else {
            (u16::from(lo) << 8) | u16::from(hi)
        }
    };

    let mut lines = Vec::new();
    let mut pos = 0;

    while pos < bytes.len() {
        let mut newline = None;
        let mut i = pos;
        while i + 2 <= bytes.len() {
            if unit_at(i) == 0x000A {
                newline = Some(i);
                break;
            }
            i += 2;
        }

        match newline {
            Some(newline) => {
                let mut end = newline;
                if end >= pos + 2 && unit_at(end - 2) == 0x000D {
                    end -= 2;
                }
                lines.push(decode_raw(kind, &bytes[pos..end]));
                pos = newline + 2;
            }
            None => {
                lines.push(decode_raw(kind, &bytes[pos..]));
                break;
            }
        }
    }

    lines
}

fn decode_raw(kind: EncodingKind, bytes: &[u8]) -> String {
    if kind == EncodingKind::Ascii {
        return bytes
            .iter()
            .map(|&byte| if byte < 0x80 { byte as char } else { '?' })
            .collect();
    }
    let encoding = match kind {
        EncodingKind::Utf8 | EncodingKind::Utf8Bom => encoding_rs::UTF_8,
        EncodingKind::Utf16Le => encoding_rs::UTF_16LE,
        EncodingKind::Utf16Be => encoding_rs::UTF_16BE,
        EncodingKind::Windows1252 => encoding_rs::WINDOWS_1252,
        EncodingKind::Ascii => unreachable!("ASCII handled above"),
    };
    encoding.decode_without_bom_handling(bytes).0.into_owned()
}
