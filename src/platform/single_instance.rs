// SPDX-License-Identifier: GPL-3.0-only
//! Single-instance support: a second launch forwards its command-line paths
//! to the running window and exits. Windows uses a named pipe; Unix uses a
//! local socket in `$XDG_RUNTIME_DIR` (or the temp directory).
//!
//! Primary detection uses an atomically created per-user lock directory so a
//! launch race picks exactly one server; a stale lock from a crashed process
//! is removed when connecting to the old server fails.

use std::ffi::OsString;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

use interprocess::local_socket::prelude::*;
use interprocess::local_socket::{ListenerOptions, Name};

/// How many times the second instance retries connecting to the first.
const CONNECT_RETRIES: u32 = 30;
/// Delay between connect attempts (C# 30 x 100 ms).
const CONNECT_RETRY_DELAY: Duration = Duration::from_millis(100);
/// Upper bound on a single forwarded message (prevents unbounded allocation).
const MAX_MESSAGE_BYTES: u64 = 1024 * 1024;
/// Maximum number of paths accepted in one message.
const MAX_PATHS: usize = 1024;

/// Pending path batches forwarded by secondary launches, drained by the UI.
static PENDING: Mutex<Vec<Vec<PathBuf>>> = Mutex::new(Vec::new());
/// egui context used to wake the running window when a message arrives.
static REPAINT_CTX: Mutex<Option<eframe::egui::Context>> = Mutex::new(None);

/// Result of claiming single-instance ownership for this launch.
pub enum Instance {
    /// This process owns the single-instance lock and listener; keep the guard
    /// alive for as long as the window runs.
    Primary(InstanceGuard),
    /// An existing process is running and received our paths (or focus ping).
    Secondary,
}

/// Removes the lock directory on clean exit.
pub struct InstanceGuard {
    lock_dir: PathBuf,
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.lock_dir);
    }
}

/// Registers the egui context used to request a repaint from the listener
/// thread when a forwarded launch arrives.
pub fn set_repaint_context(ctx: eframe::egui::Context) {
    if let Ok(mut slot) = REPAINT_CTX.lock() {
        *slot = Some(ctx);
    }
}

/// Takes all pending forwarded path batches. An empty batch means "bring the
/// window to the front" without opening anything.
pub fn take_pending() -> Vec<Vec<PathBuf>> {
    PENDING
        .lock()
        .map(|mut pending| std::mem::take(&mut *pending))
        .unwrap_or_default()
}

/// Claims single-instance ownership or forwards `paths` to the running
/// process. A secondary launch returns [`Instance::Secondary`] only after the
/// message was delivered; otherwise an error is returned and the caller can
/// start normally without single-instance forwarding.
pub fn acquire(paths: &[PathBuf]) -> io::Result<Instance> {
    let lock_dir = lock_dir_path();
    match acquire_lock(&lock_dir) {
        Ok(()) => match bind_listener() {
            Ok(listener) => {
                spawn_listener(listener);
                Ok(Instance::Primary(InstanceGuard { lock_dir }))
            }
            Err(error) => {
                let _ = fs::remove_dir_all(&lock_dir);
                Err(error)
            }
        },
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            if forward_with_retries(paths)? {
                crate::platform::logging::info(&format!(
                    "forwarded {} path(s) to running instance",
                    paths.len()
                ));
                return Ok(Instance::Secondary);
            }
            // The lock belongs to a dead process: reclaim it once.
            let _ = fs::remove_dir_all(&lock_dir);
            acquire_lock(&lock_dir)?;
            let listener = bind_listener()?;
            spawn_listener(listener);
            Ok(Instance::Primary(InstanceGuard { lock_dir }))
        }
        Err(error) => Err(error),
    }
}

/// Encodes a path batch: magic `QTS1`, count (u32 LE), then for each path a
/// u32 LE byte length and the raw path bytes (Unix) or UTF-8 (Windows).
pub fn encode_message(paths: &[PathBuf]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + paths.len() * 32);
    out.extend_from_slice(b"QTS1");
    let count = paths.len().min(MAX_PATHS);
    out.extend_from_slice(&(count as u32).to_le_bytes());
    for path in &paths[..count] {
        let bytes = path_bytes(path);
        out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(&bytes);
    }
    out
}

/// Decodes a message produced by [`encode_message`], rejecting malformed or
/// oversized payloads.
pub fn decode_message(mut bytes: &[u8]) -> io::Result<Vec<PathBuf>> {
    let mut magic = [0u8; 4];
    read_exact_checked(&mut bytes, &mut magic)?;
    if &magic != b"QTS1" {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "bad message magic",
        ));
    }
    let count = read_u32(&mut bytes)? as usize;
    if count > MAX_PATHS {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "too many paths"));
    }
    let mut paths = Vec::with_capacity(count);
    for _ in 0..count {
        let len = read_u32(&mut bytes)? as usize;
        if len > bytes.len() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "truncated path",
            ));
        }
        let (raw, rest) = bytes.split_at(len);
        bytes = rest;
        paths.push(path_from_bytes(raw)?);
    }
    if !bytes.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "trailing message bytes",
        ));
    }
    Ok(paths)
}

fn path_bytes(path: &Path) -> Vec<u8> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        path.as_os_str().as_bytes().to_vec()
    }
    #[cfg(not(unix))]
    {
        path.to_string_lossy().as_bytes().to_vec()
    }
}

fn path_from_bytes(bytes: &[u8]) -> io::Result<PathBuf> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        Ok(PathBuf::from(OsString::from_vec(bytes.to_vec())))
    }
    #[cfg(not(unix))]
    {
        let text = std::str::from_utf8(bytes)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "path is not UTF-8"))?;
        Ok(PathBuf::from(OsString::from(text)))
    }
}

fn read_u32(bytes: &mut &[u8]) -> io::Result<u32> {
    let mut buf = [0u8; 4];
    read_exact_checked(bytes, &mut buf)?;
    Ok(u32::from_le_bytes(buf))
}

fn read_exact_checked(bytes: &mut &[u8], out: &mut [u8]) -> io::Result<()> {
    if bytes.len() < out.len() {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "truncated message",
        ));
    }
    let (head, rest) = bytes.split_at(out.len());
    out.copy_from_slice(head);
    *bytes = rest;
    Ok(())
}

fn acquire_lock(lock_dir: &Path) -> io::Result<()> {
    fs::create_dir(lock_dir)
}

fn base_dir() -> PathBuf {
    #[cfg(not(windows))]
    {
        if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
            if !dir.is_empty() {
                return PathBuf::from(dir);
            }
        }
    }
    std::env::temp_dir()
}

fn user_tag() -> String {
    let raw = std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_else(|_| "user".to_owned());
    let sanitized: String = raw
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '-' || *ch == '_')
        .collect();
    if sanitized.is_empty() {
        "user".to_owned()
    } else {
        sanitized
    }
}

fn lock_dir_path() -> PathBuf {
    base_dir().join(format!("quacktail-single-instance-{}.lock", user_tag()))
}

fn socket_name_with_tag(tag: &str) -> io::Result<Name<'static>> {
    #[cfg(windows)]
    {
        use interprocess::local_socket::{GenericNamespaced, ToNsName};
        format!("QuackTail_SingleInstance_Pipe_{tag}").to_ns_name::<GenericNamespaced>()
    }
    #[cfg(not(windows))]
    {
        use interprocess::local_socket::{GenericFilePath, ToFsName};
        let path = base_dir().join(format!("quacktail-single-instance-{tag}.sock"));
        path.to_string_lossy()
            .into_owned()
            .to_fs_name::<GenericFilePath>()
    }
}

fn socket_name() -> io::Result<Name<'static>> {
    socket_name_with_tag(&user_tag())
}

fn bind_listener() -> io::Result<LocalSocketListener> {
    #[cfg(not(windows))]
    {
        // We hold the single-instance lock: any socket file at this name is a
        // leftover from a crashed process.
        let path = base_dir().join(format!("quacktail-single-instance-{}.sock", user_tag()));
        let _ = fs::remove_file(path);
    }
    let name = socket_name()?;
    ListenerOptions::new().name(name).create_sync()
}

fn forward_with_retries(paths: &[PathBuf]) -> io::Result<bool> {
    let name = socket_name()?;
    for attempt in 0..CONNECT_RETRIES {
        if send_message(&name, paths).is_ok() {
            return Ok(true);
        }
        if attempt + 1 < CONNECT_RETRIES {
            thread::sleep(CONNECT_RETRY_DELAY);
        }
    }
    Ok(false)
}

fn send_message(name: &Name<'_>, paths: &[PathBuf]) -> io::Result<()> {
    let mut stream = LocalSocketStream::connect(name.clone())?;
    let encoded = encode_message(paths);
    stream.write_all(&encoded)?;
    stream.flush()?;
    drop(stream);
    Ok(())
}

fn spawn_listener(listener: LocalSocketListener) {
    let spawned = thread::Builder::new()
        .name("quacktail-single-instance".to_owned())
        .spawn(move || serve(listener));
    if spawned.is_err() {
        // Without the listener thread forwarding is unavailable; the window
        // still runs normally.
    }
}

fn serve(listener: LocalSocketListener) {
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else {
            continue;
        };
        match read_message(&mut stream) {
            Ok(paths) => {
                crate::platform::logging::info(&format!(
                    "received {} path(s) from another launch",
                    paths.len()
                ));
                if let Ok(mut pending) = PENDING.lock() {
                    pending.push(paths);
                }
                if let Ok(slot) = REPAINT_CTX.lock() {
                    if let Some(ctx) = slot.as_ref() {
                        ctx.request_repaint();
                    }
                }
            }
            Err(_) => {
                // Malformed or truncated client; keep accepting.
            }
        }
    }
}

fn read_message(stream: &mut LocalSocketStream) -> io::Result<Vec<PathBuf>> {
    let mut bytes = Vec::new();
    stream.take(MAX_MESSAGE_BYTES).read_to_end(&mut bytes)?;
    decode_message(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::mpsc;

    static NEXT_TAG: AtomicU64 = AtomicU64::new(0);

    fn unique_tag() -> String {
        let n = NEXT_TAG.fetch_add(1, Ordering::Relaxed);
        format!("test-{}-{}", std::process::id(), n)
    }

    #[test]
    fn message_roundtrip_preserves_paths_and_order() {
        let paths = vec![
            PathBuf::from("/tmp/one.log"),
            PathBuf::from(r"C:\logs\two file.log"),
            PathBuf::from("/tmp/日记.log"),
            PathBuf::from("/tmp/session.qtsession"),
        ];
        let encoded = encode_message(&paths);
        assert_eq!(decode_message(&encoded).unwrap(), paths);
    }

    #[test]
    fn empty_message_decodes_to_no_paths() {
        let encoded = encode_message(&[]);
        assert_eq!(encoded.len(), 8);
        assert!(decode_message(&encoded).unwrap().is_empty());
    }

    #[test]
    fn decode_rejects_bad_magic_truncation_and_trailing_bytes() {
        let mut encoded = encode_message(&[PathBuf::from("/tmp/a.log")]);
        assert_eq!(
            decode_message(b"XXXX0000").unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        let truncated = &encoded[..encoded.len() - 1];
        assert_eq!(
            decode_message(truncated).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
        encoded.push(0);
        assert_eq!(
            decode_message(&encoded).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn decode_rejects_excessive_count() {
        let mut bytes = b"QTS1".to_vec();
        bytes.extend_from_slice(&(MAX_PATHS as u32 + 1).to_le_bytes());
        assert_eq!(
            decode_message(&bytes).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[cfg(unix)]
    #[test]
    fn message_preserves_non_utf8_path_bytes() {
        use std::os::unix::ffi::{OsStrExt, OsStringExt};
        let path = PathBuf::from(OsString::from_vec(b"/tmp/bad-\xff.log".to_vec()));
        assert_eq!(path.as_os_str().as_bytes(), b"/tmp/bad-\xff.log");
        let encoded = encode_message(std::slice::from_ref(&path));
        assert_eq!(decode_message(&encoded).unwrap(), vec![path]);
    }

    #[test]
    fn local_socket_roundtrip_delivers_message() {
        let tag = unique_tag();
        let name = socket_name_with_tag(&tag).expect("socket name");
        let listener = ListenerOptions::new()
            .name(name.clone())
            .create_sync()
            .expect("bind");
        let (sender, receiver) = mpsc::channel();
        let server = thread::spawn(move || {
            let stream = listener
                .incoming()
                .next()
                .expect("incoming")
                .expect("accept");
            let mut stream = stream;
            sender
                .send(read_message(&mut stream).expect("message"))
                .unwrap();
        });
        let paths = vec![PathBuf::from("/tmp/a.log"), PathBuf::from("/tmp/b.log")];
        send_message(&name, &paths).expect("send");
        server.join().unwrap();
        assert_eq!(receiver.recv().unwrap(), paths);
    }

    #[test]
    fn lock_dir_is_exclusive_until_guard_drops() {
        let dir = std::env::temp_dir().join(format!(
            "quacktail-lock-test-{}-{}",
            std::process::id(),
            unique_tag()
        ));
        acquire_lock(&dir).expect("first acquire");
        assert_eq!(
            acquire_lock(&dir).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        let guard = InstanceGuard {
            lock_dir: dir.clone(),
        };
        drop(guard);
        acquire_lock(&dir).expect("reacquire after drop");
        let _ = fs::remove_dir_all(&dir);
    }
}
