use super::get::get_current_uid;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use super::get::{get_peer_uid_and_pid, resolve_peer_executable_name};
#[cfg(unix)]
use super::peer_class::is_external_plugin_worker_name;
use super::types::PeerCredentials;
#[cfg(unix)]
use std::os::unix::net::UnixStream;

/// Verify that the connecting peer is authorized.
///
/// Returns `Ok(PeerCredentials)` if authorized, `Err` with reason if not.
///
/// Authorization rules (Unix):
/// - Sandboxed external plugin workers (`sotf-external-plugin-worker`): always
///   denied even when running under the daemon's UID or root.
/// - Same UID as daemon: allowed (macOS UID 202 remains capped to `CoreAudioD`
///   by `classify_peer_credentials`; `_coreaudiod` uses encrypted shared memory
///   rather than the JSON control socket).
/// - Root (UID 0): allowed.
/// - All other UIDs: denied.
#[cfg(unix)]
pub fn verify_peer_credentials(stream: &UnixStream) -> Result<PeerCredentials, String> {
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

    let executable_name = peer_pid.and_then(resolve_peer_executable_name);
    if let Some(ref exe) = executable_name
        && is_external_plugin_worker_name(exe)
    {
        return Err(format!(
            "Unauthorized connection: sandboxed external plugin worker '{}' (PID {:?}, UID {}) is not permitted to access daemon IPC",
            exe, peer_pid, peer_uid
        ));
    }

    if peer_uid == 0 && my_uid != 0 {
        log::debug!("Allowing root connection (PID {:?})", peer_pid);
    }

    Ok(PeerCredentials {
        uid: peer_uid,
        pid: peer_pid,
        executable_name,
    })
}

/// Verify that the connecting peer is authorized (Windows).
///
/// The daemon listens on a `PrivateAcl`-protected Named Pipe created with
/// `O:<sid>D:P(A;OICI;FA;;;<sid>)` and `PIPE_REJECT_REMOTE_CLIENTS`, so the
/// Windows kernel rejects every foreign user and every remote client before
/// `ConnectNamedPipe` completes. As defense-in-depth, verify that the pipe
/// handle's owner SID still matches our account before returning the Owner UID.
#[cfg(windows)]
pub fn verify_peer_credentials(
    stream: &crate::ipc_transport::IpcStream,
) -> Result<PeerCredentials, String> {
    crate::ipc_transport::verify_windows_pipe_peer(stream)
        .map_err(|error| format!("Unauthorized Windows IPC pipe peer: {error}"))?;
    Ok(PeerCredentials {
        uid: get_current_uid(),
        pid: None,
        executable_name: None,
    })
}
