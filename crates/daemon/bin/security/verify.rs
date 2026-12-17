use super::get::get_current_uid;
#[cfg(target_os = "linux")]
use super::get::get_peer_uid;
#[cfg(target_os = "macos")]
use super::get::get_peer_uid;
#[cfg(unix)]
use std::os::unix::net::UnixStream;

/// Verify that the connecting peer is authorized
///
/// Returns Ok(uid) if authorized, Err with reason if not.
///
/// Authorization rules:
/// - Same UID as daemon: allowed
/// - Root (UID 0): allowed
/// - Others: denied
#[cfg(unix)]
pub fn verify_peer_credentials(stream: &UnixStream) -> Result<u32, String> {
    use std::os::unix::io::AsRawFd;

    let fd = stream.as_raw_fd();
    let peer_uid = get_peer_uid(fd)?;
    let my_uid = get_current_uid();

    // Allow same user
    if peer_uid == my_uid {
        return Ok(peer_uid);
    }

    // Allow root
    if peer_uid == 0 {
        log::debug!("Allowing root connection");
        return Ok(peer_uid);
    }

    Err(format!(
        "Unauthorized connection: peer UID {} (expected {} or 0)",
        peer_uid, my_uid
    ))
}

/// Verify that the connecting peer is authorized (Windows).
///
/// The daemon listens on a `PrivateAcl`-protected Named Pipe created with
/// `O:<sid>D:P(A;OICI;FA;;;<sid>)` and `PIPE_REJECT_REMOTE_CLIENTS`, so the
/// Windows kernel rejects every foreign user and every remote client before
/// `ConnectNamedPipe` completes. As defense-in-depth, verify that the pipe
/// handle's owner SID still matches our account before returning the Owner UID.
#[cfg(windows)]
pub fn verify_peer_credentials(stream: &crate::ipc_transport::IpcStream) -> Result<u32, String> {
    crate::ipc_transport::verify_windows_pipe_peer(stream)
        .map_err(|error| format!("Unauthorized Windows IPC pipe peer: {error}"))?;
    Ok(get_current_uid())
}
