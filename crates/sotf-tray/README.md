# sotf-tray

**Date:** 2026-12-27
**Version:** 0.1
**Author:** SotF project maintainers


`sotf-tray` is the cross-platform system tray and GPUI configuration UI for `sotf-daemon`. The binary shows a tray icon and opens a configuration window. It talks to the daemon through `sotf-ctl` transport helpers and the JSON line protocol. This crate is a binary-only crate. It has no library target. The pure logic behind the tray display is in the binary. Use the concrete invocations below to run it and to build it.

## Running

```bash
cargo run -p sotf-tray
```

The tray opens with the daemon endpoint resolved by `sotf_ctl::transport::default_endpoint`. Status and metering polls use `DEFAULT_TIMEOUT` and mutations use `MUTATION_TIMEOUT`.

## Display model

The client module defines `OutputDevice`, `CaptureDevice`, `ActivePlugin`, `OutputProfileSummary`, and `DaemonOverview`. `DaemonOverview` carries the playing flag, playback state, volume, sample rate, channel count, applied output device, and active plugins. `is_playing` reports the playing flag. `tray_tooltip` shows `Playing (volume N%)` while playing, the state and applied output device when stopped or paused, or `Daemon unavailable` when the daemon cannot be reached. A stopped overview with no applied device shows the state plus `no output device`.

## Device selection

Device enumeration uses the daemon `list_devices` and `list_capture_devices` commands. Virtual and loopback names are rejected as physical output selections so a virtual device can never become the output sink. The default device is the entry the OS reports as default.

## Examples

The four programs in `examples/` mirror the pure logic in `src/client.rs`: tray tooltip text, volume clamping, device selection, and overview defaults. Each uses only synthetic in-memory data and no daemon, tray, or audio device.

```bash
cargo build --examples -p sotf-tray
cargo run --example tray_tooltip -p sotf-tray
cargo run --example volume_clamp -p sotf-tray
```

## Annex A: Client API detail

Client API detail

### Overview defaults

`DaemonOverview::from_status` defaults a status value to stopped playback, 48,000 Hz, two channels, unity volume, no applied output device, and no active plugins. The playing state requires an explicit `Playing` status value. The paused state requires an explicit `Paused` value. Every other value maps to stopped.

### Client calls

`Client::new` builds a client from a socket path. `Client::with_default_endpoint` resolves the endpoint with `sotf_ctl::transport::default_endpoint`. `overview` sends `get_snapshot` with `DEFAULT_TIMEOUT` and maps the response into `DaemonOverview`. `devices` sends `list_devices`. `capture_devices` sends `list_capture_devices`. `set_device` sends `set_device`. `set_capture_device` sends `set_capture_device` with a string or null device. `set_volume` sends `set_volume` with a clamped scalar. `play`, `pause`, and `stop` send the matching commands with `MUTATION_TIMEOUT`. `shutdown` sends `shutdown` with a five second timeout. `raw` sends a caller-supplied JSON line with `MUTATION_TIMEOUT`.

### Tray behavior

The tray polls the overview on a timer and refreshes the tooltip and menu state. Clicking the tray icon opens the GPUI configuration window. The window edits the plugin rack, output device, channel count, sample rate, and volume through the client calls listed above.

## Annex B: Glossary and acronyms

| Term | Definition |
|---|---|
| <a id="glossary-ipc"></a>IPC | Inter-process communication. The daemon accepts JSON line commands over a per-user Unix domain socket or a Windows named pipe. |
| <a id="glossary-json"></a>JSON | JavaScript Object Notation. The wire format for one command or response per line on the control socket. |
| <a id="glossary-dsp"></a>DSP | Digital signal processing. The plugin chain applies effects such as equalization and upmixing to captured audio. |

