use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Largest local audio artifact accepted by the daemon load command.
///
/// A generous fixed ceiling keeps parser and decoder work bounded without
/// constraining normal lossless albums or long measurement captures.
pub(crate) const MAX_USER_AUDIO_FILE_BYTES: u64 = 64 * 1024 * 1024 * 1024;

/// Validate and canonicalize a user-supplied audio path before handing it to
/// the engine.
///
/// IPC is restricted to the owner UID, and the load command intentionally
/// accepts only absolute, same-owner regular files in the daemon's local
/// filesystem namespace. The engine opens the returned canonical path, so
/// intermediate symlink aliases are resolved once and final-component
/// symlinks, devices, directories, empty files, and oversized artifacts are
/// rejected. A same-UID process can still replace its own file after
/// validation; that is the documented trust boundary rather than a filesystem
/// sandbox.
pub(crate) fn validate_user_load_path(path: &Path) -> std::io::Result<PathBuf> {
    if path.as_os_str().is_empty() || path.as_os_str().to_string_lossy().contains('\0') {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "audio path must be non-empty and contain no NUL bytes",
        ));
    }
    if !path.is_absolute() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "audio path must be absolute",
        ));
    }

    let metadata = std::fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("audio path {} is not a regular file", path.display()),
        ));
    }
    if metadata.len() == 0 || metadata.len() > MAX_USER_AUDIO_FILE_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "audio path {} has unsupported size {} bytes (allowed: 1..={MAX_USER_AUDIO_FILE_BYTES})",
                path.display(),
                metadata.len()
            ),
        ));
    }

    let canonical_path = std::fs::canonicalize(path)?;
    let canonical_metadata = std::fs::symlink_metadata(&canonical_path)?;
    if canonical_metadata.file_type().is_symlink() || !canonical_metadata.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "canonical audio path {} is not a regular file",
                canonical_path.display()
            ),
        ));
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;

        let current_uid = super::get::get_current_uid();
        if metadata.uid() != current_uid || canonical_metadata.uid() != current_uid {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!("audio path {} is not owned by this user", path.display()),
            ));
        }
        if metadata.dev() != canonical_metadata.dev() || metadata.ino() != canonical_metadata.ino()
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!("audio path {} changed during validation", path.display()),
            ));
        }
    }

    #[cfg(windows)]
    {
        crate::ipc_transport::verify_windows_owned_regular_file(path)?;
        crate::ipc_transport::verify_windows_owned_regular_file(&canonical_path)?;
    }

    Ok(canonical_path)
}

pub(super) fn non_empty_path(value: Option<OsString>) -> Option<PathBuf> {
    value
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
}

#[cfg_attr(all(not(unix), not(test)), allow(dead_code))]
fn is_shared_tmp_dir(path: &Path) -> bool {
    matches!(
        path.to_str(),
        Some("/tmp" | "/tmp/" | "/private/tmp" | "/private/tmp/")
    )
}

#[cfg_attr(all(not(unix), not(test)), allow(dead_code))]
pub(super) fn secure_socket_path_from_env_for_platform(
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
        // Linux: $XDG_RUNTIME_DIR (/run/user/<uid>) is per-user 0700 and must
        // take precedence over $TMPDIR, which is frequently `/tmp`.
        if let Some(xdg) = non_empty_path(xdg_runtime_dir)
            && !is_shared_tmp_dir(&xdg)
        {
            return xdg.join("sotf-daemon.sock");
        }
        if let Some(tmpdir) = non_empty_path(tmpdir) {
            return tmpdir.join(format!("sotf-{uid}")).join("daemon.sock");
        }
    } else {
        // macOS: $TMPDIR is per-user (/var/folders/...), unless overridden to
        // `/tmp` where we must still isolate into a per-UID 0700 subdirectory.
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

    // Fallback: use UID in path
    PathBuf::from(format!("/tmp/sotf-{}/daemon.sock", uid))
}

#[cfg_attr(all(not(unix), not(test)), allow(dead_code))]
pub(super) fn secure_socket_path_from_env(
    socket_override: Option<OsString>,
    runtime_dir: Option<OsString>,
    tmpdir: Option<OsString>,
    xdg_runtime_dir: Option<OsString>,
    uid: u32,
) -> PathBuf {
    secure_socket_path_from_env_for_platform(
        socket_override,
        runtime_dir,
        tmpdir,
        xdg_runtime_dir,
        uid,
        !cfg!(target_os = "macos"),
    )
}

pub(super) fn daemon_session_key_path_from_env(
    path_override: Option<OsString>,
    runtime_dir: Option<OsString>,
    home: Option<OsString>,
) -> PathBuf {
    if let Some(path) = non_empty_path(path_override) {
        return path;
    }
    if let Some(path) = non_empty_path(runtime_dir) {
        return path.join("daemon-session.key");
    }

    non_empty_path(home)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join(".config/sotf/session.key")
}

pub(super) fn hal_session_key_path_from_env(
    path_override: Option<OsString>,
    runtime_dir: Option<OsString>,
    uid: u32,
) -> PathBuf {
    if let Some(path) = non_empty_path(path_override) {
        return path;
    }
    if let Some(path) = non_empty_path(runtime_dir) {
        return path.join("session.key");
    }

    PathBuf::from(format!("/tmp/sotf-{uid}/session.key"))
}

/// Ensure the socket directory exists with secure permissions
pub fn ensure_secure_socket_dir(socket_path: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    if crate::ipc_transport::is_windows_pipe_path(socket_path) {
        return Ok(());
    }

    let Some(parent) = socket_path.parent() else {
        return Ok(());
    };

    #[cfg(windows)]
    let _directory = crate::ipc_transport::secure_windows_runtime_directory(parent)?;

    #[cfg(not(windows))]
    if !parent.exists() {
        std::fs::create_dir_all(parent)?;
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        let metadata = std::fs::symlink_metadata(parent)?;
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!("socket parent {} is not a directory", parent.display()),
            ));
        }

        let mode = metadata.permissions().mode();
        // The explicitly opted-in legacy socket (`/tmp/autoeq_audio.sock`) is
        // the ONLY path permitted directly inside a world-writable sticky
        // directory. Reject any other socket directly inside `/tmp` so a
        // misconfigured $TMPDIR cannot silently drop isolation.
        let is_shared_sticky_dir = metadata.uid() == 0 && mode & 0o1000 != 0 && mode & 0o002 != 0;
        if is_shared_sticky_dir {
            let legacy_allowed = std::env::var_os("SOTF_LEGACY_SOCKET").is_some()
                && socket_path == Path::new("/tmp/autoeq_audio.sock");
            if legacy_allowed {
                return Ok(());
            }
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!(
                    "refusing to place {} directly in shared sticky directory {}; use a per-user 0700 directory",
                    socket_path.display(),
                    parent.display()
                ),
            ));
        }

        if metadata.uid() != super::get::current_uid() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!(
                    "socket parent {} is not owned by this user",
                    parent.display()
                ),
            ));
        }

        // Harden pre-existing runtime directories as well as directories we
        // create. This closes the gap where a user-provided runtime directory
        // remained group/world accessible after daemon startup.
        if mode & 0o077 != 0 {
            std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700)).map_err(
                |error| {
                    std::io::Error::new(
                        error.kind(),
                        format!(
                            "failed to harden socket parent {}: {error}",
                            parent.display()
                        ),
                    )
                },
            )?;
        }
    }

    Ok(())
}
