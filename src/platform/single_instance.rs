// SPDX-License-Identifier: GPL-3.0-only
//! Single-instance support: a second launch forwards its command-line paths
//! to the running window and exits. Windows uses an authenticated named pipe
//! whose namespace and DACL derive from the current token's user SID and
//! logon session; Unix uses a local socket in `$XDG_RUNTIME_DIR` (or the temp
//! directory). On macOS the socket lives in
//! `~/Library/Application Support/QuackTail` with a socket tag derived from
//! `HOME`, so Finder (`open`) and terminal launches find the same endpoint
//! even when `XDG_RUNTIME_DIR`, `TMPDIR`, `USER` or `USERNAME` differ.
//!
//! Primary detection uses an atomically created per-user lock directory so a
//! launch race picks exactly one server; a stale lock from a crashed process
//! is removed when connecting to the old server proves no server is listening.
//!
//! Wire protocol: a 4-byte little-endian payload length, the `QTS1` message,
//! and a positive 4-byte server acknowledgment. Reads and writes are bounded
//! by a deadline so a stalled client cannot hold the listener or a sender
//! forever.

use std::ffi::OsString;
use std::fs;
use std::io;
#[cfg(not(windows))]
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

#[cfg(not(windows))]
use interprocess::local_socket::prelude::*;
#[cfg(not(windows))]
use interprocess::local_socket::{ListenerOptions, Name};

/// How many times the second instance retries connecting to the first.
const CONNECT_RETRIES: u32 = 30;
/// Delay between connect attempts (C# 30 x 100 ms).
const CONNECT_RETRY_DELAY: Duration = Duration::from_millis(100);
/// Deadline for reading or writing one message or acknowledgment.
const IO_TIMEOUT: Duration = Duration::from_secs(2);
/// Delay before retrying listener setup after a transient error.
const LISTENER_RETRY_DELAY: Duration = Duration::from_millis(50);
/// Upper bound on a single forwarded message (prevents unbounded allocation).
const MAX_MESSAGE_BYTES: u64 = 1024 * 1024;
/// Maximum number of paths accepted in one message.
const MAX_PATHS: usize = 1024;
/// Positive acknowledgment sent after the server queued the forwarded paths.
const ACK: [u8; 4] = *b"QTA1";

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

enum ForwardOutcome {
    /// The running process acknowledged the forwarded paths.
    Delivered,
    /// Every attempt failed because no server is listening on the endpoint.
    NoServer,
    /// A server may be running but forwarding failed transiently; the lock
    /// must be preserved.
    Unavailable(io::Error),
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

/// Queues one batch of paths received outside the command line (single
/// instance forwarding or macOS open-document events) for the UI thread, and
/// wakes the window.
pub fn push_pending(paths: Vec<PathBuf>) {
    if let Ok(mut pending) = PENDING.lock() {
        pending.push(paths);
    }
    request_repaint();
}

/// Requests an egui repaint when a UI context has been registered.
fn request_repaint() {
    if let Ok(slot) = REPAINT_CTX.lock() {
        if let Some(ctx) = slot.as_ref() {
            ctx.request_repaint();
        }
    }
}

/// Claims single-instance ownership or forwards `paths` to the running
/// process. A secondary launch returns [`Instance::Secondary`] only after the
/// message was delivered and acknowledged; otherwise an error is returned and
/// the caller can start normally without single-instance forwarding.
pub fn acquire(paths: &[PathBuf]) -> io::Result<Instance> {
    let tag = namespace_tag()?;
    let lock_dir = lock_dir_path(&tag);
    ensure_parent_dir(&lock_dir)?;
    match acquire_lock(&lock_dir) {
        Ok(()) => bind_primary(tag, lock_dir),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            match forward_with_retries(&tag, paths) {
                ForwardOutcome::Delivered => {
                    crate::platform::logging::info(&format!(
                        "forwarded {} path(s) to running instance",
                        paths.len()
                    ));
                    Ok(Instance::Secondary)
                }
                ForwardOutcome::NoServer => {
                    // The lock belongs to a dead process: reclaim it once.
                    let _ = fs::remove_dir_all(&lock_dir);
                    acquire_lock(&lock_dir)?;
                    bind_primary(tag, lock_dir)
                }
                ForwardOutcome::Unavailable(error) => Err(error),
            }
        }
        Err(error) => Err(error),
    }
}

fn bind_primary(tag: String, lock_dir: PathBuf) -> io::Result<Instance> {
    match bind_listener(&tag) {
        Ok(listener) => {
            spawn_listener(listener);
            Ok(Instance::Primary(InstanceGuard { lock_dir }))
        }
        Err(error) => {
            let _ = fs::remove_dir_all(&lock_dir);
            Err(error)
        }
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

fn ensure_parent_dir(path: &Path) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn macos_home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
}

/// Per-user socket directory on macOS, matching the settings location so
/// Finder and terminal launches agree regardless of `XDG_RUNTIME_DIR`/`TMPDIR`.
#[cfg(any(target_os = "macos", test))]
fn macos_socket_dir(home: &Path) -> PathBuf {
    home.join("Library")
        .join("Application Support")
        .join(crate::settings::paths::APP_DIR_NAME)
}

/// Short, stable per-user namespace tag for macOS derived from the home
/// directory path so Finder and terminal launches agree even when
/// `USER`/`USERNAME` differ. The hash also keeps the socket path comfortably
/// below the 104-byte `sun_path` limit.
#[cfg(any(target_os = "macos", test))]
fn macos_user_tag(home: Option<&Path>) -> String {
    let Some(home) = home else {
        return "mac".to_owned();
    };
    let text = home.to_string_lossy();
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.trim_end_matches('/').as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{:08x}", (hash ^ (hash >> 32)) as u32)
}

fn base_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        macos_home()
            .map(|home| macos_socket_dir(&home))
            .unwrap_or_else(std::env::temp_dir)
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
            if !dir.is_empty() {
                return PathBuf::from(dir);
            }
        }
        std::env::temp_dir()
    }
    #[cfg(windows)]
    {
        std::env::temp_dir()
    }
}

#[cfg(not(windows))]
fn user_tag() -> String {
    #[cfg(target_os = "macos")]
    {
        macos_user_tag(macos_home().as_deref())
    }
    #[cfg(not(target_os = "macos"))]
    {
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
}

/// Namespace identifier for the lock directory and IPC endpoint. On Windows it
/// is derived from the current token's user SID and logon session; on macOS
/// from the home directory path; elsewhere from the environment user name.
fn namespace_tag() -> io::Result<String> {
    #[cfg(windows)]
    {
        win::namespace_tag()
    }
    #[cfg(not(windows))]
    {
        Ok(user_tag())
    }
}

fn lock_dir_path(tag: &str) -> PathBuf {
    base_dir().join(format!("quacktail-single-instance-{tag}.lock"))
}

#[cfg(not(windows))]
fn socket_path(tag: &str) -> PathBuf {
    base_dir().join(format!("quacktail-single-instance-{tag}.sock"))
}

#[cfg(not(windows))]
fn socket_name_with_tag(tag: &str) -> io::Result<Name<'static>> {
    use interprocess::local_socket::{GenericFilePath, ToFsName};
    socket_path(tag)
        .to_string_lossy()
        .into_owned()
        .to_fs_name::<GenericFilePath>()
}

/// Makes forwarded paths absolute against the launching process's working
/// directory so the primary never resolves them relative to its own folder.
fn absolutize_path(path: &Path, cwd: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    }
}

fn resolve_forward_paths(paths: &[PathBuf]) -> Vec<PathBuf> {
    match std::env::current_dir() {
        Ok(cwd) => paths
            .iter()
            .map(|path| absolutize_path(path, &cwd))
            .collect(),
        Err(_) => paths.to_vec(),
    }
}

fn timeout_error() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "single-instance IPC timed out")
}

fn is_no_server(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
    )
}

struct Listener {
    #[cfg(windows)]
    inner: win::Listener,
    #[cfg(not(windows))]
    inner: LocalSocketListener,
}

impl Listener {
    fn accept(&mut self) -> io::Result<Conn> {
        Ok(Conn {
            inner: self.inner.accept()?,
        })
    }
}

struct Conn {
    #[cfg(windows)]
    inner: win::Stream,
    #[cfg(not(windows))]
    inner: LocalSocketStream,
}

impl Conn {
    fn read_some(&mut self, buf: &mut [u8], deadline: Instant) -> io::Result<usize> {
        #[cfg(windows)]
        {
            self.inner.read_some(buf, deadline)
        }
        #[cfg(not(windows))]
        {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(timeout_error());
            }
            if let Err(error) = self.inner.set_recv_timeout(Some(remaining)) {
                if error.kind() != io::ErrorKind::Unsupported {
                    return Err(error);
                }
            }
            loop {
                match self.inner.read(buf) {
                    Ok(n) => return Ok(n),
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                        ) =>
                    {
                        return Err(timeout_error());
                    }
                    Err(error) => return Err(error),
                }
            }
        }
    }

    fn write_some(&mut self, buf: &[u8], deadline: Instant) -> io::Result<usize> {
        #[cfg(windows)]
        {
            self.inner.write_some(buf, deadline)
        }
        #[cfg(not(windows))]
        {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(timeout_error());
            }
            if let Err(error) = self.inner.set_send_timeout(Some(remaining)) {
                if error.kind() != io::ErrorKind::Unsupported {
                    return Err(error);
                }
            }
            loop {
                match self.inner.write(buf) {
                    Ok(n) => return Ok(n),
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                        ) =>
                    {
                        return Err(timeout_error());
                    }
                    Err(error) => return Err(error),
                }
            }
        }
    }

    fn read_exact(&mut self, mut buf: &mut [u8], deadline: Instant) -> io::Result<()> {
        while !buf.is_empty() {
            if Instant::now() >= deadline {
                return Err(timeout_error());
            }
            let n = self.read_some(buf, deadline)?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "peer closed before message completed",
                ));
            }
            buf = &mut buf[n..];
        }
        Ok(())
    }

    fn write_all(&mut self, mut buf: &[u8], deadline: Instant) -> io::Result<()> {
        while !buf.is_empty() {
            if Instant::now() >= deadline {
                return Err(timeout_error());
            }
            let n = self.write_some(buf, deadline)?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "peer closed while writing",
                ));
            }
            buf = &buf[n..];
        }
        Ok(())
    }
}

fn bind_listener(tag: &str) -> io::Result<Listener> {
    #[cfg(windows)]
    {
        Ok(Listener {
            inner: win::Listener::bind(tag)?,
        })
    }
    #[cfg(not(windows))]
    {
        // We hold the single-instance lock: any socket file at this name is a
        // leftover from a crashed process.
        let socket = socket_path(tag);
        ensure_parent_dir(&socket)?;
        let _ = fs::remove_file(&socket);
        let listener = ListenerOptions::new()
            .name(socket_name_with_tag(tag)?)
            .create_sync()?;
        Ok(Listener { inner: listener })
    }
}

fn connect_endpoint(tag: &str) -> io::Result<Conn> {
    #[cfg(windows)]
    {
        Ok(Conn {
            inner: win::Stream::connect(tag)?,
        })
    }
    #[cfg(not(windows))]
    {
        let stream = LocalSocketStream::connect(socket_name_with_tag(tag)?)?;
        Ok(Conn { inner: stream })
    }
}

fn encode_frame(paths: &[PathBuf]) -> Vec<u8> {
    let payload = encode_message(paths);
    let mut frame = Vec::with_capacity(4 + payload.len());
    frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    frame.extend_from_slice(&payload);
    frame
}

fn read_message_with_timeout(conn: &mut Conn, timeout: Duration) -> io::Result<Vec<PathBuf>> {
    let deadline = Instant::now() + timeout;
    let mut length_buf = [0u8; 4];
    conn.read_exact(&mut length_buf, deadline)?;
    let length = u32::from_le_bytes(length_buf) as u64;
    if length == 0 || length > MAX_MESSAGE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid message length",
        ));
    }
    let mut payload = vec![0u8; length as usize];
    conn.read_exact(&mut payload, deadline)?;
    decode_message(&payload)
}

fn write_message_with_timeout(
    conn: &mut Conn,
    paths: &[PathBuf],
    timeout: Duration,
) -> io::Result<()> {
    let frame = encode_frame(paths);
    conn.write_all(&frame, Instant::now() + timeout)
}

fn read_ack_with_timeout(conn: &mut Conn, timeout: Duration) -> io::Result<()> {
    let deadline = Instant::now() + timeout;
    let mut ack = [0u8; 4];
    conn.read_exact(&mut ack, deadline)?;
    if ack != ACK {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "bad acknowledgment",
        ));
    }
    Ok(())
}

fn write_ack_with_timeout(conn: &mut Conn, timeout: Duration) -> io::Result<()> {
    conn.write_all(&ACK, Instant::now() + timeout)
}

/// Waits until the client closes its side after reading the acknowledgement.
/// On Windows a pipe handle must stay open until the peer consumes buffered
/// data, otherwise closing the server handle can discard the ack.
fn wait_for_client_close(conn: &mut Conn, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    let mut byte = [0u8; 1];
    while let Ok(n) = conn.read_some(&mut byte, deadline) {
        if n == 0 {
            break;
        }
    }
}

fn handle_connection_with_timeout(mut conn: Conn, timeout: Duration) {
    let paths = match read_message_with_timeout(&mut conn, timeout) {
        Ok(paths) => paths,
        Err(_) => return,
    };
    crate::platform::logging::info(&format!(
        "received {} path(s) from another launch",
        paths.len()
    ));
    push_pending(paths);
    if write_ack_with_timeout(&mut conn, timeout).is_err() {
        return;
    }
    wait_for_client_close(&mut conn, timeout);
}

fn send_message_with_timeout(tag: &str, paths: &[PathBuf], timeout: Duration) -> io::Result<()> {
    let mut conn = connect_endpoint(tag)?;
    write_message_with_timeout(&mut conn, paths, timeout)?;
    read_ack_with_timeout(&mut conn, timeout)
}

fn forward_with_retries(tag: &str, paths: &[PathBuf]) -> ForwardOutcome {
    forward_with_options(tag, paths, IO_TIMEOUT, CONNECT_RETRIES, CONNECT_RETRY_DELAY)
}

fn forward_with_options(
    tag: &str,
    paths: &[PathBuf],
    timeout: Duration,
    retries: u32,
    retry_delay: Duration,
) -> ForwardOutcome {
    let resolved = resolve_forward_paths(paths);
    let mut transient = None;
    for attempt in 0..retries.max(1) {
        match send_message_with_timeout(tag, &resolved, timeout) {
            Ok(()) => return ForwardOutcome::Delivered,
            Err(error) => {
                if !is_no_server(&error) {
                    transient = Some(error);
                }
            }
        }
        if attempt + 1 < retries.max(1) {
            thread::sleep(retry_delay);
        }
    }
    match transient {
        Some(error) => ForwardOutcome::Unavailable(error),
        None => ForwardOutcome::NoServer,
    }
}

fn spawn_listener(listener: Listener) {
    let spawned = thread::Builder::new()
        .name("quacktail-single-instance".to_owned())
        .spawn(move || serve(listener));
    if spawned.is_err() {
        // Without the listener thread forwarding is unavailable; the window
        // still runs normally.
    }
}

fn serve(mut listener: Listener) {
    loop {
        let conn = match listener.accept() {
            Ok(conn) => conn,
            Err(error) => {
                // Transient accept failures must not release listener
                // ownership; keep accepting on the same listener.
                crate::platform::logging::warn(&format!("single-instance accept failed: {error}"));
                thread::sleep(LISTENER_RETRY_DELAY);
                continue;
            }
        };
        let spawned = thread::Builder::new()
            .name("quacktail-single-instance-client".to_owned())
            .spawn(move || handle_connection_with_timeout(conn, IO_TIMEOUT));
        if let Err(error) = spawned {
            crate::platform::logging::warn(&format!(
                "single-instance client thread failed: {error}"
            ));
        }
    }
}

/// Windows named-pipe transport: per-logon-session namespace derived from the
/// process token, a user-only DACL, first-instance creation, mutual SID/logon
/// session verification, and overlapped I/O bounded by deadlines.
#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    use std::io;
    use std::mem::size_of;
    use std::ptr;
    use std::time::Instant;

    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING,
        ERROR_NO_DATA, ERROR_PATH_NOT_FOUND, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED,
        ERROR_PIPE_NOT_CONNECTED, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
        WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::Security::{
        AddAccessAllowedAce, GetLengthSid, GetTokenInformation, InitializeAcl,
        InitializeSecurityDescriptor, SetSecurityDescriptorDacl, TokenStatistics, TokenUser,
        ACCESS_ALLOWED_ACE, ACL, ACL_REVISION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES,
        SECURITY_DESCRIPTOR, TOKEN_INFORMATION_CLASS, TOKEN_QUERY, TOKEN_STATISTICS, TOKEN_USER,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, ReadFile, WriteFile, FILE_ALL_ACCESS, FILE_FLAG_FIRST_PIPE_INSTANCE,
        FILE_FLAG_OVERLAPPED, OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
    };
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId,
        GetNamedPipeServerProcessId, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
        PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    };
    use windows_sys::Win32::System::Threading::{
        CreateEventW, GetCurrentProcess, OpenProcess, OpenProcessToken, WaitForSingleObject,
        INFINITE, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

    use super::LISTENER_RETRY_DELAY;

    const SECURITY_DESCRIPTOR_REVISION: u32 = 1;

    #[derive(Clone, PartialEq, Eq)]
    struct Identity {
        sid: Vec<u8>,
        auth_low: u32,
        auth_high: i32,
    }

    struct OwnedHandle(HANDLE);

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
    }

    // Kernel handles may be moved between threads; ownership is unique.
    unsafe impl Send for OwnedHandle {}

    struct Event(HANDLE);

    impl Event {
        fn new() -> io::Result<Self> {
            let handle = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(handle))
        }
    }

    impl Drop for Event {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    fn query_token(token: HANDLE, class: TOKEN_INFORMATION_CLASS) -> io::Result<Vec<u64>> {
        let mut needed = 0u32;
        unsafe {
            GetTokenInformation(token, class, ptr::null_mut(), 0, &mut needed);
        }
        if needed == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut buffer = vec![0u64; (needed as usize).div_ceil(8)];
        let ok = unsafe {
            GetTokenInformation(
                token,
                class,
                buffer.as_mut_ptr().cast::<c_void>(),
                (buffer.len() * size_of::<u64>()) as u32,
                &mut needed,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(buffer)
    }

    fn token_identity(token: &OwnedHandle) -> io::Result<Identity> {
        let user_buffer = query_token(token.0, TokenUser)?;
        let sid = unsafe {
            let user = &*(user_buffer.as_ptr().cast::<TOKEN_USER>());
            let sid_ptr = user.User.Sid;
            if sid_ptr.is_null() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "token has no user SID",
                ));
            }
            let len = GetLengthSid(sid_ptr) as usize;
            if len == 0 || len > user_buffer.len() * size_of::<u64>() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid token SID length",
                ));
            }
            std::slice::from_raw_parts(sid_ptr.cast::<u8>(), len).to_vec()
        };
        let stats_buffer = query_token(token.0, TokenStatistics)?;
        let (auth_low, auth_high) = unsafe {
            let stats = &*(stats_buffer.as_ptr().cast::<TOKEN_STATISTICS>());
            (
                stats.AuthenticationId.LowPart,
                stats.AuthenticationId.HighPart,
            )
        };
        Ok(Identity {
            sid,
            auth_low,
            auth_high,
        })
    }

    fn current_identity() -> io::Result<Identity> {
        let mut token: HANDLE = ptr::null_mut();
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let token = OwnedHandle(token);
        token_identity(&token)
    }

    fn process_identity(pid: u32) -> io::Result<Identity> {
        if pid == 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "invalid pipe peer process id",
            ));
        }
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if process.is_null() {
            return Err(io::Error::last_os_error());
        }
        let process = OwnedHandle(process);
        let mut token: HANDLE = ptr::null_mut();
        if unsafe { OpenProcessToken(process.0, TOKEN_QUERY, &mut token) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let token = OwnedHandle(token);
        token_identity(&token)
    }

    fn tag_for_identity(identity: &Identity) -> String {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in identity
            .sid
            .iter()
            .copied()
            .chain(identity.auth_low.to_le_bytes())
            .chain(identity.auth_high.to_le_bytes())
        {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        format!("u{hash:016x}")
    }

    pub(super) fn namespace_tag() -> io::Result<String> {
        let identity = current_identity()?;
        Ok(tag_for_identity(&identity))
    }

    fn pipe_name(tag: &str) -> Vec<u16> {
        format!(r"\\.\pipe\QuackTail_SingleInstance_{tag}")
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect()
    }

    fn create_pipe_instance(
        name: &[u16],
        identity: &Identity,
        first: bool,
    ) -> io::Result<OwnedHandle> {
        let sid_len = identity.sid.len();
        if sid_len == 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "empty SID"));
        }
        let mut sid_storage = vec![0u64; sid_len.div_ceil(8)];
        unsafe {
            ptr::copy_nonoverlapping(
                identity.sid.as_ptr(),
                sid_storage.as_mut_ptr().cast::<u8>(),
                sid_len,
            );
        }
        let sid_ptr = sid_storage.as_mut_ptr().cast::<c_void>() as PSID;

        let acl_size =
            size_of::<ACL>() + size_of::<ACCESS_ALLOWED_ACE>() - size_of::<u32>() + sid_len;
        let mut acl_storage = vec![0u64; acl_size.div_ceil(8)];
        let acl_ptr = acl_storage.as_mut_ptr().cast::<ACL>();
        unsafe {
            if InitializeAcl(acl_ptr, acl_size as u32, ACL_REVISION) == 0 {
                return Err(io::Error::last_os_error());
            }
            if AddAccessAllowedAce(acl_ptr, ACL_REVISION, FILE_ALL_ACCESS, sid_ptr) == 0 {
                return Err(io::Error::last_os_error());
            }
        }

        let mut sd_storage = vec![0u64; size_of::<SECURITY_DESCRIPTOR>().div_ceil(8)];
        let sd_ptr = sd_storage.as_mut_ptr().cast::<c_void>() as PSECURITY_DESCRIPTOR;
        unsafe {
            if InitializeSecurityDescriptor(sd_ptr, SECURITY_DESCRIPTOR_REVISION) == 0 {
                return Err(io::Error::last_os_error());
            }
            if SetSecurityDescriptorDacl(sd_ptr, 1, acl_ptr, 0) == 0 {
                return Err(io::Error::last_os_error());
            }
        }
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd_ptr,
            bInheritHandle: 0,
        };

        let mut open_mode = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
        if first {
            open_mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
        }
        let pipe_mode =
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
        let handle = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                open_mode,
                pipe_mode,
                PIPE_UNLIMITED_INSTANCES,
                0,
                0,
                0,
                &attributes,
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::from_raw_os_error(
                unsafe { GetLastError() } as i32
            ));
        }
        Ok(OwnedHandle(handle))
    }

    fn open_error(code: u32) -> io::Error {
        match code {
            ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => {
                io::Error::new(io::ErrorKind::NotFound, "named pipe not found")
            }
            ERROR_PIPE_BUSY => io::Error::new(io::ErrorKind::WouldBlock, "named pipe busy"),
            _ => io::Error::from_raw_os_error(code as i32),
        }
    }

    fn verify_peer_identity(
        handle: HANDLE,
        own: &Identity,
        client_is_peer: bool,
    ) -> io::Result<()> {
        let mut pid = 0u32;
        let ok = unsafe {
            if client_is_peer {
                GetNamedPipeClientProcessId(handle, &mut pid)
            } else {
                GetNamedPipeServerProcessId(handle, &mut pid)
            }
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let peer = process_identity(pid)?;
        if peer != *own {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "pipe peer account or logon session mismatch",
            ));
        }
        Ok(())
    }

    fn connect_named_pipe(handle: HANDLE) -> io::Result<()> {
        let event = Event::new()?;
        let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
        overlapped.hEvent = event.0;
        let ok = unsafe { ConnectNamedPipe(handle, &mut overlapped) };
        if ok != 0 {
            return Ok(());
        }
        let code = unsafe { GetLastError() };
        match code {
            ERROR_PIPE_CONNECTED => Ok(()),
            ERROR_IO_PENDING => {
                let wait = unsafe { WaitForSingleObject(event.0, INFINITE) };
                if wait != WAIT_OBJECT_0 {
                    return Err(io::Error::last_os_error());
                }
                let mut transferred = 0u32;
                let ok = unsafe { GetOverlappedResult(handle, &overlapped, &mut transferred, 1) };
                if ok != 0 {
                    Ok(())
                } else {
                    Err(io::Error::last_os_error())
                }
            }
            _ => Err(io::Error::from_raw_os_error(code as i32)),
        }
    }

    fn wait_for_overlapped(
        handle: HANDLE,
        overlapped: &mut OVERLAPPED,
        event: HANDLE,
        deadline: Instant,
        transferred: &mut u32,
    ) -> io::Result<()> {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let timeout_ms = if remaining.is_zero() {
            0
        } else {
            remaining.as_millis().clamp(1, u32::MAX as u128 - 1) as u32
        };
        let wait = unsafe { WaitForSingleObject(event, timeout_ms) };
        if wait == WAIT_OBJECT_0 {
            let ok = unsafe { GetOverlappedResult(handle, overlapped, transferred, 1) };
            if ok != 0 {
                return Ok(());
            }
            return Err(io::Error::last_os_error());
        }
        // Timed out or failed: cancel the pending I/O and reap it before the
        // caller can reuse or drop the buffer.
        unsafe {
            CancelIoEx(handle, overlapped);
            let mut cancelled = 0u32;
            GetOverlappedResult(handle, overlapped, &mut cancelled, 1);
        }
        if wait == WAIT_TIMEOUT {
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "named pipe I/O timed out",
            ))
        } else {
            Err(io::Error::last_os_error())
        }
    }

    pub(super) struct Listener {
        name: Vec<u16>,
        identity: Identity,
        pending: Option<OwnedHandle>,
    }

    impl Listener {
        pub(super) fn bind(tag: &str) -> io::Result<Self> {
            let identity = current_identity()?;
            let name = pipe_name(tag);
            let pending = create_pipe_instance(&name, &identity, true)?;
            Ok(Self {
                name,
                identity,
                pending: Some(pending),
            })
        }

        fn create_replacement(&self, _holder: &OwnedHandle) -> OwnedHandle {
            let mut warned = false;
            loop {
                match create_pipe_instance(&self.name, &self.identity, false) {
                    Ok(handle) => return handle,
                    Err(error) => {
                        if !warned {
                            crate::platform::logging::warn(&format!(
                                "single-instance pipe recreate failed: {error}"
                            ));
                            warned = true;
                        }
                        std::thread::sleep(LISTENER_RETRY_DELAY);
                    }
                }
            }
        }

        pub(super) fn accept(&mut self) -> io::Result<Stream> {
            let Some(pending) = self.pending.take() else {
                return Err(io::Error::other("listener has no pending pipe instance"));
            };
            if let Err(error) = connect_named_pipe(pending.0) {
                // Hold the old instance while creating its replacement so the
                // pipe object cannot be squatted in between.
                let replacement = self.create_replacement(&pending);
                self.pending = Some(replacement);
                return Err(error);
            }
            let connected = pending;
            // Create the next listening instance before handing off the
            // connected one, so a slow client never blocks later launches.
            let replacement = self.create_replacement(&connected);
            self.pending = Some(replacement);
            verify_peer_identity(connected.0, &self.identity, true)?;
            Ok(Stream { handle: connected })
        }
    }

    pub(super) struct Stream {
        handle: OwnedHandle,
    }

    impl Stream {
        pub(super) fn connect(tag: &str) -> io::Result<Self> {
            let identity = current_identity()?;
            let name = pipe_name(tag);
            let handle = unsafe {
                CreateFileW(
                    name.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    ptr::null(),
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED,
                    ptr::null_mut(),
                )
            };
            if handle == INVALID_HANDLE_VALUE {
                let code = unsafe { GetLastError() };
                return Err(open_error(code));
            }
            let handle = OwnedHandle(handle);
            // Validate the server account and logon session before any path
            // data is written to the pipe.
            verify_peer_identity(handle.0, &identity, false)?;
            Ok(Self { handle })
        }

        pub(super) fn read_some(&mut self, buf: &mut [u8], deadline: Instant) -> io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            let event = Event::new()?;
            let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
            overlapped.hEvent = event.0;
            let len = buf.len().min(u32::MAX as usize) as u32;
            let mut transferred = 0u32;
            let ok = unsafe {
                ReadFile(
                    self.handle.0,
                    buf.as_mut_ptr(),
                    len,
                    &mut transferred,
                    &mut overlapped,
                )
            };
            if ok != 0 {
                return Ok(transferred as usize);
            }
            let code = unsafe { GetLastError() };
            if code != ERROR_IO_PENDING {
                return match code {
                    ERROR_BROKEN_PIPE | ERROR_PIPE_NOT_CONNECTED | ERROR_NO_DATA => Ok(0),
                    _ => Err(io::Error::from_raw_os_error(code as i32)),
                };
            }
            match wait_for_overlapped(
                self.handle.0,
                &mut overlapped,
                event.0,
                deadline,
                &mut transferred,
            ) {
                Ok(()) => Ok(transferred as usize),
                Err(error) => match error.raw_os_error().map(|raw| raw as u32) {
                    Some(ERROR_BROKEN_PIPE | ERROR_PIPE_NOT_CONNECTED | ERROR_NO_DATA) => Ok(0),
                    _ => Err(error),
                },
            }
        }

        pub(super) fn write_some(&mut self, buf: &[u8], deadline: Instant) -> io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            let event = Event::new()?;
            let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
            overlapped.hEvent = event.0;
            let len = buf.len().min(u32::MAX as usize) as u32;
            let mut transferred = 0u32;
            let ok = unsafe {
                WriteFile(
                    self.handle.0,
                    buf.as_ptr(),
                    len,
                    &mut transferred,
                    &mut overlapped,
                )
            };
            if ok != 0 {
                return Ok(transferred as usize);
            }
            let code = unsafe { GetLastError() };
            if code != ERROR_IO_PENDING {
                return Err(io::Error::from_raw_os_error(code as i32));
            }
            wait_for_overlapped(
                self.handle.0,
                &mut overlapped,
                event.0,
                deadline,
                &mut transferred,
            )?;
            Ok(transferred as usize)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::mpsc;

    static NEXT_TAG: AtomicU64 = AtomicU64::new(0);
    /// Serializes tests that read or write the process-wide pending queue.
    static PENDING_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn unique_tag() -> String {
        let n = NEXT_TAG.fetch_add(1, Ordering::Relaxed);
        format!("test-{}-{}", std::process::id(), n)
    }

    #[cfg(not(windows))]
    fn cleanup_socket(tag: &str) {
        let _ = fs::remove_file(socket_path(tag));
    }

    #[cfg(windows)]
    fn cleanup_socket(_tag: &str) {}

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
    fn relative_paths_are_resolved_against_launching_working_directory() {
        let base = if cfg!(windows) {
            PathBuf::from(r"C:\work\launch")
        } else {
            PathBuf::from("/work/launch")
        };
        let absolute = base.join("logs/abs.log");
        assert_eq!(
            absolutize_path(Path::new("logs/app.log"), &base),
            base.join("logs/app.log")
        );
        assert_eq!(
            absolutize_path(Path::new("logs/*.log"), &base),
            base.join("logs/*.log")
        );
        assert_eq!(absolutize_path(&absolute, &base), absolute);
    }

    #[test]
    fn resolve_forward_paths_makes_relative_paths_absolute() {
        let resolved = resolve_forward_paths(&[PathBuf::from("relative.log")]);
        assert_eq!(resolved.len(), 1);
        assert!(resolved[0].is_absolute());
        assert!(resolved[0].ends_with("relative.log"));
    }

    #[test]
    fn local_socket_roundtrip_delivers_message() {
        let tag = unique_tag();
        let mut listener = bind_listener(&tag).expect("bind");
        let (sender, receiver) = mpsc::channel();
        let server = thread::spawn(move || {
            let mut conn = listener.accept().expect("accept");
            let paths = read_message_with_timeout(&mut conn, IO_TIMEOUT).expect("message");
            sender.send(paths).unwrap();
            write_ack_with_timeout(&mut conn, IO_TIMEOUT).expect("ack");
            wait_for_client_close(&mut conn, IO_TIMEOUT);
        });
        let paths = vec![PathBuf::from("/tmp/a.log"), PathBuf::from("/tmp/b.log")];
        send_message_with_timeout(&tag, &paths, IO_TIMEOUT).expect("send");
        server.join().unwrap();
        assert_eq!(receiver.recv().unwrap(), paths);
        cleanup_socket(&tag);
    }

    #[test]
    fn sender_requires_positive_acknowledgment() {
        let tag = unique_tag();
        let mut listener = bind_listener(&tag).expect("bind");
        let server = thread::spawn(move || {
            let mut conn = listener.accept().expect("accept");
            let paths = read_message_with_timeout(&mut conn, IO_TIMEOUT).expect("message");
            assert_eq!(paths, vec![PathBuf::from("/tmp/no-ack.log")]);
            // Drop without acknowledging.
        });
        let error = send_message_with_timeout(
            &tag,
            &[PathBuf::from("/tmp/no-ack.log")],
            Duration::from_millis(300),
        )
        .expect_err("sender must not report success without an ack");
        assert!(matches!(
            error.kind(),
            io::ErrorKind::TimedOut | io::ErrorKind::UnexpectedEof | io::ErrorKind::BrokenPipe
        ));
        server.join().unwrap();
        cleanup_socket(&tag);
    }

    #[test]
    fn stalled_client_read_times_out() {
        let tag = unique_tag();
        let mut listener = bind_listener(&tag).expect("bind");
        let client_tag = tag.clone();
        let client = thread::spawn(move || {
            let mut conn = connect_endpoint(&client_tag).expect("connect");
            conn.write_all(&[1, 2, 3], Instant::now() + IO_TIMEOUT)
                .expect("partial write");
            // Hold the connection open past the server's read deadline.
            thread::sleep(Duration::from_millis(700));
            drop(conn);
        });
        let mut server = listener.accept().expect("accept");
        let started = Instant::now();
        let error = read_message_with_timeout(&mut server, Duration::from_millis(200))
            .expect_err("stalled message must fail the deadline");
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(1));
        client.join().unwrap();
        cleanup_socket(&tag);
    }

    #[test]
    fn transient_forward_failure_is_not_reported_as_no_server() {
        let tag = unique_tag();
        let mut listener = bind_listener(&tag).expect("bind");
        let server = thread::spawn(move || {
            let mut conn = listener.accept().expect("accept");
            let _ = read_message_with_timeout(&mut conn, IO_TIMEOUT);
            // Keep the connection open without acknowledging to force a timeout.
            thread::sleep(Duration::from_millis(400));
        });
        let outcome = forward_with_options(
            &tag,
            &[PathBuf::from("/tmp/transient.log")],
            Duration::from_millis(100),
            1,
            Duration::ZERO,
        );
        assert!(matches!(outcome, ForwardOutcome::Unavailable(_)));
        server.join().unwrap();
        cleanup_socket(&tag);
    }

    #[test]
    fn stalled_client_does_not_block_next_launch() {
        let _pending_guard = PENDING_TEST_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let tag = unique_tag();
        let listener = bind_listener(&tag).expect("bind");
        spawn_listener(listener);

        let mut stalled = connect_endpoint(&tag).expect("stalled connect");
        // Announce a valid payload length, then send only one payload byte.
        stalled
            .write_all(&16u32.to_le_bytes(), Instant::now() + IO_TIMEOUT)
            .expect("partial header");
        stalled
            .write_all(&[0], Instant::now() + IO_TIMEOUT)
            .expect("partial payload");

        let second = std::env::temp_dir().join(format!("quacktail-second-launch-{tag}.log"));
        let outcome = forward_with_retries(&tag, std::slice::from_ref(&second));
        assert!(
            matches!(outcome, ForwardOutcome::Delivered),
            "second launch must be delivered while a client stalls"
        );
        let pending = take_pending();
        assert!(
            pending.iter().flatten().any(|path| path == &second),
            "second launch path must be queued"
        );
        drop(stalled);
        cleanup_socket(&tag);
    }

    #[test]
    fn push_pending_queues_batches_for_the_ui() {
        let _pending_guard = PENDING_TEST_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let _ = take_pending();
        let first = PathBuf::from("/tmp/quacktail-open-a.log");
        let second = PathBuf::from("/tmp/quacktail-open-b.qtsession");
        push_pending(vec![first.clone()]);
        push_pending(vec![second.clone()]);
        assert_eq!(take_pending(), vec![vec![first], vec![second]]);
        assert!(take_pending().is_empty());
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

    #[test]
    fn macos_socket_dir_and_tag_are_stable_short_and_home_scoped() {
        let alice = Path::new("/Users/alice");
        let dir = macos_socket_dir(alice);
        assert_eq!(
            dir,
            PathBuf::from("/Users/alice/Library/Application Support/QuackTail")
        );
        let tag = macos_user_tag(Some(alice));
        assert_eq!(tag, macos_user_tag(Some(alice)));
        assert_eq!(tag, macos_user_tag(Some(Path::new("/Users/alice/"))));
        assert_ne!(tag, macos_user_tag(Some(Path::new("/Users/bob"))));
        assert_eq!(macos_user_tag(None), "mac");
        assert!(tag.chars().all(|ch| ch.is_ascii_alphanumeric()));
        let socket = dir.join(format!("quacktail-single-instance-{tag}.sock"));
        assert!(
            socket.to_string_lossy().len() < 104,
            "socket path exceeds macOS sun_path limit: {}",
            socket.display()
        );
    }
}
