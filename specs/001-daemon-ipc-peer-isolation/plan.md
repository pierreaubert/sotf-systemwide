# Implementation plan: Daemon IPC peer process isolation

* **Author:** Pierre F. Aubert
* **Date:** 2026-12-27
* **Version:** 1.0
* **Spec:** [spec.md](spec.md)

## 1. Technical context { #technical-context }

* **Crate scope:** Single crate (`sotf-daemon` binary in `crates/daemon`, within Rule SK-4 limit of 3 crates).
* **Modified files:** `crates/daemon/bin/security/types.rs`, `get.rs`, `peer_class.rs`, `verify.rs`, `tests.rs`, and `crates/daemon/bin/sotf_daemon/audio_daemon.rs`.
* **Wire compatibility:** Zero changes to JSON command syntax or `sotf-ctl` / `sotf-tray` / `ConfigBar` clients.

## 2. Constitution check { #constitution-check }

| Rule / Principle | Status | Verification |
| :--- | :---: | :--- |
| Mutual IPC endpoint verification and peer isolation (`sotf-systemwide` Principle 2) | Pass | Peer PID + executable inspection + `UntrustedWorker` deny-all class |
| Real-time audio safety (`Tier 0` Principle 2) | Pass | Runs only on the IPC accept loop thread, never on audio callbacks |
| Red-to-green tests (`Tier 0` Principle 5) | Pass | Security unit tests cover worker rejection, truncated Linux `comm`, and deny-all command matrix |

## 3. Architecture and verification gate { #architecture }

1. Add `PeerCredentials` and `PeerClass::UntrustedWorker` in `security/types.rs`.
2. Add `get_peer_uid_and_pid` and `resolve_peer_executable_name` in `security/get.rs` (Linux `SO_PEERCRED` + `/proc/<pid>/{exe,comm}`, macOS `getpeereid` + `LOCAL_PEERPID` + `proc_pidpath`).
3. Add `is_external_plugin_worker_name` and `classify_peer_credentials` in `security/peer_class.rs`, denying every command for `PeerClass::UntrustedWorker`.
4. Upgrade `verify_peer_credentials` in `security/verify.rs` and the accept loop in `audio_daemon.rs` to return and check `PeerCredentials`, rejecting `UntrustedWorker` before spawning a client handler.
5. Verification gate: `cargo test --manifest-path sotf-systemwide/Cargo.toml -p sotf-daemon --bin sotf-daemon security && cargo clippy --manifest-path sotf-systemwide/Cargo.toml -p sotf-daemon --all-targets -- -D warnings`.

---

## Annex A: Glossary and acronyms { #annex-a-glossary }

| Term | Expansion and definition | Introduced in |
| :--- | :--- | :--- |
| <a id="glossary-ipc"></a>**IPC** | Inter-Process Communication. Unix socket and Windows named-pipe control channel for `sotf-daemon`. | [Section 2](#constitution-check) |
