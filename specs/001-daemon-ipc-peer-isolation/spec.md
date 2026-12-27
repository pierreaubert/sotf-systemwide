# Daemon IPC peer process isolation for sandboxed plugin workers

* **Author:** Pierre F. Aubert
* **Date:** 2026-12-27
* **Version:** 1.1
* **Parent contract:** `all_of_sotf/specs/001-contract-plugin-ipc-authz/spec.md`
* **Track:** `daemon-ipc` (`sotf-systemwide` Tier 1 specification)

## 1. User scenarios and acceptance criteria { #scenarios }

### Story 1: Same-user external plugin worker or unauthenticated peer is rejected on daemon IPC (Priority: P1)

An external plugin worker, a platform sandbox helper, a peer whose process identity cannot be resolved, or an unauthenticated local process executing under the same user account as the audio daemon connects to the daemon control endpoint.

* **Independent test:** Automated verification feeds same-user and privileged-user peer identities for the worker binary, prefix-truncated Linux process names, sandbox helpers, deleted-binary suffixes, and unresolved identities into peer classification and connection verification. Live end-to-end daemon tests also send commands without a capability token and with an incorrect capability token, including a shutdown command.
* **Expected outcome:** Worker peers, sandbox helpers, and peers with unresolvable identity are rejected on accept with zero permitted commands. Any request missing or mismatching the active session capability token receives an authorization error before command dispatch, and the daemon remains alive for authorized callers.

### Story 2: Trusted same-user control clients keep full access (Priority: P1)

First-party control clients (`sotf-ctl`, `sotf-tray`, and Swift ConfigBar) and repository operational scripts read the owner-only per-session capability token file beside the control endpoint and attach it to every control request sent to the audio daemon.

* **Independent test:** Peer credential resolution verifies that a live local control connection resolves its executable identity and receives full owner authorization. End-to-end client tests verify that `sotf-ctl`, `sotf-tray`, Swift ConfigBar, and operational scripts inject the verified capability token and succeed against the running daemon.
* **Expected outcome:** Trusted control clients retain uninterrupted control over playback, devices, plugins, and shutdown.

## 2. Functional requirements { #requirements }

* **FR-001:** On Unix and Windows platforms, the daemon MUST extract both peer user identity and peer process identity for every accepted control connection and resolve the peer executable basename.
* **FR-002:** Any peer whose executable name matches the external plugin worker binary (including Linux fifteen-byte process-name truncation and deleted-binary suffixes) MUST be rejected during peer verification and classified as an untrusted worker.
* **FR-003:** The untrusted worker privilege class MUST deny every daemon command unconditionally.
* **FR-004:** The macOS audio server user ID (`202`) classification MUST remain capped at the restricted audio-server privilege class even when the daemon runs as user ID `202`, with an explicit documented user-ID boundary and no dead authorization paths.
* **FR-005:** Peer identity resolution on Unix and Windows MUST fail closed. If the peer process ID or executable identity cannot be resolved, or if the Unix platform is unsupported, the daemon MUST reject the connection on accept. On Linux, peer authorization MUST NOT fall back to user-writable task names to authorize a peer, and task names may be consulted only as an additional deny signal for worker rejection.
* **FR-006:** Worker classification MUST match the canonical external plugin worker name, any name starting with the fifteen-byte Linux worker prefix (`sotf-external-p`), and both platform sandbox helper names (`sotf-macos-sandbox-helper` and `sotf-windows-sandbox-launcher`).
* **FR-007:** Before accepting control connections, the daemon MUST generate a fresh 256-bit cryptographically random per-session capability token from the operating-system random source, write it atomically with owner-only permissions to a non-symlink file beside the control endpoint, remove it on clean shutdown, verify it in constant time on every incoming control command before dispatch, and never log token contents or prefixes.
* **FR-008:** First-party control clients (`sotf-ctl`, `sotf-tray`, and Swift ConfigBar) and operational scripts MUST validate the capability token file as a non-symlink regular file owned by the current user (or administrator) within a strict byte bound and attach it to every daemon control request.

## 3. Measurable outcomes { #success-criteria }

* **SC-001:** 100% of unit and live socket tests covering worker name matching, prefix and helper rejection, fail-closed unresolved peer identity, capability token lifecycle, constant-time verification, and command denial pass.
* **SC-002:** 100% of live end-to-end daemon tests confirm that requests missing or mismatching the session capability token are rejected before command execution, including unauthenticated shutdown attempts, while authenticated requests succeed.
* **SC-003:** All daemon, command-line client, operational script, and linter verification suites pass with zero regressions and zero warnings.

---

## Annex A: Glossary and acronyms { #annex-a-glossary }

| Term | Expansion and definition | Introduced in |
| :--- | :--- | :--- |
| <a id="glossary-ipc"></a>**IPC** | Inter-Process Communication. Local Unix domain socket and Windows named-pipe JSON-line control channel served by the systemwide audio daemon. | [Section 1](#scenarios) |
