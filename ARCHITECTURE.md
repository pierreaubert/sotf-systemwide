# Systemwide Architecture

**Date:** 2026-12-27
**Version:** 0.1
**Author:** SotF project maintainers


This document describes the systemwide audio subsystem: a background daemon, a platform capture driver, and control clients that share one plugin chain and one output device. The daemon owns pipeline state. The HAL driver presents the virtual device on macOS. Control clients request changes through JSON lines over a per-user socket and never mutate pipeline state directly.

## Scope and platform paths

The macOS path uses the CoreAudio HAL driver and encrypted shared memory. The Linux path uses a PipeWire virtual sink and monitor capture, with CPAL capture as the explicit ALSA-only option. The Windows path uses a virtual cable, a separate playback device, and a named pipe. Every path runs the same plugin chain and the same daemon IPC surface. The full component review, state-ownership analysis, and use-case diagrams remain in [Annex A: Original architecture review](#annex-a-original-architecture-review).

## Component view

The daemon reads captured frames through the `AudioDriver` trait, runs the engine and plugin chain, and writes to the physical output through CPAL. Control clients connect over the per-user socket. The shared-memory transport carries frames, geometry, volume, and mute state between the HAL driver and the daemon. The daemon rotates the shared-audio key once per process lifetime and publishes a daemon-private copy plus a mode-0600 HAL-readable copy. The HAL-readable copy exists because sandboxed CoreAudio cannot read the private path. Both copies stay inside the same-UID trust boundary.

## Runtime boundaries

Pipeline-changing IPC commands, automatic playback startup, and driver-initiated reconfiguration share one transition lock. Snapshot reads take the same lock. `engine_ready` commits only after the physical output stream reports its first hardware callback. Startup failure leaves readiness false and enters transactional pipeline recovery. When HAL capture resumes after at least thirty seconds idle, the daemon transactionally rebuilds the currently applied physical playback stream once.

A daemon acquires process-lifetime ownership locks for its canonicalized control socket, HAL shared memory, HAL-readable key copy, and daemon-private key before construction, key rotation, or stale-socket cleanup. Distinct control sockets therefore cannot share and rotate one active transport. Runtime parents are checked for ownership and tightened to `0700` when user-owned. The explicit legacy `/tmp/autoeq_audio.sock` mode is the only shared-sticky-directory exception and never uses a symlink. SIGINT and SIGTERM perform the same shutdown path as an IPC shutdown and remove only the daemon's verified Unix socket.

## IPC model

Commands arrive as JSON lines on the per-user socket. Mutations run behind bounded deadlines and the transition lock. `ping` does not acquire engine, pipeline, driver, or key-manager state locks. `get_metering` returns a complete cached observation during a pipeline transition, with its original generation and observation age and availability. Before any observation exists, the zero payload is explicitly unavailable and its generation is null. `dump_state` reports metering and pipeline-reload request latency, response size, and budget-exceed telemetry for release diagnostics. Audio load requests accept only canonicalized, same-owner, non-symlink regular files from 1 byte through 64 GiB and verify device and inode before the engine opens them.

## Use cases

The review covers these use cases in detail. Start the toolbar: the Configbar adopts a reachable daemon instead of terminating processes it did not launch. Play music: the daemon captures the system mix, runs the plugin chain, and writes to the physical output. Add a plugin: graph candidates validate and apply transactionally, and Configbar keeps the rack for linear topology and opens the graph editor for DAG topology. Rotate the encryption key: the daemon rotates once per process lifetime before opening the transport. Reconfigure the driver: Configbar submits one generation-checked `apply_configuration` transaction, the daemon validates the complete requested format and physical output before mutating HAL or the engine, ramps active output to mute during replacement, and restores the complete previous driver format and pipeline when the transition fails.

## Installation and upgrade lifecycle

The macOS installer registers the daemon and Configbar as per-user LaunchAgents and reports its active lifecycle step in Installer. Package script output is retained at `/Library/Logs/SotF/installer.log` and the postinstall smoke test polls with per-poll progress lines and fails fast on confirmed terminal faults. When the previously selected output device is offline, the daemon falls back to the default-safe output and keeps the missing selection as the desired device. Snapshots show this as an `output_device_fallback` warning. Only a daemon with no safe output at all warns without failing the install.

## Maintenance policy

The review in [Annex A: Original architecture review](#annex-a-original-architecture-review) records the October 2026 audit hardening work, the invariants to preserve, the proposed migration plan, and the architecture improvement proposals. The invariants matter most for future changes: the virtual device stays an input source only, virtual and loopback devices never become the physical output, and pipeline transitions stay transactional. Debugging without installing uses `just systemwide-lab` and the isolated lab driver with `SOTF_SYSTEMWIDE_DRIVER=lab` in temporary runtime directories. Device-loss, sleep and wake, helper-resurrection, and captured-audio scenarios still require additional simulator and installed-system evidence.

## Measurement boundaries

`just bench-hal-transport` covers 2/8/32 channels, 48/96/192 kHz, and 64/128/512 frames in encrypted and plaintext modes, idle and under control churn. `just bench-ipc-control` measures ping, snapshot, and metering tails through fresh connections. `just bench-lab-latency` verifies sequence-marked PCM with unity and half gain. These host fixtures do not qualify physical audio deadlines or installed-HAL lifecycle behavior. Native Windows execution of the new Windows gate has not yet been performed.

## Annex A: Original architecture review

This document reviews the current `crates/systemwide` architecture and records a
direction for making state ownership clearer and the system easier to debug
without installing the macOS HAL package for every test cycle.

## Maintenance Policy

`ARCHITECTURE.md` is a maintained project document, not a one-time review
artifact. Keep it current with the same discipline as the systemwide `README`
and project changelog.

Update this document whenever a change affects:

- component responsibilities or process boundaries;
- state ownership, desired/applied state, or shared-memory protocol fields;
- user-visible runtime flows such as startup, playback, plugin loading, key
  rotation, device recovery, installation, or upgrades;
- debugging, test strategy, or manual recovery procedures;
- safety invariants around CoreAudio, real-time callbacks, physical output
  device selection, encryption, or installer lifecycle.

## October 2026 audit hardening

Implementation and remaining verification are tracked in
`AUDIT-FIXES-20261018.md` and private issue `sotf-systemwide#1`.

- Shared protocol v8 publishes request/ACK tuples under a bounded control gate,
  with 64-bit request identities and an actual channel acknowledgement field.
  The identity survives daemon debounce and CoreAudio perform/abort callbacks;
  obsolete ACKs cannot clear newer requests. Geometry commits only update live
  ring geometry. Contended ACKs are retained for control-thread retry, and HAL
  readiness stays withdrawn while acknowledgement is pending. Daemon restart
  atomically publishes a fresh rendezvous and request identity, preserving user
  volume while discarding poisoned gates. The HAL retires the old immutable
  object through mapping leases; its extent never changes. Audio IO never
  acquires the control gate.
- User scalar/mute/generation now occupy one atomic 64-bit word. Partial scalar
  and mute updates use CAS to preserve the other writer's field. The old v7
  words remain reserved in the layout. The v8 header is 184 bytes; its aligned
  audio offset remains 192 bytes. Both peers reject incompatible versions;
  HAL and daemon must be updated together.
- `audio.shm` is a 32-byte rendezvous record, never a mapped audio file.
  Audio lives in an allocated, unlinked Darwin POSIX shared-memory object,
  whose extent cannot be truncated after allocation. A nonce-named Unix broker
  authenticates peers and passes its descriptor; receivers validate object
  type, owner, immutable extent and bounded length before mapping it. Production
  Rust and Swift refuse legacy file mappings. Fixture access is explicitly unsafe
  in Rust and compiled into Swift tests only.
- Every geometry reset, queue flush and encryption transition advances a ring
  identity under the IO exclusion gate. Cached decrypted samples carry that
  identity, so a same-format reset or A→B→A transition cannot revive old samples.
  The daemon publishes encryption mode, key fingerprint and optional flush as
  one checked control transaction.
- Engine output width, device and access mode arrive as one retained snapshot
  tagged by the actual output-stream identity. Synchronous reconfiguration
  receipts install that identity before state commit, rejecting retired-stream
  metadata and statistics. Daemon freshness includes the stream identity.
- Recoverable output incidents carry typed causes, stable IDs and explicit
  callback-proven resolution receipts. They survive stream replacement and
  cannot clear unrelated fatal errors. The supervisor withdraws readiness for
  an active incident and requires resolution plus fresh progress to restore it.
- Swift validates protocol version, bounded geometry, mapped coverage, and
  cursors before publishing driver readiness. Failed initialization discards
  the mapping. IO reserves its transport bit before copying and uses bounded
  geometry/cursor snapshots; only the consumer advances the read cursor.
  Full rings reject incoming data instead of overwriting a reader's payload.
- Encryption key discovery remains maintenance work. Immutable cipher slots
  are pinned for the entire realtime operation; inactive-slot replacement and
  final reclamation happen on the maintenance writer. The timestamp callback
  reads preallocated atomic snapshots rather than taking the clock mutex.
- Cipher and mapping slot reuse uses an exclusive writer gate, closing the
  delayed-reader race. Callback acquisition has a finite retry bound and
  returns silence/drops input on contention rather than waiting.
- Console transport identity is checked from maintenance and client lifecycle
  control calls. A change closes callback admission, waits for pinned readers,
  retires both mappings, clears pending configuration and loopback PCM, and
  reloads the new user's key. Missing replacement resources keep capture gated.
  Actual fast-user-switch timing still requires native OS validation.
- Device property callbacks publish atomic bits; the watcher consumes at most
  one of each event per pass. Repeated events cannot grow an unbounded queue.
  Debounced configuration work is discarded after a newer control intent.
- IPC volume changes and driver-volume application share the transition guard,
  so temporary reconfiguration mute is not published as user mute. Successful
  volume generations are committed only after both gain/mute operations succeed.
- Startup carries a separate intent epoch, including Stop/Pause intents that
  do not commit a new configuration. It checks supersession under the pipeline
  mutation guard before applying work. Device waits do not retain the state
  mutex, and terminal timeout paths retain a recovery explanation.
- Status reads do not heal readiness. The supervisor tracks frame-receive,
  callback and frame-write advances per pipeline generation and engine epoch.
  The seven-second control freshness window accommodates the shared engine's
  five-second stats publication; it is not an audio deadline guarantee.
  Snapshots use the transition guard opportunistically. During a transition
  they return one complete cached observation with `observation.age_ms`,
  `observation.available`, and `observation.transition_in_progress`; clients
  must treat a cached observation as historical. Before the first complete
  observation, only the schema and unavailable-transition metadata are returned.
- Route callers commit the actual output's profile identity before syncing the
  successful live chain. Automatic fallback uses its assigned profile or a
  separate empty unconfigured profile, and restoration recalls the original
  output's profile. Live edits preserve the actual fallback route and the
  preferred hardware selection. A newly changed route rejects a concurrent
  DSP edit so it can be retried against the correct output. Failed apply/rollback
  does not persist the incoming chain under the outgoing profile. No-op and
  timing-only commands do not autosave an unchanged live chain.
- Output processing timing is owned by `SystemwideState` separately from the
  native capture endpoint's rate and block size. Explicit `CaptureSource`
  inputs use the shared engine's resampler; native negotiation changes source
  geometry without silently replacing output timing. Snapshots expose both.
  Lab and CPAL capture sources carry real samples into the engine; NullDriver
  is status-only and cannot start a successful systemwide playback pipeline.
  Live capture resampling uses the engine's preallocated output staging, so
  every DSP block respects the negotiated processing frame count even when
  the native rate differs. Partial output is retained for the next block.
- Startup recovery retains a single retry worker and uses the latest intent
  epoch after idle driver reconfiguration or delayed capture readiness. An
  explicit Pause/Stop disables automatic startup; unavailable capture cannot
  open an output and report successful playback. Failed resume falls back to
  rebuilding the stream.
- Windows authentication is admitted to bounded, owned handshake workers.
  Runtime directories and token files are pinned and checked with Win32 handles;
  new runtime directories, port files and tokens receive an explicit account
  owner and protected owner-only DACL at creation. Missing directory parents
  use the same descriptor; existing final directories must pass owner and
  non-reparse checks before protection. Both rendezvous publishers use exclusive
  creation, sync and rename, and failed creation never unlinks a planted stage.
  Clients validate the port file before connecting or sending a credential;
  port reads are bounded to 32 bytes. Listener startup rejects untrusted existing
  rendezvous entries before liveness probes or stale reclamation. Legacy inherited
  or foreign entries require separate migration/acceptance; they are not silently
  adopted. Unix poll/Windows WSAPoll wake accepts on readiness without the
  previous 50 ms accept-loop polling penalty.
- Installer writes below a user's home, including log rotation and plist
  preparation, run with that user's privileges. The readiness log offset is
  captured before launching the daemon, and log reads/smoke probes run as the
  console user too.
- The normal macOS lab executes the Swift HAL behavioral suite. Hardware
  capture tests require explicit opt-in; callback queue/error tests remain
  device-free. Marked samples through gain and both monitors, native-rate
  resampling, profile round trips/restarts, paused resume, long-idle rebuild,
  and startup supersession are behavioral regressions. Physical devices,
  installed-driver lifecycle and release deadline measurements remain native
  acceptance work. Joint protocol/engine findings are listed in the audit ledger.
- The Swift gate builds both Rust workers into one explicit Cargo target
  directory. Shipping-direction stress sends 32,768 sequence-marked frames
  from Swift to the production Rust HAL reader for plaintext/encrypted stereo
  and eight-channel layouts. It forces full-ring rejection before consumption
  and verifies every sample across repeated wraps and mismatched block sizes.
  The macOS aggregate also runs all Python script fixtures.

## Scope

`systemwide` is the SOTF subsystem that captures operating-system audio,
processes it through the SOTF plugin engine, and sends the processed signal to a
physical output device. On macOS, with the `hal` feature, the capture side is a
CoreAudio HAL virtual device; the full HAL systemwide path is macOS-only (the
`driver-hal` crate gates its driver, encryption, and shared-memory modules and
its `HalDriver` exports behind `cfg(target_os = "macos")`). On Linux the daemon
by default captures the system mix through the native PipeWire monitor driver
(`PipeWireCaptureDriver`, an input stream targeted at the SotF Virtual sink's
monitor) on GNU builds with the `pipewire-io` feature, or through the `cpal`
capture driver with a manager-resolved monitor/virtual endpoint on other Linux
builds. On Windows capture uses a WASAPI input stream through `cpal` — the
recording endpoint named by `SOTF_CAPTURE_DEVICE`, not WASAPI loopback capture
of the output device — and stays inactive when no endpoint is configured.
Every other platform, including macOS builds without the `hal` feature, falls
through default driver selection (absent an explicit
`SOTF_SYSTEMWIDE_DRIVER` override) to `NullDriver`, whose `initialize()` now
returns an error, so capture is explicitly refused — the daemon logs that audio
capture is unavailable and starts no capture pipeline — instead of silently
degrading to a status-only fallback. All platforms keep the same daemon-facing
`AudioDriver` abstraction.

The current code is split into four major surfaces:

| Component | Location | Responsibility |
| --- | --- | --- |
| Configbar toolbar | `crates/daemon/configbar/src/*.swift` | macOS menu bar app, daemon lifecycle, user commands, plugin rack UI, metering UI, hardware-device recovery polling, menu bar status icon |
| Daemon | `crates/daemon/bin/sotf_daemon.rs` | IPC server, command authorization, playback lifecycle, plugin-chain orchestration, output device choice, encryption commands |
| Driver abstraction | `../sotf-daw/crates/driver-common/src/lib.rs` | Cross-platform single-owner `AudioDriver` trait, `DriverStatus`, `DriverConfig`, `ConfigResult`, `DriverError`, `NullDriver` (its `initialize()` errors; no silent fallback) |
| macOS HAL bridge | `../sotf-daw/crates/driver-hal/src/*`, `swift/driver-hal/Sources/*` | Shared-memory protocol, encrypted audio records, CoreAudio HAL driver implementation, Rust `HalDriver` adapter |
| Installer scripts | `scripts/build-systemwide.sh` | App bundle, package/DMG build, running-system quiesce, HAL driver replacement, stale runtime cleanup |

The daemon also depends on the workspace audio engine and plugin stack:
`sotf_audio::manager::AudioEngineManager`, `sotf-engine`, and `sotf-plugins`.

Packaging inspects the assembled menu-bar app, embedded daemon, and required HAL
executable before choosing the distribution architecture. All required
executables must share the same supported slice set. The filename and installer
`hostArchitectures` reflect that set; a thin ARM64 build cannot advertise a
universal package. A required missing HAL bundle stops packaging. HAL is omitted
only when the caller explicitly selects `--no-hal`.

## Review Hardening Status

The July 2026 systemwide review follow-up tightened the existing macOS and
cross-platform fallback paths without claiming new native Linux or Windows
capture drivers:

- Daemon startup acquires process-lifetime ownership locks for every selected
  runtime resource: the control socket, HAL shared-memory file, HAL-readable
  key copy, and daemon-private key. Canonicalized lock paths are sorted and
  deduplicated before acquisition. The winning process owns the complete
  transport before stale-socket handling or encryption-key rotation, so a
  second daemon cannot disturb an active transport merely by selecting a
  different control socket.
- The daemon owns startup key rotation. Every daemon lifetime starts with a
  fresh AEAD key before shared-memory audio begins, which makes resetting the
  frame counter safe; the mmap layer no longer rotates keys behind
  `KeyManager`'s cached state.
- The daemon's per-client handlers remain synchronous because they call
  synchronous engine and driver APIs. Their threads and socket clones are
  retained, completed handlers are reaped, and shutdown closes every retained
  socket and joins every handler before process exit. Configbar dispatches all
  mutations through a serial background queue so UI actions never block the
  main thread. Status and metering polls share one reconnecting JSON-line
  connection rather than creating a daemon thread for every poll. The unused
  Tokio runtime was removed, and immutable available-plugin metadata is cached
  once per process.
- The shared-memory protocol is version 8. Geometry changes use a requested
  channel count plus a quiesce/ack handshake. The atomic `configuring` word is
  also a commit bitset: bit 0 blocks new IO commits, while bits 1 and 2 reserve
  the reader and writer cursor publications. Both Rust and Swift claim the
  relevant bit immediately before publishing a cursor; reconfiguration waits
  for those bits and aborts without changing geometry if the bounded wait
  expires. Reads and writes are frame-aligned and never expose a partially
  published interleaved frame.
- Pipeline mutations are serialized across IPC clients and apply failures roll
  back to the last applied plan when possible. Rollback explicitly restores
  the previous plan's HAL input geometry even when the pre-transition driver
  snapshot is stale after a successful channel-count request.
  A failed transition leaves an explicit recovery diagnostic instead of
  silently claiming that the old audio stream is still live. If both the
  requested apply and restore fail, the
  process-lifetime `pipeline_recovery` state remains set, `engine_ready` stays
  cleared, and status/snapshot responses expose `restart_daemon` as the
  actionable recovery step. The state clears only after a successful apply.
- Every shared header field used across Rust and Swift is accessed atomically.
  Swift uses C11 acquire loads and release stores exposed by
  `BridgingHeader.h`; Rust uses matching atomic types and orderings. Contract
  tests pin the shared-header size and field offsets on both sides.
- The checked-in `driver-hal/shared_memory_layout.json` is the ABI manifest.
  Rust includes and validates it against size, alignment, field count, and
  every field offset; HAL packaging copies the same file into bundle
  resources, and Swift test code loads it from an explicit environment path or
  bundle resource. A source-file-relative fallback is not part of the runtime
  contract.
- Ring capacity is derived from the current atomic geometry rather than a
  process-local cached geometry. Both Swift read and write paths re-check the
  `configuring` gate before publishing ring positions after copying.
- The Swift HAL publishes active channel geometry to `driverDoIOOperation`
  through a C11 atomic snapshot. The CoreAudio IO callback never acquires the
  control-plane `configurationLock`; only successful configuration commits
  update the snapshot, after local ring buffers have been rebuilt.
- The HAL advertises an input stream as well as an output stream. Recording
  clients receive the pre-processing playback mix through `WriteMix` → local
  loopback ring → `ReadInput`, independently of the daemon capture ring. Both
  streams share the active sample rate and channel geometry and receive format
  change notifications. Physical stream format is read-only; clients change
  the device nominal rate and wait for the format notification instead of
  receiving an immediate success for an asynchronously applied change.
- The Swift loopback uses one interleaved SPSC ring with C11 acquire/release
  frame cursors. A block is published with one release store after every
  channel has been copied, so consumers cannot observe a partially published
  multichannel frame.
- Encrypted realtime HAL transport uses the allocation-free caller-buffer
  AEAD core (`RealtimeChaChaPoly`, cross-validated against CryptoKit) on the
  Swift IO path; CryptoKit's `ChaChaPoly` API remains for cold paths, tests,
  and cross-validation only. The daemon enables encryption via
  `set_encryption` when a session cipher is available and syncs the flag
  plus key fingerprint to shared memory. Key observation and reload remain
  maintenance-queue work.
- Both the daemon-private key and HAL-readable key copy are published through
  mode-0600, same-directory temporary files and atomically renamed into place.
  The destination is never removed before replacement, so a raced symlink
  cannot redirect key material; file ownership, type, and mode are verified and
  the parent directory is synced after publication. The second copy is required
  because the sandboxed CoreAudio HAL process cannot read the daemon-private
  path; it contains the same per-session key and is protected by the same
  per-user ownership and publication rules.
- Encryption commands and status expose transport synchronization explicitly:
  `synced`, `pending`, `mismatch`, `unavailable`, or `not_applicable`. A daemon
  key-state change is no longer presented as fully synchronized when the HAL
  mapping is absent or advertises a different fingerprint.
- User-selected audio files must be absolute, same-owner, non-symlink regular
  files between 1 byte and 64 GiB. The daemon canonicalizes and verifies the
  device/inode before handing the path to the engine. Same-UID replacement
  remains inside the per-user trust boundary; this is not a capability grant to
  mutually hostile processes running as the same account.
- `dump_state` publishes bounded operation telemetry for metering and pipeline
  reload commands: request count, total/max latency, largest serialized
  response, and budget-exceed counts. Current diagnostic budgets are 5 ms / 64
  KiB for metering and 1 s / 256 KiB for pipeline reloads.
- Playback tracks logical DSP channels separately from the physical CoreAudio stream layout. If a device advertises only a wider native layout, the engine opens the smallest compatible native stream, maps logical channels to its leading outputs, and zero-fills unused outputs; graph validation and UI channel requirements continue to use the logical count.
- The daemon persists the last successfully applied physical output device in the per-user application-support directory and restores it before cold-start playback. Environment selection remains an explicit override. A persisted device that is missing at start degrades to the default-safe output (system default when it is a safe physical device, otherwise the first safe enumerated device) while keeping the missing selection as the desired device; virtual persisted devices are still rejected instead of routing processed audio back into the virtual capture device. The divergence surfaces as an `output_device_fallback` warning fault in snapshots, and the fallback plays its own stored chain, never the missing interface's correction.
- Configbar enables `SO_NOSIGPIPE` on every daemon socket. A daemon-side close therefore becomes a recoverable `EPIPE`/reconnect result instead of terminating the menu bar process while a configuration mutation is in flight.
- On macOS, the HAL decoder, DSP processing thread, and playback feeder all run in the engine's soft audio-work QoS class. CPAL/CoreAudio alone owns the hardware callback's hard realtime policy; Linux/Windows feeder scheduling is unchanged.
- Audio-path wall-clock heartbeat refresh and default debug tracing were
  removed. Swift IO tracing is available only when `SOTF_AUDIO_TRACE` is
  compiled in.
- Configbar serializes launchd commands, fallback daemon spawning, termination,
  and restart escalation on a utility queue. AppKit state and callbacks return
  to the main queue; `Process.waitUntilExit()` never runs there.
- The installer owns both per-user LaunchAgents: `org.spinorama.sotf-daemon`
  and `org.spinorama.sotf-systemwide`. Components install HAL first, then the
  app, then autolaunch: the driver payload lands and CoreAudio restarts
  before the daemon starts, so the postinstall smoke test validates the final
  system state. It replaces both plists, starts the daemon, then starts and
  verifies Configbar. launchd output is retained under `~/Library/Logs/SotF`;
  installation rolls files at 10 MiB so the preceding run remains available
  as `.1`.
- The production daemon process is owned by the `org.spinorama.sotf-daemon`
  LaunchAgent (`builds/macos/org.spinorama.sotf-daemon.plist`), registered by
  the installer for the console user with `RunAtLoad` plus `KeepAlive`.
  Quitting the menu bar app releases only monitoring ownership; systemwide
  audio keeps running. Configbar restart actions bounce the daemon through
  `launchctl kickstart`, falling back to a spawned child process only in
  development/lab environments where the agent is not registered. The daemon
  log is appended to, never truncated, so a previous run's history survives
  restarts and intermittent failures remain diagnosable.
- The Configbar watchdog probes IPC health (`isDaemonReachable`) rather than
  only checking child-process liveness, so a hung-but-alive daemon that still
  holds the socket is detected and restarted after two consecutive failed
  probes. A reachable daemon latched in `pipeline_recovery` (failed cold
  start) is also escalated to a restart after two consecutive latched probes:
  reachability alone is not health.

On Linux (GNU builds with the `pipewire-io` feature) the daemon captures
through `PipeWireCaptureDriver`, a
native PipeWire input stream targeted at the installer-provisioned
SotF Virtual sink with `stream.capture-sink=true` (bounded
drop-oldest queue shared with the cpal driver). Through ALSA the
default input is a microphone, never the system mix, so the
cpal-backed `CpalCaptureDriver` is guarded: the driver manager
resolves a monitor/virtual endpoint (or an explicitly opted-in
microphone via `SOTF_ALLOW_MIC_CAPTURE=1`) and otherwise leaves
capture inactive with a named log fault instead of feeding the room
back into the speakers. On Windows both the default driver and the explicit
cpal driver require the recording endpoint named by `SOTF_CAPTURE_DEVICE`.
A missing or ambiguous name leaves capture inactive. The daemon retries
the named endpoint after removal. Routing the source apps through a virtual
cable keeps processed output on a separate playback endpoint. `NullDriver`
(`SOTF_SYSTEMWIDE_DRIVER=null`) is status-only and its `initialize()` errors,
so it refuses capture rather than silently succeeding as a fallback; tests may
select the deterministic lab driver.

## Component View

```mermaid
flowchart LR
    user[User] --> toolbar[Configbar toolbar]
    toolbar -->|JSON line IPC over Unix socket| daemon[sotf-daemon]
    daemon --> security[Security and peer authorization]
    daemon --> state[AudioDaemon state]
    daemon --> manager[AudioEngineManager]
    daemon --> driverManager[DriverManager]
    driverManager --> driverCommon[AudioDriver trait]
    driverCommon --> halDriver[HalDriver - macOS]
    driverCommon --> pipewireDriver[PipeWireCaptureDriver - Linux]
    driverCommon --> cpalDriver[CpalCaptureDriver - Linux/Windows]
    driverCommon --> nullDriver[NullDriver]
    halDriver --> shm[SharedAudioBuffer]
    swiftHAL[Swift CoreAudio HAL driver] <--> shm
    manager --> plugins[SOTF plugin chain]
    manager --> cpal[cpal output stream]
    cpal --> hardware[Physical speakers or headphones]
    apps[macOS audio apps] --> swiftHAL

    security --> keyManager[KeyManager]
    keyManager --> shm
```

## Static Structure

```mermaid
classDiagram
    class AudioEngineClient {
        +sendCommand(command)
        +getStatus()
        +getPlugins()
        +addPlugin(type, parameters, index)
        +rotateEncryptionKey()
    }

    class DaemonManager {
        +startDaemon()
        +stopDaemon()
        +isDaemonRunning
    }

    class AudioDaemon {
        manager: AudioEngineManager
        driver_manager: DriverManager
        pipeline: PipelineSupervisor
        key_manager: KeyManager
        +handle_command(Command)
        +handle_load_plugins_with_channels()
        +reload_plugins()
    }

    class PipelineSupervisor {
        desired: PipelineSpec
        applied: AppliedPipeline
        generation: u64
        +prepare_plan() PipelinePlan
        +prepare_with_selected_device() PipelinePlan
        +commit_applied(plan)
    }

    class PipelineSpec {
        output_device: Option~String~
        user_plugins: Vec~PluginConfig~
        input_channels: usize
        output_channels: usize
    }

    class PipelinePlan {
        spec: PipelineSpec
        runtime_plugins: Vec~PluginConfig~
        input_loudness_index: usize
        output_loudness_index: usize
    }

    class AudioEngineManager {
        +load_file(path)
        +start_playback(device, plugins, channels)
        +start_hal_playback_with_driver_config(device, plugins, out_channels, rate, in_channels)
        +update_plugin_chain(plugins)
        +get_state()
        +get_engine_state()
    }

    class DriverManager {
        driver: Box~AudioDriver~
        +initialize()
        +status()
        +request_config(DriverConfig)
        +poll_config_change()
        +set_engine_ready(bool)
    }

    class AudioDriver {
        <<trait>>
        +initialize()
        +status()
        +read_audio(buffer)
        +read_frames(buffer)
        +request_config(config)
        +poll_config_change()
        +acknowledge_config_change(actual, result)
        +set_engine_ready(ready)
    }

    class HalDriver {
        reader: HalInputReader
        config_buffer: SharedAudioBuffer
        driver_installed: bool
    }

    class SharedAudioBuffer {
        +create_or_open_default(rate, frames, channels)
        +open_default()
        +read_audio(buffer)
        +write_audio(buffer)
        +request_config_change(rate, frames, channels, source)
        +acknowledge_config_change(actual_rate, actual_frames, status, error)
        +set_encrypted(enabled)
        +set_key_fingerprint(fingerprint)
    }

    class KeyManager {
        +status()
        +set_enabled(enabled)
        +force_rotate()
        +fingerprint_hex()
    }

    AudioEngineClient --> AudioDaemon : JSON commands
    DaemonManager --> AudioDaemon : process lifecycle
    AudioDaemon --> AudioEngineManager
    AudioDaemon --> DriverManager
    AudioDaemon --> PipelineSupervisor
    PipelineSupervisor --> PipelinePlan
    AudioDaemon --> KeyManager
    DriverManager --> AudioDriver
    AudioDriver <|.. HalDriver
    HalDriver --> SharedAudioBuffer
    KeyManager --> SharedAudioBuffer
```

## Runtime Boundaries

```mermaid
flowchart TB
    subgraph UserProcess["User process: SotF toolbar"]
        menu[NSStatusItem menu]
        config[SwiftUI configuration window]
        client[AudioEngineClient]
        lifecycle[DaemonManager]
        menu --> config
        config --> client
        lifecycle --> client
    end

    subgraph DaemonProcess["User process: sotf-daemon"]
        socket[Unix socket listener]
        auth[Peer credential check]
        commands[Command handlers]
        daemonState[AudioDaemon fields]
        engine[AudioEngineManager]
        driverMgr[DriverManager]
        keyMgr[KeyManager]
        watcher[Driver config watcher thread]
        socket --> auth --> commands --> daemonState
        daemonState --> engine
        daemonState --> driverMgr
        daemonState --> keyMgr
        watcher --> driverMgr
        watcher --> engine
    end

    subgraph CoreAudioProcess["coreaudiod process"]
        hal[Swift HAL plugin]
        halState[DriverState]
    end

    subgraph SharedTransport["Per-user transport"]
        uds[daemon.sock]
        shm[Immutable shared memory / audio.shm rendezvous]
        sessionKey[session.key copy]
    end

    client <--> uds
    uds <--> socket
    driverMgr <--> shm
    keyMgr --> sessionKey
    hal <--> shm
    hal --> sessionKey
```

## IPC Model

The daemon exposes one JSON object per line on a Unix domain socket. The secure
path is per-user, with a legacy `/tmp/autoeq_audio.sock` opt-in path still
supported for compatibility. The legacy mode binds that path directly; it is
never represented by a daemon-created symlink. The daemon verifies peer
credentials and classifies callers:

| Peer class | Access |
| --- | --- |
| Owner or root | All commands |
| macOS `_coreaudiod` | Status/config/encryption visibility only |

The command enum currently covers:

- Playback: `load`, `play`, `pause`, `stop`, `seek`, `set_volume`.
- Device and driver config: `list_devices`, `set_device`, `driver_status`,
  `set_input_channels`, `set_output_channels`, `set_pipeline_channels`,
  `set_sample_rate`, `set_buffer_frames`, `apply_configuration`,
  `get_driver_config`.
- Plugin chain: `load_plugins`, `get_plugins`, `get_available_plugins`,
  `add_plugin`, `remove_plugin`, `update_plugin`, `reorder_plugins`.
- Metering: `get_loudness`, `get_metering`.
- Encryption: `set_encryption`, `encryption_status`,
  `rotate_encryption_key`.
- Lifecycle/diagnostics: `status`, `get_snapshot`, `dump_state`, `shutdown`.

## Current State Ownership Review

The first control point added by this branch is `PipelineSupervisor`. It is the
daemon-owned state owner for the user-facing audio graph: selected physical
output device, user plugin list, requested HAL input channels, requested output
channels, applied runtime chain generation, and the metering tap indices derived
from that applied runtime chain.

The important distinction is desired versus applied state:

- `PipelineSpec` is what the daemon wants next.
- `PipelinePlan` is a validated, derived transition: user plugins sanitized,
  loudness monitors injected, channel counts checked, and output device filtered.
- `AppliedPipeline` is committed only after the engine accepts the transition.

This removes the previous independent daemon mutexes for `selected_device`,
`current_plugins`, channel counts, and meter indices.

| State | Current owner or cache | Notes |
| --- | --- | --- |
| Playback engine state, volume, mute, plugin runtime | `AudioEngineManager` | Authoritative for the actual engine stream and cached plugin data. |
| Desired user plugin list | `PipelineSupervisor.desired.user_plugins` | User plugins only; daemon injects input/output loudness monitors when building a `PipelinePlan`. |
| Runtime plugin chain | `PipelinePlan.runtime_plugins`, then `AudioEngineManager` | Derived from desired state and committed to `AppliedPipeline` only after the engine accepts it. |
| Output device selection | `PipelineSupervisor.desired.output_device`, `ConfigurationView.selectedDevice` | Toolbar stores a UI cache; daemon stores and validates the authoritative desired output device. |
| Driver status/config | `DriverManager`, `HalDriver.config_buffer`, shared-memory header, Swift HAL `DriverState` | Status and config are protocol state in shared memory plus local state on both Rust and Swift sides. |
| Input/output channel counts | `PipelineSupervisor.desired`, shared-memory header, toolbar `@State` | Daemon desired channel counts now have one owner; shared memory reports negotiated transport state. |
| Metering indices | `AppliedPipeline.input_loudness_index`, `AppliedPipeline.output_loudness_index`, `AudioEngineManager` plugin cache | Derived from the applied plugin chain and no longer independently mutable. |
| Encryption enabled/fingerprint | `KeyManager`, shared-memory header, Swift toolbar cache, HAL reader/writer cached cipher | `KeyManager` owns the desired key state; shared memory publishes the active transport state. |
| Daemon process lifecycle | Toolbar `DaemonManager`, daemon `running` flag | The toolbar owns only a child it spawned; it probes and adopts launchd/debug daemons without terminating them. For an adopted daemon, the outage action is labeled `Reconnect`; the daemon owner remains responsible for restart. The daemon owns its accept-loop shutdown flag and handles SIGINT/SIGTERM by clearing readiness, stopping the engine, joining the watcher, and removing its socket. |

Command handlers still orchestrate several effects—driver config, engine
restart/hot update, shared-memory encryption sync, and response building—but
the cross-client pipeline mutation mutex now keeps read-modify-apply sequences
atomic. This is still a candidate for a future controller/reducer extraction,
not a reason for clients to replay cached state.

Configbar IPC uses command-specific bounded response deadlines. Read-only
status and metering calls retain a one-second deadline, while synchronous
device and pipeline mutations allow up to five seconds because stopping and
recreating a CoreAudio output stream can legitimately cross one second. This
prevents the toolbar from reporting a failed hardware selection after the
daemon has already committed and started that device.

### State Mutation Audit

Recent live failures were all state-control failures, not isolated DSP bugs:

- The toolbar cached channel counts and could send stale `input_channels` back
  through `load_plugins`, overwriting daemon-negotiated HAL input channels.
- HAL readiness used `engine_ready` plus `daemon_heartbeat_ms`; when the daemon
  stopped refreshing the heartbeat while idle, HAL accepted a later playback
  client but refused to write frames to shared memory.
- Encryption key rotation changed the shared-memory fingerprint while HAL
  reader/writer ciphers were cached, so audio could be present but decode to
  silence until ciphers reloaded.
- The daemon status could report `Playing` while `playback_callback_count` and
  frame counters stayed at zero; the UI did not surface that contradiction as a
  distinct pipeline fault.
- A feedback-loop symptom can occur whenever the physical output sink is not
  controlled as a hardware-only selection distinct from the virtual system
  output.

The current controls are:

| Area | Current mutation path | Missing control |
| --- | --- | --- |
| Desired audio graph | `PipelineSupervisor.prepare_plan()`, reducer-style setters, and `commit_applied()` own normal plugin/channel/device changes. `AudioDaemon::handle_command_at_generation` is the common serialized IPC intent boundary. | Move the remaining effect implementations behind a dedicated controller type; the dispatcher now provides one validation/serialization point but does not yet own every adapter. |
| Toolbar configuration | Swift `@State` mirrors daemon snapshots and sends patch-style channel/device intents or complete plugin artifacts | Configbar synchronizes programmatic state without echoing commands and serializes mutations off the main thread. Remaining UI caches are presentation state, not daemon authority. |
| Driver/HAL transport | `DriverManager` and `SharedAudioBuffer` publish active format, config handshake, readiness, heartbeat, and encryption fingerprint | Shared memory remains both transport and tempting state source. Only `DriverManager`/`HalDriver` should write protocol fields; higher layers should read them through typed status snapshots. |
| Runtime engine | `AudioEngineManager` owns playback state, stream counters, plugin runtime, volume, mute, and cached plugin data. IPC, startup, snapshots, and driver recovery share the `pipeline_mutation` transition boundary. | Move the remaining stop/configure/start/commit effects into one controller method; do not add handler-specific transaction implementations. |
| Metering | Loudness monitor indices are derived from `AppliedPipeline`; data comes from the engine plugin cache. `get_metering` publishes source provenance plus the control generation and Configbar rejects samples from another pipeline generation. | Fold the versioned meter event into a push/event transport if 10 Hz polling becomes a measurable control-plane cost. |
| Encryption | `KeyManager` owns desired key state; shared memory publishes active fingerprint; readers/writers cache ciphers | Key rotation is observable through fingerprints, reload mismatch diagnostics, and RT-safe reader/writer mismatch counters. Reload happens on control paths; audio callbacks only suppress unsafe frames. |
| Device discovery | Daemon `DeviceRegistry` coalesces CPAL enumeration and selected-device channel-capability probes behind a bounded two-second cache generation; toolbar also queries CoreAudio directly for advisory UI details | Add CoreAudio change-listener invalidation so hot-plug refresh does not rely only on the TTL. Toolbar-only enumeration must never become daemon authority. |

The control rule for future changes:

1. User actions become typed intents.
2. The daemon controller validates each intent against one desired-state model.
3. Runtime adapters apply the transition and return observed results.
4. Desired state is committed only through controller/reducer methods.
5. The UI renders daemon snapshots and never repairs daemon state by resending
   locally cached fields.

Implemented first controls:

- Pipeline-changing IPC intents enter through one serialized dispatcher;
  automatic startup and driver recovery use the same transition lock.
  `base_generation` is extracted protocol-wide and checked while that lock is
  held, so stale device/channel/rack intents cannot overwrite a newer applied
  pipeline. Snapshot construction takes the transition lock and therefore
  cannot observe the middle of stop/configure/start/commit.
- Driver recovery reports the channel geometry of a successfully restored
  previous plan, acknowledges that exact geometry to HAL, and publishes
  `engine_ready` only after acknowledgement.

- `PipelineSupervisor` now exposes reducer-style methods for startup output
  device adoption and idle HAL reconfiguration. Startup and idle config-change
  paths no longer write `desired` directly from outside the supervisor.
- The daemon exposes read-only `get_snapshot` and `dump_state` commands. The
  snapshot separates desired pipeline state, applied pipeline state, observed
  engine/driver/encryption state, metering provenance, and diagnostics.
- `get_metering` remains backward-compatible (`input` and `output` are still at
  the top level) and now includes `sources.input` / `sources.output` so shaped
  zero arrays are distinguishable from real loudness-monitor data.
- Snapshot diagnostics now include first-class `observed.transport` status for
  input and output, plus explicit faults for important contradictions such as
  `Playing` with no input frames, no output callbacks, no resolved output
  device, inactive HAL stream, unavailable metering analyzers, or unsafe
  virtual/loopback output devices. The transport status picks the primary
  visible state, while `diagnostics.faults` preserves every active cause.
- The daemon also exposes patch-style channel commands
  (`set_input_channels`, `set_output_channels`, `set_pipeline_channels`) so
  clients no longer need to replay the plugin list or the opposite channel
  count when changing one field.
- The toolbar now uses `set_pipeline_channels` for HAL channel changes and
  `load_plugin_artifact` for whole-file plugin loads, so it no longer
  reconstructs plugin/channel state or flattens graph-shaped artifacts.

## Use Case: User Starts The Toolbar

```mermaid
sequenceDiagram
    actor User
    participant App as SotFToolbarApp
    participant Status as StatusBarController
    participant Dm as DaemonManager
    participant Daemon as sotf-daemon
    participant Driver as DriverManager
    participant Shm as SharedAudioBuffer
    participant Engine as AudioEngineManager

    User->>App: Launch toolbar app
    App->>Status: applicationDidFinishLaunching()
    Status->>Status: create NSStatusItem icon
    Status->>Dm: startDaemon()
    Dm->>Dm: resolve daemon path
    Dm->>Daemon: probe secure/legacy socket
    alt live daemon responds
        Dm->>Dm: adopt existing launchd/debug daemon
    else no live daemon responds
        Dm->>Dm: remove only a verified stale Unix socket
        Dm->>Daemon: launchctl kickstart org.spinorama.sotf-daemon
        Note over Dm,Daemon: dev/lab fallback: spawn child process when agent is absent
    end
    Daemon->>Driver: initialize()
    Driver->>Shm: create_or_open_default(48000, 512, 2)
    Daemon->>Daemon: bind secure Unix socket
    Daemon->>Daemon: spawn config watcher
    Daemon->>Engine: start initial driver playback
    Status->>Status: start status monitor timer
    Status->>Daemon: status over shared polling connection
    Daemon-->>Status: engine state, volume, selected device
    Status->>Daemon: list_devices
    alt CoreAudio reports no physical outputs yet
        Status->>Status: show "Waiting for CoreAudio hardware devices..."
        Status->>Daemon: poll list_devices every second
    else Physical outputs available
        Status->>Status: stop recovery polling
    end
```

Key observations:

- Toolbar startup owns only processes it spawned; a live daemon found on the
  socket is adopted and left running. Adoption authenticates the peer as the
  same UID; like the runtime files, it treats processes under that UID as one
  trust domain and does not claim isolation from a malicious same-UID process.
- Daemon startup owns driver initialization and initial playback.
- Configbar status and metering polling run off the main thread through one
  serialized, reconnecting client connection. Mutations use a separate serial
  queue and roll back optimistic UI state on failure. Lifecycle adoption and
  watchdog checks use lock-independent `ping` rather than full `status`, so
  CoreAudio startup or pipeline replacement cannot trigger a false restart.
- Configbar sends an absolute plugin-artifact path in a small bounded IPC
  command; the daemon opens it without following symlinks and parses up to its
  64 MiB artifact bound off the UI thread. Pipeline mutations retain a
  thirty-second client deadline covering bounded startup and recovery without
  blocking AppKit.
- If CoreAudio is still recovering after install/restart, the toolbar treats an
  empty physical-output list as a transient recovery state and polls until
  hardware devices reappear.
- The menu bar icon is a status signal: startup/idle is explicitly dark,
  active playback is white, and errors are red.

- The driver watcher treats HAL capture resuming after at least thirty seconds
  idle as a physical-stream recovery boundary. It transactionally rebuilds the
  already-applied pipeline once, because a CoreAudio output stream can continue
  receiving callbacks while producing silence. Any explicit pipeline generation
  change resets the idle observation and prevents a redundant rebuild.
- Plugin-rack refreshes are coalesced while a daemon read is in flight. A stale
  generation rejection refreshes authoritative rack state and asks the user to
  retry; Configbar never replays an index-based mutation against a newer graph.

### Runtime ownership and recovery

The daemon creates or adopts a user-owned runtime directory, tightens existing
directory permissions to `0700`, and rejects foreign-owned non-sticky parents.
The explicit legacy socket exception is the system sticky directory only; the
legacy path is never unlinked as part of normal daemon cleanup. Startup locks
the canonicalized control socket, shared-memory transport, HAL key copy, and
private key before `AudioDaemon` construction or key rotation;
`bind_unix_socket` still re-checks stale entries. Configbar therefore does not
need to kill unrelated daemons or race a second bind, and split-path lab
configuration cannot create two owners for one transport.

Both endpoints validate the rendezvous inode outside realtime callbacks. The
32-byte record contains the logical mapping length and a random 128-bit nonce;
its first eight nonce bytes select a `.fd-` endpoint in the same private runtime
directory. The broker accepts only the owner, `_coreaudiod`, or root, while the
receiver requires the broker UID to match the marker owner. Both validate the
received descriptor as an allocated Darwin POSIX shm object before mapping the
explicit logical length. Connect and handshake waits are bounded and run only
on control threads. Truncating the marker invalidates readiness but cannot
revoke pages already pinned by either process.

Rust driver status clears observed capture/readiness when the rendezvous no
longer matches the published inode or length. The Swift HAL maintenance queue
maps a replacement into an inactive slot and atomically publishes that generation
without waiting for long-lived CoreAudio clients to stop. Each callback pins one
slot for its complete operation; maintenance reuses an old slot only after its
callback-reader count reaches zero. If the old daemon broker has exited, the
surviving HAL restores its cached scalar/mute tuple before publishing readiness;
a concurrent volume already published to the new mapping wins that CAS. Console
session retirement resets the cache before attaching another user's transport.
Broker shutdown removes only its own nonce endpoint after checking its inode.

SIGINT and SIGTERM clear the daemon running flag. The shutdown path clears HAL
`engine_ready`, stops the engine, closes retained client sockets, joins every
client handler and the config watcher, and removes the daemon-owned socket after
revalidating that the entry is still a Unix socket.
When a pipeline transition fails after stopping the engine, the supervisor
restores the last applied plan where possible, explicitly re-requests that
plan's HAL input geometry, and exposes a recovery diagnostic in the next
status/snapshot response.

## Use Case: User Plays Music

There are two related "play" paths.

The file playback path is explicit:

```mermaid
sequenceDiagram
    actor User
    participant Toolbar as Configbar
    participant Client as AudioEngineClient
    participant Daemon as AudioDaemon
    participant Engine as AudioEngineManager
    participant Cpal as cpal output

    User->>Toolbar: Press play
    Toolbar->>Client: play()
    Client->>Daemon: {"command":"play"}
    Daemon->>Engine: apply_pipeline_plan(current desired spec)
    Engine->>Cpal: create or restart output stream
    Cpal-->>User: Audio on physical device
    Daemon-->>Client: success or error
```

The systemwide path is usually active after startup or after `load_plugins`:

```mermaid
sequenceDiagram
    participant Apps as macOS apps
    participant HAL as Swift HAL driver
    participant Shm as SharedAudioBuffer
    participant Reader as HalInputReader
    participant Engine as AudioEngineManager
    participant Plugins as Plugin chain
    participant Cpal as cpal output
    participant Hardware as Speakers/headphones

    Apps->>HAL: CoreAudio output stream
    HAL->>Shm: write captured frames
    Engine->>Reader: pull input frames
    Reader->>Shm: read or decrypt frames
    Engine->>Plugins: process frames
    Plugins-->>Engine: processed frames
    Engine->>Cpal: write output buffer
    Cpal->>Hardware: play audio
```

Key observations:

- The user-facing "play music" action may happen outside SOTF by playing audio
  in another macOS app.
- In systemwide mode, `engine_ready` in shared memory gates whether the HAL side
  should feed audio to the daemon. The daemon publishes it only after observing
  the first physical-output hardware callback; a startup error or twelve-second
  readiness deadline keeps it false and invokes pipeline recovery.
- While `engine_ready=true`, the daemon-owned `HalDriver` keeps
  `daemon_heartbeat_ms` fresh independently of audio reads. This avoids an
  idle-start deadlock where HAL accepts a later playback client but refuses to
  write frames because the daemon heartbeat expired before the first audio
  arrived.
- The following HAL-output plugin behavior describes a dormant alternative
  transport, not the active systemwide runtime. The daemon currently strips
  `hal_input` and `hal_output` nodes because capture uses `HalInputReader`
  directly and playback uses cpal.
- In that dormant HAL output plugin, readiness is the commit point of a transport
  transaction. Initialization and re-service quiesce once, discard stale
  pending output, flush the ring, and prime exactly the negotiated buffer-frame
  count before setting `engine_ready=true`. A short or otherwise invalid prime
  is rolled back by flushing the ring and retaining `engine_ready=false`.
- Compensable HAL output boundary latency is the fixed target ring fill plus
  the Swift virtual device's reported latency and safety offset. Typed v2
  telemetry exposes those components and the observed ring fill separately;
  ring capacity itself is not latency.
- Output device safety is enforced by rejecting virtual/loopback device names
  for the physical output side. When no hardware sink is selected (fresh
  install, nothing selected or persisted), the daemon resolves the
  default-safe output — the system default when it is a safe physical device,
  otherwise the first safe enumerated device — before the engine starts,
  without opening the macOS default device first, because the default device
  is normally `SotF Virtual Audio` in systemwide mode. The daemon must not
  become a CoreAudio playback client of its own virtual capture device. The
  applied pipeline spec records the concrete device the engine opened (a
  still-unresolved plan is backfilled from the engine's observed output at
  commit), so `applied_output_device` is never `null` for a playing pipeline;
  the engine's own virtual-output refusal remains a second line of defence.

## Use Case: User Adds A Plugin

```mermaid
sequenceDiagram
    actor User
    participant Rack as PluginRackView
    participant Client as AudioEngineClient
    participant Daemon as AudioDaemon
    participant Pipeline as PipelineSupervisor
    participant Engine as AudioEngineManager

    User->>Rack: Choose plugin in AddPluginSheet
    Rack->>Client: addPlugin(type, parameters, nil)
    Client->>Daemon: {"command":"add_plugin", ...}
    Daemon->>Pipeline: clone desired plugins and prepare_plan()
    Pipeline-->>Daemon: PipelinePlan
    Note over Pipeline: sanitize user plugins + inject input/output loudness monitors
    Daemon->>Engine: update_plugin_chain(plan.runtime_plugins)
    alt Engine is running
        Engine-->>Daemon: hot update ok
        Daemon->>Pipeline: commit_applied(plan)
    else No engine running
        Daemon->>Engine: start_hal_playback_with_driver_config(...)
        Engine-->>Daemon: start ok
        Daemon->>Pipeline: commit_applied(plan)
    else Engine rejects transition
        Note over Daemon,Pipeline: no commit; desired/applied state unchanged
    end
    Daemon-->>Client: success or error
    Rack->>Client: getPlugins()
    Client->>Daemon: {"command":"get_plugins"}
    Daemon-->>Rack: user plugin list only
```

Key observations:

- The daemon is the source of truth for the desired user plugin list.
- The plugin rack keeps a local SwiftUI cache for rendering and editing.
- Metering plugins are derived system plugins, not user plugins.

## Use Case: User Rotates The Encryption Key

```mermaid
sequenceDiagram
    actor User
    participant View as ConfigurationView
    participant Client as AudioEngineClient
    participant Daemon as AudioDaemon
    participant Key as KeyManager
    participant Shm as SharedAudioBuffer
    participant HAL as HAL reader/writer

    User->>View: Click rotate key
    View->>Client: rotateEncryptionKey()
    Client->>Daemon: {"command":"rotate_encryption_key"}
    Daemon->>Key: force_rotate()
    Key->>Key: write new session key
    Key->>Key: publish HAL-readable key copy
    Daemon->>Shm: flush_audio()
    Daemon->>Shm: set_key_fingerprint(new fingerprint)
    Daemon->>Shm: set_encrypted(enabled)
    Daemon->>Shm: set_config_changed()
    Daemon-->>Client: new fingerprint
    View->>Client: encryption_status
    Client-->>View: enabled and fingerprint
    HAL->>HAL: reload cipher from non-real-time path
    Engine->>Reader: detect stale cached cipher fingerprint
    Reader->>Reader: reload_cipher() before next encrypted read
```

Key observations:

- `KeyManager` owns the session key.
- Shared memory publishes only transport metadata: encryption enabled flag and
  key fingerprint.
- HAL input/output readers cache ciphers and intentionally avoid filesystem I/O
  on audio callbacks.
- The daemon-side decoder checks `HalInputReader.needs_cipher_reload()` before
  reading encrypted HAL input. When the shared-memory fingerprint changes, it
  calls `reload_cipher()` from the decoder control path before `read()`, so key
  rotation or startup races do not strand the pipeline in a "playing but silent"
  state.
- If cipher reload fails, encrypted reads remain silent rather than emitting
  unauthenticated audio; retry is throttled to avoid filesystem work on the hot
  path. HAL regressions cover an on-disk/shared-memory fingerprint mismatch and
  require the stale cached cipher to be rejected.

## Use Case: Driver Reconfiguration

```mermaid
sequenceDiagram
    participant HAL as Swift HAL DriverState
    participant Shm as SharedAudioBuffer
    participant Watcher as daemon config watcher
    participant Driver as DriverManager/HalDriver
    participant Pipeline as PipelineSupervisor
    participant Engine as AudioEngineManager

    HAL->>Shm: request config change(source=HAL)
    Watcher->>Driver: poll_config_change()
    Driver->>Shm: read requested rate/frames/channels
    Watcher->>Watcher: validate and negotiate
    Watcher->>Pipeline: prepare_plan(existing plugins, requested channels)
    alt Engine is idle
        Watcher->>Pipeline: update desired spec only
    else Engine is active
        Watcher->>Engine: stop and restart driver playback
        Watcher->>Pipeline: commit_applied(plan)
        Watcher->>Driver: set_engine_ready(true)
    end
    Driver->>Shm: acknowledge_config_change(actual, result)
    HAL->>Shm: observe ack and active format
```

The reverse path also exists: daemon commands such as `set_sample_rate`,
`set_buffer_frames`, or `load_plugins` can call `DriverManager.request_config`,
which writes daemon-originated config requests into shared memory and waits for
the HAL side to acknowledge them.

Configbar uses `apply_configuration` when a user changes the physical output,
channel geometry, sample rate, or buffer size. The command patches the
daemon-owned desired state under the common pipeline mutation lock, validates
the complete requested format and output before teardown, and performs one
stop/configure/start/commit transition. Active output is muted with the engine
gain ramp around replacement. A failed apply restores the previous graph,
device, channel geometry, sample rate, and buffer size before releasing the
mute. Its error response carries the restored pipeline generation so the next
UI intent cannot reuse a stale concurrency token; failure of that restore
retains the existing explicit `restart_daemon` recovery state.

A settled external change to the physical output's nominal rate uses the same
transaction, including a daemon-originated capture-driver configuration request.
This keeps virtual capture and processing at the same rate, with rollback on
failure, rather than treating the physical device event as a HAL acknowledgement.

## Installation And Upgrade Lifecycle

The installer must assume an older systemwide version may already be active.
Replacing the app bundle or HAL driver while the toolbar, daemon, or CoreAudio
helper still hold runtime state can leave stale sockets, shared memory, or
session keys behind and can make the next launch appear healthy while no audio
flows.

The current package and standalone HAL installer lifecycle is:

```mermaid
sequenceDiagram
    participant Installer as package/preinstall or install-hal.sh
    participant App as sotf-systemwide.app
    participant Daemon as sotf-daemon
    participant Runtime as /tmp and DARWIN_USER_TEMP_DIR
    participant HALDir as /Library/Audio/Plug-Ins/HAL
    participant CoreAudio as CoreAudio helper

    Installer->>App: request quit by bundle id
    Installer->>App: pkill known legacy app names
    Installer->>Daemon: {"command":"shutdown"} over known sockets
    alt daemon exits
        Installer->>Runtime: remove stale sockets, audio.shm, session.key
    else daemon still running
        Installer->>Daemon: TERM, then KILL as last resort
        Installer->>Runtime: remove stale sockets, audio.shm, session.key
    end
    Installer->>CoreAudio: stop Core-Audio-Driver-Service.helper
    Installer->>HALDir: remove legacy/new SotF HAL bundles
    Installer->>HALDir: install replacement HAL bundle
    Installer->>CoreAudio: let launchd/CoreAudio reload normally
```

Important details:

- Daemon and Configbar are per-user LaunchAgents
  (`org.spinorama.sotf-daemon` and `org.spinorama.sotf-systemwide`). The
  preinstall script boots the agent out of the gui domain *before* quiescing
  the daemon; otherwise `KeepAlive` would respawn it mid-install and race the
  payload replacement. The app postinstall installs both freshly shipped
  plist templates from `/Library/Application Support/SotF` into
  `~/Library/LaunchAgents`, patches their absolute per-user log paths, and
  bootstraps the daemon for the console user. The final package component
  bootstraps and verifies Configbar after the HAL component completes.
- The installer does not rely on `launchctl kickstart` for `coreaudiod`; that
  is restricted on modern macOS.
- Runtime cleanup targets the secure daemon socket, legacy socket, `audio.shm`,
  and HAL-readable `session.key` copy.
- The toolbar should show a transient hardware-device recovery state after
  CoreAudio restarts instead of permanently selecting "no hardware devices".

## Architecture Improvement Proposals

### 1. Introduce A Single Daemon State Owner

`SystemwideController` is the daemon's runtime owner and serialized command
boundary. It owns the engine, driver, pipeline state, key manager, transition
lock, device registry, and snapshot construction; `AudioDaemon` remains a
compatibility name at the process/socket entry point. `PipelineSupervisor`
continues to reduce the audio-pipeline subset. Remaining work is to express
the controller's stop/configure/start operations as explicit effects rather
than adding new handler-specific orchestration:

```mermaid
classDiagram
    class SystemwideController {
        state: SystemwideState
        engine: AudioEngineManager
        driver: DriverManager
        key_manager: KeyManager
        +dispatch(Command) Response
        -reduce(Event)
        -reconcile()
        +snapshot() SystemwideSnapshot
    }

    class SystemwideState {
        lifecycle
        selected_output_device
        desired_plugins
        desired_input_channels
        desired_output_channels
        desired_sample_rate
        desired_buffer_frames
        encryption
        metering
        last_error
    }

    class Effect {
        <<enum>>
        StartEngine
        StopEngine
        ApplyPluginChain
        RequestDriverConfig
        PublishEncryptionState
    }

    SystemwideController --> SystemwideState
    SystemwideController --> Effect
```

The controller would be the only writer of desired daemon state. IPC handlers
would become small command adapters:

1. Validate and authorize the command.
2. Convert the command into a domain event.
3. Let the controller update `SystemwideState`.
4. Let the controller run effects against the engine, driver, and shared memory.
5. Return a snapshot or command result.

The controller would replace the remaining effect-heavy command handlers with
one state owner and a smaller number of effect locks.

### 2. Separate Desired State From Observed Runtime State

Use two explicit data models:

| Model | Owner | Examples |
| --- | --- | --- |
| Desired state | Daemon controller | Selected output device, user plugin list, requested sample rate, requested channels, encryption enabled |
| Observed state | Runtime adapters | Actual engine state, driver readiness, HAL active format, underruns, metering values |

The daemon should publish one `SystemwideSnapshot` that combines both models for
the UI. The toolbar should render that snapshot rather than maintaining its own
parallel interpretation of the daemon state.

### 3. Make Derived State Non-Authoritative

These values should be recomputed from the canonical state whenever needed:

- Final runtime plugin chain with injected monitors.
- Input/output loudness monitor indices.
- Channel compatibility warnings.
- HAL `ready` booleans derived from status fields.

Derived values can be cached for performance, but the cache should have one
clear invalidation path and should never be separately user-editable.

### 4. Separate Linear Racks From DSP Graphs

The systemwide toolbar currently loads whole-chain plugin configs into the same
linear `load_plugins` command used by the rack. It accepts simple engine plugin
arrays, app-GPUI-style `plugins` arrays, and RoomEQ-style `global_plugins` plus
per-channel `channels`, but the RoomEQ shape is flattened into one linear list.
That is acceptable for rack-compatible chains, but it is not a faithful model
for complex DSP graphs with branches, buses, per-channel subgraphs, fan-in,
fan-out, or routing metadata.

Recommended rule:

- The rack is an editor for simple ordered plugin chains.
- Complex DSP exports should remain graph artifacts with explicit topology,
  channel roles, buses, routes, and render hints.
- The daemon accepts rack and engine-graph artifacts through
  `load_plugin_artifact` beside the compatibility `load_plugins` command.
- The toolbar can render an imported graph as a read-only graph summary or
  dedicated graph view instead of forcing it into a rack.
- Editing a graph should happen through graph-aware operations; editing it as a
  flattened rack should require an explicit destructive conversion.

Current implementation:

- `load_plugin_artifact` accepts rack-compatible artifacts: a top-level plugin
  array, `{ "plugins": [...] }`, or `{ "global_plugins": [...] }`.
- Artifacts with graph topology keys, routes, buses, nodes, edges, or
  per-channel `channels` are rejected as graph artifacts instead of flattened
  into the rack. This legacy statement applies only to higher-level
  per-channel RoomEQ artifacts that have not yet been converted to engine
  nodes/edges.
- Engine `PluginGraphConfig` artifacts now load with stable node IDs, explicit
  edges, per-node channel counts, parameters, and bypass state.
- Graph preparation validates IDs, endpoints, non-zero channels, acyclicity,
  and daemon-owned plugin boundaries before touching the engine.
- `PipelineSpec.user_graph` is mutually exclusive with `user_plugins`.
  Loudness monitors are injected only into the derived runtime graph.
- Active replacement uses the engine's prepare-then-swap update. Desired and
  applied state commit only after success, so invalid candidates preserve the
  previous graph and generation.
- Channel, output-device, and HAL reconfiguration preserve graph topology.
  Rack mutation commands reject graph mode rather than converting it.
- Configbar selects the existing rack or a graph editor with stable IDs,
  add/remove/reorder, connect/disconnect, settings, and host-level bypass.
- The linear rack row still exposes edit/remove without per-plugin bypass or
  channel controls, and graph reorder currently reloads the full artifact;
  these remain explicit UI/API follow-up items rather than hidden guarantees
  of the rack path.

### 5. Make Shared Memory A Transport, Not A State Store

`SharedAudioBuffer` is the correct owner of the cross-process memory protocol,
but it should not be treated as the product state owner. The daemon state should
own the desired config; shared memory should publish the protocol fields needed
by HAL and the daemon to exchange audio and acknowledgements.

Recommended rule:

- Daemon controller owns desired audio graph and driver configuration.
- HAL driver owns CoreAudio object lifecycle and current CoreAudio callback
  constraints.
- Shared memory owns only transport state: ring positions, format handshake
  fields, readiness flags, encryption fingerprint, and heartbeat.
- The daemon-side HAL adapter owns heartbeat publication. Audio reads may also
  refresh the heartbeat, but liveness must not depend on audio already flowing.

### 6. Replace Polling-Oriented UI With Snapshot Plus Events

The toolbar currently polls status and metering and separately refreshes plugins.
Keep polling where it is cheap and real-time enough for meters, but add a
single `get_snapshot` command for configuration state:

```json
{
  "command": "get_snapshot"
}
```

The response should include daemon lifecycle, selected output device, desired
plugins, available driver format, encryption status, and last errors. Later,
this can become a subscription/event stream over the same Unix socket.

### 7. Add Correlation IDs To Commands And Logs

Every command should carry or receive a generated `command_id`. The same ID
should appear in toolbar logs, daemon logs, driver config acknowledgements, and
state snapshots. This makes it possible to trace "user clicked add plugin" all
the way to "engine hot-updated plugin chain" without guessing from timestamps.

## Debugging Without Installing And Manual Testing

The current system is hard to validate because the full path normally requires:

1. Installing a HAL driver bundle in `/Library/Audio/Plug-Ins/HAL`.
2. Restarting or persuading CoreAudio to load it.
3. Running the toolbar.
4. Producing real system audio.
5. Inspecting behavior manually.

The architecture should support a local, scriptable "systemwide lab" instead.

### Proposed Debug Harness

```mermaid
flowchart LR
    script[just systemwide-lab] --> tmp[Temporary runtime dir]
    tmp --> fakeHAL[HAL simulator process]
    tmp --> daemon[sotf-daemon --driver fake --socket-path tmp/daemon.sock]
    tmp --> cli[systemwidectl test script]
    tmp --> golden[Golden audio fixtures]

    fakeHAL <--> shm[tmp/audio.shm]
    daemon <--> shm
    cli <--> daemon
    daemon --> wav[Captured output WAV]
    golden --> assert[Assertions]
    wav --> assert
```

The harness should start all processes in a temporary directory and never write
to `/Library`, the real per-user daemon socket, or the real system audio output.

### Pieces To Add

| Piece | Purpose |
| --- | --- |
| `FakeAudioDriver` | Implements `AudioDriver` with deterministic sine/noise/multichannel fixtures and controllable config-change events. A first in-process fake driver now exists in daemon tests through `DriverManager::from_driver`. |
| HAL simulator | Opens `audio.shm`, writes/reads frames, toggles `driver_ready`, sends config changes, validates encryption fingerprints. Can be Rust or Swift command-line code. |
| `sotf-daemon --socket-path` | Lets tests bind to a temp socket instead of per-user or legacy paths. |
| `sotf-daemon --shared-memory-path` | Lets tests avoid `/tmp/sotf-{uid}/audio.shm`. |
| `sotf-daemon --no-autostart` | Starts IPC and driver status without starting initial playback, useful for command tests. |
| `systemwidectl` CLI | Sends JSON commands, waits for snapshots, dumps state, and records command/response traces. |
| `--capture-output path.wav` | Writes processed output to a file or in-memory sink instead of a physical cpal device. |
| Toolbar fake client tests | Run Swift UI/client logic against a fake Unix-socket daemon with golden responses. |
| Shared protocol tests | Keep Rust and Swift shared-memory header layouts, atomics, config handshakes, and encryption records in lockstep. |

### Recommended Test Pyramid

```mermaid
flowchart TB
    unit[Unit tests: reducers, command parsing, plugin-chain builder]
    contract[Contract tests: JSON IPC and shared-memory protocol]
    component[Component tests: daemon + FakeAudioDriver]
    integration[Local lab: daemon + HAL simulator + fixture audio]
    manual[Manual installed HAL smoke test]

    unit --> contract --> component --> integration --> manual
```

Manual installed-HAL testing should become the smallest layer. Most regressions
should be caught before a developer installs anything.

The current lab still cannot prove CoreAudio object lifecycle, device
ownership, actual audio callbacks, or bundle-resource loading without an
installed driver. Those remain release-validation gates even though the
daemon, IPC, shared-memory, and SwiftPM layers are covered by automated tests.

Current branch coverage starts the lower middle of that pyramid:

- `PipelineSupervisor` unit tests prove planning is pure, channel validation
  happens before mutation, and monitor indices are derived from the runtime
  chain.
- Fake-driver daemon tests prove `DriverManager` can be injected and driver
  status/config paths can be exercised without the installed HAL bundle.
- Unix-stream IPC tests send real JSON lines through `AudioDaemon::handle_client`
  and assert state is unchanged when an invalid channel-count transition is
  rejected.
- Snapshot IPC tests prove `get_snapshot` separates desired/observed state and
  exposes metering provenance; `dump_state` packages the snapshot with the user
  plugin list for doctor-style diagnostics.
- Reducer tests prove safe output-device adoption, virtual output-device
  rejection, and idle reconfiguration happen through `PipelineSupervisor`
  methods without committing an applied generation.
- Patch-intent tests prove channel changes preserve daemon-owned plugin and
  channel state instead of replaying stale UI payloads.
- Artifact-planning tests prove rack-compatible artifacts load and graph-shaped
  artifacts are rejected without flattening.
- Transport/metering snapshot tests prove `Playing` without frames/callbacks
  produces machine-readable fault codes, multiple active causes are not hidden
  by a single UI label, and fallback meters become diagnostics only while
  playback is active.
- Lab runtime hook tests prove daemon, toolbar, and HAL shared-memory paths can
  be isolated with environment variables, and `SOTF_SYSTEMWIDE_DRIVER=lab`
  provides deterministic fake capture without an installed HAL bundle.
- Toolbar intent tests prove channel apply uses the daemon patch command rather
  than replaying plugins, and whole-file plugin loading delegates artifact
  planning to the daemon.

`just systemwide-lab` is now an executable macOS gate. It creates and cleans a
unique `/private/tmp` runtime directory for each invocation. Its real daemon
subprocess scenarios use isolated Unix sockets and the lab driver to verify
coherent snapshots, 2 → 10 → 2 channel reconfiguration, transactional artifact
rejection with desired/applied state preservation, sample-rate and buffer-size
configuration with invalid-request rollback, encrypted-transport rejection and
key rotation, diagnostic dumps, shutdown, and clean restart. The daemon returns an
explicit capability error when a non-HAL build cannot provide a session cipher.
The same gate runs daemon state, Rust HAL protocol/streaming, and Configbar
model tests. The separate `just test-hal-driver-swift` gate launches a test-only
Rust transport worker while
Swift continuously reads, alternating 2/8 channels and 48/96 kHz through the
real cross-language quiesce/ack protocol.

### Scenario Matrix

The E2E lab should be scenario-driven. Each scenario should start from a clean
temporary runtime directory, send commands over the real JSON socket, simulate
driver/HAL behavior through fakes, and assert snapshots plus captured audio.

| Scenario | Simulation | Assertions |
| --- | --- | --- |
| Idle start then first playback | Start daemon, set `engine_ready=true`, wait longer than the HAL heartbeat timeout, then have the HAL simulator write sine frames | `daemon_heartbeat_ms` stays fresh, frames received/written increase, input/output meters become non-zero, no manual restart needed. |
| No writer frames | Daemon starts playback but fake HAL reports active without writing frames | Snapshot marks `observed.transport.input.status=input_frames_missing` and emits `input_frames_missing`; UI can display a transport fault instead of generic "No Audio". |
| Hardware output unavailable | Fake device inventory drops the selected device or returns no hardware outputs after startup | Desired selected device is preserved, observed output becomes unavailable, toolbar shows recovery/polling state, daemon never falls back to a virtual output. |
| Feedback-loop guard | Present `SotF Virtual Audio`, BlackHole, Loopback, and a hardware device; try selecting each as output sink | Virtual/loopback selections are rejected before engine restart; selected desired device remains the previous safe hardware device. |
| Channel-count negotiation | HAL simulator requests 2 -> 10 -> 2 input channels while an upmixer or matrix chain is loaded | Daemon desired input channels follow negotiated HAL input channels; toolbar adopts snapshot channels; stale UI apply cannot overwrite them. |
| Plugin load failure | Send invalid plugin/channel configs and graph-shaped configs that cannot be represented as a rack | Existing applied chain and metering indices remain unchanged; response explains whether the artifact is invalid or unsupported graph topology. |
| Complex DSP artifact | Load RoomEQ-style or graph-style artifact with branches/per-channel routes | Rack-compatible artifacts can be normalized; non-linear graphs are retained as graph artifacts or rejected without flattening silently. |
| Encryption rotation while playing | Enable encryption, stream known audio, rotate key, continue streaming | Published fingerprint changes, reader/writer reload from non-real-time paths, frame counters do not reuse `(key, nonce)`, meters recover without reinstall. |
| CoreAudio/helper restart | HAL simulator closes/reopens shared memory while daemon remains alive | Shared-memory geometry and readiness recover, desired daemon state is preserved, stale runtime transport state is not promoted to product state. |
| Meter analyzer unavailable | Engine runs but loudness plugin data is absent or plugin indices are stale | `get_metering` returns channel-shaped data plus provenance/status; `get_snapshot` emits `*_metering_unavailable` only while playback is active, so UI can distinguish zero signal from unavailable analyzer. |

Each scenario should record:

- Command trace with correlation IDs.
- Snapshots before and after every command.
- Driver/HAL simulator events and shared-memory header diffs.
- Audio fixture hashes or RMS/peak summaries.
- Expected UI-facing fault category.

The first milestone is not perfect audio fidelity; it is making contradictions
machine-detectable. A test should fail if the daemon says `Playing` while all
ingress frame counters remain zero for more than a bounded grace period, or if a
toolbar command can mutate daemon-owned channel/device state using stale local
values.

### Useful Debug Commands

Current automated contract/component gates:

| Command | Coverage |
| --- | --- |
| `just test-systemwide-macos` | Native Rust HAL/protocol/daemon tests, real local Unix-socket IPC, package-scoped strict Clippy, and Swift type-checks for the menu-bar client and HAL driver. |
| `just test-systemwide-linux-arm64` | Portable HAL streaming guards, protocol and daemon component/IPC tests, and package-scoped strict Clippy in a pinned native `linux/arm64` Docker image. |
| `just test-systemwide-macos-linux-arm64` | Runs the two gates sequentially, macOS first. |

These gates do not install the CoreAudio HAL bundle. `just systemwide-lab`
adds the isolated real-daemon scenarios described above, using a temporary
runtime directory and the deterministic lab driver. It covers the implemented
configuration, artifact, encryption, diagnostic, shutdown, client-drain, and
restart cases; the remaining device-loss, sleep/wake, helper-resurrection, and
captured-audio rows in the scenario matrix still require simulator coverage and
installed-system evidence. Manual lab launches must likewise use a temporary
`SOTF_SYSTEMWIDE_RUNTIME_DIR` to avoid the real per-user runtime.

| Variable | Effect |
| --- | --- |
| `SOTF_SYSTEMWIDE_RUNTIME_DIR` | Makes daemon, toolbar, and HAL code use one isolated directory. The daemon socket becomes `daemon.sock`, shared memory becomes `audio.shm`, the daemon-private key becomes `daemon-session.key`, and the HAL-readable copy becomes `session.key`. |
| `SOTF_DAEMON_SOCKET_PATH` | Overrides only the daemon control socket path. This wins over the runtime-dir socket path. |
| `SOTF_HAL_SHARED_MEMORY_PATH` | Overrides only the HAL shared-memory file path. This wins over the runtime-dir shared-memory path. |
| `SOTF_DAEMON_SESSION_KEY_PATH` | Overrides only the daemon-private encryption key path. This wins over the runtime-dir key path. |
| `SOTF_HAL_SESSION_KEY_PATH` | Overrides the HAL-readable session-key copy for both Rust and Swift HAL consumers. This wins over the runtime-dir key path. |
| `SOTF_SYSTEMWIDE_DRIVER=lab` or `fake` | Forces the daemon to use a deterministic in-process fake capture driver. It reports a ready 48 kHz stereo transport and emits a low-level sine signal once the engine marks the driver ready. |
| `SOTF_SYSTEMWIDE_DRIVER=null` | Forces the daemon to use `NullDriver`, useful for status/control tests that should not touch HAL or fake audio. |

Add a `systemwide doctor` or `systemwidectl doctor` command that collects:

- Secure and legacy socket paths.
- Daemon PID and version.
- Current `SystemwideSnapshot`.
- Driver status and active shared-memory header fields.
- Plugin chain and derived runtime chain.
- Last N command traces with correlation IDs.
- Last N daemon log lines.
- Whether the configured output device appears to be physical or virtual.

This gives a single bug-report artifact without requiring a live screen-share or
manual reproduction notes.

### No-Sound Diagnostic Checklist

When the user reports "music is progressing but no sound", diagnose the live
pipeline from the outside in before changing code:

1. Confirm CoreAudio can enumerate hardware devices:
   `system_profiler SPAudioDataType` should list at least one real output.
   If it returns no devices, the problem is below the toolbar/daemon layer.
2. Confirm the daemon is reachable on the secure socket and inspect `status`.
   The important fields are `state`, `selected_device`,
   `pipeline_applied_output_device`, `playback_output_device`,
   `playback_frames_received`, `playback_frames_written`,
   `playback_stream_error_count`, and `last_error`.
3. Confirm `list_devices` marks `SotF Virtual Audio` as the system default
   output while the daemon-selected output is a physical device.
4. Confirm `get_hal_config` reports `driver_installed=true`,
   `driver_ready=true`, `active=true`, and the expected sample rate, buffer
   size, and channel count.
5. Confirm `get_metering` has non-zero input/output peaks while music is
   playing. If status frames increase but metering is zero, the silence is
   before or inside the daemon processing path, not at the hardware sink.
6. Confirm encryption state and fingerprints. A stale HAL input cipher can make
   encrypted reads return silence while status still reports frames. The
   current decoder reloads stale ciphers before reading; if diagnosing an older
   install, temporarily sending `set_encryption=false` can distinguish key
   mismatch from routing or hardware problems.
7. Check recent logs for `org.spinorama.sotf-hal`, `coreaudiod`, and
   `sotf-daemon`, especially `SharedMemory state`, `Loaded encryption key`,
   `HAL input cipher reload failed`, and CoreAudio `IO_Sender` resync floods.

The 2026-05-27 live failure followed this pattern: `status` showed `Playing`,
ADAM Audio D3V selected, and frames received/written, but `get_metering` was
zero. Disabling encryption immediately restored non-zero meters, proving the
root cause was an encrypted HAL key/cipher mismatch rather than CoreAudio device
enumeration or output-device selection.

## Proposed Migration Plan

1. Add read-only `get_snapshot` and `dump_state` commands around the current
   implementation. Done for the daemon JSON IPC path.
2. Introduce `SystemwideState` plus reducer-style methods for every desired
   mutation; remove direct writes to `PipelineSupervisor.desired`. The daemon
   now owns a `SystemwideState` wrapper around the pipeline supervisor.
3. Convert IPC handlers to typed intents dispatched to a `SystemwideController`.
4. Extract plugin-chain/artifact planning into a pure module with unit tests,
   including explicit "rack chain" versus "graph artifact" outcomes. The first
   `plugin_artifact` planner is in place for `load_plugin_artifact`.
5. Make metering and transport faults first-class snapshot fields rather than
   inferred UI labels. Done in the daemon snapshot through
   `observed.transport` and `diagnostics.faults`.
6. Add `FakeAudioDriver`, HAL simulator, temp socket/shared-memory path
   overrides, and output capture. The first runtime hooks are in place:
   isolated socket/shared-memory paths plus an in-process lab driver. A HAL
   simulator process and output capture still need to be added.
7. Run the existing `just systemwide-lab` gate in macOS CI without installing
   the HAL bundle, and keep `just test-hal-driver-swift` as an explicit adjacent
   cross-language gate.
8. Finish removing residual toolbar polling. Configbar already renders the
   coherent `get_snapshot` response and sends typed channel/plugin intents;
   remaining compatibility probes must not reconstruct diagnostic state from
   legacy `status`. That endpoint is explicitly a best-effort view.

## Invariants To Preserve

- No filesystem I/O, allocations, or logging-heavy work on CoreAudio real-time
  callbacks.
- The daemon must never choose or transiently open the SOTF virtual device,
  BlackHole, Loopback, Soundflower, or similar virtual devices as the physical
  output sink.
- Cross-process shared-memory fields must remain atomic and versioned.
- Encryption key rotation must not reuse `(key, frame_counter)` pairs.
- Encryption key changes must not require manual reinstall/restart recovery;
  stale cached ciphers must be detected and reloaded from non-real-time paths.
- The daemon must maintain lock ordering or remove the need for multi-lock
  operations through a single controller.
- No component may mutate another component's desired state by replaying a
  cached copy. Commands either patch one field or submit a complete artifact
  with an explicit generation/base snapshot.
- A state transition that changes graph, channel count, output sink, HAL
  readiness, or encryption must produce one observable snapshot delta and one
  command trace entry.
- `Playing` with no input frames, no output callbacks, stale heartbeat, missing
  hardware output, or unavailable metering analyzer must be represented as
  distinct diagnostic states.
- `_coreaudiod` must remain restricted to the minimum command set.
- `ARCHITECTURE.md` must be updated alongside README/changelog changes whenever
  architecture, operational behavior, debugging strategy, or state ownership
  changes.

## Summary

The existing architecture has a sensible boundary between toolbar, daemon,
driver abstraction, HAL bridge, and audio engine. The main improvement is not to
split it into more services; it is to make the daemon's desired state explicit
and singly owned. Once the daemon can expose a coherent snapshot and run against
fake drivers/transports, most systemwide behavior can be debugged and tested
locally without installing the HAL driver or relying on manual audio tests.

### Callback measurement boundary

The native macOS aggregate runs `just bench-hal-transport` in addition to normal
Swift behavior tests. The allocation build has its own bundle and test bridging
header. It invokes the production audio/timestamp functions through wrappers
compiled only with `SOTF_HAL_TESTING`, using a malloc-family observer linked only
with `SOTF_HAL_ALLOCATION_PROBE`. Raw and Swift-object canaries verify observation
before measured callbacks run. Timing/counter storage and fixture checks remain
outside the callback window. Both load modes reuse one optimized executable.
The fixture refreshes its simulated daemon heartbeat before each measured IO
iteration. A separate callback regression verifies that zero/expired heartbeats
still suppress capture and that a fresh heartbeat restores admission on the same
mapping. No production readiness timeout is relaxed.
Thread CPU and wall intervals remain separate, and host period overruns are
retained. The local production bundle is also checked for probe symbols and
dependencies. This does not establish installed-HAL scheduling, device deadlines,
CPAL/DSP allocation or physical end-to-end latency. See the audit ledger and
`audit-evidence/` for the exact scope and captured runs.

The separate Swift-producer/Rust-consumer sequence matrix covers 2/8/32 channels,
48/96/192 kHz and 64/128/512-frame geometry, plaintext and encrypted, both idle
and under acknowledged configuration-error/volume churn. Each case fills the
ring before starting its reader, then checks every accepted sample over 32 ring
lengths. Fixtures scale ring depth with sample rate and keep integer markers
within Float's exact range. Reports require the complete geometry set and an
active storm; test-worker diagnostics use files and a monotonic timeout. These
are host transport fixtures, separate from installed-device lifecycle acceptance.
The sequence reader's synthetic 100-microsecond consumer clock advances from
its prior scheduled tick. Late wakeups retain clock phase instead of restarting
a full delay after every fragmented read. Per-phase read, verification and wait
durations, empty-read counts and partial verified progress are emitted before
propagating a timeout. The sample workload and normal 15-second worker deadline
are unchanged; clock calibration does not establish native device deadlines.

### Capture queue allocation boundary

The capture measurement runner is Python and works without Bash, including
from the Windows component entry point. It requires all 288 unique format,
channel, frame and queue-mode cases, active allocation/free canaries, complete
call counts and ordered timing quantiles. Cold-callback and steady allocation
counts must be zero. Qualified reports retain the exact executable hash and
matching before/after source snapshots; failed runs remove stale qualification
and retain their raw data. JSON and Cargo logs use explicit UTF-8 encoding.

CPAL data callbacks use a dedicated, pre-reserved `CaptureQueue`. Its standard
mutex backend is initialized on the control thread before publication; callback
access is always `try_lock`. Control state retains parking_lot diagnostics, but
the audio queue bypasses their thread-local deadlock-tracking allocations.
Consumer-panic recovery clears pending samples without freeing or growing the
buffer, preventing old partial interleaved frames from reaching a new read.
`make_input_callback` supplies the same conversion/queue closure to native CPAL
and the standalone `sotf-callback-metrics` executable. Both native aggregate
gates exercise cold-thread allocation, contention and poison recovery. The
measurement observer never becomes the daemon's allocator; backend/hardware
qualification remains separate from these closure measurements.

### Lab playback continuity observation

The shared engine's `test-util` feature exposes a per-engine `LabPcmProbe` for
simulated playback only. It aggregates every sample after the production
volume-ramp and clamp kernel, including underrun silence. Explicitly armed
windows retain separate channel minima/maxima, invalid samples, frame/block
counts and output-stream generations. Window reset, observation and snapshot
use one mutex on the simulated worker; native audio callbacks never call it.
A separate monotonic counter records attempted mute commands even if a quick
mute/unmute pair falls between simulated output ticks. The handle is omitted
from serialized engine state and normal daemon dependency features.

The healthy-reapply regression waits for stable PCM, current driver readiness
and nonzero engine progress reports before arming its final window. It invokes
the pipeline transaction entry point directly and verifies unchanged samples,
engine/stream/pipeline identity and mute-command count across repeated no-ops.
Stopping the fixture happens after the observation window and counter read.
This establishes simulated steady-state continuity; it does not qualify native
hardware timing or profile fallback/restoration audio.

### Complete graph before driver-source admission

The simulated output preserves its nominal sample-clock phase when feeder
wakeups arrive late. Each turn services elapsed ticks up to 4,096 frames (or
one whole block for larger blocks), retaining excess clock debt for later
turns. Observation timestamps record actual block arrival, without backdating.
An immutable `test-util` `LabPcmObserver` can inspect complete post-clamp samples
before the aggregate-window mutex is taken, including when no window is armed.

Explicit `CaptureSource` inputs already provide pacing through availability
and downstream backpressure. The decoder skips synthetic/disconnected-HAL
frame sleeps for these inputs; it retains idle sleeps when no capture data is
available. The release lab latency benchmark records both nominal synthetic
capture-to-output and successful-source-read-to-output boundaries. Silent
frames after signal begins are reported separately from exact marker delivery.
This fixture measures the real decoder/DSP/queue path with simulated endpoints;
native backend and physical loopback acceptance remain separate.

`start_pipeline_plan` passes the prepared runtime graph into
`AudioEngineManager::start_driver_playback_with_graph_and_source`. The shared
engine builds that graph as its initial host, prepares its callback capacity,
waits for installation and resolves output channels before creating playback
or starting the capture source. The old source-only manager API delegates with
no graph. `EngineConfig::initial_graph` is runtime-only and omitted from JSON.
This replaces the old monitor-only bootstrap followed by a live graph swap,
which could crossfade uncorrected samples into a newly selected graph profile.
The shared start API also acknowledges transport activation before publishing
`Playing`, so direct callers no longer require the daemon's compatibility step
for an engine left in `Stopped` by driver-source setup.

A `test-util` named output supplies its own probe before construction, allowing
inspection from the very first simulated output block. The A→B→A profile gate
injects only the resolved route/capability decision; it executes real profile
recall, engine construction, DSP, output gain and disk reload for all four
rack/graph combinations. Startup silence remains counted separately from
nonzero sample extrema and any later silent frames. Named outputs never open
hardware; physical hotplug and installed-HAL acceptance remain separate.

### Meter polling during transitions and release IPC measurement

`get_metering` tries the pipeline guard instead of waiting behind reconfiguration
or volume commands. A stable read caches its entire payload and generation. A
busy read chooses the newer complete meter observation or full-snapshot meter
observation, preserves that observation's generation, and attaches
`observation.transition_in_progress`, `age_ms` and `available`. It never reads
current geometry or acquires the manager/state locks on the busy path. Meter-only
clients maintain their own cache rather than relying on status polling. Before
any observation exists, the familiar zero payload has `available: false`, a null
age and a null generation; those zeros do not establish current geometry/audio.

`just bench-ipc-control` builds the release daemon and measures fresh Unix-socket
connections from socket creation through full response JSON decoding. Its owned
lab child uses isolated state, keys and endpoint paths, disables native device
listeners, and verifies actual lab callback/frame progress before measurement.
It records raw timings and p50/p95/p99/max for ping, snapshots and meters under
steady polling, volume changes, cold configuration changes and malformed requests
with 24 incomplete clients kept alive. It verifies the partial clients remain
held, records errors and command telemetry, checks graceful shutdown, and saves
selected source/binary/log hashes and daemon CPU usage. The native macOS/Linux
aggregate runs its protocol/timing canaries and benchmark.

The client p99 meter target is 5 ms, matching the existing handler telemetry
budget numerically but including client scheduling, connection setup and JSON
work. The separate maximum response target is a 1 s liveness guard. Both are
control-path regression targets; host scheduling outliers remain in the results.
These tests do not generate native CoreAudio notifications, exercise Windows
TCP authentication or measure native audio callbacks/physical loopback latency.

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
| <a id="glossary-spsc"></a>SPSC | Single-producer single-consumer. The capture queue lets one audio thread write frames and one consumer thread read them. |
| <a id="glossary-qos"></a>QoS | Quality of service. The daemon schedules audio work with platform QoS classes so playback keeps its deadline. |
| <a id="glossary-cas"></a>CAS | Compare-and-swap. The shared-memory header uses acquire and release atomics so the daemon and driver agree on geometry and volume. |
| <a id="glossary-shm"></a>Shared memory | A memory region shared between the HAL driver and the daemon. The v8 protocol carries frames, geometry, and volume state. |

