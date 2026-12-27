# sotf-daemon

**Date:** 2026-12-27
**Version:** 0.1
**Author:** SotF project maintainers


`sotf-daemon` is the background daemon for systemwide audio processing. It owns the audio pipeline, opens the platform driver, runs captured frames through the daemon-owned plugin chain, and writes to the selected physical output device. The SotF virtual device is an input source only and must never be selected as the physical output sink. This crate is a binary-only crate. It has no library target and no `examples/` directory. Use the concrete invocations below to run it and to check it.

## IPC and runtime

The daemon uses synchronous engine operations behind a bounded, per-client JSON-lines Unix-socket handler. The socket lives at the per-user runtime path (`SOTF_SYSTEMWIDE_RUNTIME_DIR/daemon.sock`, or the platform-specific secure fallback). Requests are authorized using peer credentials. The instance lock prevents two daemons from rotating the same session key or racing socket startup.

The Configbar uses a serial background queue for mutations and a persistent, reconnecting polling connection for status and metering. It adopts a reachable daemon instead of terminating processes it did not launch.

## Platform support

On Linux the daemon can run with the `NullDriver` or the deterministic lab driver. Windows currently validates only the portable `driver-common` contract. The Unix daemon transport and a native Windows capture driver remain planned. macOS adds HAL support with the `hal` feature.

## Lifecycle and recovery

- SIGINT and SIGTERM clear the running flag, clear driver readiness, stop the engine, join the watcher, and remove only the daemon's verified socket.
- Pipeline mutations are serialized across IPC clients and driver-initiated reconfiguration.
- Failed pipeline applies attempt to restore the last applied working plan. Status and snapshots expose recovery actions when restoration also fails.
- Sample-rate and buffer-size changes are accepted only while playback is idle. Channel changes use the shared-memory quiesce and configuration protocol.

See [ARCHITECTURE.md](../../ARCHITECTURE.md) for the ownership model, shared-memory protocol, encryption recovery, and diagnostic snapshot fields.

## Concrete invocations

Run the daemon:

```bash
cargo run -p sotf-daemon --bin sotf-daemon
```

Run the test suite:

```bash
cargo test -p sotf-daemon
```

Check the crate:

```bash
cargo check -p sotf-daemon
```

For deterministic local control and status tests, use `SOTF_SYSTEMWIDE_DRIVER=null` or `SOTF_SYSTEMWIDE_DRIVER=lab` and point `SOTF_SYSTEMWIDE_RUNTIME_DIR` at a temporary directory.

## Annex A: Original daemon README

An audio player and recorder that supports audio plugins.

Background daemon for audio processing with plugin chain support. Includes an optional HAL feature for macOS system-wide audio integration.

The Unix daemon accepts JSON-line commands over a per-user socket. Each client
handler performs its engine/driver operation synchronously, while Configbar
dispatches mutations on a serial background queue and uses one reconnecting
connection for status and metering polls so the UI thread never waits on IPC.
A process-lifetime sibling lock serializes startup before stale-socket cleanup
and session-key rotation. Available-plugin metadata is initialized once and
reused across clients.

On Linux the daemon can run with the `NullDriver` or deterministic lab driver.
Windows currently validates only the portable `driver-common` contract; the
Unix daemon transport and a native Windows capture driver remain planned.

## Annex B: Glossary and acronyms

| Term | Definition |
|---|---|
| <a id="glossary-ipc"></a>IPC | Inter-process communication. The daemon accepts JSON line commands over a per-user Unix domain socket or a Windows named pipe. |
| <a id="glossary-json"></a>JSON | JavaScript Object Notation. The wire format for one command or response per line on the control socket. |
| <a id="glossary-uid"></a>UID | User ID. The daemon trusts processes that share the owning user ID and restricts socket access to that user. |

