<!-- Sync Impact Report: template -> v1.0.0 | Inherited Tier 0 v1.0.0 + added sotf-systemwide transactional pipeline, IPC peer authz, HAL lockstep, and native installer invariants | Templates: .specify/templates/*.md compatible -->
# sotf-systemwide Tier 1 constitution

* **Author:** Pierre F. Aubert
* **Date:** 2026-12-27
* **Version:** 1.0.0
* **Ratified:** 2026-12-27
* **Last amended:** 2026-12-27
* **Parent governance:** Tier 0 constitution: `all_of_sotf/.specify/memory/constitution.md` v1.0.0 (Layer 3 systemwide audio workspace)

## Core principles { #core-principles }

### 1. Single-lock transactional pipeline and feedback prevention { #principle-pipeline }

`sotf-daemon` owns system-wide audio capture, per-output Digital Signal Processing ([DSP](#glossary-dsp)) profile routing, and physical playback. All pipeline-mutating Inter-Process Communication ([IPC](#glossary-ipc)) commands, cold-start restoration, and driver format transitions MUST serialize under one pipeline transition lock with generation checking (`base_generation`), ramping active playback to mute during replacement and rolling back to the prior applied state on failure.

Virtual or loopback capture endpoints (`SotF Virtual`, `SotFHAL`, virtual cables) MUST NEVER be selectable or persisted as physical playback outputs, and daemon readiness heartbeats MUST be tied to rendered audio frame progress rather than an idle timer thread.

### 2. Mutual IPC endpoint verification and peer isolation { #principle-ipc-security }

Both `sotf-daemon` and its clients (`sotf-ctl`, `sotf-tray`, and Swift ConfigBar) MUST enforce strict local transport security:

* **Daemon peer authorization:** Unix `SO_PEERCRED` / `getpeereid` and Windows pipe verification MUST classify peers explicitly and MUST reject untrusted same-UID processes such as sandboxed external plugin workers from invoking privileged mutation, plugin-loading, or shutdown commands.
* **Client endpoint validation:** Clients (`sotf-ctl` and `sotf-tray`) MUST refuse symlinks, non-socket files, foreign-owned sockets, and unprotected or oversized Windows rendezvous markers, failing closed when a custom endpoint is absent rather than falling back to the production daemon pipe.

### 3. Rust-Swift HAL protocol lockstep and honest platform reporting { #principle-hal }

On macOS, `sotf-daemon` (`driver-hal`) and the Swift CoreAudio Hardware Abstraction Layer ([HAL](#glossary-hal)) bundle (`SotFHAL.driver`) communicate over ChaCha20-Poly1305 encrypted shared memory (`/tmp/sotf-{uid}/audio.shm`) with preallocated real-time callback buffers and atomic acquire/release header ordering. Protocol layout changes require a Tier 0 `contract` spec (`sotf-daw/crates/driver-hal/shared_memory_layout.json`), matching protocol version bumps, and Swift allocation-observer verification.

On Linux (native PipeWire virtual sink monitor, with `cpal` fallback) and Windows (Windows Audio Session Application Programming Interface ([WASAPI](#glossary-wasapi)) capture from an explicit virtual cable), the daemon MUST never capture a default microphone by mistake and MUST report inactive or unsupported driver states honestly in snapshots and UIs.

### 4. Multi-component native installers and dual-version release discipline { #principle-packaging }

Systemwide distributions deploy a background service, user-interface client (`ConfigBar` on macOS, `sotf-tray` on Linux and Windows), `sotf-ctl` CLI, and virtual-device configuration together:

* **Platform formats:** macOS ships signed `.pkg` installers with LaunchAgents, Linux ships self-extracting `.run` installers, `.deb` packages, and `.tar.gz` archives deploying the systemd user unit, PipeWire sink drop-in, `sotf-tray` desktop/autostart files, and `sotf-ctl` (never single-binary AppImage bundles), and Windows ships `.zip` and `.msix` packages.
* **Dual-version bookkeeping:** Root `Cargo.toml` workspace version and `CHANGELOG.md` (`## <workspace_ver> (daemon <daemon_ver>)`) MUST stay synchronized with `crates/daemon/Cargo.toml` and `crates/daemon/CHANGELOG.md`.

## Domain tracks and sizing bounds { #domain-tracks }

Every specification under `sotf-systemwide/specs/` MUST use a `NNN-<track>-<feature>` slug from the six registered tracks below, modify at most three crates or components, and contain at most fifteen tasks in `tasks.md`:

* **`daemon-ipc`:** `crates/daemon` state machine, pipeline supervisor, output profiles, security peer classification, and Unix/Windows IPC transport.
* **`hal-macos`:** `swift/driver-hal` CoreAudio driver, ChaCha20-Poly1305 shared memory, `callback-metrics`, and `swift/configbar` menu-bar client.
* **`linux-pw`:** Linux `pipewire_capture`, `cpal_capture` fallback, `10-sotf-virtual-sink.conf`, and `sotf-daemon.service`.
* **`windows-wasapi`:** Windows WASAPI capture qualification, `windows_acl`, loopback/named-pipe auth, and virtual-cable recovery.
* **`ctl-tray`:** `crates/sotf-ctl` configuration CLI and `crates/sotf-tray` system-tray host and GPUI configuration window.
* **`packaging`:** `scripts/build-systemwide.sh`, `scripts/build-linux.sh` (`.run`/`.deb`/`.tar.gz`), `scripts/build-windows*.ps1`, signing scripts, and post-install smoke tests.

## Verification gates and governance { #governance }

This constitution inherits all rules from `all_of_sotf/.specify/memory/constitution.md` v1.0.0. Changes MUST pass `cargo test --manifest-path Cargo.toml`, `cargo clippy --manifest-path Cargo.toml --workspace --all-targets -- -D warnings`, and `bash scripts/tests/test_build_release_scripts.sh`. Platform-affecting specifications MUST also pass `just test-systemwide-macos`, `just test-systemwide-linux-arm64`, or `py -3 scripts/test_systemwide_windows.py` on the target operating system before closure.

---

## Annex A: Normative `sotf-systemwide` rules { #annex-a-rules }

### Rule SW-1: No feedback routing or accidental microphone tap

Output device selection MUST reject virtual/loopback capture sinks, and Linux/Windows capture MUST remain idle when no monitor sink or explicit capture endpoint is configured.
Enforcement: `daemon_state_tests` and `cpal_capture` / `pipewire_capture` unit tests.

### Rule SW-2: Linux installer completeness

Linux packaging MUST deploy `sotf-daemon`, `sotf-tray`, `sotf-ctl`, `sotf-daemon.service`, and `10-sotf-virtual-sink.conf` via `.run`, `.deb`, and `.tar.gz` artifacts, and MUST reject `--appimage`.
Enforcement: `bash scripts/tests/test_build_release_scripts.sh`.

### Rule SW-3: Client and server endpoint validation parity

`sotf-ctl` and `sotf-tray` IPC transports MUST enforce bounded reads, symlink/reparse rejection, and owner/ACL checks matching `sotf-daemon`.
Enforcement: `cargo test -p sotf-ctl` and `ipc_line_tests`.

## Annex B: Glossary and acronyms { #annex-b-glossary }

| Term | Expansion and definition | Introduced in |
| :--- | :--- | :--- |
| <a id="glossary-dsp"></a>**DSP** | Digital Signal Processing. Real-time plugin chain applied per physical output profile in `sotf-daemon`. | [Principle 1](#principle-pipeline) |
| <a id="glossary-hal"></a>**HAL** | Hardware Abstraction Layer. macOS CoreAudio virtual audio driver (`SotFHAL.driver`) paired with `driver-hal`. | [Principle 3](#principle-hal) |
| <a id="glossary-ipc"></a>**IPC** | Inter-Process Communication. JSON-line Unix domain socket or Windows pipe control channel plus shared-memory audio rings. | [Principle 1](#principle-pipeline) |
| <a id="glossary-wasapi"></a>**WASAPI** | Windows Audio Session Application Programming Interface. Windows audio capture and playback subsystem used via `cpal`. | [Principle 3](#principle-hal) |
