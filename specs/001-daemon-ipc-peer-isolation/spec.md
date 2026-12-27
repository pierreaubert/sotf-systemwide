# Daemon IPC peer process isolation for sandboxed plugin workers

* **Author:** Pierre F. Aubert
* **Date:** 2026-12-27
* **Version:** 1.0
* **Parent contract:** `all_of_sotf/specs/001-contract-plugin-ipc-authz/spec.md`
* **Track:** `daemon-ipc` (`sotf-systemwide` Tier 1 specification)

## 1. User scenarios and acceptance criteria { #scenarios }

### Story 1: Same-user external plugin worker is rejected on daemon IPC (Priority: P1)

An external plugin worker (`sotf-external-plugin-worker`) executing under the same user ID as `sotf-daemon` connects to the daemon Unix control socket.

* **Independent test:** Unit tests feed same-UID and root-UID peer credentials carrying `sotf-external-plugin-worker`, `sotf-external-p`, or `sotf-external-plugin-worker (deleted)` into peer classification and command authorization.
* **Expected outcome:** The peer is classified as `PeerClass::UntrustedWorker`, connection verification rejects the peer, and zero daemon commands are permitted for that class.

### Story 2: Trusted same-user control clients keep full access (Priority: P1)

`sotf-ctl`, `sotf-tray`, Swift `ConfigBar`, and `sotf-player` connect to `sotf-daemon` over the Unix socket under the owner user ID without wire-protocol changes.

* **Independent test:** Peer credential resolution and classification verify that the current test process executable resolves on Unix and that non-worker same-UID peers receive `PeerClass::Owner`.
* **Expected outcome:** Existing clients retain uninterrupted control over playback, devices, plugins, and shutdown.

## 2. Functional requirements { #requirements }

* **FR-001:** On Unix (Linux `SO_PEERCRED`, macOS `getpeereid` plus `LOCAL_PEERPID`), `verify_peer_credentials` MUST extract both peer UID and peer PID and resolve the peer executable basename.
* **FR-002:** Any peer whose executable name matches `sotf-external-plugin-worker` (including Linux 15-byte `comm` truncation `sotf-external-p` and ` (deleted)` suffixes) MUST be rejected during peer verification and classified as `PeerClass::UntrustedWorker`.
* **FR-003:** `peer_allows_command(PeerClass::UntrustedWorker, _)` MUST return `false` for every command.
* **FR-004:** macOS UID `202` classification (`PeerClass::CoreAudioD`) MUST remain capped even if `daemon_uid == 202`, and `verify_peer_credentials` MUST document its explicit UID boundary without dead authorization paths.

## 3. Measurable outcomes { #success-criteria }

* **SC-001:** 100% of unit tests covering worker name matching, peer classification, command denial, and live OS PID executable resolution pass.
* **SC-002:** `cargo test --manifest-path sotf-systemwide/Cargo.toml -p sotf-daemon --bin sotf-daemon security` and `cargo clippy --manifest-path sotf-systemwide/Cargo.toml -p sotf-daemon --all-targets -- -D warnings` pass with zero warnings.

---

## Annex A: Glossary and acronyms { #annex-a-glossary }

| Term | Expansion and definition | Introduced in |
| :--- | :--- | :--- |
| <a id="glossary-ipc"></a>**IPC** | Inter-Process Communication. Unix domain socket JSON-line control channel served by `sotf-daemon`. | [Section 1](#scenarios) |
