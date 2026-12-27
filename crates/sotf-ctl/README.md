# sotf-ctl

**Date:** 2026-12-27
**Version:** 0.1
**Author:** SotF project maintainers


`sotf-ctl` is the cross-platform command-line control tool for `sotf-daemon`. It sends one JSON line per command over the daemon socket and prints the response. The library exposes the socket path resolution and smoke classification used by the binary. Use the library examples in `examples/` to exercise endpoint resolution, smoke classification, command encoding, and device-availability markers with synthetic data. No daemon, socket, network, or audio device is needed.

## Commands

```text
sotf-ctl [--socket <path>] [--json] <command> [args...]

ping                          Check daemon responsiveness
status                        Print daemon status
snapshot                      Print coherent desired/applied/observed snapshot
devices                       List available physical output devices
set-device <name>             Select the active physical output device
capture-devices               List available input/capture devices (Linux/Windows)
set-capture-device <name|--clear>
                                Select or clear the persisted systemwide capture device
set-route <device> [profile]  Switch output route (and optional profile ID)
volume <0.0..=1.0>            Set master output volume scalar
play | pause | stop           Control playback state
plugins                       List active plugins
load-artifact <path>          Load a RoomEQ or plugin graph/rack JSON file
profiles                      List per-output DSP profiles
encryption [status|on|off|rotate]
                                Inspect or manage macOS HAL transport encryption
smoke [--budget 90] [--interval 5] [--confirm 3]
                                Post-install health poll (exit 0 healthy/offline, 1 fault)
shutdown                      Request graceful daemon shutdown
raw '<json>'                  Send a raw JSON command line
```

## Library API

The crate has two public modules. `transport` provides `default_endpoint`, `unix_socket_path_from_env`, `send_command`, `send_raw_line`, and `send_shutdown`. It also defines `MAX_RESPONSE_BYTES` at 1,048,576 bytes, `DEFAULT_TIMEOUT` at 15 seconds, and `MUTATION_TIMEOUT` at 30 seconds. `smoke` provides `SmokeClass` with the variants `Healthy`, `MissingDevice`, `Fault`, and `Settling`, the `classify` function, `is_device_availability_error`, `PING_TIMEOUT` at 10 seconds, and `run_smoke_poll`.

## Examples

```bash
cargo build --examples -p sotf-ctl
cargo run --example smoke_classification -p sotf-ctl
cargo run --example endpoint_resolution -p sotf-ctl
```

The four examples in `examples/` cover endpoint resolution, smoke classification, command encoding, and smoke error markers. Each example uses only in-memory synthetic data.

## Annex A: API reference detail

API reference detail

### transport

`unix_socket_path_from_env(socket_override, runtime_dir, tmpdir, xdg_runtime_dir, uid, prefer_xdg_over_tmpdir)` returns a `PathBuf` resolved from an explicit override first, then the runtime directory with `daemon.sock` appended, then the XDG runtime directory when preferred, then the TMPDIR value, and finally `/tmp/sotf-<uid>/daemon.sock`. On Unix, a shared `/tmp` resolves into `/tmp/sotf-<uid>/daemon.sock`. A private TMPDIR is used directly. `default_endpoint` reads the environment and calls the same resolver. `send_command` encodes a JSON value, sends one line, and reads one response line under the given timeout. `send_raw_line` sends a caller-supplied line. `send_shutdown` sends the shutdown command with a five second timeout and treats a connection close after a successful write as success.

### smoke

`classify(status, device_names)` returns a `(SmokeClass, String)` pair. `Healthy` requires a playing state with an applied output device and no recovery latch. `MissingDevice` covers a desired device that is absent from the present set, a `not available`, `not found`, `needs playback stream recovery`, `stream error reported`, or `device id changed` marker, or a missing device detail. `Settling` covers an active playback incident with a null resolution or a pending recovery. `Fault` covers a latched engine error or an unparseable status. `is_device_availability_error` matches the five markers listed above. `run_smoke_poll` polls `ping` and `status` until the budget expires and returns exit code 0 for healthy or offline results and 1 for faults.

### Command timeouts

`ping` uses a five second timeout. `status`, `snapshot`, `devices`, `capture-devices`, `plugins`, and `profiles` use `DEFAULT_TIMEOUT`. Mutations (`set-device`, `set-capture-device`, `set-route`, `play`, `pause`, `stop`, `load-artifact`, `encryption` on and off and rotate) use `MUTATION_TIMEOUT`. `volume` uses `DEFAULT_TIMEOUT`. `shutdown` uses five seconds. `raw` uses `MUTATION_TIMEOUT`.

## Annex B: Glossary and acronyms

| Term | Definition |
|---|---|
| <a id="glossary-ipc"></a>IPC | Inter-process communication. The daemon accepts JSON line commands over a per-user Unix domain socket or a Windows named pipe. |
| <a id="glossary-json"></a>JSON | JavaScript Object Notation. The wire format for one command or response per line on the control socket. |
| <a id="glossary-hal"></a>HAL | Hardware Abstraction Layer. On macOS, the CoreAudio HAL driver presents the SotF virtual device and exchanges audio with the daemon through shared memory. |
| <a id="glossary-cli"></a>CLI | Command-line interface. `sotf-ctl` is the command-line client for the daemon. |
| <a id="glossary-uid"></a>UID | User ID. The daemon trusts processes that share the owning user ID and restricts socket access to that user. |

