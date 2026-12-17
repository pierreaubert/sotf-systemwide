use super::consts::OUTPUT_DEVICE_ENV;
use super::misc::is_safe_output_device_name;
use crate::cpal_capture::CAPTURE_DEVICE_ENV;
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const STATE_PATH_ENV: &str = "SOTF_SYSTEMWIDE_STATE_PATH";
const STATE_VERSION: u32 = 1;
const MAX_STATE_FILE_BYTES: u64 = 16 * 1024;
static NEXT_STATE_TEMP_ID: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Default, Deserialize, Serialize)]
struct PersistedSystemwideState {
    version: u32,
    #[serde(default)]
    output_device: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    capture_device: Option<String>,
}

pub(super) fn configured_output_device() -> Option<String> {
    let environment_value = std::env::var(OUTPUT_DEVICE_ENV).ok();
    let state_path = systemwide_state_path();
    configured_output_device_from_sources(environment_value.as_deref(), state_path.as_deref())
}

pub(crate) fn configured_capture_device() -> Option<String> {
    let environment_value = std::env::var(CAPTURE_DEVICE_ENV).ok();
    let state_path = systemwide_state_path();
    configured_capture_device_from_sources(environment_value.as_deref(), state_path.as_deref())
}

fn configured_capture_device_from_sources(
    environment_value: Option<&str>,
    state_path: Option<&Path>,
) -> Option<String> {
    configured_device_from_value(environment_value)
        .or_else(|| state_path.and_then(load_capture_device_from_path))
}

fn configured_output_device_from_sources(
    environment_value: Option<&str>,
    state_path: Option<&Path>,
) -> Option<String> {
    configured_output_device_from_value(environment_value)
        .or_else(|| state_path.and_then(load_output_device_from_path))
        .filter(|device| {
            let safe = is_safe_output_device_name(device);
            if !safe {
                log::warn!(
                    "Ignoring persisted or environment-selected virtual output device '{}'",
                    device
                );
            }
            safe
        })
}

fn configured_device_from_value(value: Option<&str>) -> Option<String> {
    value
        .map(|device| device.trim().to_string())
        .filter(|device| !device.is_empty())
}

pub(super) fn configured_output_device_from_value(value: Option<&str>) -> Option<String> {
    configured_device_from_value(value)
}

pub(super) fn persist_output_device(device: &str) -> std::io::Result<()> {
    let path = systemwide_state_path().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "cannot determine the per-user Systemwide state directory",
        )
    })?;
    persist_output_device_to_path(&path, device)
}

pub(super) fn persist_capture_device(device: Option<&str>) -> std::io::Result<()> {
    let path = systemwide_state_path().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "cannot determine the per-user Systemwide state directory",
        )
    })?;
    persist_capture_device_to_path(&path, device)
}

/// Directory holding the Systemwide state files, shared by the device-name
/// state and the output-profile store.
pub(super) fn systemwide_state_dir() -> Option<PathBuf> {
    systemwide_state_path().and_then(|path| {
        path.parent()
            .map(Path::to_path_buf)
            .filter(|dir| !dir.as_os_str().is_empty())
    })
}

#[cfg(test)]
fn systemwide_state_path() -> Option<PathBuf> {
    std::env::var_os(STATE_PATH_ENV)
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
}

#[cfg(not(test))]
fn systemwide_state_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(STATE_PATH_ENV).filter(|path| !path.is_empty()) {
        return Some(PathBuf::from(path));
    }

    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME").map(|home| {
            PathBuf::from(home)
                .join("Library/Application Support/org.spinorama.sotf")
                .join("systemwide-state.json")
        })
    }

    #[cfg(target_os = "windows")]
    {
        std::env::var_os("LOCALAPPDATA")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("APPDATA")
                    .filter(|value| !value.is_empty())
                    .map(PathBuf::from)
            })
            .or_else(|| {
                std::env::var_os("USERPROFILE")
                    .filter(|value| !value.is_empty())
                    .map(|home| PathBuf::from(home).join("AppData").join("Local"))
            })
            .map(|root| root.join("sotf").join("systemwide-state.json"))
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state"))
            })
            .map(|root| root.join("sotf/systemwide-state.json"))
    }
}

fn load_state_from_path(path: &Path) -> Option<PersistedSystemwideState> {
    #[cfg(windows)]
    if crate::ipc_transport::verify_windows_owned_regular_file(path).is_err() {
        return None;
    }

    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW);
    }
    let file = options.open(path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > MAX_STATE_FILE_BYTES {
        return None;
    }

    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(MAX_STATE_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_STATE_FILE_BYTES {
        return None;
    }
    let state: PersistedSystemwideState = serde_json::from_slice(&bytes).ok()?;
    if state.version != STATE_VERSION {
        return None;
    }
    Some(state)
}

fn load_output_device_from_path(path: &Path) -> Option<String> {
    let state = load_state_from_path(path)?;
    configured_output_device_from_value(Some(&state.output_device))
}

fn load_capture_device_from_path(path: &Path) -> Option<String> {
    let state = load_state_from_path(path)?;
    configured_device_from_value(state.capture_device.as_deref())
}

fn persist_state_to_path(path: &Path, state: &PersistedSystemwideState) -> std::io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Systemwide state path has no parent directory",
        )
    })?;
    std::fs::create_dir_all(parent)?;

    let bytes = serde_json::to_vec_pretty(state)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    let temp_path = parent.join(format!(
        ".systemwide-state-{}-{}.tmp",
        std::process::id(),
        NEXT_STATE_TEMP_ID.fetch_add(1, Ordering::Relaxed)
    ));

    let mut options = std::fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let result = (|| {
        let mut file = options.open(&temp_path)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        // Close the file handle before rename: Windows refuses renaming an
        // open handle over an existing destination (ERROR_SHARING_VIOLATION).
        drop(file);
        std::fs::rename(&temp_path, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp_path);
    }
    result
}

fn persist_output_device_to_path(path: &Path, device: &str) -> std::io::Result<()> {
    let output_device = configured_output_device_from_value(Some(device)).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "output device name must not be empty",
        )
    })?;
    let mut state = load_state_from_path(path).unwrap_or_else(|| PersistedSystemwideState {
        version: STATE_VERSION,
        output_device: String::new(),
        capture_device: None,
    });
    state.version = STATE_VERSION;
    state.output_device = output_device;
    persist_state_to_path(path, &state)
}

fn persist_capture_device_to_path(path: &Path, device: Option<&str>) -> std::io::Result<()> {
    let capture_device = configured_device_from_value(device);
    let mut state = load_state_from_path(path).unwrap_or_else(|| PersistedSystemwideState {
        version: STATE_VERSION,
        output_device: String::new(),
        capture_device: None,
    });
    state.version = STATE_VERSION;
    state.capture_device = capture_device;
    persist_state_to_path(path, &state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persisted_output_device_round_trips() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("systemwide-state.json");

        persist_output_device_to_path(&path, " EVO8 ").unwrap();

        assert_eq!(load_output_device_from_path(&path).as_deref(), Some("EVO8"));
    }

    #[test]
    fn persisted_capture_and_output_devices_preserve_each_other() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("systemwide-state.json");

        persist_output_device_to_path(&path, "EVO8").unwrap();
        persist_capture_device_to_path(&path, Some(" CABLE Output (VB-Audio Virtual Cable) "))
            .unwrap();

        assert_eq!(load_output_device_from_path(&path).as_deref(), Some("EVO8"));
        assert_eq!(
            load_capture_device_from_path(&path).as_deref(),
            Some("CABLE Output (VB-Audio Virtual Cable)")
        );

        // Updating output preserves capture; clearing capture preserves output.
        persist_output_device_to_path(&path, "Headphones").unwrap();
        assert_eq!(
            load_capture_device_from_path(&path).as_deref(),
            Some("CABLE Output (VB-Audio Virtual Cable)")
        );
        persist_capture_device_to_path(&path, None).unwrap();
        assert_eq!(
            load_output_device_from_path(&path).as_deref(),
            Some("Headphones")
        );
        assert_eq!(load_capture_device_from_path(&path), None);
    }

    #[test]
    fn cold_start_uses_persisted_output_unless_environment_overrides_it() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("systemwide-state.json");
        persist_output_device_to_path(&path, "EVO8").unwrap();

        assert_eq!(
            configured_output_device_from_sources(None, Some(&path)).as_deref(),
            Some("EVO8")
        );
        assert_eq!(
            configured_output_device_from_sources(Some("Built-in Output"), Some(&path)).as_deref(),
            Some("Built-in Output")
        );
    }

    #[test]
    fn cold_start_uses_persisted_capture_unless_environment_overrides_it() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("systemwide-state.json");
        persist_capture_device_to_path(&path, Some("CABLE Output")).unwrap();

        assert_eq!(
            configured_capture_device_from_sources(None, Some(&path)).as_deref(),
            Some("CABLE Output")
        );
        assert_eq!(
            configured_capture_device_from_sources(Some("Override Cable"), Some(&path)).as_deref(),
            Some("Override Cable")
        );
    }

    #[test]
    fn persisted_output_device_rejects_corrupt_or_oversized_state() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("systemwide-state.json");
        std::fs::write(&path, b"not-json").unwrap();
        assert_eq!(load_output_device_from_path(&path), None);

        std::fs::write(&path, vec![b'x'; MAX_STATE_FILE_BYTES as usize + 1]).unwrap();
        assert_eq!(load_output_device_from_path(&path), None);
    }
}
