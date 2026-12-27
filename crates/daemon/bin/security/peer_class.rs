use super::types::{PeerClass, PeerCredentials};

/// Canonical binary name of the out-of-process external plugin worker.
const EXTERNAL_PLUGIN_WORKER_BIN: &str = "sotf-external-plugin-worker";
/// Linux `/proc/<pid>/comm` truncates task names to 15 bytes (`TASK_COMM_LEN - 1`).
const EXTERNAL_PLUGIN_WORKER_COMM_PREFIX: &str = "sotf-external-p";
/// Platform sandbox helper binary names that must never access daemon IPC.
const MACOS_SANDBOX_HELPER_BIN: &str = "sotf-macos-sandbox-helper";
const WINDOWS_SANDBOX_LAUNCHER_BIN: &str = "sotf-windows-sandbox-launcher";

/// Returns `true` when an executable basename or Linux `comm` string identifies
/// an isolated external plugin worker or platform sandbox helper process.
pub fn is_external_plugin_worker_name(raw_name: &str) -> bool {
    let trimmed = raw_name.trim();
    let without_deleted = trimmed.strip_suffix(" (deleted)").unwrap_or(trimmed);
    let normalized = without_deleted
        .strip_suffix(".exe")
        .or_else(|| without_deleted.strip_suffix(".EXE"))
        .unwrap_or(without_deleted)
        .to_ascii_lowercase();
    normalized == EXTERNAL_PLUGIN_WORKER_BIN
        || normalized.starts_with(EXTERNAL_PLUGIN_WORKER_COMM_PREFIX)
        || normalized == MACOS_SANDBOX_HELPER_BIN
        || normalized == WINDOWS_SANDBOX_LAUNCHER_BIN
}

/// Classify an authenticated peer UID into a permission class.
///
/// The `daemon_uid` argument is the UID the daemon itself runs as.
pub fn classify_peer(peer_uid: u32, daemon_uid: u32) -> PeerClass {
    // Check CoreAudioD (UID 202 on macOS) BEFORE daemon_uid equality so
    // `_coreaudiod` can never obtain `PeerClass::Owner` privileges even if the
    // daemon were started under UID 202.
    #[cfg(target_os = "macos")]
    if peer_uid == 202 {
        return PeerClass::CoreAudioD;
    }
    if peer_uid == daemon_uid || peer_uid == 0 {
        return PeerClass::Owner;
    }
    // verify_peer_credentials() would have rejected the connection long
    // before we reach this point for any other UID. Treat as CoreAudioD
    // (restricted read-only class) as a defense-in-depth fallback.
    let _ = peer_uid;
    PeerClass::CoreAudioD
}

/// Classify verified peer credentials (UID + optional PID / executable name).
///
/// External plugin workers are classified as `PeerClass::UntrustedWorker`
/// regardless of UID (even when running under `daemon_uid` or root).
pub fn classify_peer_credentials(creds: &PeerCredentials, daemon_uid: u32) -> PeerClass {
    if creds
        .executable_name
        .as_deref()
        .is_some_and(is_external_plugin_worker_name)
    {
        return PeerClass::UntrustedWorker;
    }
    classify_peer(creds.uid, daemon_uid)
}

/// Whether a peer of the given class may invoke the named command.
///
/// `command_name` matches the `#[serde(rename = "...")]` tag from the
/// `Command` enum in `sotf_daemon.rs`. Unknown commands are rejected by
/// default for non-Owner classes (deny-by-default).
pub fn peer_allows_command(class: PeerClass, command_name: &str) -> bool {
    match class {
        PeerClass::Owner => true,
        PeerClass::UntrustedWorker => false,
        PeerClass::CoreAudioD => matches!(
            command_name,
            // HAL needs to query driver / encryption state so it can
            // attach the shared-memory cipher. Everything else (loading
            // plugins, choosing devices, shutting the daemon down) is
            // out of scope for the audio driver process.
            "driver_status"
                | "hal_status"
                | "get_driver_config"
                | "get_hal_config"
                | "encryption_status"
                | "get_snapshot"
                | "snapshot"
                | "status"
        ),
    }
}
