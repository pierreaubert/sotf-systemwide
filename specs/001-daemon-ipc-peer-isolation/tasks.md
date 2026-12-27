# Tasks: Daemon IPC peer process isolation

* **Author:** Pierre F. Aubert
* **Date:** 2026-12-27
* **Version:** 1.0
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

---

## Annex A: Sizing compliance { #annex-a-sizing }

Total tasks: 8 (within Rule SK-4 limit of 15 tasks across 1 crate).
