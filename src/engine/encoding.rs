// SPDX-License-Identifier: GPL-3.0-only
//! Encoding detection (owned by the tail engine piece; see `engine/mod.rs`).

use std::fs::File;
use std::io;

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
    file: &File,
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
    file: &File,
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
            let n = super::read_some_at(file, chunk_start, &mut buf[..want])?;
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
            let n = super::read_some_at(file, chunk_start, &mut buf[..want])?;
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

/// Streams lines `skip_lines..skip_lines + take_lines` from a byte range that
/// starts at a line boundary, reading bounded chunks from `file` (positional
/// reads). Each returned line is capped at `max_line_bytes` original bytes with
/// a trailing ellipsis when `Some`; the cached block path allocates the whole
/// range instead, so this keeps a single giant record bounded in memory and
/// stops early once the last requested display line is complete.
pub(crate) fn decode_range_streaming(
    file: &File,
    kind: EncodingKind,
    start: u64,
    end: u64,
    skip_lines: usize,
    take_lines: usize,
    max_line_bytes: Option<usize>,
) -> io::Result<Vec<String>> {
    let mut out = Vec::new();
    if take_lines == 0 || start >= end {
        return Ok(out);
    }
    let end_line = skip_lines.saturating_add(take_lines);
    let span = end - start;
    let buf_len = span.min(SCAN_BUF_BYTES as u64).max(1) as usize;
    let mut buf = vec![0u8; buf_len];
    if is_utf16(kind) {
        decode_utf16_range_streaming(
            file,
            kind,
            &mut buf,
            start,
            span,
            skip_lines,
            end_line,
            max_line_bytes,
            &mut out,
        )?;
    } else {
        decode_byte_range_streaming(
            file,
            kind,
            &mut buf,
            start,
            span,
            skip_lines,
            end_line,
            max_line_bytes,
            &mut out,
        )?;
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn decode_byte_range_streaming(
    file: &File,
    kind: EncodingKind,
    buf: &mut [u8],
    mut offset: u64,
    mut remaining: u64,
    skip_lines: usize,
    end_line: usize,
    max_line_bytes: Option<usize>,
    out: &mut Vec<String>,
) -> io::Result<()> {
    let mut line_no = 0usize;
    let mut current: Vec<u8> = Vec::new();
    let mut truncated = false;
    let mut line_has_bytes = false;
    let mut done = false;

    while remaining > 0 && !done {
        let want = remaining.min(buf.len() as u64) as usize;
        let n = super::read_some_at(file, offset, &mut buf[..want])?;
        if n == 0 {
            break;
        }
        offset += n as u64;
        remaining -= n as u64;
        let mut slice = &buf[..n];
        while !slice.is_empty() && !done {
            match memchr::memchr(b'\n', slice) {
                Some(idx) => {
                    let segment = &slice[..idx];
                    if !segment.is_empty() {
                        line_has_bytes = true;
                        let in_range = line_no >= skip_lines && line_no < end_line;
                        if in_range && !truncated {
                            match max_line_bytes {
                                Some(cap) if segment.len() > cap.saturating_sub(current.len()) => {
                                    let room = cap.saturating_sub(current.len());
                                    current.extend_from_slice(&segment[..room]);
                                    truncated = true;
                                    emit_truncated(kind, &current, out);
                                    current.clear();
                                    if line_no + 1 >= end_line {
                                        done = true;
                                    }
                                }
                                _ => current.extend_from_slice(segment),
                            }
                        }
                    }
                    if !done {
                        let in_range = line_no >= skip_lines && line_no < end_line;
                        if in_range && !truncated {
                            if current.last() == Some(&b'\r') {
                                current.pop();
                            }
                            out.push(decode_raw(kind, &current));
                        }
                        line_no += 1;
                        current.clear();
                        truncated = false;
                        line_has_bytes = false;
                        if line_no >= end_line {
                            done = true;
                        }
                    }
                    slice = &slice[idx + 1..];
                }
                None => {
                    line_has_bytes = true;
                    let in_range = line_no >= skip_lines && line_no < end_line;
                    if in_range && !truncated {
                        match max_line_bytes {
                            Some(cap) if slice.len() > cap.saturating_sub(current.len()) => {
                                let room = cap.saturating_sub(current.len());
                                current.extend_from_slice(&slice[..room]);
                                truncated = true;
                                emit_truncated(kind, &current, out);
                                current.clear();
                                if line_no + 1 >= end_line {
                                    done = true;
                                }
                            }
                            _ => current.extend_from_slice(slice),
                        }
                    }
                    slice = &[];
                }
            }
        }
    }
    if !done {
        let in_range = line_no >= skip_lines && line_no < end_line;
        if in_range && !truncated && line_has_bytes {
            out.push(decode_raw(kind, &current));
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn decode_utf16_range_streaming(
    file: &File,
    kind: EncodingKind,
    buf: &mut [u8],
    mut offset: u64,
    mut remaining: u64,
    skip_lines: usize,
    end_line: usize,
    max_line_bytes: Option<usize>,
    out: &mut Vec<String>,
) -> io::Result<()> {
    let little_endian = matches!(kind, EncodingKind::Utf16Le);
    let mut line_no = 0usize;
    let mut current: Vec<u8> = Vec::new();
    let mut truncated = false;
    let mut line_has_bytes = false;
    let mut pending: Option<u8> = None;
    let mut done = false;

    while remaining > 0 && !done {
        let want = remaining.min(buf.len() as u64) as usize;
        let n = super::read_some_at(file, offset, &mut buf[..want])?;
        if n == 0 {
            break;
        }
        offset += n as u64;
        remaining -= n as u64;
        for &byte in &buf[..n] {
            let Some(first) = pending.take() else {
                pending = Some(byte);
                continue;
            };
            let unit = if little_endian {
                u16::from(first) | (u16::from(byte) << 8)
            } else {
                (u16::from(first) << 8) | u16::from(byte)
            };
            if unit == 0x000A {
                let in_range = line_no >= skip_lines && line_no < end_line;
                if in_range && !truncated {
                    if current.len() >= 2 && last_code_unit(&current, little_endian) == 0x000D {
                        current.truncate(current.len() - 2);
                    }
                    out.push(decode_raw(kind, &current));
                }
                line_no += 1;
                current.clear();
                truncated = false;
                line_has_bytes = false;
                if line_no >= end_line {
                    done = true;
                    break;
                }
            } else {
                line_has_bytes = true;
                let in_range = line_no >= skip_lines && line_no < end_line;
                if in_range && !truncated {
                    match max_line_bytes {
                        Some(cap) if current.len() + 2 > cap => {
                            truncated = true;
                            emit_truncated(kind, &current, out);
                            current.clear();
                            if line_no + 1 >= end_line {
                                done = true;
                                break;
                            }
                        }
                        _ => current.extend_from_slice(&[first, byte]),
                    }
                }
            }
        }
    }
    if !done {
        if let Some(first) = pending.take() {
            line_has_bytes = true;
            let in_range = line_no >= skip_lines && line_no < end_line;
            if in_range && !truncated {
                match max_line_bytes {
                    Some(cap) if current.len() + 1 > cap => {
                        truncated = true;
                        emit_truncated(kind, &current, out);
                        current.clear();
                    }
                    _ => current.push(first),
                }
            }
        }
        let in_range = line_no >= skip_lines && line_no < end_line;
        if in_range && !truncated && line_has_bytes {
            out.push(decode_raw(kind, &current));
        }
    }
    Ok(())
}

fn last_code_unit(bytes: &[u8], little_endian: bool) -> u16 {
    let lo = bytes[bytes.len() - 2];
    let hi = bytes[bytes.len() - 1];
    if little_endian {
        u16::from(lo) | (u16::from(hi) << 8)
    } else {
        (u16::from(lo) << 8) | u16::from(hi)
    }
}

fn emit_truncated(kind: EncodingKind, bytes: &[u8], out: &mut Vec<String>) {
    let mut text = decode_raw(kind, bytes);
    if matches!(kind, EncodingKind::Utf8 | EncodingKind::Utf8Bom) && text.ends_with('\u{FFFD}') {
        text.pop();
    }
    text.push('…');
    out.push(text);
}

/// Raw bytes buffered per line before the streaming matcher flushes a chunk.
const STREAM_FLUSH_BYTES: usize = 32 * 1024;

/// Streams lines `skip_lines..skip_lines + take_lines` from a byte range that
/// starts at a line boundary, calling `on_chunk(text, is_last)` with bounded
/// decoded text pieces. Giant records never accumulate in full: a trailing
/// incomplete character/CR/UTF-16 surrogate is held in a small buffer and the
/// rest is decoded and emitted. `on_chunk` returning `false` stops promptly
/// (before reading the rest of the line).
pub(crate) fn stream_range_lines<F>(
    file: &File,
    kind: EncodingKind,
    start: u64,
    end: u64,
    skip_lines: usize,
    take_lines: usize,
    mut on_chunk: F,
) -> io::Result<usize>
where
    F: FnMut(&str, bool) -> bool,
{
    if take_lines == 0 || start >= end {
        return Ok(0);
    }
    let end_line = skip_lines.saturating_add(take_lines);
    let (completed, _continued) = if is_utf16(kind) {
        stream_utf16_range_lines(file, kind, start, end, skip_lines, end_line, &mut on_chunk)?
    } else {
        stream_byte_range_lines(file, kind, start, end, skip_lines, end_line, &mut on_chunk)?
    };
    Ok(completed)
}

fn utf8_complete_prefix(bytes: &[u8]) -> usize {
    match std::str::from_utf8(bytes) {
        Ok(_) => bytes.len(),
        Err(err) if err.error_len().is_none() => err.valid_up_to(),
        Err(_) => bytes.len(),
    }
}

fn flush_byte_prefix<F>(
    kind: EncodingKind,
    line_buf: &mut Vec<u8>,
    had_chunks: &mut bool,
    on_chunk: &mut F,
) -> bool
where
    F: FnMut(&str, bool) -> bool,
{
    let mut flush_len = line_buf.len();
    if matches!(kind, EncodingKind::Utf8 | EncodingKind::Utf8Bom) {
        flush_len = utf8_complete_prefix(line_buf);
    }
    if flush_len > 0 && line_buf[flush_len - 1] == b'\r' {
        // Hold a possible CRLF terminator until the next byte is known.
        flush_len -= 1;
    }
    if flush_len == 0 {
        return true;
    }
    let text = decode_raw(kind, &line_buf[..flush_len]);
    line_buf.drain(..flush_len);
    *had_chunks = true;
    on_chunk(&text, false)
}

fn append_byte_segment<F>(
    mut segment: &[u8],
    kind: EncodingKind,
    line_buf: &mut Vec<u8>,
    had_chunks: &mut bool,
    on_chunk: &mut F,
) -> bool
where
    F: FnMut(&str, bool) -> bool,
{
    while !segment.is_empty() {
        let room = STREAM_FLUSH_BYTES.saturating_sub(line_buf.len()).max(1);
        let take = segment.len().min(room);
        line_buf.extend_from_slice(&segment[..take]);
        segment = &segment[take..];
        if line_buf.len() >= STREAM_FLUSH_BYTES
            && !flush_byte_prefix(kind, line_buf, had_chunks, on_chunk)
        {
            return false;
        }
    }
    true
}

fn stream_byte_range_lines<F>(
    file: &File,
    kind: EncodingKind,
    start: u64,
    end: u64,
    skip_lines: usize,
    end_line: usize,
    on_chunk: &mut F,
) -> io::Result<(usize, bool)>
where
    F: FnMut(&str, bool) -> bool,
{
    let mut completed = 0usize;
    let mut line_no = 0usize;
    let mut line_buf: Vec<u8> = Vec::new();
    let mut had_chunks = false;
    let mut line_has_bytes = false;
    let mut offset = start;
    let mut remaining = end.saturating_sub(start);
    let buf_len = remaining.min(SCAN_BUF_BYTES as u64).max(1) as usize;
    let mut buf = vec![0u8; buf_len];

    while remaining > 0 {
        let want = remaining.min(buf.len() as u64) as usize;
        let n = super::read_some_at(file, offset, &mut buf[..want])?;
        if n == 0 {
            break;
        }
        offset += n as u64;
        remaining -= n as u64;
        let mut slice = &buf[..n];
        while !slice.is_empty() {
            let newline = memchr::memchr(b'\n', slice);
            let (segment, hit_newline) = match newline {
                Some(idx) => (&slice[..idx], true),
                None => (slice, false),
            };
            let in_range = line_no >= skip_lines && line_no < end_line;
            if in_range {
                if !segment.is_empty() {
                    line_has_bytes = true;
                    if !append_byte_segment(segment, kind, &mut line_buf, &mut had_chunks, on_chunk)
                    {
                        return Ok((completed, false));
                    }
                }
                if hit_newline {
                    if line_buf.last() == Some(&b'\r') {
                        line_buf.pop();
                    }
                    let keep = if !line_buf.is_empty() || !had_chunks {
                        let text = decode_raw(kind, &line_buf);
                        on_chunk(&text, true)
                    } else {
                        on_chunk("", true)
                    };
                    if !keep {
                        return Ok((completed, false));
                    }
                    completed += 1;
                }
            }
            if hit_newline {
                line_buf.clear();
                had_chunks = false;
                line_has_bytes = false;
                line_no += 1;
                if line_no >= end_line {
                    return Ok((completed, true));
                }
                slice = &slice[newline.map_or(0, |idx| idx + 1)..];
            } else {
                slice = &[];
            }
        }
    }

    let in_range = line_no >= skip_lines && line_no < end_line;
    if in_range && line_has_bytes {
        let keep = if !line_buf.is_empty() {
            let text = decode_raw(kind, &line_buf);
            on_chunk(&text, true)
        } else if had_chunks {
            on_chunk("", true)
        } else {
            true
        };
        if !keep {
            return Ok((completed, false));
        }
        completed += 1;
    }
    Ok((completed, true))
}

fn flush_utf16_prefix<F>(
    kind: EncodingKind,
    little_endian: bool,
    line_buf: &mut Vec<u8>,
    had_chunks: &mut bool,
    on_chunk: &mut F,
) -> bool
where
    F: FnMut(&str, bool) -> bool,
{
    let mut flush_len = line_buf.len() & !1;
    if flush_len >= 2
        && last_code_unit(&line_buf[..flush_len], little_endian) >= 0xD800
        && last_code_unit(&line_buf[..flush_len], little_endian) <= 0xDBFF
    {
        // Hold a high surrogate until its low half arrives.
        flush_len -= 2;
    }
    if flush_len >= 2 && last_code_unit(&line_buf[..flush_len], little_endian) == 0x000D {
        // Hold a possible CRLF terminator until the next code unit is known.
        flush_len -= 2;
    }
    if flush_len == 0 {
        return true;
    }
    let text = decode_raw(kind, &line_buf[..flush_len]);
    line_buf.drain(..flush_len);
    *had_chunks = true;
    on_chunk(&text, false)
}

fn stream_utf16_range_lines<F>(
    file: &File,
    kind: EncodingKind,
    start: u64,
    end: u64,
    skip_lines: usize,
    end_line: usize,
    on_chunk: &mut F,
) -> io::Result<(usize, bool)>
where
    F: FnMut(&str, bool) -> bool,
{
    let little_endian = matches!(kind, EncodingKind::Utf16Le);
    let mut completed = 0usize;
    let mut line_no = 0usize;
    let mut line_buf: Vec<u8> = Vec::new();
    let mut had_chunks = false;
    let mut line_has_bytes = false;
    let mut carry: Option<u8> = None;
    let mut offset = start;
    let mut remaining = end.saturating_sub(start);
    let buf_len = remaining.min(SCAN_BUF_BYTES as u64).max(1) as usize;
    let mut buf = vec![0u8; buf_len];

    while remaining > 0 {
        let want = remaining.min(buf.len() as u64) as usize;
        let n = super::read_some_at(file, offset, &mut buf[..want])?;
        if n == 0 {
            break;
        }
        offset += n as u64;
        remaining -= n as u64;
        for &byte in &buf[..n] {
            let Some(first) = carry.take() else {
                carry = Some(byte);
                continue;
            };
            let unit = if little_endian {
                u16::from(first) | (u16::from(byte) << 8)
            } else {
                (u16::from(first) << 8) | u16::from(byte)
            };
            let in_range = line_no >= skip_lines && line_no < end_line;
            if unit == 0x000A {
                if in_range {
                    if line_buf.len() >= 2 && last_code_unit(&line_buf, little_endian) == 0x000D {
                        line_buf.truncate(line_buf.len() - 2);
                    }
                    let keep = if !line_buf.is_empty() || !had_chunks {
                        let text = decode_raw(kind, &line_buf);
                        on_chunk(&text, true)
                    } else {
                        on_chunk("", true)
                    };
                    if !keep {
                        return Ok((completed, false));
                    }
                    completed += 1;
                }
                line_buf.clear();
                had_chunks = false;
                line_has_bytes = false;
                line_no += 1;
                if line_no >= end_line {
                    return Ok((completed, true));
                }
            } else if in_range {
                line_has_bytes = true;
                line_buf.push(first);
                line_buf.push(byte);
                if line_buf.len() >= STREAM_FLUSH_BYTES
                    && !flush_utf16_prefix(
                        kind,
                        little_endian,
                        &mut line_buf,
                        &mut had_chunks,
                        on_chunk,
                    )
                {
                    return Ok((completed, false));
                }
            }
        }
    }

    if let Some(byte) = carry.take() {
        let in_range = line_no >= skip_lines && line_no < end_line;
        if in_range {
            line_has_bytes = true;
            line_buf.push(byte);
        }
    }
    let in_range = line_no >= skip_lines && line_no < end_line;
    if in_range && line_has_bytes {
        let keep = if !line_buf.is_empty() {
            let text = decode_raw(kind, &line_buf);
            on_chunk(&text, true)
        } else if had_chunks {
            on_chunk("", true)
        } else {
            true
        };
        if !keep {
            return Ok((completed, false));
        }
        completed += 1;
    }
    Ok((completed, true))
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
