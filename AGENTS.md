# systemwide

System-wide audio processing subsystem: OS audio capture, plugin-chain processing, and hardware output.

## Purpose

Provides a background daemon (`sotf-daemon`) that intercepts system audio via a platform driver, runs it through the SOTF plugin chain, and outputs to physical devices. External GUIs control it over a Unix socket (loopback TCP on Windows) with JSON messages.

## Sub-crates

- **`driver-common`** (`driver_common`) -- Platform-agnostic `AudioDriver` trait and `NullDriver` fallback. No platform-specific code.
- **`driver-hal`** (`driver_hal`) -- macOS-only. Shared-memory bridge to the Swift CoreAudio HAL driver. Audio data is encrypted with ChaCha20-Poly1305. Communicates via `/tmp/sotf-{uid}/audio.shm`.
- **`daemon`** (`sotf-daemon`) -- Background daemon binary. Coordinates the driver, audio engine, plugin host, and IPC (JSON over Unix domain socket). Feature flag `hal` enables macOS HAL support.

## Key types

- `driver_common::AudioDriver` -- trait implemented by each platform driver
- `driver_common::NullDriver` -- no-op fallback (compiles everywhere)
- `driver_common::DriverStatus` / `DriverConfig` / `ConfigResult` -- driver status and configuration
- `driver_hal::HalInputReader` / `HalOutputWriter` -- shared-memory reader/writer (macOS)
- `daemon::DriverManager` -- runtime driver lifecycle management
- `daemon::CpalCaptureDriver` -- cpal input capture for Linux/Windows (bounded queue, drop-oldest on overflow)
- `daemon::ipc_transport` -- `IpcStream`/`IpcListener` aliases (Unix socket vs loopback TCP) plus bounded dials; per-client read-idle (5s) and write (5s) timeouts

## Data flow

```
OS audio apps → Swift HAL Driver → shared memory → daemon (read) → plugin chain → daemon (write) → shared memory → HAL Driver → physical output
```

On Linux/Windows the daemon captures through the cpal-backed driver
(`SOTF_CAPTURE_DEVICE` selects the input; Windows requires a unique full name);
`NullDriver` remains as the status-only fallback (`SOTF_SYSTEMWIDE_DRIVER=null`).

## IPC

The daemon listens on a Unix socket (macOS/Linux) or a loopback TCP listener
with a port file at the same per-user path (Windows). Protocol: one JSON object per line.

Commands include: `load_plugins`, `get_status`, `set_volume`, `stop`.

Clients: Swift menubar app (`configbar/`), GPUI configbar, CLI tools.

## Platform notes

- macOS: requires `--features hal` for HAL audio capture
- Linux: cpal capture driver (PipeWire monitor source via default input)
- Windows: cpal capture driver (WASAPI capture endpoint; set `SOTF_CAPTURE_DEVICE` to the full recording endpoint name of a virtual cable and select a separate playback device)
- All platforms: daemon compiles and runs; `NullDriver` is the status-only fallback

## Dependencies

- `sotf-plugins`, `sotf-engine` -- audio processing (from `../sotf-daw`)
- `sotf-player` -- playback/library logic (from `../sotf`)
- `driver-common`, `driver-hal` -- driver transport (from `../sotf-daw`)
- `cpal` -- audio output
- `memmap2`, `chacha20poly1305` -- shared memory + encryption (driver-hal)
- `std::thread`, `parking_lot` -- daemon client handlers, polling, and state synchronization

## Testing

```bash
just test-systemwide-macos          # full macOS gate (scripts/test-systemwide.sh)
just systemwide-lab                 # isolated daemon/HAL lab, no installed HAL bundle
cargo test --manifest-path ../sotf-daw/Cargo.toml -p driver-common --lib
cargo test --manifest-path ../sotf-daw/Cargo.toml -p driver-hal --lib
cargo check -p sotf-daemon && cargo clippy -p sotf-daemon
```

SOTF crates resolve via `../sotf` (`sotf-player`) and `../sotf-daw`
(`sotf-engine`, `sotf-plugins`, drivers) path dependencies, so this repo
builds inside the `all_of_sotf` sibling layout. Normal Cargo builds and tests
generate or update `Cargo.lock` when dependency resolution requires it.

## Releasing

The workspace version in the root `Cargo.toml` (`0.7.x`) stamps every
installer artifact; the daemon crate keeps its own `0.1.x` version. Record
each release in the root `CHANGELOG.md` (`## <version> (daemon <version>)`)
and keep `crates/daemon/CHANGELOG.md`'s top header equal to the daemon
crate version — the release script's preflight enforces both.

```bash
just release-local                  # full matrix -> dist/ + SHA256SUMS
just release-local --arch arm64     # this ARM Mac only
just release-local --dry-run        # show the plan
just cross-arm / just cross-x86     # per-machine halves (builds/cross.just)
```

`scripts/build-release-local.sh` reads `~/.sotf-release.conf` (shared with
sotf): the ARM Mac builds the macOS pkg natively plus Linux/Windows ARM64
in Docker, and the configured x86 builder (`spin.local`) builds
Linux/Windows x86 in Docker (`scripts/cross-docker.sh`,
`builds/docker/Dockerfile.*`) from an rsync snapshot of the aggregate tree.
Builds are unsigned unless `--sign` is passed. For a distributable macOS
pkg: build with `just release-local --sign --arch arm64` (payloads get
Developer ID + timestamp + hardened runtime), then
`source ~/.sotf-release.conf` and run
`./scripts/sign-macos.sh --notarize dist/sotf-systemwide-<version>-macos-arm64.pkg`
(container `productsign` + notarytool submit + staple), and finish with
`just release-local --post-only` to refresh `SHA256SUMS`. Both build and
sign scripts verify payload signatures locally so unsigned payloads fail
fast instead of at Apple.

## Security

- Per-user shared memory path (`/tmp/sotf-{uid}/`)
- Audio data encrypted in shared memory (ChaCha20-Poly1305)
- Peer credential verification: `SO_PEERCRED` (Linux), `getpeereid` (macOS), loopback-only (Windows)
- Secure socket directory permissions

<!-- SPECKIT START -->
For additional context about technologies to be used, project structure,
shell commands, and other important information, read the current plan
<!-- SPECKIT END -->
