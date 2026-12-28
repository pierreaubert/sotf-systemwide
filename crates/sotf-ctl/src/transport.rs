//! Cross-platform IPC client transport for `sotf-daemon`.
//!
//! - Unix (macOS / Linux): `AF_UNIX` stream socket at the per-user runtime path.
//! - Windows: `PrivateAcl`-protected Named Pipe (`\\.\pipe\sotf-<sid>-daemon`
//!   or path-derived rendezvous file).

use serde_json::Value;
use std::ffi::OsString;
use std::io::{self, Read};
#[cfg(any(unix, test))]
use std::io::{BufRead, BufReader};
#[cfg(unix)]
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Maximum JSON response line accepted from the daemon (matches ConfigBar's
/// plugin-catalog ceiling).
pub const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
/// Maximum byte length permitted for `<endpoint>.token`.
pub const MAX_TOKEN_FILE_BYTES: usize = 256;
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
    let read = reader
        .take(max_bytes as u64 + 1)
        .read_until(b'\n', &mut bytes)?;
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
    String::from_utf8(bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

/// Send one JSON command object to `endpoint` and decode the JSON reply.
pub fn send_command(endpoint: &Path, command: &Value, timeout: Duration) -> io::Result<Value> {
    let payload = serde_json::to_string(command)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    send_raw_line(endpoint, &payload, timeout)
}

#[cfg(unix)]
fn verify_unix_socket_path(endpoint: &Path) -> io::Result<()> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};

    let meta = std::fs::symlink_metadata(endpoint)?;
    if meta.file_type().is_symlink() || !meta.file_type().is_socket() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "refusing non-socket or symlinked IPC endpoint {}",
                endpoint.display()
            ),
        ));
    }
    // SAFETY: getuid() is always safe to call.
    let my_uid = unsafe { libc::getuid() };
    let owner_uid = meta.uid();
    if owner_uid != my_uid && owner_uid != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "refusing IPC socket {} owned by foreign UID {owner_uid} (expected {my_uid} or 0)",
                endpoint.display()
            ),
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn verify_unix_peer_uid(stream: &std::os::unix::net::UnixStream) -> io::Result<()> {
    use std::os::unix::io::AsRawFd;

    let fd = stream.as_raw_fd();
    // SAFETY: getuid() is always safe to call.
    let my_uid = unsafe { libc::getuid() };

    #[cfg(target_os = "macos")]
    let peer_uid: u32 = {
        let mut euid: libc::uid_t = 0;
        let mut egid: libc::gid_t = 0;
        // SAFETY: fd is an open Unix stream socket and euid/egid are valid writable pointers.
        if unsafe { libc::getpeereid(fd, &mut euid, &mut egid) } != 0 {
            return Err(io::Error::last_os_error());
        }
        euid
    };

    #[cfg(target_os = "linux")]
    let peer_uid: u32 = {
        let mut cred = libc::ucred {
            pid: 0,
            uid: 0,
            gid: 0,
        };
        let mut len = size_of::<libc::ucred>() as libc::socklen_t;
        // SAFETY: fd is an open Unix stream socket and cred/len match SO_PEERCRED.
        if unsafe {
            libc::getsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&mut cred as *mut libc::ucred).cast(),
                &mut len,
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
        cred.uid
    };

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    return Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Unix peer credential verification is not implemented for this platform",
    ));

    if peer_uid != my_uid && peer_uid != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("refusing IPC peer UID {peer_uid} (expected {my_uid} or 0)"),
        ));
    }
    Ok(())
}

/// Derive the capability token file path beside `endpoint` by appending `.token`.
pub fn ipc_token_path_for_endpoint(endpoint: &Path) -> PathBuf {
    let mut path = endpoint.as_os_str().to_os_string();
    path.push(".token");
    PathBuf::from(path)
}

/// Read and validate the per-session IPC capability token beside `endpoint`.
///
/// Refuses symlinks/reparse points, non-regular files, foreign owners, and
/// files exceeding [`MAX_TOKEN_FILE_BYTES`] bytes.
pub fn read_ipc_token(endpoint: &Path) -> io::Result<String> {
    let token_path = ipc_token_path_for_endpoint(endpoint);
    #[cfg(unix)]
    {
        use std::fs::OpenOptions;
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

        let meta_before = std::fs::symlink_metadata(&token_path)?;
        if meta_before.file_type().is_symlink() || !meta_before.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "refusing symlinked or non-regular IPC token file {}",
                    token_path.display()
                ),
            ));
        }
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(&token_path)?;
        let meta = file.metadata()?;
        if !meta.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("IPC token {} is not a regular file", token_path.display()),
            ));
        }
        // SAFETY: getuid() is always safe to call.
        let my_uid = unsafe { libc::getuid() };
        if meta.uid() != my_uid && meta.uid() != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "refusing IPC token {} owned by foreign UID {} (expected {} or 0)",
                    token_path.display(),
                    meta.uid(),
                    my_uid
                ),
            ));
        }
        read_bounded_token(file)
    }
    #[cfg(windows)]
    {
        windows_client::read_token_file(&token_path)
    }
}

fn read_bounded_token<R: Read>(reader: R) -> io::Result<String> {
    let mut raw = Vec::new();
    reader
        .take(MAX_TOKEN_FILE_BYTES as u64 + 1)
        .read_to_end(&mut raw)?;
    if raw.len() > MAX_TOKEN_FILE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("IPC token file exceeded {MAX_TOKEN_FILE_BYTES} byte limit"),
        ));
    }
    let text = String::from_utf8(raw)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "IPC token file is not UTF-8"))?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "IPC token file is empty",
        ));
    }
    Ok(trimmed.to_string())
}

fn inject_auth_token_into_json_line(json_line: &str, token: &str) -> io::Result<String> {
    match serde_json::from_str::<Value>(json_line) {
        Ok(mut value) => {
            if let Some(obj) = value.as_object_mut() {
                obj.entry("auth_token".to_string())
                    .or_insert_with(|| Value::String(token.to_string()));
                return serde_json::to_string(&value)
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error));
            }
            Ok(json_line.to_string())
        }
        Err(_) => Ok(json_line.to_string()),
    }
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
        verify_unix_socket_path(endpoint)?;
        let token = read_ipc_token(endpoint)?;
        let payload = inject_auth_token_into_json_line(trimmed, &token)?;
        let mut stream = UnixStream::connect(endpoint)?;
        verify_unix_peer_uid(&stream)?;
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;
        stream.write_all(payload.as_bytes())?;
        stream.write_all(b"\n")?;
        stream.flush()?;
        let mut reader = BufReader::new(stream);
        let line = read_bounded_line(&mut reader, MAX_RESPONSE_BYTES)?;
        serde_json::from_str(&line)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }

    #[cfg(windows)]
    {
        let token = read_ipc_token(endpoint)?;
        let payload = inject_auth_token_into_json_line(trimmed, &token)?;
        windows_client::send_line(endpoint, &payload, timeout)
    }
}

/// Fire-and-forget shutdown request (tolerates the daemon closing before replying).
pub fn send_shutdown(endpoint: &Path, timeout: Duration) -> io::Result<()> {
    match send_command(
        endpoint,
        &serde_json::json!({"command": "shutdown"}),
        timeout,
    ) {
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

#[cfg(any(windows, test))]
const WINDOWS_PIPE_PREFIX: &str = r"\\.\pipe\sotf-";

#[cfg(any(windows, test))]
const MAX_RENDEZVOUS_FILE_BYTES: usize = 512;

/// Validate a Windows Named Pipe path against SotF's strict prefix, length, and
/// charset constraints (matching the daemon's `validate_windows_pipe_name`).
#[cfg(any(windows, test))]
fn validate_windows_pipe_name(raw: &str) -> io::Result<&str> {
    let trimmed = raw.trim();
    if trimmed.len() > 240 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Windows pipe name exceeds 240 characters",
        ));
    }
    let Some(suffix) = trimmed.strip_prefix(WINDOWS_PIPE_PREFIX) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "refusing non-SotF Windows pipe name",
        ));
    };
    if suffix.is_empty()
        || suffix.contains("..")
        || !suffix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Windows pipe name contains disallowed characters",
        ));
    }
    Ok(trimmed)
}

/// Bounded read and validation of a Windows pipe rendezvous stream.
#[cfg(any(windows, test))]
fn read_bounded_rendezvous<R: Read>(reader: R) -> io::Result<String> {
    let mut text = String::new();
    reader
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

/// Compute the true production Windows default endpoint path without honoring
/// `SOTF_DAEMON_SOCKET_PATH` or `SOTF_SYSTEMWIDE_RUNTIME_DIR` overrides.
#[cfg(any(windows, test))]
fn unoverridden_windows_default_endpoint(
    local_app_data: Option<OsString>,
    user_profile: Option<OsString>,
    fallback_temp: PathBuf,
) -> PathBuf {
    let base = non_empty_path(local_app_data).or_else(|| {
        user_profile
            .filter(|v| !v.is_empty())
            .map(|profile| PathBuf::from(profile).join("AppData").join("Local"))
    });
    base.unwrap_or(fallback_temp)
        .join("sotf")
        .join("daemon.sock")
}

/// Default-pipe fallback is permitted ONLY when the requested endpoint is
/// itself the unoverridden production default endpoint; custom missing
/// endpoints (including those set via `SOTF_DAEMON_SOCKET_PATH` or
/// `SOTF_SYSTEMWIDE_RUNTIME_DIR`) fail closed.
#[cfg(any(windows, test))]
fn should_fallback_to_default_pipe(endpoint: &Path, unoverridden_default: &Path) -> bool {
    endpoint == unoverridden_default
}

#[cfg(windows)]
mod windows_client {
    use super::*;
    use std::fs::{File, OpenOptions};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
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
        ACCESS_ALLOWED_ACE, ACE_HEADER, DACL_SECURITY_INFORMATION, EqualSid, GetAce,
        GetSecurityDescriptorControl, GetSecurityDescriptorDacl, GetSecurityDescriptorOwner,
        GetTokenInformation, INHERIT_ONLY_ACE, INHERITED_ACE, OWNER_SECURITY_INFORMATION,
        SE_DACL_PROTECTED, TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ALL_ACCESS, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_FLAG_OVERLAPPED, FlushFileBuffers, OPEN_EXISTING, READ_CONTROL, ReadFile,
        SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT, WriteFile,
    };
    use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
    use windows_sys::Win32::System::Pipes::WaitNamedPipeW;
    use windows_sys::Win32::System::Threading::{
        CreateEventW, GetCurrentProcess, OpenProcessToken, WaitForSingleObject,
    };

    fn current_sid_and_token_user() -> io::Result<(String, Vec<usize>)> {
        let mut token = null_mut();
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let token = unsafe { OwnedHandle::from_raw_handle(token) };
        let mut required = 0u32;
        unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                TokenUser,
                null_mut(),
                0,
                &mut required,
            );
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

    fn verify_private_rendezvous_file(file: &File, token_storage: &[usize]) -> io::Result<()> {
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "IPC rendezvous must be a regular non-reparse file",
            ));
        }
        let user = unsafe { &*token_storage.as_ptr().cast::<TOKEN_USER>() };
        let mut sd = null_mut();
        let err = unsafe {
            GetSecurityInfo(
                file.as_raw_handle(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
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

        let check = (|| -> io::Result<()> {
            let mut owner = null_mut();
            let mut defaulted = 0;
            if unsafe { GetSecurityDescriptorOwner(sd, &mut owner, &mut defaulted) } == 0
                || owner.is_null()
                || unsafe { EqualSid(owner, user.User.Sid) } == 0
            {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "IPC rendezvous file is not owned by the current user",
                ));
            }
            let mut control = 0;
            let mut revision = 0;
            let mut present = 0;
            let mut dacl_defaulted = 0;
            let mut acl = null_mut();
            if unsafe { GetSecurityDescriptorControl(sd, &mut control, &mut revision) } == 0
                || control & SE_DACL_PROTECTED == 0
                || unsafe {
                    GetSecurityDescriptorDacl(sd, &mut present, &mut acl, &mut dacl_defaulted)
                } == 0
                || present == 0
                || acl.is_null()
            {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "IPC rendezvous file requires a protected non-null DACL",
                ));
            }
            if unsafe { (*acl).AceCount } != 1 {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "IPC rendezvous DACL must grant only its owner",
                ));
            }
            let mut ace = null_mut();
            if unsafe { GetAce(acl, 0, &mut ace) } == 0 || ace.is_null() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Invalid IPC rendezvous ACE",
                ));
            }
            let header = unsafe { &*ace.cast::<ACE_HEADER>() };
            if header.AceType != 0
                || usize::from(header.AceSize) < size_of::<ACCESS_ALLOWED_ACE>()
                || u32::from(header.AceFlags) & (INHERITED_ACE | INHERIT_ONLY_ACE) != 0
            {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Unexpected IPC rendezvous ACE",
                ));
            }
            let allowed = unsafe { &*ace.cast::<ACCESS_ALLOWED_ACE>() };
            let sid = std::ptr::addr_of!(allowed.SidStart).cast_mut().cast();
            if allowed.Mask != FILE_ALL_ACCESS || unsafe { EqualSid(sid, user.User.Sid) } == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "IPC rendezvous access is not restricted to its owner",
                ));
            }
            Ok(())
        })();

        unsafe {
            LocalFree(sd);
        }
        check
    }

    fn resolve_pipe_name(
        endpoint: &Path,
        sid: &str,
        token_storage: &[usize],
    ) -> io::Result<String> {
        if let Some(text) = endpoint.to_str()
            && text.starts_with(r"\\.\pipe\")
        {
            return Ok(validate_windows_pipe_name(text)?.to_owned());
        }
        match OpenOptions::new()
            .read(true)
            .access_mode(GENERIC_READ | READ_CONTROL)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(endpoint)
        {
            Ok(file) => {
                verify_private_rendezvous_file(&file, token_storage)?;
                read_bounded_rendezvous(file)
            }
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    && should_fallback_to_default_pipe(
                        endpoint,
                        &unoverridden_windows_default_endpoint(
                            std::env::var_os("LOCALAPPDATA"),
                            std::env::var_os("USERPROFILE"),
                            std::env::temp_dir(),
                        ),
                    ) =>
            {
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
            if unsafe {
                GetOverlappedResult(handle.as_raw_handle(), overlapped, &mut transferred, 1)
            } != 0
            {
                return Ok(transferred as usize);
            }
            let code = unsafe { GetLastError() };
            if code == ERROR_OPERATION_ABORTED {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "IPC pipe timed out",
                ));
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

    pub(super) fn read_token_file(token_path: &Path) -> io::Result<String> {
        let (_sid, token_storage) = current_sid_and_token_user()?;
        let file = OpenOptions::new()
            .read(true)
            .access_mode(GENERIC_READ | READ_CONTROL)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(token_path)?;
        verify_private_rendezvous_file(&file, &token_storage)?;
        read_bounded_token(file)
    }

    pub(super) fn send_line(
        endpoint: &Path,
        json_line: &str,
        timeout: Duration,
    ) -> io::Result<Value> {
        let (sid, token_storage) = current_sid_and_token_user()?;
        let pipe_name = resolve_pipe_name(endpoint, &sid, &token_storage)?;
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
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "pipe connect timed out",
                ));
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
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "pipe write timed out",
                ));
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
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "pipe read timed out",
                ));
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
        assert_eq!(
            read_bounded_line(&mut ok, 64).unwrap(),
            "{\"success\":true}\n"
        );
    }

    #[test]
    fn windows_rendezvous_validation_and_fallback_rules() {
        assert_eq!(
            read_bounded_rendezvous(&b"\\\\.\\pipe\\sotf-S-1-5-21-daemon\n"[..]).unwrap(),
            r"\\.\pipe\sotf-S-1-5-21-daemon"
        );
        // Oversized rendezvous must be rejected before unbounded buffering.
        let oversized = format!(
            r"\\.\pipe\sotf-{}",
            "a".repeat(MAX_RENDEZVOUS_FILE_BYTES + 16)
        );
        assert_eq!(
            read_bounded_rendezvous(oversized.as_bytes())
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
        // Foreign prefix, traversal, or control characters must be rejected.
        assert!(validate_windows_pipe_name(r"\\.\pipe\other-daemon").is_err());
        assert!(validate_windows_pipe_name(r"\\.\pipe\sotf-..\evil").is_err());
        assert!(validate_windows_pipe_name(r"\\.\pipe\sotf-bad\name").is_err());
        assert!(validate_windows_pipe_name(r"\\.\pipe\sotf-").is_err());

        // Missing custom endpoints (including env-overridden lab endpoints) must
        // fail closed; only the true unoverridden default endpoint falls back.
        let unoverridden_default = unoverridden_windows_default_endpoint(
            Some(OsString::from("/local")),
            None,
            PathBuf::from("/tmp"),
        );
        assert_eq!(
            unoverridden_default,
            PathBuf::from("/local/sotf/daemon.sock")
        );
        let custom_ep = Path::new("/lab/custom/daemon.sock");
        assert!(should_fallback_to_default_pipe(
            &unoverridden_default,
            &unoverridden_default
        ));
        assert!(!should_fallback_to_default_pipe(
            custom_ep,
            &unoverridden_default
        ));
    }

    #[cfg(unix)]
    #[test]
    fn unix_client_refuses_symlink_and_non_socket_before_sending() {
        use std::os::unix::net::UnixListener;
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };

        let dir = std::env::temp_dir().join(format!("sotf-ctl-sec-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let real_sock = dir.join("real.sock");
        let listener = UnixListener::bind(&real_sock).unwrap();
        let received = Arc::new(AtomicBool::new(false));
        let received_clone = Arc::clone(&received);
        let server = std::thread::spawn(move || {
            listener.set_nonblocking(true).unwrap();
            let deadline = std::time::Instant::now() + Duration::from_millis(300);
            while std::time::Instant::now() < deadline {
                if let Ok((mut stream, _)) = listener.accept() {
                    received_clone.store(true, Ordering::SeqCst);
                    let mut buf = [0u8; 64];
                    let _ = stream.read(&mut buf);
                    let _ = stream.write_all(b"{\"ok\":true}\n");
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        });

        let link = dir.join("symlink.sock");
        std::os::unix::fs::symlink(&real_sock, &link).unwrap();
        let err =
            send_raw_line(&link, r#"{"command":"status"}"#, Duration::from_secs(1)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert!(
            !received.load(Ordering::SeqCst),
            "symlinked socket must be rejected before connecting or sending payload"
        );

        // Regular file must also be rejected.
        let regular = dir.join("regular.sock");
        std::fs::write(&regular, b"not a socket").unwrap();
        let err =
            send_raw_line(&regular, r#"{"command":"status"}"#, Duration::from_secs(1)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);

        // Direct owned socket succeeds with peer UID verification and capability token.
        std::fs::write(
            ipc_token_path_for_endpoint(&real_sock),
            format!("{}\n", "a".repeat(64)),
        )
        .unwrap();
        let reply = send_raw_line(
            &real_sock,
            r#"{"command":"status"}"#,
            Duration::from_secs(1),
        )
        .unwrap();
        assert_eq!(reply["ok"], serde_json::json!(true));
        assert!(received.load(Ordering::SeqCst));

        let _ = server.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn token_path_appends_dot_token_to_endpoint() {
        assert_eq!(
            ipc_token_path_for_endpoint(Path::new("/tmp/sotf-501/daemon.sock")),
            PathBuf::from("/tmp/sotf-501/daemon.sock.token")
        );
        assert_eq!(
            ipc_token_path_for_endpoint(Path::new("/run/user/1000/sotf-daemon.sock")),
            PathBuf::from("/run/user/1000/sotf-daemon.sock.token")
        );
    }

    #[cfg(unix)]
    #[test]
    fn read_ipc_token_validates_regular_owner_bounded_file_and_rejects_symlink() {
        let dir = std::env::temp_dir().join(format!(
            "sotf-ctl-tok-test-{}-{}",
            std::process::id(),
            line!()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let endpoint = dir.join("daemon.sock");
        let token_path = ipc_token_path_for_endpoint(&endpoint);

        // Missing token fails closed.
        assert!(read_ipc_token(&endpoint).is_err());

        // Symlinked token file must be refused.
        let real_target = dir.join("real.token");
        let valid = "c".repeat(64);
        std::fs::write(&real_target, format!("{valid}\n")).unwrap();
        std::os::unix::fs::symlink(&real_target, &token_path).unwrap();
        assert_eq!(
            read_ipc_token(&endpoint).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        std::fs::remove_file(&token_path).unwrap();

        // Oversized token file must be rejected.
        std::fs::write(&token_path, "d".repeat(300)).unwrap();
        assert_eq!(
            read_ipc_token(&endpoint).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );

        // Valid regular owned token file succeeds.
        std::fs::write(&token_path, format!("{valid}\n")).unwrap();
        assert_eq!(read_ipc_token(&endpoint).unwrap(), valid);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn send_raw_line_injects_auth_token_into_json_object() {
        use std::os::unix::net::UnixListener;
        use std::sync::{Arc, Mutex};

        let dir = std::env::temp_dir().join(format!(
            "sotf-ctl-tok-inject-{}-{}",
            std::process::id(),
            line!()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("daemon.sock");
        let token = "e".repeat(64);
        std::fs::write(ipc_token_path_for_endpoint(&sock), format!("{token}\n")).unwrap();

        let listener = UnixListener::bind(&sock).unwrap();
        let captured = Arc::new(Mutex::new(String::new()));
        let captured_clone = Arc::clone(&captured);
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut line = String::new();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            reader.read_line(&mut line).unwrap();
            *captured_clone.lock().unwrap() = line;
            let _ = stream.write_all(b"{\"success\":true}\n");
        });

        let reply = send_raw_line(&sock, r#"{"command":"ping"}"#, Duration::from_secs(1)).unwrap();
        assert_eq!(reply["success"], serde_json::json!(true));
        server.join().unwrap();

        let sent: Value = serde_json::from_str(&captured.lock().unwrap()).unwrap();
        assert_eq!(sent["auth_token"], serde_json::json!(token));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
