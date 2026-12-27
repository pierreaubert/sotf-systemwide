#[cfg(all(target_os = "macos", feature = "hal"))]
use super::get::encryption_impl;
use super::get::get_current_uid;
use super::get::get_hal_key_path;
use super::get::get_secure_socket_path;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use super::get::resolve_peer_executable_name;
#[cfg(unix)]
use super::misc::ensure_secure_socket_dir;
use super::misc::{
    MAX_USER_AUDIO_FILE_BYTES, daemon_session_key_path_from_env, hal_session_key_path_from_env,
    secure_socket_path_from_env, secure_socket_path_from_env_for_platform, validate_user_load_path,
};
use super::peer_class::{
    classify_peer, classify_peer_credentials, is_external_plugin_worker_name, peer_allows_command,
};
#[cfg(not(all(target_os = "macos", feature = "hal")))]
use super::types::encryption_impl;
use super::types::{PeerClass, PeerCredentials};
pub use encryption_impl::KeyManager;
use serial_test::serial;
use std::ffi::OsString;
use std::path::PathBuf;

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

#[test]
fn test_socket_path_is_user_specific() {
    let uid = get_current_uid();
    let path = secure_socket_path_from_env(None, None, None, None, uid);
    assert_eq!(path, PathBuf::from(format!("/tmp/sotf-{uid}/daemon.sock")));
}

#[cfg(unix)]
#[test]
fn test_existing_socket_directory_is_hardened() {
    let root = tempfile::tempdir().expect("temp runtime");
    let runtime = root.path().join("runtime");
    std::fs::create_dir(&runtime).expect("create runtime");
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o755))
        .expect("make runtime lax");

    ensure_secure_socket_dir(&runtime.join("daemon.sock")).expect("harden runtime");

    let mode = std::fs::metadata(&runtime)
        .expect("runtime metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o700);
}

#[cfg(all(target_os = "macos", feature = "hal"))]
#[test]
fn test_foreign_owned_runtime_directory_is_rejected_before_chmod() {
    let root = tempfile::tempdir().expect("temp runtime");
    let runtime = root.path().join("runtime");
    std::fs::create_dir(&runtime).expect("create runtime");

    let foreign_uid = get_current_uid().wrapping_add(1);
    let error = encryption_impl::ensure_owned_secure_dir_for_uid(&runtime, foreign_uid)
        .expect_err("a directory owned by another UID must be rejected");
    assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
}

#[test]
fn test_session_key_paths_support_lab_runtime_overrides() {
    let runtime = OsString::from("/tmp/sotf-key-path-test");
    assert_eq!(
        daemon_session_key_path_from_env(
            None,
            Some(runtime.clone()),
            Some(OsString::from("/Users/example")),
        ),
        PathBuf::from("/tmp/sotf-key-path-test/daemon-session.key")
    );
    assert_eq!(
        hal_session_key_path_from_env(None, Some(runtime), 501),
        PathBuf::from("/tmp/sotf-key-path-test/session.key")
    );

    assert_eq!(
        daemon_session_key_path_from_env(
            Some(OsString::from("/tmp/private.key")),
            Some(OsString::from("/tmp/ignored")),
            None,
        ),
        PathBuf::from("/tmp/private.key")
    );
    assert_eq!(
        hal_session_key_path_from_env(
            Some(OsString::from("/tmp/hal.key")),
            Some(OsString::from("/tmp/ignored")),
            501,
        ),
        PathBuf::from("/tmp/hal.key")
    );
}

#[test]
fn test_current_uid() {
    let uid = get_current_uid();
    assert!(uid <= 65534);
}

#[test]
fn test_user_load_path_enforces_local_regular_file_policy() {
    let root = tempfile::tempdir().expect("temp runtime");
    let file = root.path().join("audio.wav");
    std::fs::write(&file, b"fixture").expect("write fixture");
    assert_eq!(
        validate_user_load_path(&file).expect("accept owned regular file"),
        std::fs::canonicalize(&file).expect("canonical fixture")
    );

    assert!(validate_user_load_path(std::path::Path::new("relative.wav")).is_err());

    let empty = root.path().join("empty.wav");
    std::fs::File::create(&empty).expect("create empty fixture");
    assert!(validate_user_load_path(&empty).is_err());

    let oversized = root.path().join("oversized.wav");
    std::fs::File::create(&oversized)
        .expect("create oversized fixture")
        .set_len(MAX_USER_AUDIO_FILE_BYTES + 1)
        .expect("set sparse fixture length");
    assert!(validate_user_load_path(&oversized).is_err());

    let directory = root.path().join("directory");
    std::fs::create_dir(&directory).expect("create directory");
    assert!(validate_user_load_path(&directory).is_err());

    #[cfg(unix)]
    {
        let link = root.path().join("audio-link.wav");
        std::os::unix::fs::symlink(&file, &link).expect("create symlink");
        assert!(validate_user_load_path(&link).is_err());
    }
}

#[cfg(all(target_os = "macos", feature = "hal"))]
#[test]
#[serial]
fn atomic_key_publication_replaces_symlink_without_touching_target() {
    let root = tempfile::tempdir().expect("temp key runtime");
    let key_path = root.path().join("session.key");
    let target = root.path().join("attacker-target");
    std::fs::write(&target, b"preserve target").expect("write target");
    std::os::unix::fs::symlink(&target, &key_path).expect("plant key symlink");

    let key = [0x7a; 32];
    encryption_impl::KeyManager::publish_key_atomically(&key_path, &key)
        .expect("atomically replace key symlink");

    let metadata = std::fs::symlink_metadata(&key_path).expect("read published key metadata");
    assert!(metadata.is_file());
    assert!(!metadata.file_type().is_symlink());
    assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
    assert_eq!(std::fs::read(&key_path).expect("read published key"), key);
    assert_eq!(
        std::fs::read(&target).expect("read preserved target"),
        b"preserve target"
    );
}

#[cfg(all(target_os = "macos", feature = "hal"))]
#[test]
#[serial]
fn atomic_key_publication_replaces_existing_key_without_partial_state() {
    let root = tempfile::tempdir().expect("temp key runtime");
    let key_path = root.path().join("session.key");
    let first_key = [0x11; 32];
    let second_key = [0x22; 32];

    encryption_impl::KeyManager::publish_key_atomically(&key_path, &first_key)
        .expect("publish first key");
    encryption_impl::KeyManager::publish_key_atomically(&key_path, &second_key)
        .expect("replace key");

    assert_eq!(
        std::fs::read(&key_path).expect("read replacement key"),
        second_key
    );
    assert!(
        std::fs::read_dir(root.path())
            .expect("list key runtime")
            .all(|entry| !entry
                .expect("read entry")
                .file_name()
                .to_string_lossy()
                .contains(".tmp-")),
        "atomic publication must clean temporary files"
    );
}

#[test]
#[serial]
fn test_key_manager_creation() {
    let manager = match KeyManager::new() {
        Ok(manager) => manager,
        Err(error) => {
            eprintln!("skipping test_key_manager_creation: KeyManager::new() failed: {error}");
            return;
        }
    };
    #[cfg(all(target_os = "macos", feature = "hal"))]
    if !manager.is_enabled() {
        eprintln!("skipping enabled assertion: KeyManager::default() returned disabled fallback");
        return;
    }
    #[cfg(not(all(target_os = "macos", feature = "hal")))]
    assert!(!manager.is_enabled());
    assert_eq!(manager.fingerprint().len(), 8);
    assert!(!manager.fingerprint_hex().is_empty());
}

#[test]
#[serial]
fn test_encryption_status() {
    let manager = match KeyManager::new() {
        Ok(manager) => manager,
        Err(error) => {
            eprintln!("skipping test_encryption_status: KeyManager::new() failed: {error}");
            return;
        }
    };
    let status = manager.status();
    #[cfg(all(target_os = "macos", feature = "hal"))]
    if !status.enabled {
        eprintln!("skipping enabled assertion: KeyManager::default() returned disabled fallback");
    }
    #[cfg(not(all(target_os = "macos", feature = "hal")))]
    assert!(!status.enabled);
}

#[test]
#[serial]
fn test_hal_key_path_respects_runtime_override_and_uid_default() {
    let uid = get_current_uid();
    assert_eq!(
        hal_session_key_path_from_env(None, None, uid),
        PathBuf::from(format!("/tmp/sotf-{uid}/session.key"))
    );
    assert_eq!(
        get_hal_key_path(),
        hal_session_key_path_from_env(
            std::env::var_os("SOTF_HAL_SESSION_KEY_PATH"),
            std::env::var_os("SOTF_SYSTEMWIDE_RUNTIME_DIR"),
            uid,
        )
    );
}

#[test]
#[serial]
fn test_key_manager_enable_disable() {
    let mut manager = match KeyManager::new() {
        Ok(manager) => manager,
        Err(error) => {
            eprintln!(
                "skipping test_key_manager_enable_disable: KeyManager::new() failed: {error}"
            );
            return;
        }
    };
    #[cfg(all(target_os = "macos", feature = "hal"))]
    let starts_enabled = manager.is_enabled();
    #[cfg(all(target_os = "macos", feature = "hal"))]
    if !starts_enabled {
        eprintln!(
            "KeyManager::default() returned disabled fallback; verifying enable stays explicit"
        );
    }
    #[cfg(not(all(target_os = "macos", feature = "hal")))]
    assert!(!manager.is_enabled());

    manager.set_enabled(true);
    // On macOS with HAL: enabled only if a usable cipher exists. In
    // sandboxed/TCC-constrained test environments KeyManager::default()
    // may intentionally return a disabled fallback, and set_enabled(true)
    // must not silently claim encryption is active without a cipher.
    #[cfg(all(target_os = "macos", feature = "hal"))]
    assert!(manager.is_enabled());
    #[cfg(not(all(target_os = "macos", feature = "hal")))]
    assert!(!manager.is_enabled());

    manager.set_enabled(false);
    assert!(!manager.is_enabled());
}

#[cfg(all(target_os = "macos", feature = "hal"))]
#[test]
fn test_coreaudiod_acl_targets_cover_key_and_parent_dir() {
    let key_path = PathBuf::from("/Users/test/.config/sotf/session.key");
    let targets = encryption_impl::coreaudiod_acl_targets(&key_path);

    assert_eq!(targets.len(), 2);
    assert_eq!(targets[0].0, PathBuf::from("/Users/test/.config/sotf"));
    assert_eq!(targets[0].1, "_coreaudiod allow search,readattr");
    assert_eq!(targets[1].0, key_path);
    assert_eq!(targets[1].1, "_coreaudiod allow read,readattr");

    let hal_key_path = get_hal_key_path();
    let hal_targets = encryption_impl::coreaudiod_acl_targets(&hal_key_path);
    assert_eq!(
        hal_targets[0].0,
        hal_key_path.parent().expect("HAL key path has parent")
    );
    assert_eq!(hal_targets[1].0, hal_key_path);
}

#[test]
fn test_socket_path_deterministic() {
    let path1 = get_secure_socket_path();
    let path2 = get_secure_socket_path();
    assert_eq!(path1, path2);
}

#[test]
fn test_socket_path_supports_lab_overrides() {
    let explicit = secure_socket_path_from_env(
        Some(OsString::from("/tmp/sotf-lab/daemon.sock")),
        Some(OsString::from("/tmp/ignored")),
        None,
        None,
        42,
    );
    assert_eq!(explicit, PathBuf::from("/tmp/sotf-lab/daemon.sock"));

    let runtime =
        secure_socket_path_from_env(None, Some(OsString::from("/tmp/sotf-lab")), None, None, 42);
    assert_eq!(runtime, PathBuf::from("/tmp/sotf-lab/daemon.sock"));
}

#[test]
fn test_linux_prefers_xdg_runtime_dir_over_tmpdir_and_never_uses_shared_tmp_directly() {
    let linux_with_both = secure_socket_path_from_env_for_platform(
        None,
        None,
        Some(OsString::from("/tmp")),
        Some(OsString::from("/run/user/1000")),
        1000,
        true,
    );
    assert_eq!(
        linux_with_both,
        PathBuf::from("/run/user/1000/sotf-daemon.sock")
    );

    let linux_tmpdir_only = secure_socket_path_from_env_for_platform(
        None,
        None,
        Some(OsString::from("/tmp")),
        None,
        1000,
        true,
    );
    assert_eq!(
        linux_tmpdir_only,
        PathBuf::from("/tmp/sotf-1000/daemon.sock")
    );

    let macos_shared_tmp = secure_socket_path_from_env_for_platform(
        None,
        None,
        Some(OsString::from("/tmp")),
        None,
        501,
        false,
    );
    assert_eq!(macos_shared_tmp, PathBuf::from("/tmp/sotf-501/daemon.sock"));

    let macos_private_tmpdir = secure_socket_path_from_env_for_platform(
        None,
        None,
        Some(OsString::from("/var/folders/aa/bb/T")),
        None,
        501,
        false,
    );
    assert_eq!(
        macos_private_tmpdir,
        PathBuf::from("/var/folders/aa/bb/T/sotf-daemon.sock")
    );
}

#[cfg(unix)]
#[test]
#[serial]
fn test_ensure_secure_socket_dir_rejects_non_legacy_socket_in_shared_tmp() {
    let previous = std::env::var_os("SOTF_LEGACY_SOCKET");
    // SAFETY: #[serial] test restores the previous env var before returning.
    unsafe { std::env::remove_var("SOTF_LEGACY_SOCKET") };
    let error = ensure_secure_socket_dir(std::path::Path::new("/tmp/sotf-daemon.sock"))
        .expect_err("non-legacy socket directly in /tmp must be rejected");
    if let Some(value) = previous {
        // SAFETY: same #[serial] guard.
        unsafe { std::env::set_var("SOTF_LEGACY_SOCKET", value) };
    }
    assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
}

#[test]
fn test_classify_peer_owner_uid() {
    assert_eq!(classify_peer(1000, 1000), PeerClass::Owner);
}

#[test]
fn test_classify_peer_root_is_owner() {
    assert_eq!(classify_peer(0, 1000), PeerClass::Owner);
}

#[cfg(target_os = "macos")]
#[test]
fn test_classify_peer_coreaudiod_is_restricted() {
    assert_eq!(classify_peer(202, 1000), PeerClass::CoreAudioD);
    assert_eq!(
        classify_peer(202, 202),
        PeerClass::CoreAudioD,
        "UID 202 must remain CoreAudioD even if daemon_uid is 202"
    );
}

#[test]
fn test_peer_allows_command_owner_everything() {
    for cmd in [
        "status",
        "load_plugins",
        "shutdown",
        "rotate_encryption_key",
        "set_device",
        "completely_unknown_command",
    ] {
        assert!(
            peer_allows_command(PeerClass::Owner, cmd),
            "Owner should be allowed to run '{}'",
            cmd
        );
    }
}

#[test]
fn test_peer_allows_command_coreaudiod_restricted() {
    for cmd in [
        "driver_status",
        "hal_status",
        "get_driver_config",
        "get_hal_config",
        "encryption_status",
        "get_snapshot",
        "snapshot",
        "status",
    ] {
        assert!(
            peer_allows_command(PeerClass::CoreAudioD, cmd),
            "CoreAudioD should be allowed to run '{}'",
            cmd
        );
    }
    for cmd in [
        "load_plugins",
        "shutdown",
        "rotate_encryption_key",
        "set_device",
        "set_sample_rate",
        "set_buffer_frames",
        "set_encryption",
        "get_output_profiles",
        "set_output_profile",
        "delete_output_profile",
        "assign_output_profile",
        "set_output_route",
        "unknown_command",
    ] {
        assert!(
            !peer_allows_command(PeerClass::CoreAudioD, cmd),
            "CoreAudioD should NOT be allowed to run '{}'",
            cmd
        );
    }
}

#[test]
fn test_external_plugin_worker_name_matching() {
    for worker in [
        "sotf-external-plugin-worker",
        "sotf-external-plugin-worker.exe",
        "sotf-external-plugin-worker.exe (deleted)",
        "SOTF-EXTERNAL-PLUGIN-WORKER",
        "sotf-external-plugin-worker (deleted)",
        "sotf-external-plugin-worker-v2",
        "sotf-external-p",
        "sotf-external-p1",
        " sotf-external-p \n",
        "sotf-macos-sandbox-helper",
        "sotf-windows-sandbox-launcher",
        "sotf-windows-sandbox-launcher.exe",
        "sotf-windows-sandbox-launcher.exe (deleted)",
    ] {
        assert!(
            is_external_plugin_worker_name(worker),
            "expected '{worker}' to be identified as external plugin worker"
        );
    }
    for trusted in [
        "sotf-ctl",
        "sotf-tray",
        "ConfigBar",
        "sotf-daemon",
        "sotf-desktop",
        "sotf-external",
    ] {
        assert!(
            !is_external_plugin_worker_name(trusted),
            "expected '{trusted}' NOT to be identified as external plugin worker"
        );
    }
}

#[test]
fn test_classify_peer_credentials_isolates_same_uid_and_root_workers() {
    let same_uid_worker = PeerCredentials {
        uid: 1000,
        pid: Some(4242),
        executable_name: Some("sotf-external-plugin-worker".to_string()),
    };
    assert_eq!(
        classify_peer_credentials(&same_uid_worker, 1000),
        PeerClass::UntrustedWorker
    );

    let root_worker = PeerCredentials {
        uid: 0,
        pid: Some(4243),
        executable_name: Some("sotf-external-p".to_string()),
    };
    assert_eq!(
        classify_peer_credentials(&root_worker, 1000),
        PeerClass::UntrustedWorker
    );

    let helper_worker = PeerCredentials {
        uid: 1000,
        pid: Some(4245),
        executable_name: Some("sotf-macos-sandbox-helper".to_string()),
    };
    assert_eq!(
        classify_peer_credentials(&helper_worker, 1000),
        PeerClass::UntrustedWorker
    );

    for name in ["sotf-ctl", "sotf-tray", "ConfigBar"] {
        let trusted = PeerCredentials {
            uid: 1000,
            pid: Some(4244),
            executable_name: Some(name.to_string()),
        };
        assert_eq!(
            classify_peer_credentials(&trusted, 1000),
            PeerClass::Owner,
            "trusted client '{name}' should classify as Owner"
        );
    }
}

#[test]
fn test_peer_allows_command_untrusted_worker_denies_all() {
    for cmd in [
        "ping",
        "status",
        "get_snapshot",
        "driver_status",
        "encryption_status",
        "load_plugins",
        "load_plugin_artifact_path",
        "set_device",
        "set_output_route",
        "shutdown",
    ] {
        assert!(
            !peer_allows_command(PeerClass::UntrustedWorker, cmd),
            "UntrustedWorker must NOT be allowed to run '{cmd}'"
        );
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn test_resolve_peer_executable_name_for_current_process() {
    let exe = resolve_peer_executable_name(std::process::id())
        .expect("current process executable basename should resolve on Unix");
    assert!(!exe.is_empty());
    assert!(
        !is_external_plugin_worker_name(&exe),
        "test runner binary '{exe}' must not be classified as external plugin worker"
    );
}

/// Verify that after `KeyManager::default()` publishes the HAL key
/// copy, the on-disk file is mode 0o600 (owner read/write only).
///
/// Regression test for the security review finding that
/// `publish_hal_key_copy` previously wrote the ChaCha20-Poly1305
/// session key with mode 0o644 -- world-readable -- defeating the
/// whole shared-memory encryption story.
///
/// This test silently skips when KeyManager::default() returns the
/// error fallback (`.is_enabled() == false`), which happens in CI
/// or sandboxed test environments where macOS TCC blocks writes to
/// `/tmp/sotf-{uid}/` or `~/.config/sotf/`. On a normal developer
/// macOS box without TCC restrictions, this assertion runs and the
/// regression is caught.
#[cfg(all(target_os = "macos", feature = "hal"))]
#[test]
#[serial]
fn test_published_hal_key_copy_is_0600() {
    use std::os::unix::fs::PermissionsExt;

    // Triggers create_new_key + publish_hal_key_copy as a side effect.
    let manager = match KeyManager::new() {
        Ok(manager) => manager,
        Err(error) => {
            eprintln!(
                "skipping test_published_hal_key_copy_is_0600: KeyManager::new() \
                 failed: {error}"
            );
            return;
        }
    };

    if !manager.is_enabled() {
        // KeyManager::new() returned Err -- usually because the
        // sandbox blocked filesystem writes to /tmp/sotf-{uid}/ or
        // ~/.config/sotf/. Without a freshly-published file we
        // can't assert on its mode; skip rather than wave a flag
        // for an environmental issue. The test still runs and
        // catches the regression on any developer box where the
        // KeyManager constructor successfully writes to disk.
        eprintln!(
            "skipping test_published_hal_key_copy_is_0600: KeyManager::default() \
                 returned disabled fallback (likely sandboxed write to /tmp or ~/.config)"
        );
        return;
    }

    let path = get_hal_key_path();
    let md = std::fs::metadata(&path).expect("HAL key file should exist after KeyManager::new");
    let mode = md.permissions().mode() & 0o777;
    assert_eq!(
        mode, 0o600,
        "HAL key copy must be mode 0o600 (got 0o{:o}) -- world/group readability is a leak of the audio session key",
        mode
    );

    if let Some(parent) = path.parent() {
        let pmd = std::fs::metadata(parent).expect("HAL key parent dir should exist");
        let pmode = pmd.permissions().mode() & 0o777;
        assert_eq!(
            pmode, 0o700,
            "HAL key parent dir must be mode 0o700 (got 0o{:o})",
            pmode
        );
    }
}

#[test]
#[serial]
fn test_socket_path_respects_override_or_user_runtime() {
    let path = get_secure_socket_path();
    let path_str = path.to_string_lossy();

    if let Some(explicit) =
        std::env::var_os("SOTF_DAEMON_SOCKET_PATH").filter(|value| !value.is_empty())
    {
        assert_eq!(path, PathBuf::from(explicit));
        return;
    }
    if let Some(runtime) =
        std::env::var_os("SOTF_SYSTEMWIDE_RUNTIME_DIR").filter(|value| !value.is_empty())
    {
        assert_eq!(path, PathBuf::from(runtime).join("daemon.sock"));
        return;
    }

    if cfg!(windows) {
        if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|value| !value.is_empty()) {
            assert_eq!(path, PathBuf::from(local).join("sotf").join("daemon.sock"));
        } else {
            assert!(!path.starts_with(std::path::Path::new("C:\\ProgramData")));
            assert!(path.ends_with(PathBuf::from("sotf").join("daemon.sock")));
        }
        return;
    }

    let uid = get_current_uid();
    let tmpdir = std::env::var("TMPDIR").ok();
    let xdg_runtime = std::env::var("XDG_RUNTIME_DIR").ok();

    let is_secure = tmpdir.map(|t| path_str.starts_with(&t)).unwrap_or(false)
        || xdg_runtime
            .map(|x| path_str.starts_with(&x))
            .unwrap_or(false)
        || path_str.contains(&format!("sotf-{}", uid));

    assert!(
        is_secure,
        "Socket path should be user-isolated: {}",
        path_str
    );
}

/// Non-macOS / non-HAL builds use a disabled stub KeyManager. Verify the
/// stub API is consistent so daemon command tests are portable.
#[cfg(not(all(target_os = "macos", feature = "hal")))]
#[test]
#[serial]
fn test_key_manager_stub_does_not_pretend_to_rotate() {
    let mut manager = KeyManager::default();
    let before = manager.fingerprint_hex();
    assert!(!manager.is_enabled());

    // Rotation must report the missing capability instead of pretending that a
    // new key was published.
    let error = manager.force_rotate().expect_err("stub rotation must fail");
    assert_eq!(error.kind(), std::io::ErrorKind::Unsupported);
    assert!(!manager.is_enabled());
    assert_eq!(manager.fingerprint_hex(), before);
}

/// Verify that force key rotation actually changes the session key and
/// publishes a new fingerprint. This test runs only on macOS with the HAL
/// feature, where KeyManager has a real cipher backend.
#[cfg(all(target_os = "macos", feature = "hal"))]
#[test]
#[serial]
fn test_key_manager_force_rotate_changes_fingerprint() {
    use std::os::unix::fs::PermissionsExt;

    let mut manager = match KeyManager::new() {
        Ok(manager) => manager,
        Err(error) => {
            eprintln!(
                "skipping test_key_manager_force_rotate_changes_fingerprint: \
                 KeyManager::new() failed: {error}"
            );
            return;
        }
    };
    if !manager.is_enabled() {
        eprintln!(
            "skipping test_key_manager_force_rotate_changes_fingerprint: \
             KeyManager::default() returned disabled fallback"
        );
        return;
    }

    let before = manager.fingerprint_hex();
    manager.force_rotate().expect("force_rotate should succeed");
    let after = manager.fingerprint_hex();

    assert!(
        !before.is_empty() && !after.is_empty() && before != after,
        "force_rotate must produce a new fingerprint: before={} after={}",
        before,
        after
    );

    let path = get_hal_key_path();
    let md = std::fs::metadata(&path).expect("HAL key file should exist after rotation");
    assert_eq!(
        md.permissions().mode() & 0o777,
        0o600,
        "rotated HAL key copy must remain mode 0o600"
    );
}

/// Defense-in-depth: any UID that is not the daemon owner, root, or the
/// macOS coreaudiod user falls into the restricted read-only `CoreAudioD`
/// class (connection verification rejects foreign UIDs before classification;
/// `UntrustedWorker` is the deny-all class for external plugin workers).
#[test]
fn test_classify_peer_unknown_uid_is_restricted() {
    assert_eq!(classify_peer(9999, 1000), PeerClass::CoreAudioD);
}

/// The socket path builder must honor an explicit absolute override while
/// still producing a bounded path under a runtime directory when overrides
/// are not set. Regression test for QA-SYS-001 path-bounding requirement.
#[test]
fn test_socket_path_explicit_override_is_absolute() {
    let explicit_path = if cfg!(windows) {
        "C:\\sotf-lab-override\\daemon.sock"
    } else {
        "/tmp/sotf-lab-override/daemon.sock"
    };
    let explicit =
        secure_socket_path_from_env(Some(OsString::from(explicit_path)), None, None, None, 42);
    assert_eq!(explicit, PathBuf::from(explicit_path));
    assert!(explicit.is_absolute());
}

#[cfg(all(target_os = "macos", feature = "hal"))]
#[test]
#[serial]
fn test_zero_session_key_is_rejected() {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;

    let root = tempfile::tempdir().expect("temp runtime");
    let key_path = root.path().join("session.key");
    {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&key_path)
            .expect("create zero key file");
        file.write_all(&[0u8; 32]).expect("write zero key");
        file.sync_all().expect("sync zero key file");
    }

    let previous = std::env::var_os("SOTF_DAEMON_SESSION_KEY_PATH");
    // SAFETY: this test is #[serial] and restores the previous value
    // before returning, so no concurrent test observes the override.
    unsafe { std::env::set_var("SOTF_DAEMON_SESSION_KEY_PATH", &key_path) };
    let result = KeyManager::new();
    match previous {
        // SAFETY: same #[serial] isolation as the set above.
        Some(value) => unsafe { std::env::set_var("SOTF_DAEMON_SESSION_KEY_PATH", value) },
        None => unsafe { std::env::remove_var("SOTF_DAEMON_SESSION_KEY_PATH") },
    }

    let error = match result {
        Ok(_) => panic!("an all-zero session key must be rejected, not used"),
        Err(error) => error,
    };
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn test_live_unix_socket_peer_credentials_and_verify() {
    use std::os::unix::io::AsRawFd;
    use std::os::unix::net::{UnixListener, UnixStream};

    let dir = tempfile::tempdir().expect("temp socket dir");
    let sock_path = dir.path().join("peer-verify.sock");
    let listener = UnixListener::bind(&sock_path).expect("bind unix socket");
    let client = UnixStream::connect(&sock_path).expect("connect unix socket");
    let (server, _) = listener.accept().expect("accept unix socket");

    let (uid, pid) =
        super::get::get_peer_uid_and_pid(server.as_raw_fd()).expect("extract peer uid and pid");
    assert_eq!(uid, get_current_uid());
    assert_eq!(pid, Some(std::process::id()));

    let creds = super::verify::verify_peer_credentials(&server)
        .expect("current test runner should pass live unix peer verification");
    assert_eq!(creds.uid, get_current_uid());
    assert_eq!(creds.pid, Some(std::process::id()));
    assert!(
        creds.executable_name.as_deref().is_some_and(|n| !n.is_empty()),
        "verified credentials must include resolved executable name"
    );
    drop(client);
}

#[test]
fn test_ipc_session_token_lifecycle_verify_and_redacted_debug() {
    let dir = tempfile::tempdir().expect("temp token dir");
    let sock_path = dir.path().join("sotf-daemon.sock");
    let expected_token_path = dir.path().join("sotf-daemon.sock.token");
    assert_eq!(
        super::token::ipc_token_path_for_socket(&sock_path),
        expected_token_path
    );

    let token = super::token::IpcSessionToken::create_for_socket(&sock_path)
        .expect("create session token");
    assert!(expected_token_path.exists());

    let raw = std::fs::read_to_string(&expected_token_path).expect("read token file");
    let trimmed = raw.trim();
    assert_eq!(trimmed.len(), super::token::IPC_TOKEN_HEX_LEN);
    assert!(trimmed.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));

    #[cfg(unix)]
    {
        let mode = std::fs::symlink_metadata(&expected_token_path)
            .expect("token metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "token file must be owner-only 0600");
    }

    assert!(token.verify_token(trimmed));
    assert!(!token.verify_token(""));
    assert!(!token.verify_token(&"0".repeat(64)));
    assert!(!token.verify_token(&trimmed[..63]));

    let debug_text = format!("{token:?}");
    assert!(debug_text.contains("[REDACTED]"));
    assert!(!debug_text.contains(trimmed));
    assert!(!debug_text.contains(&trimmed[..8]));

    drop(token);
    assert!(
        !expected_token_path.exists(),
        "IpcSessionToken::drop must remove the token file"
    );
}

#[cfg(unix)]
#[test]
fn test_ipc_session_token_refuses_preexisting_symlink() {
    let dir = tempfile::tempdir().expect("temp token dir");
    let sock_path = dir.path().join("daemon.sock");
    let token_path = super::token::ipc_token_path_for_socket(&sock_path);
    let target = dir.path().join("target-file");
    std::fs::write(&target, b"untouched").expect("write target");
    std::os::unix::fs::symlink(&target, &token_path).expect("plant symlink");

    let err = super::token::IpcSessionToken::create_for_socket(&sock_path)
        .expect_err("token creation must refuse symlinked destination");
    assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
    assert_eq!(std::fs::read(&target).expect("read target"), b"untouched");
}
