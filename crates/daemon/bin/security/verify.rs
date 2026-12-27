#[cfg(any(target_os = "linux", target_os = "macos", windows))]
use super::get::get_current_uid;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use super::get::{get_peer_uid_and_pid, resolve_peer_executable_name};
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
use super::peer_class::is_external_plugin_worker_name;
use super::types::PeerCredentials;
#[cfg(unix)]
use std::os::unix::net::UnixStream;

/// Verify that the connecting peer is authorized.
///
/// Returns `Ok(PeerCredentials)` if authorized, `Err` with reason if not.
///
/// Authorization rules (Unix):
/// - Unsupported Unix platforms: always denied (fail closed).
/// - Unresolved peer PID or executable identity: always denied (fail closed).
/// - Sandboxed external plugin workers and sandbox helpers: always denied even
///   when running under the daemon's UID or root. On Linux, `/proc/<pid>/comm`
///   is consulted strictly as an extra deny-only signal.
/// - Same UID as daemon: allowed (macOS UID 202 remains capped to `CoreAudioD`
///   by `classify_peer_credentials`; `_coreaudiod` uses encrypted shared memory
///   rather than the JSON control socket).
/// - Root (UID 0): allowed.
/// - All other UIDs: denied.
#[cfg(unix)]
pub fn verify_peer_credentials(stream: &UnixStream) -> Result<PeerCredentials, String> {
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = stream;
        Err("Unauthorized connection: peer identity verification is unsupported on this Unix platform".to_string())
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::os::unix::io::AsRawFd;

        let fd = stream.as_raw_fd();
        let (peer_uid, peer_pid) = get_peer_uid_and_pid(fd)?;
        let my_uid = get_current_uid();

        if peer_uid != my_uid && peer_uid != 0 {
            return Err(format!(
                "Unauthorized connection: peer UID {} (expected {} or 0)",
                peer_uid, my_uid
            ));
        }

        let Some(pid) = peer_pid else {
            return Err("Unauthorized connection: unable to determine peer PID".to_string());
        };

        let Some(executable_name) = resolve_peer_executable_name(pid) else {
            return Err(format!(
                "Unauthorized connection: unable to resolve peer executable identity (PID {pid})"
            ));
        };

        if is_external_plugin_worker_name(&executable_name) {
            return Err(format!(
                "Unauthorized connection: sandboxed external plugin worker '{}' (PID {pid}, UID {peer_uid}) is not permitted to access daemon IPC",
                executable_name
            ));
        }

        #[cfg(target_os = "linux")]
        if let Some(comm) = super::get::read_linux_peer_comm(pid)
            && is_external_plugin_worker_name(&comm)
        {
            return Err(format!(
                "Unauthorized connection: peer task name '{}' (PID {pid}, UID {peer_uid}) matches external plugin worker",
                comm
            ));
        }

        if peer_uid == 0 && my_uid != 0 {
            log::debug!("Allowing root connection (PID {pid})");
        }

        Ok(PeerCredentials {
            uid: peer_uid,
            pid: Some(pid),
            executable_name: Some(executable_name),
        })
    }
}

/// Verify that the connecting peer is authorized (Windows).
///
/// The daemon listens on a `PrivateAcl`-protected Named Pipe created with
/// `O:<sid>D:P(A;OICI;FA;;;<sid>)` and `PIPE_REJECT_REMOTE_CLIENTS`, so the
/// Windows kernel rejects every foreign user and every remote client before
/// `ConnectNamedPipe` completes. As defense-in-depth, verify the pipe handle's
/// owner SID, resolve the client PID and image basename via
/// `GetNamedPipeClientProcessId` and `QueryFullProcessImageNameW`, fail closed
/// on any lookup error, and reject external plugin workers or sandbox helpers.
#[cfg(windows)]
pub fn verify_peer_credentials(
    stream: &crate::ipc_transport::IpcStream,
) -> Result<PeerCredentials, String> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::path::Path;
    use windows_sys::Win32::System::Pipes::GetNamedPipeClientProcessId;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };

    crate::ipc_transport::verify_windows_pipe_peer(stream)
        .map_err(|error| format!("Unauthorized Windows IPC pipe peer: {error}"))?;

    let mut client_pid: u32 = 0;
    // SAFETY: `stream.raw_handle()` is a live connected named-pipe handle and
    // `client_pid` is a valid writable `u32`.
    let pid_ok = unsafe { GetNamedPipeClientProcessId(stream.raw_handle(), &mut client_pid) };
    if pid_ok == 0 || client_pid == 0 {
        return Err(format!(
            "Unauthorized Windows IPC pipe peer: unable to determine client PID ({})",
            std::io::Error::last_os_error()
        ));
    }

    // SAFETY: `OpenProcess` with `PROCESS_QUERY_LIMITED_INFORMATION` returns a
    // new owned handle or null on failure.
    let process_raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, client_pid) };
    if process_raw.is_null() {
        return Err(format!(
            "Unauthorized Windows IPC pipe peer: unable to open client process {client_pid} ({})",
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: `OpenProcess` transferred ownership of a valid non-null handle.
    let process = unsafe { OwnedHandle::from_raw_handle(process_raw) };

    let mut buf = vec![0u16; 4096];
    let mut len = u32::try_from(buf.len()).unwrap_or(4096);
    // SAFETY: `process` is a live handle with `PROCESS_QUERY_LIMITED_INFORMATION`,
    // `buf` holds `len` writable UTF-16 code units, and `len` is updated with the
    // number of characters written excluding the trailing NUL.
    let query_ok = unsafe { QueryFullProcessImageNameW(process.as_raw_handle(), 0, buf.as_mut_ptr(), &mut len) };
    if query_ok == 0 || len == 0 || (len as usize) > buf.len() {
        return Err(format!(
            "Unauthorized Windows IPC pipe peer: unable to resolve client executable image for PID {client_pid} ({})",
            std::io::Error::last_os_error()
        ));
    }

    let image_path = OsString::from_wide(&buf[..len as usize]);
    let executable_name = Path::new(&image_path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .ok_or_else(|| {
            format!(
                "Unauthorized Windows IPC pipe peer: empty executable basename for PID {client_pid}"
            )
        })?;

    if is_external_plugin_worker_name(&executable_name) {
        return Err(format!(
            "Unauthorized connection: sandboxed external plugin worker '{}' (PID {client_pid}) is not permitted to access daemon IPC",
            executable_name
        ));
    }

    Ok(PeerCredentials {
        uid: get_current_uid(),
        pid: Some(client_pid),
        executable_name: Some(executable_name),
    })
}
