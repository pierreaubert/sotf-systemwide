# SotF Systemwide

**Date:** 2026-12-27
**Version:** 0.1
**Author:** SotF project maintainers


SotF Systemwide applies SOTF audio processing to every application on the system. The daemon captures the OS mixer output, runs the plugin chain, and writes processed audio to a physical device. The daemon remembers the last physical output device that completed a successful pipeline transition and restores it on the next cold start. `SOTF_OUTPUT_DEVICE` overrides the stored device. Persisted virtual and loopback device names stay ignored so the no-feedback invariant holds.

## Signal path

```text
macOS Audio Apps (Safari, Spotify, ...)
         |
         v
  HAL Driver (virtual audio device, Swift)
         |
    shared memory (/tmp/sotf-{uid}/audio.shm)
         |
         v
  Daemon (Rust, sotf-daemon binary)
    - reads audio via AudioDriver trait
    - runs plugin chain (EQ, upmixer, compressor, ...)
    - writes to output device via cpal
         |
         v
  Physical speakers / headphones
```

External processes, including the Swift menu bar app and the GPUI configbar, control the daemon over a Unix domain socket with a JSON line protocol. Configbar mutations run on a serial background queue and status and metering polls reuse a reconnecting client connection. A live daemon started by launchd or a developer gets adopted instead of killed and replaced.

The macOS installer registers the daemon and Configbar as per-user LaunchAgents. Runtime logs appear at `~/Library/Logs/SotF/sotf-daemon.log`, `~/Library/Logs/SotF/sotf-systemwide.log`, and `~/Library/Logs/SotF/sotf-systemwide.error.log`. Files of at least 10 MiB roll to `.1` during upgrades. The final installer component starts Configbar through the console user launchd domain and verifies that the installed executable stays running.

Configbar device, channel, sample-rate, and buffer-size changes arrive as one generation-checked `apply_configuration` transaction. The daemon validates the complete requested format and physical output before mutating HAL or the engine. It ramps active output to mute during replacement and restores the complete previous driver format and pipeline when the requested transition fails.

## Platform paths

- macOS: full support through the CoreAudio HAL driver with `--features hal`. The public "SotF Input" loopback recording stream stays disabled in production HAL builds since 0.7.20 so arbitrary local apps cannot record the system mix without user consent. Keep the hardware output set to a physical device.
- Linux: the installer adds a "SotF Virtual" PipeWire sink in `10-sotf-virtual-sink.conf`. Select it as the system output and the daemon captures its monitor through the native PipeWire driver, processes it, and plays to the output chosen in SotF. The CPAL capture driver stays available with `SOTF_SYSTEMWIDE_DRIVER=cpal` for ALSA-only setups that set an explicit `SOTF_CAPTURE_DEVICE`. With no monitor source available the daemon stays inactive and logs the reason. `NullDriver` remains the status-only fallback and reports `platform_supported: false`.
- Windows: route source apps to a virtual cable and set `SOTF_CAPTURE_DEVICE` to the full name of its recording endpoint. Select a separate playback device for processed audio. With no selection, capture stays inactive. When the named endpoint disconnects, the daemon waits for a unique match to return.

## Building and running

```bash
# macOS with HAL support
cargo build -p sotf-daemon --features hal --release

# Any platform (NullDriver fallback)
cargo build -p sotf-daemon --release

# Windows: packaged sotf-daemon.exe (+ dist\ zip); -Configuration Dist
# -StaticCrt cuts a self-contained shipping exe, -NoPackage only builds
powershell -ExecutionPolicy Bypass -File scripts/build-windows.ps1
# or: just build-windows / just dist-windows
```

Distribution filenames and installer platform restrictions come from the assembled app, daemon, and required HAL executable slices. ARM64-only payloads use `macos-arm64`. The `macos-universal` name requires both ARM64 and x86_64 in every required executable. Missing or mixed-architecture payloads stop packaging. The explicit `--no-hal` build option omits HAL. A missing HAL build does not select that option.

```bash
# Start the daemon
cargo run --bin sotf-daemon --features hal --release

# The daemon listens on a Unix socket at:
#   /tmp/sotf-{uid}/daemon.sock  (secure, default)
#   /tmp/autoeq_audio.sock       (legacy, SOTF_LEGACY_SOCKET=1)
```

## Testing gates

`just bench-hal-transport` runs optimized Swift and Rust transport fixtures across 2/8/32 channels, 48/96/192 kHz, and 64/128/512 frames, in encrypted and plaintext modes, idle and under control churn. It checks every accepted sample and writes `target/hal-transport-metrics/report.json`, alongside isolated HAL callback allocation and timing measurements. These host fixtures do not qualify physical audio deadlines or installed-HAL lifecycle behavior.

`just bench-ipc-control` runs the release lab daemon through fresh-connection control-load measurements and writes `target/ipc-control-metrics/report.json` under `CARGO_TARGET_DIR` when set. It uses private runtime state and keys, measures ping, snapshot, and metering tails, and verifies post-load audio progress. This also runs in the native macOS and Linux gate. Physical audio latency and Windows authentication load require separate qualification.

Run the committed systemwide contract and component gates from the repository root:

```bash
just test-systemwide-macos
just test-systemwide-linux-arm64

# Run both sequentially, with macOS first.
just test-systemwide-macos-linux-arm64
```

These gates run daemon and state, real Unix-socket IPC, HAL protocol and streaming, and Configbar model suites. Process-level scenarios start `sotf-daemon` with `SOTF_SYSTEMWIDE_DRIVER=lab` in isolated temporary runtime directories. They exercise coherent snapshots, 2 to 10 to 2 channel changes, transactional plugin artifact rejection, shutdown, and restart without installing or touching the CoreAudio HAL bundle. The macOS gate runs the Rust HAL, shared-protocol, daemon, and real local Unix-socket IPC tests, package-scoped strict Clippy, and Swift type-checks for the menu-bar client and HAL driver. Its expanded Swift and Rust sequence workload defaults to the release Rust worker. Set `SOTF_HAL_WORKER_PROFILE=debug` for a separate debug-worker diagnostic run. The Linux recipe builds a pinned test image and runs the portable HAL streaming guards, shared-protocol tests, daemon component and IPC tests, and package-scoped strict Clippy natively under `linux/arm64`. Its Cargo registry, Git checkout, and target caches are stored in named Docker volumes and the source tree is mounted read-only.

On native Windows, with Python 3.11 or later, the Rust MSVC toolchain, and the Windows SDK, run from the same sibling-checkout layout:

```powershell
py -3 scripts/test_systemwide_windows.py
```

This entry point uses isolated lab-daemon state, runs the Windows ACL and loopback-authentication tests, engine regressions, capture-closure and latency measurements, and strict lint. It writes per-step logs and a source-checked component report under `target/systemwide-windows-gate`. It refuses other platforms and Wine before creating output or starting processes. Its success does not complete two-account ACL, physical capture and output, device-event, or deadline acceptance. These remain explicit pending fields in the report. Native Windows execution of this new gate has not yet been performed. For the separate cable-to-output signal and recovery check, see [Windows capture qualification](docs/windows-capture-qualification.md).

Neither gate installs the HAL bundle or changes the system output device. The ignored installed-HAL tests remain a manual macOS smoke layer. Run `just systemwide-lab` for the implemented isolated real-daemon scenarios and HAL and Configbar simulator coverage described in [ARCHITECTURE.md](ARCHITECTURE.md#debugging-without-installing-and-manual-testing). Device-loss, sleep and wake, helper-resurrection, and captured-audio scenarios still require additional simulator and installed-system evidence.

The macOS package reports its active lifecycle step in Installer. Package script output is also retained at `/Library/Logs/SotF/installer.log`. On a script failure, a SotF dialog offers to open that log in Console. The system PackageKit record remains available at `/var/log/install.log`. The postinstall daemon smoke test polls with per-poll progress lines and fails fast on confirmed terminal faults. When the previously selected output device is offline, the daemon falls back to the default-safe output and keeps the missing selection as the desired device. Snapshots show this as an `output_device_fallback` warning. Power the device on or pick another output in SotF Systemwide. Only a daemon with no safe output at all warns without failing the install.

## Runtime safety contract

- Configbar lifecycle probes use daemon `ping`, which does not acquire engine, pipeline, driver, or key-manager state locks. Full status and mutation requests retain separate bounded deadlines and configuration parsing stays size-bounded and off the main thread.
- Pipeline-changing IPC commands, automatic playback startup, and driver-initiated reconfiguration share one transition lock. Snapshot reads take the same lock. Configbar renders configuration status from `get_snapshot` and generation-tagged UI intents get rejected when a newer pipeline committed before they execute.
- Daemon device enumeration and RoomEQ output-channel capability checks use a short-lived, generation-tagged registry, which avoids repeated synchronous CPAL probes during Configbar recovery polling and consecutive configuration loads.
- Daemon `engine_ready` commits only after the physical output stream reports its first hardware callback. Startup failure leaves readiness false and enters transactional pipeline recovery.
- When HAL capture resumes after at least thirty seconds idle, the daemon transactionally rebuilds the currently applied physical playback stream once. Configbar also coalesces overlapping plugin-rack refreshes. Stale-generation mutations refresh daemon-owned state and require an explicit retry.
- A daemon acquires process-lifetime ownership locks for its canonicalized control socket, HAL shared memory, HAL-readable key copy, and daemon-private key before construction, key rotation, or stale-socket cleanup. Distinct control sockets therefore cannot share and rotate one active transport.
- Runtime parents are checked for ownership and tightened to `0700` when they are user-owned. The explicit legacy `/tmp/autoeq_audio.sock` mode is the only shared-sticky-directory exception and never uses a symlink.
- SIGINT and SIGTERM perform the same shutdown path as an IPC shutdown: clear HAL readiness, stop the engine, close retained client sockets, join every client handler and the watcher, and remove only the daemon's verified Unix socket.
- Shared-memory protocol v8 identifies coherent requests and acknowledgements, carries actual and restored geometry, and publishes volume and mute atomically. Rust and Swift IO paths honor bounded quiescence and preserve interleaved frames. The HAL and daemon require matching protocol builds.
- The daemon rotates the shared-audio key once per process lifetime before opening the transport. It atomically publishes a daemon-private copy and a mode-0600 HAL-readable copy because sandboxed CoreAudio cannot read the private path. Both remain inside the same-UID trust boundary.
- Audio load requests accept only canonicalized, same-owner, non-symlink regular files from 1 byte through 64 GiB and verify device and inode before the engine opens them.
- `dump_state` reports metering and pipeline-reload request latency, response size, and budget-exceed telemetry for release diagnostics.
- `get_metering` returns a complete cached observation during a pipeline transition, with its original generation and `observation` age and availability. Before any observation exists, the zero payload is explicitly unavailable and its generation is null. Clients should honor those observation fields.
- Rust and Swift access the shared-memory header with matching acquire and release atomics and a tested C layout.
- CoreAudio callback staging is preallocated to the maximum supported HAL geometry and encrypted IO refuses to allocate on the real-time path.
- The HAL output boundary publishes readiness only after flushing and priming one negotiated buffer of silence. Its fixed latency contract is target fill plus the Swift device latency and safety offset. Failed priming leaves the ring empty and quiesced.
- Compile Swift with `SOTF_AUDIO_TRACE` only for explicit audio-path tracing.

## IPC protocol

JSON-over-Unix-socket, one object per line. Example:

Plugin artifacts may be linear racks or validated DAGs. Engine graph artifacts use stable node IDs, explicit edges, channel counts, parameters, and bypass:

```json
{"command":"load_plugin_artifact","artifact":{"graph":{
  "nodes":[
    {"id":1,"plugin_type":"gain","parameters":{"gain_db":-3.0},"input_channels":2,"bypassed":false},
    {"id":2,"plugin_type":"eq","parameters":{"filters":[]},"input_channels":2,"bypassed":false}
  ],
  "edges":[{"from_node":1,"to_node":2}]
}}}
```

Graph candidates validate and apply transactionally. Configbar retains the rack for linear topology and opens its graph editor for DAG topology.

```json
{"command": "load_plugins", "plugins": [
  {"plugin_type": "hal_input",  "parameters": {"channels": 2}},
  {"plugin_type": "eq",         "parameters": {"filters": [{"filter_type": "peak", "frequency": 1000, "q": 1.5, "gain_db": 3.0}]}},
  {"plugin_type": "hal_output", "parameters": {"channels": 2}}
]}
```

## Crates

| Crate | Lib name | Purpose |
|---|---|---|
| `driver-common` | `driver_common` | Platform-agnostic `AudioDriver` trait and `NullDriver` fallback |
| `driver-hal` | `driver_hal` | macOS CoreAudio HAL shared-memory bridge, encrypted with ChaCha20-Poly1305 |
| `daemon` | `sotf-daemon` | Background daemon binary that coordinates driver, engine, plugins, and IPC |

This repository contains only the daemon crate. Driver crates are in the sibling `sotf-daw` repo. See [ARCHITECTURE.md](ARCHITECTURE.md) for the full layout.

- [daemon/README.md](crates/daemon/README.md)
- [driver-hal README](../sotf-daw/crates/driver-hal/README.md)
- [daemon/configbar/README_CONFIGURATION.md](crates/daemon/configbar/README_CONFIGURATION.md)

`just bench-lab-latency` runs the real engine with a paced synthetic capture source and an inspectable simulated output. It verifies sequence-marked PCM at 2/8/32 input channels, 48/96/192 kHz, and 64/128/512 frames with unity and half gain. The 32-channel cases select 16 outputs. Reports in `target/lab-latency/report.json` retain raw timestamp pairs, source and binary hashes, latency quantiles, silence counts, and process CPU time. These measurements include observer overhead and do not qualify hardware latency or deadlines. Matching `sources-before.json` and `sources-after.json` manifests accompany a qualified report. Source changes withhold qualification, retain both snapshots, and name the changed paths. A stale qualified report is removed before a run.

## Annex A: Original workspace README

System-wide audio processing subsystem for SOTF. Captures audio from the OS mixer, processes it through the plugin chain, and outputs to physical audio devices.

## Architecture

For a full component review, state-ownership analysis, and Mermaid use-case
diagrams, see [ARCHITECTURE.md](ARCHITECTURE.md).

```text
macOS Audio Apps (Safari, Spotify, ...)
         |
         v
  HAL Driver (virtual audio device, Swift)
         |
    shared memory (/tmp/sotf-{uid}/audio.shm)
         |
         v
  Daemon (Rust, sotf-daemon binary)
    - reads audio via AudioDriver trait
    - runs plugin chain (EQ, upmixer, compressor, ...)
    - writes to output device via cpal
         |
         v
  Physical speakers / headphones
```

The daemon remembers the last physical output device that completed a
successful pipeline transition. On the next cold start it restores that device
before opening playback; `SOTF_OUTPUT_DEVICE` remains the explicit override.
Persisted virtual/loopback device names are ignored to preserve the no-feedback
invariant.

External processes (Swift menubar app, GPUI configbar) control the daemon over a Unix domain socket with a JSON line protocol.
Configbar mutations are serialized off the main thread; its status and
metering polls reuse a reconnecting client connection. A live daemon started by
launchd or a developer is adopted rather than killed and replaced.

The macOS installer registers daemon and Configbar as per-user LaunchAgents.
Runtime logs are `~/Library/Logs/SotF/sotf-daemon.log`,
`~/Library/Logs/SotF/sotf-systemwide.log`, and
`~/Library/Logs/SotF/sotf-systemwide.error.log`; files at least 10 MiB are
rolled to `.1` during upgrades. The final installer component starts Configbar
through the console user's launchd domain and verifies the installed executable
stays running.

Configbar device, channel, sample-rate, and buffer-size changes are submitted as
one generation-checked `apply_configuration` transaction. The daemon validates
the complete requested format and physical output before mutating HAL or the
engine, temporarily ramps active output to mute during replacement, and restores
the complete previous driver format and pipeline if the requested transition
fails.

## Crates

| Crate | Lib name | Purpose |
|---|---|---|
| `driver-common` | `driver_common` | Platform-agnostic `AudioDriver` trait + `NullDriver` fallback |
| `driver-hal` | `driver_hal` | macOS CoreAudio HAL shared-memory bridge (encrypted via ChaCha20-Poly1305) |
| `daemon` | `sotf-daemon` | Background daemon binary; coordinates driver, engine, plugins, IPC |

### Platform support

- **macOS**: Full support via CoreAudio HAL driver (`--features hal`)
- **Linux**: The Linux installer (`.run` self-extracting archive or `.deb`
  package) deploys `sotf-daemon` (systemd user unit), `sotf-tray` (system
  tray + GPUI configuration window with XDG autostart), `sotf-ctl` (CLI for
  inspecting and configuring the daemon), and the "SotF Virtual" PipeWire
  sink (`10-sotf-virtual-sink.conf`). Select "SotF Virtual" as the system
  output and the daemon captures its monitor through the native PipeWire
  driver, processes it, and plays to the output chosen in SotF (via
  `sotf-tray` or `sotf-ctl config`). The cpal
  capture driver remains available (`SOTF_SYSTEMWIDE_DRIVER=cpal`) for
  ALSA-only setups with an explicit `SOTF_CAPTURE_DEVICE`. The daemon
  never captures the default microphone by mistake: with no monitor
  source available it stays inactive and says why in the log. `NullDriver` remains the status-only fallback.
- **Windows**: Route the source apps to a virtual cable and set
  `SOTF_CAPTURE_DEVICE` to the full name of its recording endpoint. Select
  a separate playback device for processed audio. With no selection,
  capture stays inactive. If the named endpoint disconnects, the daemon
  waits for a unique match to return.
- **Fallback**: `NullDriver` compiles everywhere, reports `platform_supported: false`

## Building

```bash
# macOS with HAL support
cargo build -p sotf-daemon --features hal --release

# Any platform (NullDriver fallback)
cargo build -p sotf-daemon --release

# Windows: packaged sotf-daemon.exe (+ dist\ zip); -Configuration Dist
# -StaticCrt cuts a self-contained shipping exe, -NoPackage only builds
powershell -ExecutionPolicy Bypass -File scripts/build-windows.ps1
# or: just build-windows / just dist-windows
```

## Running

Distribution filenames and installer platform restrictions come from the
assembled app, daemon, and required HAL executable slices. ARM64-only payloads
use `macos-arm64`; `macos-universal` requires both ARM64 and x86_64 in every
required executable. Missing or mixed-architecture payloads stop packaging.
The explicit `--no-hal` build option omits HAL; a missing HAL build does not
silently select that option.

```bash
# Start the daemon
cargo run --bin sotf-daemon --features hal --release

# The daemon listens on a Unix socket at:
#   /tmp/sotf-{uid}/daemon.sock  (secure, default)
#   /tmp/autoeq_audio.sock       (legacy, SOTF_LEGACY_SOCKET=1)
```

### Automated tests

`just bench-hal-transport` runs optimized Swift/Rust transport fixtures across
2/8/32 channels, 48/96/192 kHz and 64/128/512 frames, both encrypted and plaintext,
idle and under control churn. It checks every accepted sample and writes
`target/hal-transport-metrics/report.json`, alongside isolated HAL callback
allocation/timing measurements. These host fixtures do not qualify physical
audio deadlines or installed-HAL lifecycle behavior.

`just bench-ipc-control` runs the release lab daemon through fresh-connection
control-load measurements and writes `target/ipc-control-metrics/report.json`
(under `CARGO_TARGET_DIR` when set). It uses private runtime state and keys,
measures ping/snapshot/metering tails, and verifies post-load audio progress.
This also runs in the native macOS/Linux gate; physical audio latency and
Windows authentication load require separate qualification.

Run the committed systemwide contract/component gates from the repository root:

```bash
just test-systemwide-macos
just test-systemwide-linux-arm64

# Run both sequentially, with macOS first.
just test-systemwide-macos-linux-arm64
```

This runs the daemon/state, real Unix-socket IPC, HAL protocol/streaming, and
Configbar model suites. The process-level scenarios start `sotf-daemon` with
`SOTF_SYSTEMWIDE_DRIVER=lab` in isolated temporary runtime directories. They
exercise coherent snapshots, 2 → 10 → 2 channel changes, transactional plugin
artifact rejection, shutdown, and restart without installing or touching the
CoreAudio HAL bundle.
The macOS gate runs the Rust HAL, shared-protocol, daemon, and real local
Unix-socket IPC tests; package-scoped strict Clippy; and Swift type-checks for
the menu-bar client and HAL driver. Its expanded Swift/Rust sequence workload
defaults to the release Rust worker; set `SOTF_HAL_WORKER_PROFILE=debug` for a
separate debug-worker diagnostic run. The Linux recipe builds a pinned test image
and runs the portable HAL streaming guards, shared-protocol tests, daemon
component/IPC tests, and package-scoped strict Clippy natively under
`linux/arm64`. Its Cargo registry, Git checkout, and target caches live in named
Docker volumes; the source tree is mounted read-only.

On native Windows, with Python 3.11+, the Rust MSVC toolchain and Windows SDK,
run from the same sibling-checkout layout:

```powershell
py -3 scripts/test_systemwide_windows.py
```

This entry point uses isolated lab-daemon state, runs the Windows ACL and
loopback-authentication tests, engine regressions, capture-closure and latency
measurements, and strict lint. It writes per-step logs and a source-checked
component report under `target/systemwide-windows-gate`. It refuses other
platforms and Wine before creating output or starting processes. Its success
does not complete two-account ACL, physical capture/output, device-event or
deadline acceptance; these remain explicit pending fields in the report.
Native Windows execution of this new gate has not yet been performed.
For the separate cable-to-output signal and recovery check, see
[Windows capture qualification](docs/windows-capture-qualification.md).

Neither gate installs the HAL bundle or changes the system output device. The
ignored installed-HAL tests remain a manual macOS smoke layer. Run
`just systemwide-lab` for the implemented isolated real-daemon scenarios and
HAL/Configbar simulator coverage described in
[ARCHITECTURE.md](ARCHITECTURE.md#debugging-without-installing-and-manual-testing).
Device-loss, sleep/wake, helper-resurrection, and captured-audio scenarios still
require additional simulator and installed-system evidence.

The macOS package reports its active lifecycle step in Installer. Package
script output is also retained at `/Library/Logs/SotF/installer.log`; on a
script failure, a SotF dialog offers to open that log in Console. The system
PackageKit record remains available at `/var/log/install.log`. The
postinstall daemon smoke test polls with per-poll progress lines and fails
fast on confirmed terminal faults. When the previously selected output
device is offline, the daemon falls back to the default-safe output and
keeps the missing selection as the desired device (visible as an
`output_device_fallback` warning in snapshots); power the device on or pick
another output in SotF Systemwide. Only a daemon with no safe output at all
warns without failing the install.

## Runtime safety contract

- Configbar lifecycle probes use daemon `ping`, which does not acquire engine,
  pipeline, driver, or key-manager state locks. Full status and mutation
  requests retain separate bounded deadlines; configuration parsing is
  size-bounded and off the main thread.
- Pipeline-changing IPC commands, automatic playback startup, and
  driver-initiated reconfiguration share one transition lock. Snapshot reads
  take the same lock, and Configbar renders configuration status from
  `get_snapshot`; generation-tagged UI intents are rejected if a newer
  pipeline committed before they execute.
- Daemon device enumeration and RoomEQ output-channel capability checks use a
  short-lived, generation-tagged registry, avoiding repeated synchronous CPAL
  probes during Configbar recovery polling and consecutive configuration loads.
- Daemon `engine_ready` is committed only after the physical output stream
  reports its first hardware callback. Startup failure leaves readiness false
  and enters transactional pipeline recovery.

- When HAL capture resumes after at least thirty seconds idle, the daemon
  transactionally rebuilds the currently applied physical playback stream once.
  Configbar also coalesces overlapping plugin-rack refreshes; stale-generation
  mutations refresh daemon-owned state and require an explicit retry.
- A daemon acquires process-lifetime ownership locks for its canonicalized
  control socket, HAL shared memory, HAL-readable key copy, and daemon-private
  key before construction, key rotation, or stale-socket cleanup. Distinct
  control sockets therefore cannot share and rotate one active transport.
- Runtime parents are checked for ownership and tightened to `0700` when they
  are user-owned; the explicit legacy `/tmp/autoeq_audio.sock` mode is the
  only shared-sticky-directory exception and never uses a symlink.
- SIGINT/SIGTERM performs the same shutdown path as an IPC shutdown: clear HAL
  readiness, stop the engine, close retained client sockets, join every client
  handler and the watcher, and remove only the daemon's verified Unix socket.
- Shared-memory protocol v8 identifies coherent requests and acknowledgements,
  carries actual/restored geometry, and publishes volume/mute atomically. Rust
  and Swift IO paths honor bounded quiescence and preserve interleaved frames;
  the HAL and daemon require matching protocol builds.
- The daemon rotates the shared-audio key once per process lifetime before
  opening the transport. It atomically publishes a daemon-private copy and a
  mode-0600 HAL-readable copy because sandboxed CoreAudio cannot read the
  private path; both remain inside the same-UID trust boundary.
- Audio load requests accept only canonicalized, same-owner, non-symlink
  regular files from 1 byte through 64 GiB and verify device/inode before the
  engine opens them.
- `dump_state` reports metering and pipeline-reload request latency, response
  size, and budget-exceed telemetry for release diagnostics.
- `get_metering` returns a complete cached observation during a pipeline
  transition, with its original generation and `observation` age/availability.
  Before any observation exists, the zero payload is explicitly unavailable
  and its generation is null. Clients should honor those observation fields.
- Rust and Swift access the shared-memory header with matching acquire/release
  atomics and a tested C layout.
- CoreAudio callback staging is preallocated to the maximum supported HAL
  geometry; encrypted IO refuses to allocate on the real-time path.
- The HAL output boundary publishes readiness only after flushing and priming
  one negotiated buffer of silence. Its fixed latency contract is that target
  fill plus the Swift device latency and safety offset; failed priming leaves
  the ring empty and quiesced.
- Compile Swift with `SOTF_AUDIO_TRACE` only for explicit audio-path tracing.

## IPC protocol

JSON-over-Unix-socket, one object per line. Example:

Plugin artifacts may be linear racks or validated DAGs. Engine graph artifacts
use stable node IDs, explicit edges, channel counts, parameters, and bypass:

```json
{"command":"load_plugin_artifact","artifact":{"graph":{
  "nodes":[
    {"id":1,"plugin_type":"gain","parameters":{"gain_db":-3.0},"input_channels":2,"bypassed":false},
    {"id":2,"plugin_type":"eq","parameters":{"filters":[]},"input_channels":2,"bypassed":false}
  ],
  "edges":[{"from_node":1,"to_node":2}]
}}}
```

Graph candidates validate and apply transactionally. Configbar retains the rack
for linear topology and opens its graph editor for DAG topology.

```json
{"command": "load_plugins", "plugins": [
  {"plugin_type": "hal_input",  "parameters": {"channels": 2}},
  {"plugin_type": "eq",         "parameters": {"filters": [{"filter_type": "peak", "frequency": 1000, "q": 1.5, "gain_db": 3.0}]}},
  {"plugin_type": "hal_output", "parameters": {"channels": 2}}
]}
```

## Sub-crate documentation

`just bench-lab-latency` runs the real engine with a paced synthetic capture
source and an inspectable simulated output. It verifies sequence-marked PCM at
2/8/32 input channels, 48/96/192 kHz and 64/128/512 frames with unity and half
gain. The 32-channel cases select 16 outputs. Reports in
`target/lab-latency/report.json` retain raw timestamp pairs, source/binary hashes,
latency quantiles, silence counts and process CPU time. These measurements
include observer overhead and do not qualify hardware latency or deadlines.
Matching `sources-before.json` and `sources-after.json` manifests accompany a
qualified report. Source changes withhold qualification, retain both snapshots
and name the changed paths; a stale qualified report is removed before a run.

This repo contains only the daemon crate; driver crates live in the sibling
`sotf-daw` repo (see `ARCHITECTURE.md` for the full layout):

- [daemon/README.md](crates/daemon/README.md)
- [driver-hal README](../sotf-daw/crates/driver-hal/README.md)
- [daemon/configbar/README_CONFIGURATION.md](crates/daemon/configbar/README_CONFIGURATION.md)

### Security Note on macOS Loopback Recording

The public `"SotF Input"` CoreAudio loopback recording stream is disabled in
production HAL builds (since 0.7.20) so arbitrary local apps cannot record the
system audio mix without user consent. Keep SOTF's hardware output set to a
physical device.

## Annex B: Glossary and acronyms

| Term | Definition |
|---|---|
| <a id="glossary-hal"></a>HAL | Hardware Abstraction Layer. On macOS, the CoreAudio HAL driver presents the SotF virtual device and exchanges audio with the daemon through shared memory. |
| <a id="glossary-ipc"></a>IPC | Inter-process communication. The daemon accepts JSON line commands over a per-user Unix domain socket or a Windows named pipe. |
| <a id="glossary-dsp"></a>DSP | Digital signal processing. The plugin chain applies effects such as equalization and upmixing to captured audio. |
| <a id="glossary-json"></a>JSON | JavaScript Object Notation. The wire format for one command or response per line on the control socket. |
| <a id="glossary-uid"></a>UID | User ID. The daemon trusts processes that share the owning user ID and restricts socket access to that user. |
| <a id="glossary-ae"></a>AEAD | Authenticated encryption with associated data. ChaCha20-Poly1305 provides the encrypted HAL transport. |
| <a id="glossary-cpal"></a>CPAL | Cross-platform audio library. The daemon uses CPAL for physical capture and playback on non-HAL paths. |

