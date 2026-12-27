#[cfg(unix)]
use super::misc::secure_socket_path_from_env;
use super::misc::{daemon_session_key_path_from_env, hal_session_key_path_from_env};
use std::path::PathBuf;

/// Get the secure socket path for this user
///
/// On macOS, $TMPDIR is per-user and already secured.
/// On Linux, $XDG_RUNTIME_DIR provides similar isolation.
/// Fallback uses UID in the path.
///
/// On Windows this names the loopback port file instead of a socket; see
/// `ipc_transport::windows_socket_path_from_env`.
#[cfg(unix)]
pub fn get_secure_socket_path() -> PathBuf {
    secure_socket_path_from_env(
        std::env::var_os("SOTF_DAEMON_SOCKET_PATH"),
        std::env::var_os("SOTF_SYSTEMWIDE_RUNTIME_DIR"),
        std::env::var_os("TMPDIR"),
        std::env::var_os("XDG_RUNTIME_DIR"),
        get_current_uid(),
    )
}

/// Get the Windows per-user IPC path (loopback port-file location).
///
/// Priority: explicit `SOTF_DAEMON_SOCKET_PATH`, then
/// `SOTF_SYSTEMWIDE_RUNTIME_DIR`, then `%LOCALAPPDATA%\sotf\daemon.sock`.
#[cfg(windows)]
pub fn get_secure_socket_path() -> PathBuf {
    crate::ipc_transport::windows_socket_path_from_env(
        std::env::var_os("SOTF_DAEMON_SOCKET_PATH"),
        std::env::var_os("SOTF_SYSTEMWIDE_RUNTIME_DIR"),
        std::env::var_os("LOCALAPPDATA"),
    )
}

/// Get current user ID
pub(super) fn get_current_uid() -> u32 {
    #[cfg(unix)]
    {
        // SAFETY: getuid() is always safe to call
        unsafe { libc::getuid() }
    }
    #[cfg(not(unix))]
    {
        0
    }
}

/// Get peer UID and PID from socket file descriptor (macOS).
#[cfg(target_os = "macos")]
pub(super) fn get_peer_uid_and_pid(
    fd: std::os::unix::io::RawFd,
) -> Result<(u32, Option<u32>), String> {
    let mut uid: libc::uid_t = 0;
    let mut gid: libc::gid_t = 0;

    // SAFETY: getpeereid is safe when passed a valid socket fd
    let result = unsafe { libc::getpeereid(fd, &mut uid, &mut gid) };

    if result != 0 {
        return Err(format!(
            "getpeereid failed: {}",
            std::io::Error::last_os_error()
        ));
    }

    let mut pid: libc::pid_t = 0;
    let mut pid_len = std::mem::size_of::<libc::pid_t>() as libc::socklen_t;
    // SAFETY: getsockopt(SOL_LOCAL, LOCAL_PEERPID) writes a pid_t into `pid`.
    let pid_res = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_LOCAL,
            libc::LOCAL_PEERPID,
            &mut pid as *mut libc::pid_t as *mut libc::c_void,
            &mut pid_len,
        )
    };
    let peer_pid = if pid_res == 0 && pid > 0 {
        Some(pid as u32)
    } else {
        None
    };

    Ok((uid, peer_pid))
}

#[cfg(target_os = "linux")]
pub(super) fn get_peer_uid_and_pid(
    fd: std::os::unix::io::RawFd,
) -> Result<(u32, Option<u32>), String> {
    use std::mem::MaybeUninit;

    let mut cred = MaybeUninit::<libc::ucred>::uninit();
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;

    // SAFETY: getsockopt is safe with correct parameters
    let result = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            cred.as_mut_ptr() as *mut libc::c_void,
            &mut len,
        )
    };

    if result != 0 {
        return Err(format!(
            "getsockopt SO_PEERCRED failed: {}",
            std::io::Error::last_os_error()
        ));
    }

    // SAFETY: getsockopt succeeded, cred is initialized
    let cred = unsafe { cred.assume_init() };
    let peer_pid = if cred.pid > 0 {
        Some(cred.pid as u32)
    } else {
        None
    };
    Ok((cred.uid, peer_pid))
}

/// Resolve the connecting peer's executable basename from its PID (Linux).
///
/// Uses `/proc/<pid>/exe` exclusively so a peer cannot spoof its identity via
/// user-writable `/proc/<pid>/comm`.
#[cfg(target_os = "linux")]
pub fn resolve_peer_executable_name(pid: u32) -> Option<String> {
    let exe_path = std::fs::read_link(format!("/proc/{pid}/exe")).ok()?;
    let name = exe_path.file_name()?;
    let text = name.to_string_lossy().into_owned();
    (!text.is_empty()).then_some(text)
}

/// Read the Linux peer task name from `/proc/<pid>/comm`.
///
/// Strictly for additional deny-only worker checks; never use this value to
/// authorize a peer.
#[cfg(target_os = "linux")]
pub(super) fn read_linux_peer_comm(pid: u32) -> Option<String> {
    std::fs::read_to_string(format!("/proc/{pid}/comm"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Resolve the connecting peer's executable basename from its PID (macOS).
#[cfg(target_os = "macos")]
pub fn resolve_peer_executable_name(pid: u32) -> Option<String> {
    // PROC_PIDPATHINFO_MAXSIZE is 4 * MAXPATHLEN = 4096 bytes on Darwin.
    const PROC_PIDPATHINFO_MAXSIZE: usize = 4096;
    unsafe extern "C" {
        fn proc_pidpath(
            pid: libc::c_int,
            buffer: *mut libc::c_void,
            buffersize: u32,
        ) -> libc::c_int;
    }

    let pid = i32::try_from(pid).ok()?;
    if pid <= 0 {
        return None;
    }

    let mut buf = vec![0u8; PROC_PIDPATHINFO_MAXSIZE];
    // SAFETY: `buf` is valid writable memory of length `PROC_PIDPATHINFO_MAXSIZE`.
    let len = unsafe {
        proc_pidpath(
            pid,
            buf.as_mut_ptr() as *mut libc::c_void,
            buf.len() as u32,
        )
    };
    if len <= 0 || (len as usize) > buf.len() {
        return None;
    }
    let slice = &buf[..len as usize];
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    let raw = String::from_utf8_lossy(&slice[..end]);
    std::path::Path::new(raw.as_ref())
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
}

/// Daemon-private key path. Lab runtime overrides keep this out of the real
/// user configuration directory.
#[cfg_attr(not(all(target_os = "macos", feature = "hal")), allow(dead_code))]
pub(crate) fn get_key_path() -> PathBuf {
    daemon_session_key_path_from_env(
        std::env::var_os("SOTF_DAEMON_SESSION_KEY_PATH"),
        std::env::var_os("SOTF_SYSTEMWIDE_RUNTIME_DIR"),
        std::env::var_os("HOME"),
    )
}

/// HAL-readable copy of the session key.
pub(crate) fn get_hal_key_path() -> PathBuf {
    hal_session_key_path_from_env(
        std::env::var_os("SOTF_HAL_SESSION_KEY_PATH"),
        std::env::var_os("SOTF_SYSTEMWIDE_RUNTIME_DIR"),
        get_current_uid(),
    )
}

/// Return the current daemon UID. Pub wrapper around the internal helper
/// so the binary entrypoint can build a `classify_peer` argument without
/// duplicating the libc call.
pub fn current_uid() -> u32 {
    get_current_uid()
}

#[cfg(all(target_os = "macos", feature = "hal"))]
pub(super) mod encryption_impl {
    use super::super::*;
    use super::*;
    use driver_hal::{AudioCipher, compute_fingerprint, fingerprint_to_hex, try_generate_key};
    use std::fs::{self, File, OpenOptions};
    use std::io::{self, Read, Write};
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_KEY_TEMP_ID: AtomicU64 = AtomicU64::new(0);

    fn ensure_owned_secure_dir(path: &Path) -> io::Result<()> {
        ensure_owned_secure_dir_for_uid(path, get_current_uid())
    }

    /// Validate ownership separately from the process UID so the security
    /// tests can exercise the first-boot foreign-owner failure without
    /// requiring root to chown a fixture.
    pub(crate) fn ensure_owned_secure_dir_for_uid(
        path: &Path,
        expected_uid: u32,
    ) -> io::Result<()> {
        if path.exists() {
            let metadata = fs::symlink_metadata(path)?;
            if metadata.file_type().is_symlink() || !metadata.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("runtime path {} is not a directory", path.display()),
                ));
            }
            if metadata.uid() != expected_uid {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!(
                        "runtime directory {} is owned by another user",
                        path.display()
                    ),
                ));
            }
        } else {
            fs::create_dir_all(path)?;
        }
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    pub(in super::super) fn coreaudiod_acl_targets(
        key_path: &Path,
    ) -> Vec<(PathBuf, &'static str)> {
        let mut targets = Vec::new();
        if let Some(parent) = key_path.parent() {
            targets.push((parent.to_path_buf(), "_coreaudiod allow search,readattr"));
        }
        targets.push((key_path.to_path_buf(), "_coreaudiod allow read,readattr"));
        targets
    }

    #[cfg(target_os = "macos")]
    fn grant_coreaudiod_key_access(key_path: &Path) -> io::Result<()> {
        // Without this grant the sandboxed HAL process cannot read the
        // session key and encrypted audio degrades silently into silence.
        // Fail loudly so startup reports the broken transport instead.
        for (path, acl) in coreaudiod_acl_targets(key_path) {
            let status = Command::new("/bin/chmod")
                .arg("+a")
                .arg(acl)
                .arg(&path)
                .status()
                .map_err(|error| {
                    io::Error::new(
                        error.kind(),
                        format!(
                            "failed to grant _coreaudiod key access on {}: {error}",
                            path.display()
                        ),
                    )
                })?;
            if status.success() {
                log::debug!("Granted _coreaudiod key access on {}", path.display());
            } else {
                return Err(io::Error::other(format!(
                    "failed to grant _coreaudiod key access on {}: chmod exited with {status}",
                    path.display()
                )));
            }
        }
        Ok(())
    }

    #[cfg(not(target_os = "macos"))]
    fn grant_coreaudiod_key_access(_key_path: &Path) -> io::Result<()> {
        Ok(())
    }

    /// Encryption key manager for shared memory audio encryption
    #[allow(dead_code)]
    pub struct KeyManager {
        key: [u8; 32],
        fingerprint: [u8; 8],
        cipher: Option<AudioCipher>,
        enabled: bool,
    }

    impl KeyManager {
        #[cfg(test)]
        pub(crate) fn for_test() -> Self {
            let key = [0x53; 32];
            Self {
                key,
                fingerprint: compute_fingerprint(&key),
                cipher: Some(AudioCipher::new(&key)),
                // Encryption starts disabled; the user opts in via
                // set_encryption once the HAL transport is up.
                enabled: false,
            }
        }

        pub fn new() -> io::Result<Self> {
            let key_path = get_key_path();
            let key = if key_path.exists() {
                Self::load_key_from_file(&key_path)?
            } else {
                Self::create_new_key(&key_path)?
            };
            // An all-zero key is the missing-key sentinel, never a usable
            // session key. Reject it here so both the loaded-file and
            // generated-key paths fail closed instead of encrypting (or
            // publishing a fingerprint) for a known key.
            if key.iter().all(|byte| *byte == 0) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "encryption session key at {} is all zeros; refusing to use it",
                        key_path.display()
                    ),
                ));
            }
            // Only the HAL-readable copy gets the _coreaudiod ACL; keep the
            // daemon-private ~/.config/sotf/session.key owner-only.
            Self::publish_hal_key_copy(&key)?;

            let fingerprint = compute_fingerprint(&key);
            let cipher = Some(AudioCipher::new(&key));

            Ok(Self {
                key,
                fingerprint,
                cipher,
                // Enable AEAD transport encryption by default on macOS HAL builds.
                enabled: true,
            })
        }

        fn load_key_from_file(path: &std::path::Path) -> io::Result<[u8; 32]> {
            let mut file = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
                .open(path)?;
            let metadata = file.metadata()?;
            if !metadata.file_type().is_file()
                || metadata.uid() != get_current_uid()
                || metadata.permissions().mode() & 0o077 != 0
            {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!(
                        "encryption key {} must be an owner-only regular file",
                        path.display()
                    ),
                ));
            }
            let mut key = [0u8; 32];
            file.read_exact(&mut key)?;
            log::debug!("Loaded existing daemon encryption key");
            Ok(key)
        }

        pub(crate) fn publish_key_atomically(path: &Path, key: &[u8; 32]) -> io::Result<()> {
            let Some(parent) = path.parent() else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "encryption key path has no parent directory",
                ));
            };
            ensure_owned_secure_dir(parent)?;
            let file_name = path.file_name().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "encryption key path has no file name",
                )
            })?;
            let temp_path = parent.join(format!(
                ".{}.tmp-{}-{}",
                file_name.to_string_lossy(),
                std::process::id(),
                NEXT_KEY_TEMP_ID.fetch_add(1, Ordering::Relaxed)
            ));

            let result = (|| {
                let mut file = OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .mode(0o600)
                    .open(&temp_path)?;
                file.write_all(key)?;
                file.sync_all()?;
                fs::set_permissions(&temp_path, fs::Permissions::from_mode(0o600))?;
                fs::rename(&temp_path, path)?;

                let metadata = fs::symlink_metadata(path)?;
                if metadata.file_type().is_symlink()
                    || !metadata.is_file()
                    || metadata.uid() != get_current_uid()
                    || metadata.permissions().mode() & 0o777 != 0o600
                {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "published encryption key failed ownership/type/mode validation",
                    ));
                }
                File::open(parent)?.sync_all()?;
                Ok(())
            })();
            let _ = fs::remove_file(&temp_path);
            result
        }

        fn create_new_key(path: &std::path::Path) -> io::Result<[u8; 32]> {
            let key = try_generate_key()?;
            Self::publish_key_atomically(path, &key)?;
            log::debug!("Created new daemon encryption key");
            Ok(key)
        }

        fn publish_hal_key_copy(key: &[u8; 32]) -> io::Result<()> {
            let path = get_hal_key_path();
            Self::publish_key_atomically(&path, key)?;
            grant_coreaudiod_key_access(&path)?;
            log::debug!("Published HAL-readable encryption key copy");
            Ok(())
        }

        pub fn force_rotate(&mut self) -> io::Result<()> {
            let key_path = get_key_path();
            log::info!("Force rotating encryption key...");

            let key = Self::create_new_key(&key_path)?;
            Self::publish_hal_key_copy(&key)?;

            let fingerprint = compute_fingerprint(&key);
            let cipher = AudioCipher::new(&key);
            // Scrub previous session key before overwriting.
            for byte in &mut self.key {
                // SAFETY: `byte` is a valid, aligned mutable reference to owned memory.
                unsafe { std::ptr::write_volatile(byte, 0) };
            }
            self.key = key;
            self.fingerprint = fingerprint;
            self.cipher = Some(cipher);

            log::info!("Encryption key rotated successfully");
            log::debug!("Rotated key fingerprint: {}", self.fingerprint_hex());
            Ok(())
        }

        pub fn fingerprint(&self) -> &[u8; 8] {
            &self.fingerprint
        }

        pub fn fingerprint_hex(&self) -> String {
            fingerprint_to_hex(&self.fingerprint)
        }

        pub fn is_enabled(&self) -> bool {
            self.enabled
        }

        pub fn set_enabled(&mut self, enabled: bool) {
            if enabled && self.cipher.is_none() {
                self.enabled = false;
                log::warn!("Encryption cannot be enabled because no session cipher is available");
                return;
            }
            self.enabled = enabled;
            log::info!(
                "Encryption {}",
                if enabled { "enabled" } else { "disabled" }
            );
            log::debug!("Active key fingerprint: {}", self.fingerprint_hex());
        }

        pub fn status(&self) -> EncryptionStatus {
            EncryptionStatus {
                enabled: self.enabled,
                fingerprint: self.fingerprint_hex(),
                key_path: get_hal_key_path().to_string_lossy().to_string(),
            }
        }
    }

    impl Default for KeyManager {
        fn default() -> Self {
            // Fail closed. `Default` cannot return an error, and falling
            // back to a zero key with encryption disabled would silently
            // downgrade the shared ring to plaintext. Plaintext transport
            // remains available only as an explicit choice: a caller
            // holding a valid cipher may disable encryption via
            // `set_enabled(false)`. Callers that need graceful startup
            // failure should use `KeyManager::new()` and propagate its
            // error instead of this constructor.
            Self::new().expect(
                "failed to initialize the encryption KeyManager; \
                 refusing to fall back to a zero key and plaintext transport",
            )
        }
    }
}
