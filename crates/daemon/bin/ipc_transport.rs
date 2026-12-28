//! Portable IPC transport for `sotf-daemon`.
//!
//! The daemon speaks one JSON object per line on every platform, using a
//! kernel-enforced per-user local transport:
//!
//! - Unix (macOS/Linux): `AF_UNIX` socket at the per-user path from
//!   [`crate::security::get_secure_socket_path`], authorized via
//!   `getpeereid` / `SO_PEERCRED`. Binding keeps the TOCTOU-safe stale-socket
//!   discipline in `sotf_daemon::misc::bind_unix_socket`.
//! - Windows: Overlapped Named Pipe (`\\.\pipe\sotf-<sid>-daemon`, or a
//!   path-derived isolated pipe for lab overrides) created with
//!   [`windows_acl::PrivateAcl`] (`O:<sid>D:P(A;OICI;FA;;;<sid>)`),
//!   `PIPE_REJECT_REMOTE_CLIENTS`, and `FILE_FLAG_FIRST_PIPE_INSTANCE`.
//!   Kernel DACLs enforce owner-only access with zero TCP ports, zero auth
//!   token files, and full cross-MSIX reachability. When a filesystem
//!   rendezvous path is used, a `PrivateAcl`-protected marker file records the
//!   pipe name so test fixtures and explicit path overrides keep working.
//!
//! Call sites use [`IpcStream`] and [`IpcListener`] uniformly across platforms.

#[cfg(windows)]
#[path = "windows_acl.rs"]
mod windows_acl;

#[cfg(any(windows, test))]
use std::ffi::OsString;
#[cfg(any(windows, test))]
use std::path::{Path, PathBuf};

/// Connected IPC stream: `UnixStream` on Unix, `PrivateAcl`-secured Named Pipe on Windows.
#[cfg(unix)]
pub type IpcStream = std::os::unix::net::UnixStream;

/// Connected IPC stream: `UnixStream` on Unix, `PrivateAcl`-secured Named Pipe on Windows.
#[cfg(windows)]
pub type IpcStream = windows_pipe::WindowsPipeStream;

/// Unix IPC listener, shared with readiness polling.
#[cfg(unix)]
pub type IpcListener = std::os::unix::net::UnixListener;

/// Listening IPC endpoint for the Windows Named Pipe transport.
#[cfg(windows)]
pub type IpcListener = windows_pipe::WindowsPipeListener;

/// Wait for a connection or a bounded shutdown-check deadline.
pub fn wait_for_listener(
    listener: &IpcListener,
    timeout: std::time::Duration,
) -> std::io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        let timeout_ms = timeout.as_millis().min(i32::MAX as u128) as i32;
        let mut descriptor = libc::pollfd {
            fd: listener.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one live listener descriptor and one writable pollfd; polling
        // neither closes nor transfers ownership of the borrowed descriptor.
        let result = unsafe { libc::poll(&mut descriptor, 1, timeout_ms) };
        if result < 0 {
            let error = std::io::Error::last_os_error();
            return if error.kind() == std::io::ErrorKind::Interrupted {
                Ok(false)
            } else {
                Err(error)
            };
        }
        if descriptor.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
            return Err(std::io::Error::other("IPC listener readiness failed"));
        }
        Ok(descriptor.revents & libc::POLLIN != 0)
    }
    #[cfg(windows)]
    {
        listener.wait_ready(timeout)
    }
}

/// Upper bound for a Windows Named Pipe connect, in seconds.
#[cfg(all(windows, test))]
pub const WINDOWS_PIPE_CONNECT_TIMEOUT_SECS: u64 = 5;

/// Prefix shared by every SotF Windows Named Pipe.
#[cfg(any(windows, test))]
pub const WINDOWS_PIPE_PREFIX: &str = r"\\.\pipe\sotf-";

#[cfg(any(windows, test))]
fn non_empty_path(value: Option<OsString>) -> Option<PathBuf> {
    value
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
}

/// Resolve the Windows per-user IPC rendezvous path.
///
/// Priority mirrors the Unix `secure_socket_path_from_env` ordering:
/// explicit socket override, then runtime-dir override, then the per-user
/// `%LOCALAPPDATA%\sotf\daemon.sock` default. Pure function for testability;
/// `security::get_secure_socket_path` selects it under `cfg(windows)`.
#[cfg(any(windows, test))]
pub fn windows_socket_path_from_env(
    socket_override: Option<OsString>,
    runtime_dir: Option<OsString>,
    local_app_data: Option<OsString>,
) -> PathBuf {
    if let Some(path) = non_empty_path(socket_override) {
        return path;
    }
    if let Some(path) = non_empty_path(runtime_dir) {
        return path.join("daemon.sock");
    }
    let user_base = non_empty_path(local_app_data).or_else(|| {
        std::env::var_os("USERPROFILE")
            .filter(|v| !v.is_empty())
            .map(|profile| PathBuf::from(profile).join("AppData").join("Local"))
    });
    user_base
        .unwrap_or_else(std::env::temp_dir)
        .join("sotf")
        .join("daemon.sock")
}

/// True when `path` is already a literal Windows Named Pipe path.
#[cfg(any(windows, test))]
pub fn is_windows_pipe_path(path: &Path) -> bool {
    path.to_str()
        .is_some_and(|text| text.starts_with(r"\\.\pipe\"))
}

/// Compute the deterministic default Windows Named Pipe name for `sid`.
#[cfg(any(windows, test))]
pub fn default_windows_pipe_name_for_sid(sid: &str) -> String {
    format!("{WINDOWS_PIPE_PREFIX}{sid}-daemon")
}

/// Derive a deterministic per-SID Windows Named Pipe name for `socket_path`.
///
/// - A literal `\\.\pipe\sotf-...` path is validated and used directly.
/// - The default user socket path (`is_default_path == true`) maps to
///   `\\.\pipe\sotf-<sid>-daemon` so separate MSIX packages owned by the same
///   user can connect without sharing virtualized `%LOCALAPPDATA%` files.
/// - Custom/lab paths map to a deterministic 128-bit FNV-1a digest scoped to
///   `sid` so parallel isolated fixtures never collide.
#[cfg(any(windows, test))]
pub fn derive_windows_pipe_name(
    socket_path: &Path,
    sid: &str,
    is_default_path: bool,
) -> std::io::Result<String> {
    if let Some(text) = socket_path.to_str()
        && text.starts_with(r"\\.\pipe\")
    {
        return validate_windows_pipe_name(text).map(str::to_owned);
    }
    if is_default_path {
        return Ok(default_windows_pipe_name_for_sid(sid));
    }
    let normalized = socket_path
        .to_string_lossy()
        .replace('/', "\\")
        .to_ascii_lowercase();
    let hash = fnv1a_128(normalized.as_bytes());
    Ok(format!("{WINDOWS_PIPE_PREFIX}{sid}-{hash:032x}"))
}

/// Validate a Windows Named Pipe name before binding or connecting.
#[cfg(any(windows, test))]
pub fn validate_windows_pipe_name(name: &str) -> std::io::Result<&str> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed.len() > 240
        || !trimmed.starts_with(WINDOWS_PIPE_PREFIX)
        || trimmed.contains('\0')
        || trimmed[WINDOWS_PIPE_PREFIX.len()..]
            .bytes()
            .any(|b| !b.is_ascii_alphanumeric() && b != b'-' && b != b'_')
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "invalid Windows IPC named pipe name",
        ));
    }
    Ok(trimmed)
}

#[cfg(any(windows, test))]
fn fnv1a_128(bytes: &[u8]) -> u128 {
    const OFFSET_BASIS: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    const PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;
    let mut hash = OFFSET_BASIS;
    for &byte in bytes {
        hash ^= u128::from(byte);
        hash = hash.wrapping_mul(PRIME);
    }
    hash
}

/// Create or validate a private Windows IPC directory and retain its pin.
#[cfg(windows)]
pub fn secure_windows_runtime_directory(path: &Path) -> std::io::Result<std::fs::File> {
    windows_acl::PrivateAcl::new()?.secure_directory(path)
}

/// Verify that a user-supplied file on Windows is an owned, non-reparse regular file.
#[cfg(windows)]
pub fn verify_windows_owned_regular_file(path: &Path) -> std::io::Result<()> {
    windows_acl::PrivateAcl::new()?.verify_owned_regular_file(path)
}

/// Open or create a private owner-only lock file on Windows without following reparse points.
#[cfg(windows)]
pub fn open_windows_lock_file(path: &Path) -> std::io::Result<std::fs::File> {
    windows_acl::PrivateAcl::new()?.open_private_lock_file(path)
}

#[cfg(windows)]
mod windows_pipe {
    use super::*;
    use std::io::{self, Read, Write};
    use std::net::Shutdown;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::MetadataExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::ptr::null_mut;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    #[cfg(test)]
    use std::time::Instant;
    use windows_sys::Win32::Foundation::{
        ERROR_ACCESS_DENIED, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_NO_DATA,
        ERROR_OPERATION_ABORTED, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED,
        GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
        WAIT_TIMEOUT,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_FIRST_PIPE_INSTANCE,
        FILE_FLAG_OVERLAPPED, FlushFileBuffers, OPEN_EXISTING, PIPE_ACCESS_DUPLEX, ReadFile,
        SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT, WriteFile,
    };
    use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
        PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
        WaitNamedPipeW,
    };
    use windows_sys::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};

    const PIPE_BUFFER_BYTES: u32 = 65_536;
    #[cfg(test)]
    const MAX_RENDEZVOUS_FILE_BYTES: usize = 256;

    fn wide_nul(text: &str) -> io::Result<Vec<u16>> {
        if text.contains('\0') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Windows pipe name contains NUL",
            ));
        }
        Ok(std::ffi::OsStr::new(text)
            .encode_wide()
            .chain(Some(0))
            .collect())
    }

    fn create_manual_event() -> io::Result<OwnedHandle> {
        // SAFETY: creating an unnamed, non-inheritable, manual-reset event.
        let handle = unsafe { CreateEventW(null_mut(), 1, 0, null_mut()) };
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: CreateEventW transferred ownership of a valid event handle.
        Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
    }

    fn duration_to_ms(timeout: Option<Duration>) -> u32 {
        match timeout {
            None => INFINITE,
            Some(duration) => duration.as_millis().min(u128::from(INFINITE - 1)) as u32,
        }
    }

    fn create_pipe_instance(
        wide_name: &[u16],
        acl: &windows_acl::PrivateAcl,
        first_instance: bool,
    ) -> io::Result<OwnedHandle> {
        let mut open_mode = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
        if first_instance {
            open_mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
        }
        let pipe_mode =
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
        let sa = acl.security_attributes();
        // SAFETY: `wide_name` is NUL-terminated and `sa` borrows `acl` for this synchronous call.
        let handle = unsafe {
            CreateNamedPipeW(
                wide_name.as_ptr(),
                open_mode,
                pipe_mode,
                PIPE_UNLIMITED_INSTANCES,
                PIPE_BUFFER_BYTES,
                PIPE_BUFFER_BYTES,
                0,
                &sa,
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            let error = io::Error::last_os_error();
            if first_instance && error.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    "Another daemon instance is already running",
                ));
            }
            return Err(error);
        }
        // SAFETY: CreateNamedPipeW transferred ownership of a valid pipe handle.
        Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
    }

    /// Connected overlapped Windows Named Pipe stream.
    #[derive(Debug, Clone)]
    pub struct WindowsPipeStream {
        handle: Arc<OwnedHandle>,
        is_server: bool,
        closed: Arc<AtomicBool>,
        read_timeout: Arc<Mutex<Option<Duration>>>,
        write_timeout: Arc<Mutex<Option<Duration>>>,
    }

    impl WindowsPipeStream {
        fn new(handle: OwnedHandle, is_server: bool) -> Self {
            Self {
                handle: Arc::new(handle),
                is_server,
                closed: Arc::new(AtomicBool::new(false)),
                read_timeout: Arc::new(Mutex::new(None)),
                write_timeout: Arc::new(Mutex::new(None)),
            }
        }

        pub fn raw_handle(&self) -> HANDLE {
            self.handle.as_raw_handle()
        }

        pub fn set_nonblocking(&self, _nonblocking: bool) -> io::Result<()> {
            Ok(())
        }

        pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
            if let Some(duration) = timeout
                && duration.is_zero()
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "cannot set a zero read timeout",
                ));
            }
            *self
                .read_timeout
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = timeout;
            Ok(())
        }

        pub fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
            if let Some(duration) = timeout
                && duration.is_zero()
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "cannot set a zero write timeout",
                ));
            }
            *self
                .write_timeout
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = timeout;
            Ok(())
        }

        pub fn try_clone(&self) -> io::Result<Self> {
            Ok(self.clone())
        }

        pub fn shutdown(&self, _how: Shutdown) -> io::Result<()> {
            self.closed.store(true, Ordering::Release);
            let handle = self.handle.as_raw_handle();
            // SAFETY: handle remains alive via Arc<OwnedHandle> across both calls.
            unsafe {
                CancelIoEx(handle, null_mut());
                if self.is_server {
                    DisconnectNamedPipe(handle);
                }
            }
            Ok(())
        }

        fn wait_overlapped(
            &self,
            overlapped: &mut OVERLAPPED,
            event: &OwnedHandle,
            timeout: Option<Duration>,
        ) -> io::Result<usize> {
            let handle = self.handle.as_raw_handle();
            // SAFETY: event handle is valid for the duration of the wait.
            let wait =
                unsafe { WaitForSingleObject(event.as_raw_handle(), duration_to_ms(timeout)) };
            if wait == WAIT_TIMEOUT {
                // SAFETY: cancel this specific overlapped op and wait for completion
                // before returning so the kernel never touches stack memory after return.
                unsafe {
                    CancelIoEx(handle, overlapped);
                }
                let mut transferred = 0u32;
                let completed =
                    unsafe { GetOverlappedResult(handle, overlapped, &mut transferred, 1) };
                if completed != 0 {
                    return Ok(transferred as usize);
                }
                let error = unsafe { GetLastError() };
                if error == ERROR_OPERATION_ABORTED {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "Windows IPC pipe operation timed out",
                    ));
                }
                return Err(io::Error::from_raw_os_error(error as i32));
            }
            if wait != WAIT_OBJECT_0 {
                return Err(io::Error::last_os_error());
            }
            let mut transferred = 0u32;
            // SAFETY: event signaled completion of this overlapped operation.
            if unsafe { GetOverlappedResult(handle, overlapped, &mut transferred, 0) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(transferred as usize)
        }
    }

    impl Read for WindowsPipeStream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            if self.closed.load(Ordering::Acquire) {
                return Ok(0);
            }
            let timeout = *self
                .read_timeout
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let event = create_manual_event()?;
            // SAFETY: OVERLAPPED is POD and zero-initializable.
            let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
            overlapped.hEvent = event.as_raw_handle();
            let to_read = buf.len().min(u32::MAX as usize) as u32;
            let mut immediate = 0u32;
            // SAFETY: `buf` and `overlapped` stay pinned until `wait_overlapped` completes.
            let ok = unsafe {
                ReadFile(
                    self.handle.as_raw_handle(),
                    buf.as_mut_ptr(),
                    to_read,
                    &mut immediate,
                    &mut overlapped,
                )
            };
            let result = if ok != 0 {
                Ok(immediate as usize)
            } else {
                let code = unsafe { GetLastError() };
                if code == ERROR_IO_PENDING {
                    self.wait_overlapped(&mut overlapped, &event, timeout)
                } else {
                    Err(io::Error::from_raw_os_error(code as i32))
                }
            };
            match result {
                Ok(n) => Ok(n),
                Err(error)
                    if matches!(
                        error.raw_os_error().map(|c| c as u32),
                        Some(ERROR_BROKEN_PIPE | ERROR_PIPE_NOT_CONNECTED | ERROR_NO_DATA)
                    ) =>
                {
                    Ok(0)
                }
                Err(error)
                    if error.raw_os_error() == Some(ERROR_OPERATION_ABORTED as i32)
                        && self.closed.load(Ordering::Acquire) =>
                {
                    Ok(0)
                }
                Err(error) => Err(error),
            }
        }
    }

    impl Write for WindowsPipeStream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            if self.closed.load(Ordering::Acquire) {
                return Err(io::Error::new(io::ErrorKind::BrokenPipe, "IPC pipe closed"));
            }
            let timeout = *self
                .write_timeout
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let event = create_manual_event()?;
            // SAFETY: OVERLAPPED is POD and zero-initializable.
            let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
            overlapped.hEvent = event.as_raw_handle();
            let to_write = buf.len().min(u32::MAX as usize) as u32;
            let mut immediate = 0u32;
            // SAFETY: `buf` and `overlapped` stay pinned until `wait_overlapped` completes.
            let ok = unsafe {
                WriteFile(
                    self.handle.as_raw_handle(),
                    buf.as_ptr(),
                    to_write,
                    &mut immediate,
                    &mut overlapped,
                )
            };
            if ok != 0 {
                Ok(immediate as usize)
            } else {
                let code = unsafe { GetLastError() };
                if code == ERROR_IO_PENDING {
                    self.wait_overlapped(&mut overlapped, &event, timeout)
                } else {
                    Err(io::Error::from_raw_os_error(code as i32))
                }
            }
        }

        fn flush(&mut self) -> io::Result<()> {
            // SAFETY: handle is owned and live.
            if unsafe { FlushFileBuffers(self.handle.as_raw_handle()) } == 0 {
                let code = unsafe { GetLastError() };
                if matches!(code, ERROR_BROKEN_PIPE | ERROR_PIPE_NOT_CONNECTED) {
                    return Ok(());
                }
                return Err(io::Error::from_raw_os_error(code as i32));
            }
            Ok(())
        }
    }

    struct PendingAccept {
        handle: Option<OwnedHandle>,
        event: OwnedHandle,
        // Boxed so the address passed to ConnectNamedPipe never moves.
        overlapped: Box<OVERLAPPED>,
        connected_immediately: bool,
        io_pending: bool,
    }

    // SAFETY: `PendingAccept` uniquely owns its `OVERLAPPED` allocation and
    // Windows handles; moving it between threads transfers exclusive access,
    // and `Drop` cancels and drains any pending I/O before freeing `overlapped`.
    unsafe impl Send for PendingAccept {}

    impl Drop for PendingAccept {
        fn drop(&mut self) {
            if self.io_pending
                && let Some(handle) = self.handle.as_ref()
            {
                // SAFETY: cancel pending ConnectNamedPipe and wait for completion
                // before `overlapped` is freed.
                unsafe {
                    CancelIoEx(handle.as_raw_handle(), &mut *self.overlapped);
                    let mut transferred = 0u32;
                    let _ = GetOverlappedResult(
                        handle.as_raw_handle(),
                        &mut *self.overlapped,
                        &mut transferred,
                        1,
                    );
                }
            }
        }
    }

    /// Overlapped Windows Named Pipe listener with per-user `PrivateAcl`.
    pub struct WindowsPipeListener {
        wide_name: Vec<u16>,
        pipe_name: String,
        acl: windows_acl::PrivateAcl,
        pending: Mutex<PendingAccept>,
    }

    impl std::fmt::Debug for WindowsPipeListener {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("WindowsPipeListener")
                .field("pipe_name", &self.pipe_name)
                .finish()
        }
    }

    impl WindowsPipeListener {
        pub(super) fn bind(pipe_name: &str) -> io::Result<Self> {
            let validated = validate_windows_pipe_name(pipe_name)?.to_owned();
            let wide_name = wide_nul(&validated)?;
            let acl = windows_acl::PrivateAcl::new()?;
            let first = Self::prepare_instance(&wide_name, &acl, true)?;
            Ok(Self {
                wide_name,
                pipe_name: validated,
                acl,
                pending: Mutex::new(first),
            })
        }

        pub fn pipe_name(&self) -> &str {
            &self.pipe_name
        }

        fn prepare_instance(
            wide_name: &[u16],
            acl: &windows_acl::PrivateAcl,
            first_instance: bool,
        ) -> io::Result<PendingAccept> {
            let handle = create_pipe_instance(wide_name, acl, first_instance)?;
            let event = create_manual_event()?;
            // SAFETY: OVERLAPPED is POD and zero-initializable.
            let mut overlapped: Box<OVERLAPPED> = Box::new(unsafe { std::mem::zeroed() });
            overlapped.hEvent = event.as_raw_handle();
            // SAFETY: `overlapped` is heap-allocated and kept alive in PendingAccept.
            let ok = unsafe { ConnectNamedPipe(handle.as_raw_handle(), &mut *overlapped) };
            let (connected_immediately, io_pending) = if ok != 0 {
                (true, false)
            } else {
                let code = unsafe { GetLastError() };
                if code == ERROR_PIPE_CONNECTED {
                    (true, false)
                } else if code == ERROR_IO_PENDING {
                    (false, true)
                } else {
                    return Err(io::Error::from_raw_os_error(code as i32));
                }
            };
            Ok(PendingAccept {
                handle: Some(handle),
                event,
                overlapped,
                connected_immediately,
                io_pending,
            })
        }

        pub fn set_nonblocking(&self, _nonblocking: bool) -> io::Result<()> {
            Ok(())
        }

        pub(super) fn wait_ready(&self, timeout: Duration) -> io::Result<bool> {
            let pending = self
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if pending.connected_immediately {
                return Ok(true);
            }
            let wait = unsafe {
                WaitForSingleObject(pending.event.as_raw_handle(), duration_to_ms(Some(timeout)))
            };
            if wait == WAIT_OBJECT_0 {
                Ok(true)
            } else if wait == WAIT_TIMEOUT {
                Ok(false)
            } else {
                Err(io::Error::last_os_error())
            }
        }

        pub fn accept(&self) -> io::Result<(WindowsPipeStream, ())> {
            let mut pending = self
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !pending.connected_immediately {
                let wait = unsafe { WaitForSingleObject(pending.event.as_raw_handle(), 0) };
                if wait == WAIT_TIMEOUT {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "no pending Windows pipe client",
                    ));
                }
                if wait != WAIT_OBJECT_0 {
                    return Err(io::Error::last_os_error());
                }
                let mut transferred = 0u32;
                let handle_raw = pending
                    .handle
                    .as_ref()
                    .ok_or_else(|| {
                        io::Error::new(io::ErrorKind::BrokenPipe, "missing pending pipe handle")
                    })?
                    .as_raw_handle();
                if unsafe {
                    GetOverlappedResult(handle_raw, &mut *pending.overlapped, &mut transferred, 0)
                } == 0
                {
                    let error = io::Error::last_os_error();
                    let replacement = Self::prepare_instance(&self.wide_name, &self.acl, false)?;
                    pending.io_pending = false;
                    *pending = replacement;
                    return Err(error);
                }
                pending.io_pending = false;
            }
            let next = Self::prepare_instance(&self.wide_name, &self.acl, false)?;
            let mut accepted = std::mem::replace(&mut *pending, next);
            let handle = accepted.handle.take().ok_or_else(|| {
                io::Error::new(io::ErrorKind::BrokenPipe, "missing accepted pipe handle")
            })?;
            Ok((WindowsPipeStream::new(handle, true), ()))
        }
    }

    /// Connect to a `PrivateAcl`-protected Windows Named Pipe by name.
    #[cfg(test)]
    pub fn connect_pipe(pipe_name: &str) -> io::Result<WindowsPipeStream> {
        let validated = validate_windows_pipe_name(pipe_name)?;
        let wide_name = wide_nul(validated)?;
        let acl = windows_acl::PrivateAcl::new()?;
        let deadline = Instant::now() + Duration::from_secs(WINDOWS_PIPE_CONNECT_TIMEOUT_SECS);
        loop {
            // SAFETY: NUL-terminated pipe name; SECURITY_IDENTIFICATION prevents server impersonation.
            let handle = unsafe {
                CreateFileW(
                    wide_name.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    null_mut(),
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                    null_mut(),
                )
            };
            if handle != INVALID_HANDLE_VALUE {
                // SAFETY: CreateFileW transferred ownership of a valid pipe handle.
                let owned = unsafe { OwnedHandle::from_raw_handle(handle) };
                // Verify the pipe server is owned by our account SID (defense-in-depth).
                acl.check_owner_handle(owned.as_raw_handle())?;
                return Ok(WindowsPipeStream::new(owned, false));
            }
            let code = unsafe { GetLastError() };
            if code != ERROR_PIPE_BUSY {
                return Err(io::Error::from_raw_os_error(code as i32));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "timed out waiting for Windows IPC pipe",
                ));
            }
            let wait_ms = remaining.as_millis().clamp(1, 500) as u32;
            // SAFETY: NUL-terminated pipe name.
            unsafe {
                WaitNamedPipeW(wide_name.as_ptr(), wait_ms);
            }
        }
    }

    pub(super) fn write_private_rendezvous_at(
        destination: &Path,
        temporary: &Path,
        bytes: &[u8],
    ) -> io::Result<()> {
        let parent = destination
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "IPC rendezvous requires a directory",
                )
            })?;
        if temporary.parent() != Some(parent) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "IPC rendezvous staging must use the same directory",
            ));
        }
        let acl = windows_acl::PrivateAcl::new()?;
        let _directory = acl.secure_directory(parent)?;
        match std::fs::symlink_metadata(destination) {
            Ok(metadata)
                if !metadata.is_file()
                    || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 =>
            {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "IPC rendezvous must be a regular non-reparse file",
                ));
            }
            Ok(_) => {
                let _existing = acl.open_file(destination)?;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let mut created = false;
        let publication = (|| -> io::Result<()> {
            let mut file = acl.create_file(temporary)?;
            created = true;
            file.write_all(bytes)?;
            file.sync_all()?;
            // Close the handle before rename so Windows never fails with ERROR_SHARING_VIOLATION.
            drop(file);
            std::fs::rename(temporary, destination)
        })();
        publication.map_err(|error| {
            if created {
                let _ = std::fs::remove_file(temporary);
            }
            io::Error::new(
                error.kind(),
                format!(
                    "failed to publish private IPC rendezvous {}: {error}",
                    destination.display()
                ),
            )
        })
    }

    fn write_private_rendezvous(destination: &Path, bytes: &[u8]) -> io::Result<()> {
        let temporary = destination.with_extension(format!(
            "tmp-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.subsec_nanos())
                .unwrap_or(0)
        ));
        write_private_rendezvous_at(destination, &temporary, bytes)
    }

    #[cfg(test)]
    fn read_pipe_rendezvous_file(path: &Path) -> io::Result<String> {
        let acl = windows_acl::PrivateAcl::new()?;
        let mut text = String::new();
        acl.open_file(path)?
            .take(MAX_RENDEZVOUS_FILE_BYTES as u64 + 1)
            .read_to_string(&mut text)?;
        if text.len() > MAX_RENDEZVOUS_FILE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "IPC rendezvous file is oversized",
            ));
        }
        Ok(validate_windows_pipe_name(&text)?.to_owned())
    }

    fn is_default_windows_socket_path(socket_path: &Path) -> bool {
        let default = windows_socket_path_from_env(None, None, std::env::var_os("LOCALAPPDATA"));
        socket_path == default
    }

    /// Bind a `PrivateAcl`-protected Windows Named Pipe listener.
    ///
    /// When `socket_path` is a filesystem path, also atomically publishes the
    /// pipe name into a `PrivateAcl`-protected rendezvous file so explicit path
    /// overrides and test fixtures discover it without guessing.
    pub fn bind_windows_listener(socket_path: &Path) -> io::Result<WindowsPipeListener> {
        let sid = windows_acl::current_sid()?;
        let is_default = is_default_windows_socket_path(socket_path);
        let pipe_name = derive_windows_pipe_name(socket_path, &sid, is_default)?;

        if !is_windows_pipe_path(socket_path) {
            let parent = socket_path.parent().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "IPC rendezvous path requires a directory",
                )
            })?;
            let acl = windows_acl::PrivateAcl::new()?;
            let _directory = acl.secure_directory(parent)?;
            // Reject untrusted/inherited pre-existing entries before binding.
            match std::fs::symlink_metadata(socket_path) {
                Ok(_) => {
                    let _validated = acl.open_file(socket_path)?;
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }

        let listener = WindowsPipeListener::bind(&pipe_name)?;

        if !is_windows_pipe_path(socket_path) {
            write_private_rendezvous(socket_path, format!("{pipe_name}\n").as_bytes())?;
        }
        Ok(listener)
    }

    /// Connect to the Windows daemon through a `PrivateAcl`-protected Named Pipe.
    #[cfg(test)]
    pub fn connect_windows(socket_path: &Path) -> io::Result<WindowsPipeStream> {
        if let Some(text) = socket_path.to_str()
            && text.starts_with(r"\\.\pipe\")
        {
            return connect_pipe(text);
        }
        match std::fs::symlink_metadata(socket_path) {
            Ok(_) => {
                let pipe_name = read_pipe_rendezvous_file(socket_path)?;
                connect_pipe(&pipe_name)
            }
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    && is_default_windows_socket_path(socket_path) =>
            {
                // Cross-MSIX bridge: when another package (e.g. sotf-desktop)
                // cannot see this package's virtualized %LOCALAPPDATA%, connect
                // straight to the user's kernel-secured default pipe.
                let sid = windows_acl::current_sid()?;
                connect_pipe(&default_windows_pipe_name_for_sid(&sid))
            }
            Err(error) => Err(error),
        }
    }

    /// Remove the Windows rendezvous marker file at shutdown after validating it.
    pub fn cleanup_windows_rendezvous(socket_path: &Path) {
        if is_windows_pipe_path(socket_path) {
            return;
        }
        if let Ok(acl) = windows_acl::PrivateAcl::new()
            && acl.open_file(socket_path).is_ok()
        {
            let _ = std::fs::remove_file(socket_path);
        }
    }

    /// Atomically write an owner-only `PrivateAcl`-protected IPC capability token file.
    pub fn write_private_windows_token_file(destination: &Path, bytes: &[u8]) -> io::Result<()> {
        static NEXT_TOKEN_TMP: std::sync::atomic::AtomicU64 =
            std::sync::atomic::AtomicU64::new(0);
        let parent = destination
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "IPC capability token requires a parent directory",
                )
            })?;
        let file_name = destination.file_name().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "IPC capability token requires a file name",
            )
        })?;
        let temporary = parent.join(format!(
            ".{}.tmp-{}-{}",
            file_name.to_string_lossy(),
            std::process::id(),
            NEXT_TOKEN_TMP.fetch_add(1, Ordering::Relaxed)
        ));
        write_private_rendezvous_at(destination, &temporary, bytes)
    }

    /// Verify that a connected Windows Named Pipe handle belongs to the current user SID.
    pub fn verify_windows_pipe_peer(stream: &WindowsPipeStream) -> io::Result<()> {
        windows_acl::PrivateAcl::new()?.check_owner_handle(stream.raw_handle())
    }

    /// Create a connected pair of `PrivateAcl`-protected Windows Named Pipe streams for tests.
    #[cfg(test)]
    pub fn test_pipe_pair() -> io::Result<(WindowsPipeStream, WindowsPipeStream)> {
        static NEXT_PAIR_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let sid = windows_acl::current_sid()?;
        let id = NEXT_PAIR_ID.fetch_add(1, Ordering::Relaxed);
        let name = format!(
            "{WINDOWS_PIPE_PREFIX}{sid}-test-{}-{id}",
            std::process::id()
        );
        let listener = WindowsPipeListener::bind(&name)?;
        let client = connect_pipe(&name)?;
        let (server, _) = listener.accept()?;
        Ok((client, server))
    }
}

#[cfg(windows)]
pub use windows_pipe::{
    bind_windows_listener, cleanup_windows_rendezvous, verify_windows_pipe_peer,
    write_private_windows_token_file,
};

#[cfg(all(windows, test))]
pub use windows_pipe::{connect_pipe as connect_windows_pipe, connect_windows, test_pipe_pair};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listener_wait_observes_connections_and_clears_after_accept() {
        #[cfg(unix)]
        {
            let directory = tempfile::tempdir().expect("private endpoint");
            let path = directory.path().join("poll.sock");
            let listener = IpcListener::bind(&path).expect("bind IPC listener");
            listener
                .set_nonblocking(true)
                .expect("nonblocking listener");
            assert!(!wait_for_listener(&listener, std::time::Duration::ZERO).unwrap());
            std::thread::scope(|scope| {
                let waiting =
                    scope.spawn(|| wait_for_listener(&listener, std::time::Duration::from_secs(5)));
                let _client = IpcStream::connect(&path).expect("connect while waiting");
                assert!(waiting.join().expect("poll worker").expect("listener wake"));
                let _accepted = listener.accept().expect("ready connection");
                assert!(!wait_for_listener(&listener, std::time::Duration::ZERO).unwrap());
            });
        }
        #[cfg(windows)]
        {
            let directory = tempfile::tempdir().expect("private endpoint");
            let path = directory.path().join("private").join("poll.sock");
            let listener = bind_windows_listener(&path).expect("bind pipe listener");
            assert!(!wait_for_listener(&listener, std::time::Duration::ZERO).unwrap());
            std::thread::scope(|scope| {
                let waiting =
                    scope.spawn(|| wait_for_listener(&listener, std::time::Duration::from_secs(5)));
                let _client = connect_windows(&path).expect("connect while waiting");
                assert!(waiting.join().expect("poll worker").expect("listener wake"));
                let _accepted = listener.accept().expect("ready connection");
                assert!(!wait_for_listener(&listener, std::time::Duration::ZERO).unwrap());
            });
            cleanup_windows_rendezvous(&path);
        }
    }

    #[test]
    fn windows_pipe_name_derivation_is_deterministic_and_validated() {
        let sid = "S-1-5-21-1000-2000-3000-1001";
        let default_pipe = derive_windows_pipe_name(
            Path::new(r"C:\Users\u\AppData\Local\sotf\daemon.sock"),
            sid,
            true,
        )
        .expect("default pipe");
        assert_eq!(default_pipe, format!(r"\\.\pipe\sotf-{sid}-daemon"));

        let lab_a = derive_windows_pipe_name(Path::new(r"C:\temp\a\daemon.sock"), sid, false)
            .expect("lab a");
        let lab_a_slash = derive_windows_pipe_name(Path::new("C:/TEMP/A/daemon.sock"), sid, false)
            .expect("lab a normalized");
        let lab_b = derive_windows_pipe_name(Path::new(r"C:\temp\b\daemon.sock"), sid, false)
            .expect("lab b");
        assert_eq!(lab_a, lab_a_slash);
        assert_ne!(lab_a, lab_b);
        assert_ne!(lab_a, default_pipe);
        assert!(lab_a.starts_with(WINDOWS_PIPE_PREFIX));

        let literal =
            derive_windows_pipe_name(Path::new(r"\\.\pipe\sotf-custom_pipe-1"), sid, false)
                .expect("literal pipe");
        assert_eq!(literal, r"\\.\pipe\sotf-custom_pipe-1");
        assert!(is_windows_pipe_path(Path::new(&literal)));
        assert!(!is_windows_pipe_path(Path::new(r"C:\temp\daemon.sock")));

        assert!(validate_windows_pipe_name(r"\\.\pipe\evil").is_err());
        assert!(validate_windows_pipe_name(r"\\.\pipe\sotf-bad\slash").is_err());
        assert!(validate_windows_pipe_name("").is_err());
    }

    #[test]
    fn windows_socket_path_prefers_explicit_override() {
        let path = windows_socket_path_from_env(
            Some(OsString::from("C:\\custom\\daemon.sock")),
            Some(OsString::from("C:\\run")),
            Some(OsString::from("C:\\Users\\u\\AppData\\Local")),
        );
        assert_eq!(path, PathBuf::from("C:\\custom\\daemon.sock"));
    }

    #[test]
    fn windows_socket_path_uses_runtime_dir_next() {
        let path = windows_socket_path_from_env(
            None,
            Some(OsString::from("C:\\run")),
            Some(OsString::from("C:\\Users\\u\\AppData\\Local")),
        );
        assert_eq!(path, PathBuf::from("C:\\run").join("daemon.sock"));
        assert_eq!(path.file_name().unwrap(), "daemon.sock");
    }

    #[test]
    fn windows_socket_path_falls_back_to_local_app_data() {
        let path = windows_socket_path_from_env(
            None,
            None,
            Some(OsString::from("C:\\Users\\u\\AppData\\Local")),
        );
        assert_eq!(
            path,
            PathBuf::from("C:\\Users\\u\\AppData\\Local")
                .join("sotf")
                .join("daemon.sock")
        );
    }

    #[test]
    fn windows_socket_path_ignores_empty_values() {
        let path = windows_socket_path_from_env(
            Some(OsString::from("")),
            Some(OsString::from("")),
            Some(OsString::from("")),
        );
        assert!(!path.starts_with(Path::new("C:\\ProgramData")));
        assert!(path.ends_with(PathBuf::from("sotf").join("daemon.sock")));
    }

    #[cfg(windows)]
    #[test]
    fn windows_pipe_enforces_single_owner_and_rejects_unprotected_rendezvous() {
        let root = tempfile::tempdir().expect("fixture directory");
        let rendezvous = root.path().join("private").join("daemon.sock");
        let listener = bind_windows_listener(&rendezvous).expect("bind first pipe");
        // Second bind on the same pipe name must fail with AddrInUse.
        assert_eq!(
            bind_windows_listener(&rendezvous).unwrap_err().kind(),
            std::io::ErrorKind::AddrInUse
        );
        drop(listener);
        cleanup_windows_rendezvous(&rendezvous);
        assert!(!rendezvous.exists());

        // An unprotected (inherited ACL) rendezvous file must be refused.
        let unprotected = root.path().join("unprotected").join("daemon.sock");
        std::fs::create_dir_all(unprotected.parent().unwrap()).unwrap();
        std::fs::write(&unprotected, format!("{WINDOWS_PIPE_PREFIX}test-1\n")).unwrap();
        assert_eq!(
            connect_windows(&unprotected).unwrap_err().kind(),
            std::io::ErrorKind::PermissionDenied
        );
        assert_eq!(
            bind_windows_listener(&unprotected).unwrap_err().kind(),
            std::io::ErrorKind::PermissionDenied
        );
    }
}
