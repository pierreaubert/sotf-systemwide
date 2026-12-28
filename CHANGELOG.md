# Systemwide release notes

Workspace (pkg) versions and the daemon crate version are independent: the
installer is `0.8.x` while `sotf-daemon` is `0.1.x`. The mapping for each
release is recorded here.

## 0.8.3 (daemon 0.1.43)

- **Shared-memory ring-buffer floor for small IO sizes**:
  - Enforced a minimum ring-buffer block size (`kMinimumRingBlockFrames = 512`) in `swift/driver-hal/Sources/SharedMemory.swift` (matching Rust `MIN_RING_BLOCK_FRAMES` in `driver-hal`) so small CoreAudio IO settings (`64`/`128`/`256` frames) can hold full `WriteMix` callbacks without overflowing.
  - Updated `ConfigBarIPC.readIpcToken` to validate (regular file, owner-only, `O_NOFOLLOW`, bounded size) and send `<socket_path>.token` on daemon `ping` probes.
- **Fallback sample-rate handling (e.g., Bluetooth HFP 24 kHz)**:
  - Kept the HAL capture driver on a standard rate in `SUPPORTED_SAMPLE_RATES` when an output device only exposes a lower fallback rate (such as 24 kHz on AirPods during video calls), allowing the engine to open at the fallback rate and resample from the HAL stream.
  - Updated Windows ACL/Named Pipe transport, `device_listener`, and `device_registry` handling for reliable sample-rate negotiation and reconfiguration.
- **Fail-closed daemon IPC peer isolation and per-session capability token**:
  - Added a 256-bit cryptographically random per-session IPC capability token written atomically with owner-only permissions (`0600` on Unix, `PrivateAcl` on Windows) to `<socket_path>.token` before listener bind, verified in constant time via `"auth_token"` before command dispatch, zeroized and deleted on clean shutdown, and redacted from `Debug` output.
  - Hardened peer credential verification to fail closed when peer PID or executable identity cannot be resolved (Linux `/proc/<pid>/exe` with deny-only `/proc/<pid>/comm`, macOS checked `proc_pidpath`, Windows `GetNamedPipeClientProcessId` plus `QueryFullProcessImageNameW`, explicit error on unsupported Unix targets) and expanded worker rejection to match the `sotf-external-p` prefix, `sotf-macos-sandbox-helper`, and `sotf-windows-sandbox-launcher`.
  - Updated `sotf-ctl`, `sotf-tray`, Swift `ConfigBar`, `scripts/lib/daemon_smoke.py`, `scripts/bench_ipc_control.py`, and `crates/daemon/tests/ipc_line_tests.rs` to validate and present `<socket_path>.token`, and updated `scripts/uninstall-sotf.sh` to remove stale `.token` files safely.
- **Linux `.run` installer & expanded `sotf-ctl` CLI**:
  - Replaced the Linux AppImage artifact with a self-extracting `.run` installer (`builds/linux/install.sh`) deploying `sotf-daemon`, `sotf-tray`, `sotf-ctl`, the systemd user unit, and the `SotF Virtual` PipeWire sink.
  - Expanded `sotf-ctl` subcommands in `crates/sotf-ctl/src/cli.rs` and added documentation/examples across workspace crates.

## 0.8.0 (daemon 0.1.43)

- **ConfigBar SwiftUI UX, density & visual snapshot coverage**:
  - Removed duplicate `chevron.down` icons inside macOS 15 `.menuStyle(.borderlessButton)` menus in `OutputProfilesView` (`ProfileDetailHeader`) and hid the redundant `"Device"` label on the Output Device picker.
  - Tightened `ConfigurationView` section spacing/padding, aligned input/output/volume labels on a shared column, switched volume and `Gain`/`Compressor`/`Limiter`/`Gate` editors to `HighContrastSlider` for Light Mode thumb legibility, and prevented duplicate spinners in `PluginRackView`.
  - Normalized `EQBandRow` filter types case-insensitively so capitalized filter types (`Peak`, `Lowshelf`, `Highshelf`) display instead of blank pickers, routed `gain`/`compressor`/`limiter`/`gate` to their native editors in `PluginEditorView`, left-aligned the `EQEditor` Mode switcher, and displayed band counts in `PluginEditSheet`.
  - Expanded `ConfigBarSnapshotTests` with Light & Dark visual snapshots covering `ConfigurationView`, `OutputProfilesView`, `PluginEditSheet` (EQ & Compressor), and `AddPluginSheet`.

## 0.7.23 (daemon 0.1.43)

- **HAL daemon heartbeat deadlock fix**: fixed
  `refresh_daemon_heartbeat_if_progressed` in `driver-hal` to track consumer
  `read_position` progress when unread audio is backed up rather than producer
  `write_position`/`frame_counter`, eliminating a circular deadlock where any
  transient >3 s CPU stall or active pause caused `SotFHAL.driver` to stop
  writing and permanently silence playback until switching output devices.
- **Empty plugin graph passthrough**: accepted empty plugin graphs (`nodes: []`,
  `edges: []`) in `plan_plugin_artifact` and `build_driver_plugin_graph` so
  removing the last plugin in the graph editor degrades cleanly to a
  monitor-only passthrough graph (matching empty rack chains).
- **HAL config-change debounce**: lowered `ConfigChangeDebouncer::DEBOUNCE` from
  `500 ms` to `100 ms` so bursts of CoreAudio property changes coalesce into a
  single rebuild without pushing synchronous host ack latency past client
  timeouts.
- **ConfigBar remembered devices & plugin choice parameters**: deterministically
  merged dual-written `uid:` and `name:` remembered output assignments via
  `ConfigBarOutputProfiles.rememberedDevices` (disambiguating distinct UIDs that
  share a display name with a short UID suffix), and updated
  `DescriptorPluginEditor` to send choice labels rather than picker indices for
  count-valued controls (`num_bands` on `band_split`, `band_count` on
  `crossover`).
- **macOS installer Dark Mode**: updated the `.pkg` Welcome and Conclusion HTML
  pages in `scripts/build-systemwide.sh` to `color-scheme: light dark` with
  system colors so installer screens remain legible in Dark Mode.
- **Workspace dependencies & tests**: consolidated shared dependencies into
  `[workspace.dependencies]`, switched GPUI workspace deps to sibling
  `../sotf-3rdparties` paths, added `DriverManager` repeated init/shutdown and
  failure-recovery unit tests, and updated `hal_driver_contract_tests` to cover
  `decoder_kernel.rs`.

## 0.7.22 (daemon 0.1.42)

- **Sample-rate buffer scaling & ConfigBar Buffer Size picker**: snapped
  daemon sample-rate buffer scaling (`scaled_buffer_frames_for_rate_change`)
  to the nearest standard power-of-two in `64..=4096` so cross-family rate
  switches (`44.1 kHz` ↔ `48 kHz`) never drift onto awkward quanta (like `70`,
  `470`, `1023`, `1115` frames) that caused CoreAudio underruns and left the
  ConfigBar Buffer Size picker blank; expanded ConfigBar's buffer options to
  `[64, 128, 256, 512, 1024, 2048, 4096]` and dynamically included any active
  non-standard buffer size so the picker can never render empty.
- **Level meters ("Monitor In" & "Post Chain")**: scoped `ConfigurationView`'s
  `NSWindow.willCloseNotification` and `NSWindow.didBecomeKeyNotification`
  handlers strictly to `ConfigurationWindow` so closing any AppKit popup menu,
  picker dropdown, popover, sheet, alert, or tooltip no longer stops the 10 Hz
  metering and 1 Hz status timers; guarded `startMeteringTimer()` against
  duplicate timers; and updated `applyMetering` to adopt newer daemon pipeline
  generations (e.g. after long-idle playback rebuilds) instead of freezing
  meters at zero.
- **Output interface "Switch" button**: fixed the `deviceMutationInFlight`
  (and `channelMutationInFlight` / `volumeUpdateWorkItem`) permanent wedge when
  any concurrent mutation incremented the shared status watermark, serialized
  `applyOutputRoute` onto `AudioEngineClient.mutationQueue` without silently
  dropping rapid Switch clicks, and refreshed the live plugin rack after route
  switches succeed.

## 0.7.21 (daemon 0.1.41)

- **Cross-platform control surface**: added the `sotf-ctl` CLI and the
  `sotf-tray` native system tray + on-demand GPUI configuration window for
  Linux (`ksni` StatusNotifierItem + GPUI) and Windows (Win32 tray + GPUI).
- **Isolated external plugins on all 3 platforms**: bundled
  `sotf-external-plugin-worker` (CLAP/VST3 on Linux & Windows; CLAP/VST3/AU on
  macOS) together with `sotf-macos-sandbox-helper` (macOS) and
  `sotf-windows-sandbox-launcher` (Windows AppContainer). On macOS, replaced
  `codesign --deep` with inside-out signing and fail-closed verification so
  only `sotf-external-plugin-worker` carries `disable-library-validation`.
- **Windows IPC, hot-plug & Microsoft Store MSIX**: switched Windows daemon
  IPC from loopback TCP to `PrivateAcl`-protected Windows Named Pipes
  (`\\.\pipe\sotf-<sid>-daemon`, `PIPE_REJECT_REMOTE_CLIENTS`,
  `FILE_FLAG_FIRST_PIPE_INSTANCE`), added persisted `capture_device` selection
  (`list_capture_devices` / `set_capture_device`), added WASAPI
  `IMMNotificationClient` device hot-plug notifications, fixed open-handle
  atomic renames, and added Microsoft Store MSIX packaging
  (`builds/windows/AppxManifest.xml`, `scripts/build-windows-msix.ps1`).
- **macOS packaging & HAL security**: enforced macOS 15.0+ in the installer,
  removed `/usr/bin/python3` from `.pkg` scripts in favor of native `sotf-ctl`,
  fixed ARM64 portability (`target-cpu=apple-m1`), hardened HAL encryption key
  reloading (inode/device/mtime checks, zero-key rejection, fail-closed console
  user check, scrubbed logs), and fixed `uninstall-sotf.sh` `launchctl bootout`
  ordering and artifact cleanup.
- **Linux PipeWire & packaging**: added `NODE_LATENCY`, `param_changed` format
  tracking, distinct >8ch SPA AUX positions, dynamic runtime `sotf-virtual`
  sink creation, automatic `cpal` fallback on non-PipeWire desktops, hardened
  `sotf-daemon.service`, `.deb` postinst/prerm + XDG autostart for `sotf-tray`,
  and cosign support for `.deb` and `SHA256SUMS`.
- **Core daemon & toolchain**: surfaced `NullDriver` as capture-unavailable,
  migrated capture queue to `rtrb` SPSC ring with drop-block overflow policy,
  hardened `plugin_sandbox_grants.json` and socket directory validation, and
  updated Rust toolchain floor to `1.100.0` (`1.100.1` in Docker builders).

## 0.7.20 (daemon 0.1.40)

- Linux systemwide is now usable out of the box: the installer adds a
  "SotF Virtual" PipeWire sink (select it as the system output), the
  daemon captures its monitor through a native PipeWire driver, and
  capture can no longer silently fall back to the microphone or to a
  null/discarder output while reporting Playing. Linux release
  binaries are built for x86-64-v2 (Apollo Lake and later) on Ubuntu
  24.04, fixing SIGILL crashes on Intel CPUs. The `.deb` systemd unit
  now points `ExecStart` at `/usr/bin/sotf-daemon`.
- Hardened virtual-interface security and macOS initialization/UX:
  disabled the public `"SotF Input"` CoreAudio loopback recording stream
  in production HAL builds, enabled ChaCha20-Poly1305 shared-memory
  encryption by default, hardened installer `/tmp` cleanup and Swift key
  loading, fixed cold-start HAL config/readiness races and ConfigBar
  watchdog recovery, cut idle CPU overhead across daemon/HAL/ConfigBar,
  added periodic OS recovery self-testing, and replaced the false-green
  menu-bar indicator with honest Fault/Bypassed/Muted/Standby/Processing
  states plus one-click "Route System Audio Through SotF".

## 0.7.19 (daemon 0.1.39)

- Release binaries for every platform are now produced by one configurable
  orchestrator, `scripts/build-release-local.sh` (mirrors sotf): the ARM Mac
  builds macOS arm64 natively plus Linux/Windows ARM64 in Docker, the x86
  builder (`spin.local` by default, see `~/.sotf-release.conf`) builds
  Linux/Windows x86 in Docker from an rsync snapshot, and `dist/` collects
  the full matrix with a SHA256SUMS file.
- Fresh macOS installs no longer fail the postinstall smoke test: with no
  output device selected or persisted the daemon now resolves the
  default-safe device before starting (and backfills the applied record
  from the engine's observed output), so `applied_output_device` is never
  `null` for a playing pipeline. See the daemon 0.1.39 notes.
- Windows packaging now uses the workspace (installer) version from the root
  `Cargo.toml`, aligned with macOS/Linux, instead of the daemon crate
  version, which remains on its independent track.
- Apply owner-only Windows security descriptors when creating runtime directories
  and both IPC rendezvous files. Validate port files before connecting, bound
  reads, and preserve planted staging entries on exclusive-creation failure.
- Add a native Windows lab component gate and a portable capture measurement
  runner with complete-matrix, observer and source-provenance validation.

- Preserve the HAL sequence fixture's synthetic consumer-clock phase across
  scheduler oversleep. Retain partial read/verification/wait diagnostics on
  timeout, with the existing sample workload and liveness bounds unchanged.

- Remove duplicate decoder pacing for explicit capture sources. Add a release
  source-to-sink latency benchmark with exact sample/channel verification and
  raw monotonic timestamps. Preserve the simulated output sample clock when
  its feeder wakes late, with bounded catch-up work.

- Keep the HAL callback benchmark's simulated daemon heartbeat fresh outside
  measured callbacks. Verify that missing/expired heartbeats suppress capture
  and a fresh heartbeat restores it without reopening the mapping.

- Expand Swift/Rust sequence verification to 108 rate/block/channel/encryption
  and load cases, checking every accepted sample across 32 ring lengths per
  case. Require acknowledged control churn and complete geometry reports.

- Keep meter polling responsive during reconfiguration and volume changes by
  returning complete, generation-tagged cached observations with explicit age
  and availability. Add release IPC latency/load measurements to native gates.

- Install the selected driver graph before capture starts. This prevents a
  monitor-only bootstrap/crossfade from briefly leaking the wrong gain during
  graph-profile fallback or restoration. Verify distinct A/B outputs against
  startup PCM and persisted rack/graph profiles through the lab backend.
  Commit driver-source activation before reporting `Playing` to direct callers.

- Verify healthy pipeline reapply against every post-volume lab output sample
  and mute-command count, using a shared-engine observer gated by `test-util`.

- Remove CPAL callback-thread lock-tracking allocations with a control-initialized
  capture mutex. Preserve bounded frame handling and discard poisoned partial
  frames. Add native cold-thread allocation measurements to macOS/Linux gates.

- Extend the release HAL gate to actual audio/timestamp callback allocation,
  free and wall/thread-CPU observations across rates/channel widths. Keep probe
  code out of production bundles and report host deadline outliers explicitly.

- Add reproducible release transport allocation/timing measurements with source
  hashes and concurrent volume/configuration-error churn (`just bench-hal-transport`).

- Reconcile output recovery through typed incidents and explicit callback-proven
  resolution. Reject retired-stream metadata/statistics and withdraw readiness
  while an output incident is active, preserving unrelated fatal failures.
- Coordinated HAL protocol v8 across Rust and Swift: identified request/ACK
  publication, actual negotiated channels, retained ACK retries, and one atomic
  volume/mute tuple with independent control patches. HAL and daemon require a
  matching protocol update.
- Replace file-backed audio mappings with immutable Darwin shared-memory
  objects and authenticated descriptor handoff. Truncating `audio.shm` now
  invalidates its rendezvous without revoking mapped audio pages. Preserve HAL
  cached volume across daemon replacement before readiness is published.
- Fence staged decrypted samples with a ring identity across same-format resets,
  geometry A→B→A and encryption changes. Publish encryption and optional queue
  flush together under the existing IO barrier.
- Fixed live capture resampling to emit DSP blocks within the negotiated frame
  limit. Added shipping-direction Swift/Rust sequence stress for plaintext and
  encrypted audio, and corrected cross-workspace worker paths in the Swift gate.
- Hardened Swift HAL mapping validation, full-ring ownership, cipher
  publication, and timestamp snapshots. Added malformed-mapping, held-reader,
  concurrent key-rotation, and clock-update regressions, including TSan runs.
- Fixed outgoing-profile corruption during route changes and stale startup
  work overwriting a newer Stop intent. Recovery now runs in the supervisor;
  status reads are observational. Failed volume/mute synchronization retries.
- Installer user files and log access run as the console user, and readiness
  detection includes messages emitted before launchctl returns.
- Preallocated the CPAL callback queue, preserved complete interleaved frames
  on overflow, and moved stream-error recovery off the callback. The audit
  ledger records the verification and remaining shared-protocol dependencies.
- Connected explicit capture sources to playback and separated native input
  timing from output processing. Fixed fallback/restoration profile ownership,
  paused resume, forced idle rebuilds and generation-scoped progress tracking.
  Snapshots stay responsive during transitions and identify cached observations.
- Added console-session transport retirement, protected Windows token ACLs,
  bounded authentication workers and readiness-driven IPC acceptance.

- Added an exhaustive startup combination matrix (exchange-file state ×
  crypto-key state × daemon/HAL start order, plus config-negotiation
  round-trips) in driver-hal, and UI-before-daemon / daemon-dies polling
  tests in ConfigBar. The matrix exposed and fixed one wedge: a legacy
  loose-permission exchange file made every daemon start fail; the
  create path now repairs the mode to 0600 (readers still fail closed).

- Startup now verifies the output interface supports the configured
  sample rate (it can differ between devices and change on one device):
  the daemon negotiates to a device-supported rate instead of opening a
  stream whose clock the hardware will not run, which played at the
  wrong speed until the interface was re-selected.
- ConfigBar gains an automated UI test stack: `just test-configbar`
  (real XCTest execution with zero-discovery guard, wired into the macOS
  gate), ViewInspector hosted-view regression tests over a fixture
  daemon socket, image snapshot tests, and `just test-configbar-e2e`
  (lab daemon + real menu-bar binary smoke).

- Fixed the remaining cold-start stall that required switching the audio
  interface once or twice: the driver-config debounce waited for the
  applied geometry to match the HAL's request before applying it, which
  can never happen (the request is consumed once and the geometry only
  changes after the reconfigure), so a 96 kHz startup request from
  coreaudiod was dropped and the engine stayed at 48 kHz. Stability is
  now judged by the request staying unchanged for the debounce window.
- Plugin editor sheets no longer close while a slider is being dragged:
  graph refreshes that echo the editor's own mutation no longer rebuild
  the editor, and rack plugin instances keep their identity across
  refreshes.
- Generic plugin parameter sliders (e.g. Upmixer) use a high-contrast
  thumb that stays visible in light and dark appearances.
- Upmixer/AAE chain rows show the speaker-layout output count
  (2 ch in → 10 ch out) instead of only the stereo input count; the
  channel-compatibility warning now also covers graph nodes, and when
  the selected interface can supply the channels a layout needs, the
  applied output-channel count is raised to match automatically — and
  lowered back when the wide plugin is removed, instead of leaving the
  pipeline running wide on stereo content (which mis-sized the monitor
  taps and distorted playback until a manual reset). Manual channel
  choices are never overridden.
- Outputs & DSP Profiles now stays in sync: the detail pane follows the
  live route when the output is switched from anywhere, the interface name
  in the detail header is a menu for switching interfaces, and virtual
  devices (SotF Virtual Audio and other loopbacks) are no longer offered
  as outputs, where they would create a feedback loop.
- Restored the HAL Input, Audio Output, Outputs & DSP Profiles, and Security
  sections of the configuration window, which were dropped accidentally in
  0.7.15 (only the dead Audio Source selector was meant to be removed), and
  widened the sample-rate segmented control so six daemon-reported rates no
  longer overflow over their label.
- macOS media keys (and the menu-bar/Touch Bar volume sliders) now control
  systemwide volume: the HAL driver exposes volume and mute controls on
  SotF Virtual Audio, so the system volume OSD works instead of showing
  "no volume control", and the daemon applies the OS-visible gain to the
  engine. Volume changes made in the UI publish back to the driver
  control, so keys, sliders, and ConfigBar stay in sync, and the volume
  persists across daemon restarts. The shared-memory protocol moves to
  version 7 for the volume fields (placed in former header padding), so
  the daemon and HAL driver from this release must be installed together;
  mismatched pairings fail closed at startup, as with previous bumps.
- The daemon now listens for CoreAudio property changes on the applied
  output interface. Changing its sample rate in Audio MIDI Setup (or from
  another host) triggers the same debounced, negotiated reconfigure as a
  HAL request instead of playing at the wrong speed until the next manual
  change; device plug/unplug and default-output changes invalidate the
  cached device list immediately. Set `SOTF_DEVICE_LISTENER=0` to disable.
- Fixed the remaining startup sample-rate desync (stored 96 kHz setup,
  interface at 48 kHz): the device-support check above only ran on the IPC
  apply path, so the HAL's startup request restarted the engine at 96 kHz
  on a 48 kHz-max interface and the bad rate was acknowledged back,
  leaving playback desynchronized until the rate was switched manually.
  The driver-config watcher now negotiates against the output device the
  same way and reports the negotiated rate to the HAL.
- Fixed a HAL driver crash that made SotF Virtual Audio disappear from the
  system device list: after a sample-rate re-anchor, the zero-timestamp
  computation converted a negative host-time offset to `UInt64` and
  trapped inside coreaudiod. The timing math is signed end to end now.
- Playback, processing, and decoder threads join the CoreAudio device
  workgroup on macOS, so the daemon keeps realtime scheduling under heavy
  CPU load instead of crackling (opt out with `SOTF_AUDIO_WORKGROUP=0`).
- Lab/sandbox mode no longer fails applies whose saved output device is
  missing: the resolver substituted a physical fallback device that the
  device-free lab sink then rejected. Resolved outputs are now adapted to
  the sink that opens them — the desired device is preserved and the
  divergence reported — in both the IPC apply path and the driver-config
  reconfigure path.
- Daemon tests that enumerate live audio devices or start real engine
  pipelines now run in a serial nextest lane (`.config/nextest.toml`,
  `live-audio` group), so parallel nextest processes no longer flake them
  by contending for device state. Swift sources (ConfigBar and HAL
  driver) are warning-free, and `just lint` type-checks them with
  warnings as errors alongside clippy.

## 0.7.15 (daemon 0.1.38)

### Cold start

- Startup retries now absorb the two transient cold-start races that forced
  users to switch the output interface away and back: the playback-callback
  timeout and the HAL config-ack timeout (budget raised 750 ms -> 3 s).
- ConfigBar's watchdog escalates a reachable-but-latched
  (`pipeline_recovery`) daemon to a restart after two probes instead of
  adopting it as healthy forever.
- Daemon restarts adopt the live HAL header geometry instead of resetting
  the transport to 48 kHz/512/stereo, and header re-init preserves the
  HAL-owned `driver_ready` flag.
- Cold start invalidates the 2 s device-registry cache and re-resolves the
  startup chain when the fallback device changes mid-retry.

### 96 kHz

- Buffer frames scale across rate-only changes so block *duration* stays
  constant (512 frames at 48 kHz becomes 1024 at 96 kHz).
- The HAL ring is sized in seconds on both sides (Rust `ring_block_count`,
  Swift `ringBufferCount(forSampleRate:)`); creation sizes the file for the
  deepest supported rate.
- Encrypted ring overflow drops only the incoming record instead of the
  whole backlog, and `encryption.overflow_count` is surfaced in status.

### Interface

- Removed the Audio Source picker: it mutated local state while the daemon
  has no capture-source concept, and the footer presented it as daemon state.
- Stored-profile parameter edits are no longer discarded; profile rows hide
  the per-plugin channel/bypass controls the profile schema cannot persist.
- Output-route switches get the 30 s pipeline-mutation timeout and a
  generation guard with one conflict retry (previously 1 s + false failure).
- `get_output_profiles` gets the 256 KiB response budget; HAL Driver menu
  status refreshes on the 0.5 s tick; destructive deletes ask first; the
  rate picker offers every daemon-supported rate; the HAL negotiation row
  now receives real `config_status`/`config_source`.

### Plugins

- The daemon installs authorized-runtime sandbox options at startup
  (grants + preset root), matching `sotf-player`.
- `spectrum_analyzer`/`resampler` are stripped from direct rack loads like
  everywhere else; `add_plugin` errors on out-of-range index; available
  plugin defaults are computed at the live driver rate; output profiles are
  validated at upsert and their channel geometry applies on route switch.

### Release mechanics

- Root changelog created (this file); dual versioning documented above.
- `scripts/sign-macos.sh`: desktop/plugin-worker entitlement plists vendored
  into `builds/macos/` with fail-loud checks.
- LaunchAgent plists marked as templates; the postinstall refuses to install
  one still carrying a `__SOTF_` placeholder.
- Security hardening from the 0.7.14 audit cycle (see `SECURITY_REPORT.md`):
  exchange-file permissions, Windows IPC credential, artifact-path policy.

## 0.7.14 and earlier

See `crates/daemon/CHANGELOG.md` for daemon-crate history and git history
for the workspace. Release notes were not kept at the root before 0.7.15.
