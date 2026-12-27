# Tasks: Daemon IPC peer process isolation

* **Author:** Pierre F. Aubert
* **Date:** 2026-12-27
* **Version:** 1.1
* **Input:** [spec.md](spec.md), [plan.md](plan.md)

## Phase 1: Red-to-green tests (Story 1 and Story 2)

- [x] T001 [US1] Add unit tests in `crates/daemon/bin/security/tests.rs` verifying `is_external_plugin_worker_name` matches full, truncated Linux `comm`, `.exe`, and `(deleted)` worker names while excluding `sotf-ctl`, `sotf-tray`, and `ConfigBar`.
- [x] T002 [US1] Add unit tests in `crates/daemon/bin/security/tests.rs` verifying `classify_peer_credentials` maps same-UID and root-UID workers to `PeerClass::UntrustedWorker` and `peer_allows_command` denies all commands.
- [x] T003 [US2] Add unit test in `crates/daemon/bin/security/tests.rs` verifying `resolve_peer_executable_name(std::process::id())` resolves the live test binary name on Unix.

## Phase 2: Implementation

- [x] T004 [US1] Add `PeerCredentials` and `PeerClass::UntrustedWorker` in `crates/daemon/bin/security/types.rs`.
- [x] T005 [US1] Add `get_peer_uid_and_pid` and `resolve_peer_executable_name` in `crates/daemon/bin/security/get.rs`.
- [x] T006 [US1] Implement `is_external_plugin_worker_name`, `classify_peer_credentials`, and `PeerClass::UntrustedWorker => false` in `crates/daemon/bin/security/peer_class.rs`.
- [x] T007 [US1] Update `verify_peer_credentials` in `crates/daemon/bin/security/verify.rs` and the accept loop in `crates/daemon/bin/sotf_daemon/audio_daemon.rs` to reject `UntrustedWorker` before handler spawn.

## Phase 3: Verification

- [x] T008 Run `cargo test --manifest-path sotf-systemwide/Cargo.toml -p sotf-daemon --bin sotf-daemon security` and `cargo clippy --manifest-path sotf-systemwide/Cargo.toml -p sotf-daemon --all-targets -- -D warnings`.

## Phase 4: Fail-closed peer identity and per-session capability token

- [x] T009 [US1] Add failing unit and integration tests for `IpcSessionToken`, prefix and sandbox-helper worker matching, live Unix-socket peer verification, and missing or invalid `"auth_token"` IPC rejection in `crates/daemon/bin/security/tests.rs` and `crates/daemon/tests/ipc_line_tests.rs`.
- [x] T010 [US2] Add failing client tests for token path derivation, bounded non-symlink token reads, and `"auth_token"` JSON injection in `crates/sotf-ctl/src/transport.rs`, `scripts/tests/test_daemon_smoke.py`, and `scripts/tests/test_ipc_control_bench.py`.
- [x] T011 [US1] Implement `IpcSessionToken` (256-bit OS CSPRNG, atomic `0600` or `PrivateAcl` `<socket_path>.token`, symlink refusal, redacted `Debug`, zeroize-on-drop cleanup, constant-time verify) in `crates/daemon/bin/security/token.rs` and expose it from `crates/daemon/bin/security.rs` and `crates/daemon/bin/ipc_transport.rs`.
- [x] T012 [US1] Enforce fail-closed peer identity resolution (Linux `/proc/<pid>/exe` with deny-only `comm`, macOS checked `proc_pidpath`, Windows `GetNamedPipeClientProcessId` plus `QueryFullProcessImageNameW`, explicit error on unsupported Unix targets) and prefix or sandbox-helper matching in `crates/daemon/bin/security/{get,peer_class,verify}.rs`.
- [x] T013 [US1] Create `IpcSessionToken` before listener bind in `crates/daemon/bin/sotf_daemon/audio_daemon.rs` and verify `"auth_token"` in constant time before command dispatch in `handle_client`, updating the unit test helper in `crates/daemon/bin/sotf_daemon/tests.rs`.
- [x] T014 [US2] Update `crates/sotf-ctl/src/transport.rs`, `swift/configbar/src/ConfigBar.swift`, `scripts/lib/daemon_smoke.py`, `scripts/bench_ipc_control.py`, `crates/daemon/tests/ipc_line_tests.rs`, and `scripts/uninstall-sotf.sh` to validate and attach `<socket_path>.token` and clean up stale tokens on uninstall.
- [x] T015 Run daemon security tests, `sotf-ctl` tests, live `ipc_line_tests`, Python unit tests, Swift check if available, and workspace `clippy --all-targets -- -D warnings`.

---

## Annex A: Sizing compliance { #annex-a-sizing }

Total tasks: 15 (within Rule SK-4 limit of 15 tasks across 2 Rust crates). All unit, integration, Python, Swift ConfigBar build, and workspace Clippy verification gates pass on macOS. Linux and Windows OS-specific paths require CI execution on their target platforms.
