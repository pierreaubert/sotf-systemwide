# Implementation plan: Daemon IPC peer process isolation

* **Author:** Pierre F. Aubert
* **Date:** 2026-12-27
* **Version:** 1.1
* **Spec:** [spec.md](spec.md)

## 1. Technical context { #technical-context }

* **Crate scope:** Two workspace crates (`sotf-daemon` in `crates/daemon` and `sotf-ctl` in `crates/sotf-ctl`, imported by `sotf-tray`), within the Rule SK-4 limit of three crates, plus Swift ConfigBar and Python operational scripts.
* **Modified files:**
  * Daemon security and transport: `crates/daemon/bin/security.rs`, `security/token.rs`, `security/types.rs`, `security/get.rs`, `security/peer_class.rs`, `security/verify.rs`, `security/tests.rs`, `crates/daemon/bin/ipc_transport.rs`, `crates/daemon/bin/sotf_daemon/audio_daemon.rs`, `crates/daemon/bin/sotf_daemon/tests.rs`, and `crates/daemon/tests/ipc_line_tests.rs`.
  * Control clients and scripts: `crates/sotf-ctl/src/transport.rs`, `swift/configbar/src/ConfigBar.swift`, `scripts/lib/daemon_smoke.py`, `scripts/tests/test_daemon_smoke.py`, `scripts/bench_ipc_control.py`, `scripts/tests/test_ipc_control_bench.py`, and `scripts/uninstall-sotf.sh`.
* **Token file path:** `<socket_path>.token` (for example `daemon.sock.token` or `sotf-daemon.sock.token`), created atomically with mode `0600` on Unix and `PrivateAcl` on Windows before binding the control listener, and removed on clean shutdown.
* **Wire protocol extension:** Additive top-level JSON field `"auth_token"` carrying the 64-character lowercase hexadecimal encoding of the 256-bit session capability token on every control command object.

## 2. Constitution check { #constitution-check }

| Principle / Rule | Status | Verification |
| :--- | :---: | :--- |
| Tier 0 Principle 1: Submodule boundary and DAG ownership | Pass | Downstream consumer of approved Tier 0 contract `all_of_sotf/specs/001-contract-plugin-ipc-authz/spec.md` v1.1, edits strictly inside `sotf-systemwide/` |
| Tier 0 Principle 2: Real-time audio callback safety | Pass | Token creation, peer verification, and token checks run only on daemon startup, accept loop, and client handler threads, never on audio callbacks |
| Tier 0 Principle 3: Defense-in-depth security boundaries | Pass | Fail-closed PID and executable resolution, worker and helper prefix rejection, atomic `0600`/`PrivateAcl` 256-bit session token, constant-time compare, redacted `Debug` output, symlink refusal |
| Tier 0 Principle 4: Reproducible pins and standalone workspace builds | Pass | Zero new Cargo dependencies or unpinned Git dependencies added. OS CSPRNG (`/dev/urandom` on Unix, `BCryptGenRandom` on Windows) used directly |
| Tier 0 Principle 5: Red-to-green verification and TokenSave navigation | Pass | Phase 4 tasks T009 and T010 place failing unit and integration tests ahead of implementation tasks T011 through T014 |
| `sotf-systemwide` Principle 1: Single-lock transactional pipeline | Pass | Token verification runs before command decoding and dispatch, leaving pipeline transition locking and generation checks unchanged |
| `sotf-systemwide` Principle 2: Mutual IPC endpoint verification and peer isolation | Pass | Server verifies peer PID/exe and constant-time `"auth_token"`. Clients verify non-symlink regular token files owned by the current user within 256 bytes |
| `sotf-systemwide` Principle 3: Rust-Swift HAL lockstep and honest reporting | Pass | Shared-memory HAL layout and audio cipher are unchanged. Swift ConfigBar reads `<socket_path>.token` via `lstat` and `O_NOFOLLOW` and logs no secret material |
| `sotf-systemwide` Principle 4: Native installers and dual-version discipline | Pass | No packaging layout changes. `scripts/uninstall-sotf.sh` cleans up stale `.token` files alongside sockets without following symlinks |

## 3. Architecture and design { #architecture }

### 3.1 Per-session IPC capability token (`security/token.rs`)

1. Derive `<socket_path>.token` via `ipc_token_path_for_socket(socket_path)` by appending `.token` to the `OsString` path.
2. Generate 32 random bytes from `/dev/urandom` on Unix or `BCryptGenRandom` (`BCRYPT_USE_SYSTEM_PREFERRED_RNG`) on Windows, encoding them as 64 lowercase hexadecimal characters.
3. Wrap the token in `IpcSessionToken` with a custom `Debug` implementation printing `"[REDACTED]"` and a `Drop` implementation that zeroes the token buffer with volatile writes and removes the token file on clean shutdown.
4. Publish atomically to a temporary file in the same directory with mode `0600` on Unix (refusing pre-existing symlinks via `symlink_metadata`, `sync_all`, explicit `set_permissions(0o600)`, atomic `rename`) or via `PrivateAcl` helper `write_private_windows_token_file` in `ipc_transport.rs` on Windows.
5. Verify candidates with `verify_token(&self, candidate: &str) -> bool` using fixed-length byte XOR folding after checking length equality, never logging expected or candidate values.
6. In `AudioDaemon::run()`, create `Arc<IpcSessionToken>` before calling `bind_unix_socket` or `bind_windows_listener` so the token file exists before the endpoint becomes visible. In `handle_client`, extract `"auth_token"` from the parsed JSON `Value` before deserializing `Command` or dispatching to `handle_command_at_generation`, returning `Response::err("Unauthorized: missing or invalid IPC capability token")` on any failure.

### 3.2 Fail-closed peer identity resolution (`security/{get,peer_class,verify}.rs`)

* **Linux:** `get_peer_uid_and_pid` uses `SO_PEERCRED`. `resolve_peer_executable_name` reads `/proc/<pid>/exe` only with `to_string_lossy()` conversion so non-UTF-8 names cannot fail open. `read_linux_peer_comm` is consulted in `verify_peer_credentials` strictly as an additional deny-only worker check, never to authorize a peer.
* **macOS:** `get_peer_uid_and_pid` uses `getpeereid` plus `LOCAL_PEERPID`. `resolve_peer_executable_name` uses `i32::try_from(pid).ok()?`, checks `len <= 0 || (len as usize) > buf.len()`, truncates at the first NUL byte, and extracts the basename.
* **Windows:** `verify_peer_credentials` calls `verify_windows_pipe_peer`, extracts the client PID via `GetNamedPipeClientProcessId`, opens the process with `PROCESS_QUERY_LIMITED_INFORMATION`, resolves the image path via `QueryFullProcessImageNameW`, fails closed on any error, and rejects worker or sandbox helper basenames.
* **Unsupported Unix targets:** Return an explicit `Err(...)` instead of skipping identity checks.
* **Worker matching:** `is_external_plugin_worker_name` trims whitespace, strips ` (deleted)` and case-insensitive `.exe`, lowercases, and returns `true` for exact `sotf-external-plugin-worker`, prefix `sotf-external-p`, exact `sotf-macos-sandbox-helper`, and exact `sotf-windows-sandbox-launcher`.

### 3.3 First-party clients and operational scripts

* **`crates/sotf-ctl/src/transport.rs` (shared by `sotf-ctl` and `sotf-tray`):** Add `ipc_token_path_for_endpoint` and `read_ipc_token` validating non-symlink regular file, owner UID (`my_uid` or `0`) on Unix or non-reparse regular file on Windows, and bounded `<= 256`-byte reads. Inject `"auth_token"` into outgoing JSON command objects in `send_raw_line` when absent.
* **`swift/configbar/src/ConfigBar.swift`:** Validate `<socketPath>.token` with `lstat` (regular file, not symlink, owner `getuid()` or `0`, size `<= 256` bytes), trim whitespace, and attach `"auth_token"` to outgoing JSON dictionaries in `sendCommand` without logging token bytes.
* **`scripts/lib/daemon_smoke.py` and `scripts/bench_ipc_control.py`:** Read `<socket_path>.token` safely (non-symlink regular file, owner UID, `<= 256` bytes) when present and attach `"auth_token"` to outgoing JSON command dicts.
* **`crates/daemon/tests/ipc_line_tests.rs`:** Update `DaemonFixture::send` to read `<socket_path>.token` and inject `"auth_token"`, and add negative tests for missing token, wrong token, and unauthenticated shutdown.
* **`scripts/uninstall-sotf.sh`:** Remove stale `.token` files beside sockets only when they are regular non-symlink files.

### 3.4 Verification gate

1. `cargo test --manifest-path sotf-systemwide/Cargo.toml -p sotf-daemon --bin sotf-daemon security`
2. `cargo test --manifest-path sotf-systemwide/Cargo.toml -p sotf-ctl`
3. `cargo test --manifest-path sotf-systemwide/Cargo.toml -p sotf-daemon --test ipc_line_tests`
4. `cargo clippy --manifest-path sotf-systemwide/Cargo.toml --workspace --all-targets -- -D warnings`
5. `python3 sotf-systemwide/scripts/tests/test_daemon_smoke.py` and `python3 sotf-systemwide/scripts/tests/test_ipc_control_bench.py`
6. Swift ConfigBar build/check if toolchain is available in the environment.

---

## Annex A: Glossary and acronyms { #annex-a-glossary }

| Term | Expansion and definition | Introduced in |
| :--- | :--- | :--- |
| <a id="glossary-csprng"></a>**CSPRNG** | Cryptographically Secure Pseudorandom Number Generator. Operating-system entropy source used to produce 256-bit session capability tokens. | [Section 2](#constitution-check) |
| <a id="glossary-dag"></a>**DAG** | Directed Acyclic Graph. Four-layer cycle-free dependency ordering across SOTF repositories. | [Section 2](#constitution-check) |
| <a id="glossary-ipc"></a>**IPC** | Inter-Process Communication. Unix domain socket and Windows named-pipe control channel for `sotf-daemon`. | [Section 1](#technical-context) |
