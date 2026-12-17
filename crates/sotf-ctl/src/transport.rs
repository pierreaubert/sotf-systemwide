//! Cross-platform IPC client transport for `sotf-daemon`.
//!
//! - Unix (macOS / Linux): `AF_UNIX` stream socket at the per-user runtime path.
//! - Windows: `PrivateAcl`-protected Named Pipe (`\\.\pipe\sotf-<sid>-daemon`
//!   or path-derived rendezvous file).

use serde_json::Value;
use std::ffi::OsString;
#[cfg(any(unix, test))]
use std::io::{BufRead, BufReader, Read, Write};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Maximum JSON response line accepted from the daemon (matches ConfigBar's
/// plugin-catalog ceiling).
pub const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
/// Default read/write timeout for ordinary commands.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(15);
/// Extended timeout for pipeline/device mutations (matches ConfigBar).
pub const MUTATION_TIMEOUT: Duration = Duration::from_secs(30);

fn non_empty_path(value: Option<OsString>) -> Option<PathBuf> {
    value
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
}

#[cfg(any(unix, test))]
fn is_shared_tmp_dir(path: &Path) -> bool {
    matches!(
        path.to_str(),
        Some("/tmp" | "/tmp/" | "/private/tmp" | "/private/tmp/")
    )
}

/// Resolve the Unix daemon socket path matching `sotf-daemon`'s rules.
#[cfg(any(unix, test))]
pub fn unix_socket_path_from_env(
    socket_override: Option<OsString>,
    runtime_dir: Option<OsString>,
    tmpdir: Option<OsString>,
    xdg_runtime_dir: Option<OsString>,
    uid: u32,
    prefer_xdg_over_tmpdir: bool,
) -> PathBuf {
    if let Some(path) = non_empty_path(socket_override) {
        return path;
    }
    if let Some(path) = non_empty_path(runtime_dir) {
        return path.join("daemon.sock");
    }
    if prefer_xdg_over_tmpdir {
        if let Some(xdg) = non_empty_path(xdg_runtime_dir)
            && !is_shared_tmp_dir(&xdg)
        {
            return xdg.join("sotf-daemon.sock");
        }
        if let Some(tmpdir) = non_empty_path(tmpdir) {
            return tmpdir.join(format!("sotf-{uid}")).join("daemon.sock");
        }
    } else {
        if let Some(tmpdir) = non_empty_path(tmpdir) {
            if is_shared_tmp_dir(&tmpdir) {
                return tmpdir.join(format!("sotf-{uid}")).join("daemon.sock");
            }
            return tmpdir.join("sotf-daemon.sock");
        }
        if let Some(xdg) = non_empty_path(xdg_runtime_dir)
            && !is_shared_tmp_dir(&xdg)
        {
            return xdg.join("sotf-daemon.sock");
        }
    }
    PathBuf::from(format!("/tmp/sotf-{uid}/daemon.sock"))
}

/// Resolve the default IPC endpoint path for the current platform/environment.
pub fn default_endpoint() -> PathBuf {
    #[cfg(unix)]
    {
        if std::env::var_os("SOTF_DAEMON_SOCKET_PATH").is_none()
            && std::env::var_os("SOTF_SYSTEMWIDE_RUNTIME_DIR").is_none()
            && std::env::var_os("SOTF_LEGACY_SOCKET").is_some()
        {
            return PathBuf::from("/tmp/autoeq_audio.sock");
        }
        // SAFETY: getuid() is always safe to call.
        let uid = unsafe { libc::getuid() };
        unix_socket_path_from_env(
            std::env::var_os("SOTF_DAEMON_SOCKET_PATH"),
            std::env::var_os("SOTF_SYSTEMWIDE_RUNTIME_DIR"),
            std::env::var_os("TMPDIR"),
            std::env::var_os("XDG_RUNTIME_DIR"),
            uid,
            !cfg!(target_os = "macos"),
        )
    }
    #[cfg(windows)]
    {
        if let Some(path) = non_empty_path(std::env::var_os("SOTF_DAEMON_SOCKET_PATH")) {
            return path;
        }
        if let Some(path) = non_empty_path(std::env::var_os("SOTF_SYSTEMWIDE_RUNTIME_DIR")) {
            return path.join("daemon.sock");
        }
        let base = non_empty_path(std::env::var_os("LOCALAPPDATA")).or_else(|| {
            std::env::var_os("USERPROFILE")
                .filter(|v| !v.is_empty())
                .map(|profile| PathBuf::from(profile).join("AppData").join("Local"))
        });
        base.unwrap_or_else(std::env::temp_dir)
            .join("sotf")
            .join("daemon.sock")
    }
}

/// Read one newline-delimited JSON line up to `max_bytes`.
#[cfg(any(unix, test))]
fn read_bounded_line<R: BufRead>(reader: &mut R, max_bytes: usize) -> io::Result<String> {
    let mut bytes = Vec::new();
    let read = reader.take(max_bytes as u64 + 1).read_until(b'\n', &mut bytes)?;
    if read == 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "daemon closed connection without replying",
        ));
    }
    if bytes.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("daemon response exceeded {max_bytes} byte limit"),
        ));
    }
    String::from_utf8(bytes)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

/// Send one JSON command object to `endpoint` and decode the JSON reply.
pub fn send_command(endpoint: &Path, command: &Value, timeout: Duration) -> io::Result<Value> {
    let payload = serde_json::to_string(command)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    send_raw_line(endpoint, &payload, timeout)
}

/// Send one raw JSON command line to `endpoint` and decode the JSON reply.
pub fn send_raw_line(endpoint: &Path, json_line: &str, timeout: Duration) -> io::Result<Value> {
    let trimmed = json_line.trim();
    if trimmed.is_empty() || trimmed.contains('\n') || trimmed.contains('\r') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "IPC command must be a single non-empty JSON line",
        ));
    }

    #[cfg(unix)]
    {
        use std::os::unix::net::UnixStream;
        let mut stream = UnixStream::connect(endpoint)?;
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;
        stream.write_all(trimmed.as_bytes())?;
        stream.write_all(b"\n")?;
        stream.flush()?;
        let mut reader = BufReader::new(stream);
        let line = read_bounded_line(&mut reader, MAX_RESPONSE_BYTES)?;
        serde_json::from_str(&line)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }

    #[cfg(windows)]
    {
        windows_client::send_line(endpoint, trimmed, timeout)
    }
}

/// Fire-and-forget shutdown request (tolerates the daemon closing before replying).
pub fn send_shutdown(endpoint: &Path, timeout: Duration) -> io::Result<()> {
    match send_command(endpoint, &serde_json::json!({"command": "shutdown"}), timeout) {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(()),
        Err(error) => Err(error),
    }
}

/// True when the daemon endpoint currently exists (for smoke checks).
pub fn endpoint_exists(endpoint: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        std::fs::symlink_metadata(endpoint)
            .map(|md| md.file_type().is_socket())
            .unwrap_or(false)
    }
    #[cfg(windows)]
    {
        if endpoint
            .to_str()
            .is_some_and(|s| s.starts_with(r"\\.\pipe\"))
        {
            return true;
        }
        endpoint.exists()
    }
}

#[cfg(windows)]
mod windows_client {
    use super::*;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::ptr::null_mut;
    use std::time::Instant;
    use windows_sys::Win32::Foundation::{
        ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_OPERATION_ABORTED,
        ERROR_PIPE_BUSY, ERROR_PIPE_NOT_CONNECTED, GENERIC_READ, GENERIC_WRITE, GetLastError,
        INVALID_HANDLE_VALUE, LocalFree, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, GetSecurityInfo, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{
        EqualSid, GetSecurityDescriptorOwner, GetTokenInformation, OWNER_SECURITY_INFORMATION,
        TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_OVERLAPPED, FlushFileBuffers, OPEN_EXISTING, ReadFile,
        SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT, WriteFile,
    };
    use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
    use windows_sys::Win32::System::Pipes::WaitNamedPipeW;
    use windows_sys::Win32::System::Threading::{
        CreateEventW, GetCurrentProcess, OpenProcessToken, WaitForSingleObject,
    };

    const WINDOWS_PIPE_PREFIX: &str = r"\\.\pipe\sotf-";

    fn current_sid_and_token_user() -> io::Result<(String, Vec<usize>)> {
        let mut token = null_mut();
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let token = unsafe { OwnedHandle::from_raw_handle(token) };
        let mut required = 0u32;
        unsafe {
            GetTokenInformation(token.as_raw_handle(), TokenUser, null_mut(), 0, &mut required);
        }
        if required < size_of::<TOKEN_USER>() as u32 || required > 65_536 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "invalid Windows token user size",
            ));
        }
        let mut storage = vec![0usize; (required as usize).div_ceil(size_of::<usize>())];
        if unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                TokenUser,
                storage.as_mut_ptr().cast(),
                required,
                &mut required,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let user = unsafe { &*storage.as_ptr().cast::<TOKEN_USER>() };
        let mut text = null_mut();
        if unsafe { ConvertSidToStringSidW(user.User.Sid, &mut text) } == 0 || text.is_null() {
            return Err(io::Error::last_os_error());
        }
        let mut len = 0usize;
        unsafe {
            while *text.add(len) != 0 {
                len += 1;
            }
        }
        let sid = String::from_utf16(unsafe { std::slice::from_raw_parts(text, len) })
            .map_err(|_| io::Error::new(io::ErrorKind::PermissionDenied, "invalid SID"))?;
        unsafe {
            LocalFree(text.cast());
        }
        Ok((sid, storage))
    }

    fn verify_pipe_owner(handle: &OwnedHandle, token_storage: &[usize]) -> io::Result<()> {
        let user = unsafe { &*token_storage.as_ptr().cast::<TOKEN_USER>() };
        let mut sd = null_mut();
        let err = unsafe {
            GetSecurityInfo(
                handle.as_raw_handle(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                &mut sd,
            )
        };
        if err != 0 || sd.is_null() {
            return Err(io::Error::from_raw_os_error(err as i32));
        }
        let mut owner = null_mut();
        let mut defaulted = 0;
        let ok = unsafe {
            GetSecurityDescriptorOwner(sd, &mut owner, &mut defaulted) != 0
                && !owner.is_null()
                && EqualSid(owner, user.User.Sid) != 0
        };
        unsafe {
            LocalFree(sd);
        }
        if !ok {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Windows IPC pipe is not owned by the current user",
            ));
        }
        Ok(())
    }

    fn resolve_pipe_name(endpoint: &Path, sid: &str) -> io::Result<String> {
        if let Some(text) = endpoint.to_str()
            && text.starts_with(r"\\.\pipe\")
        {
            if !text.starts_with(WINDOWS_PIPE_PREFIX) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "refusing non-SotF Windows pipe name",
                ));
            }
            return Ok(text.to_owned());
        }
        match std::fs::read_to_string(endpoint) {
            Ok(contents) => {
                let trimmed = contents.trim();
                if trimmed.len() <= 240 && trimmed.starts_with(WINDOWS_PIPE_PREFIX) {
                    Ok(trimmed.to_owned())
                } else {
                    Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "invalid pipe name in rendezvous file",
                    ))
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                Ok(format!("{WINDOWS_PIPE_PREFIX}{sid}-daemon"))
            }
            Err(error) => Err(error),
        }
    }

    fn overlapped_wait(
        handle: &OwnedHandle,
        overlapped: &mut OVERLAPPED,
        event: &OwnedHandle,
        timeout: Duration,
    ) -> io::Result<usize> {
        let ms = timeout.as_millis().clamp(1, u128::from(u32::MAX - 1)) as u32;
        let wait = unsafe { WaitForSingleObject(event.as_raw_handle(), ms) };
        if wait == WAIT_TIMEOUT {
            unsafe {
                CancelIoEx(handle.as_raw_handle(), overlapped);
            }
            let mut transferred = 0u32;
            if unsafe { GetOverlappedResult(handle.as_raw_handle(), overlapped, &mut transferred, 1) }
                != 0
            {
                return Ok(transferred as usize);
            }
            let code = unsafe { GetLastError() };
            if code == ERROR_OPERATION_ABORTED {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "IPC pipe timed out"));
            }
            return Err(io::Error::from_raw_os_error(code as i32));
        }
        if wait != WAIT_OBJECT_0 {
            return Err(io::Error::last_os_error());
        }
        let mut transferred = 0u32;
        if unsafe { GetOverlappedResult(handle.as_raw_handle(), overlapped, &mut transferred, 0) }
            == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(transferred as usize)
    }

    pub(super) fn send_line(endpoint: &Path, json_line: &str, timeout: Duration) -> io::Result<Value> {
        let (sid, token_storage) = current_sid_and_token_user()?;
        let pipe_name = resolve_pipe_name(endpoint, &sid)?;
        let wide: Vec<u16> = std::ffi::OsStr::new(&pipe_name)
            .encode_wide()
            .chain(Some(0))
            .collect();
        let deadline = Instant::now() + timeout;

        let handle = loop {
            let raw = unsafe {
                CreateFileW(
                    wide.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    null_mut(),
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                    null_mut(),
                )
            };
            if raw != INVALID_HANDLE_VALUE {
                break unsafe { OwnedHandle::from_raw_handle(raw) };
            }
            let code = unsafe { GetLastError() };
            if code != ERROR_PIPE_BUSY {
                return Err(io::Error::from_raw_os_error(code as i32));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "pipe connect timed out"));
            }
            unsafe {
                WaitNamedPipeW(wide.as_ptr(), remaining.as_millis().clamp(1, 500) as u32);
            }
        };
        verify_pipe_owner(&handle, &token_storage)?;

        // Write full line.
        let mut payload = Vec::with_capacity(json_line.len() + 1);
        payload.extend_from_slice(json_line.as_bytes());
        payload.push(b'\n');
        let mut written = 0usize;
        while written < payload.len() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "pipe write timed out"));
            }
            let event_raw = unsafe { CreateEventW(null_mut(), 1, 0, null_mut()) };
            if event_raw.is_null() {
                return Err(io::Error::last_os_error());
            }
            let event = unsafe { OwnedHandle::from_raw_handle(event_raw) };
            let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
            ov.hEvent = event.as_raw_handle();
            let mut n = 0u32;
            let slice = &payload[written..];
            let ok = unsafe {
                WriteFile(
                    handle.as_raw_handle(),
                    slice.as_ptr(),
                    slice.len().min(u32::MAX as usize) as u32,
                    &mut n,
                    &mut ov,
                )
            };
            let step = if ok != 0 {
                n as usize
            } else {
                let code = unsafe { GetLastError() };
                if code == ERROR_IO_PENDING {
                    overlapped_wait(&handle, &mut ov, &event, remaining)?
                } else {
                    return Err(io::Error::from_raw_os_error(code as i32));
                }
            };
            written += step;
        }
        unsafe {
            let _ = FlushFileBuffers(handle.as_raw_handle());
        }

        // Read bounded response line.
        let mut response = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "pipe read timed out"));
            }
            let event_raw = unsafe { CreateEventW(null_mut(), 1, 0, null_mut()) };
            if event_raw.is_null() {
                return Err(io::Error::last_os_error());
            }
            let event = unsafe { OwnedHandle::from_raw_handle(event_raw) };
            let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
            ov.hEvent = event.as_raw_handle();
            let mut n = 0u32;
            let ok = unsafe {
                ReadFile(
                    handle.as_raw_handle(),
                    chunk.as_mut_ptr(),
                    chunk.len() as u32,
                    &mut n,
                    &mut ov,
                )
            };
            let got = if ok != 0 {
                n as usize
            } else {
                let code = unsafe { GetLastError() };
                if code == ERROR_IO_PENDING {
                    match overlapped_wait(&handle, &mut ov, &event, remaining) {
                        Ok(k) => k,
                        Err(e)
                            if matches!(
                                e.raw_os_error().map(|c| c as u32),
                                Some(ERROR_BROKEN_PIPE | ERROR_PIPE_NOT_CONNECTED | ERROR_NO_DATA)
                            ) =>
                        {
                            0
                        }
                        Err(e) => return Err(e),
                    }
                } else if matches!(
                    code,
                    ERROR_BROKEN_PIPE | ERROR_PIPE_NOT_CONNECTED | ERROR_NO_DATA
                ) {
                    0
                } else {
                    return Err(io::Error::from_raw_os_error(code as i32));
                }
            };
            if got == 0 {
                break;
            }
            response.extend_from_slice(&chunk[..got]);
            if response.len() > MAX_RESPONSE_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "daemon response exceeded maximum byte limit",
                ));
            }
            if let Some(pos) = response.iter().position(|&b| b == b'\n') {
                response.truncate(pos);
                break;
            }
        }
        if response.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "daemon closed connection without replying",
            ));
        }
        serde_json::from_slice(&response)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unix_path_resolution_matches_daemon_rules() {
        // Linux prefers XDG_RUNTIME_DIR over TMPDIR.
        assert_eq!(
            unix_socket_path_from_env(
                None,
                None,
                Some(OsString::from("/tmp")),
                Some(OsString::from("/run/user/1000")),
                1000,
                true,
            ),
            PathBuf::from("/run/user/1000/sotf-daemon.sock")
        );
        // Linux with TMPDIR=/tmp isolates into sotf-<uid>.
        assert_eq!(
            unix_socket_path_from_env(None, None, Some(OsString::from("/tmp")), None, 1000, true),
            PathBuf::from("/tmp/sotf-1000/daemon.sock")
        );
        // macOS prefers per-user TMPDIR unless it is /tmp.
        assert_eq!(
            unix_socket_path_from_env(
                None,
                None,
                Some(OsString::from("/var/folders/x/T")),
                None,
                501,
                false,
            ),
            PathBuf::from("/var/folders/x/T/sotf-daemon.sock")
        );
    }

    #[test]
    fn bounded_line_reader_rejects_oversized_and_empty_replies() {
        let mut empty = BufReader::new(&b""[..]);
        assert_eq!(
            read_bounded_line(&mut empty, 64).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );

        let oversized = vec![b'a'; 100];
        let mut big = BufReader::new(oversized.as_slice());
        assert_eq!(
            read_bounded_line(&mut big, 64).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );

        let mut ok = BufReader::new(&b"{\"success\":true}\n"[..]);
        assert_eq!(read_bounded_line(&mut ok, 64).unwrap(), "{\"success\":true}\n");
    }
}
