# SotF Systemwide

**Date:** 2026-12-27
**Version:** 0.1
**Author:** SotF project maintainers


SotF Systemwide applies SOTF audio processing to everything your computer plays. Browsers, Spotify, games, video calls, and media players all route through one plugin chain instead of only inside one app. It installs as a virtual audio device. Your apps keep playing to their normal output, the audio routes through the SOTF plugin chain, and the processed result reaches your real speakers or headphones.

## Signal path

```
Apps (browser, Spotify, games, ...)
        |
        v
SotF Virtual Audio device
        |
        v
sotf-daemon (background service)
  - captures the system mix
  - runs your plugin chain (EQ, room correction, dynamics, upmix, ...)
  - per-output DSP profiles (each device keeps its own chain)
        |
        v
Your speakers / headphones / audio interface
```

- macOS: a CoreAudio HAL driver (`SotFHAL.driver`) presents the virtual device and hands audio to the daemon over encrypted shared memory (ChaCha20-Poly1305). A menu-bar app (SotF Systemwide) controls output device, volume, and the plugin chain.
- Linux: the daemon captures through the default input, typically a PipeWire or PulseAudio monitor source. `SOTF_CAPTURE_DEVICE` selects another endpoint. The daemon runs as a systemd user service.
- Windows: route the source apps to a virtual cable. Set `SOTF_CAPTURE_DEVICE` to its full recording endpoint name and select a separate playback device. Without a unique configured input, capture stays idle.

## Highlights

- Same plugin chain and per-device profiles as the SOTF players. Pick a different output and its stored EQ and DSP recall automatically.
- Linux: the installer adds a "SotF Virtual" PipeWire sink. Select it as the system output and your apps play through SotF. The daemon never captures your microphone by mistake.
- Feedback-safe by construction. Virtual and loopback devices can never be selected as the physical output. When your chosen interface is unplugged or powered off, playback falls back to a safe physical device with that device's own profile until yours comes back.
- Sample-rate aware. When the output interface will not run the configured rate, the daemon negotiates one it supports instead of playing at the wrong speed.
- Runs as a per-user background service (LaunchAgent on macOS, systemd user unit on Linux), starts at login, and is controlled over a local JSON IPC socket. No network exposure.

## Downloads

| Platform | File |
| --- | --- |
| macOS (Apple Silicon) | `sotf-systemwide-*-macos-arm64.pkg` |
| Linux x86_64 / ARM64 | `sotf-systemwide-*-linux-*.AppImage`, `sotf-systemwide_*.deb`, or `.tar.gz` |
| Windows x64 / ARM64 | `sotf-systemwide-*-windows-*.zip` (`sotf-daemon.exe`) |

Verify downloads against `SHA256SUMS-*.txt` published with the release.

## Install notes

- macOS: run the `.pkg`, then select SotF Virtual Audio as the system output in System Settings, Sound, and pick your real output device in the SotF Systemwide menu-bar app. Logs appear at `~/Library/Logs/SotF/`.
- Linux: install the `.deb` (or unpack the tarball or run the AppImage), then run `systemctl --user enable --now sotf-daemon.service`.
- Windows: unzip and run `sotf-daemon.exe` from a terminal. See the bundled `README.txt` for capture-device setup.

SotF Systemwide is part of the [SOTF](https://github.com/pierreaubert/sotf) project and is licensed under GPL-3.0-or-later.

## Annex A: Original release information

## What is SotF Systemwide?

SotF Systemwide applies SOTF's audio processing to **everything your
computer plays** — browsers, Spotify, games, video calls, media players —
instead of only inside one app. It installs as a virtual audio device: your
apps keep playing to their normal output, their audio is transparently
routed through the SOTF plugin chain, and the processed result is sent to
your real speakers or headphones.

### How it works

```
Apps (browser, Spotify, games, …)
        │
        ▼
SotF Virtual Audio device
        │
        ▼
sotf-daemon (background service)
  · captures the system mix
  · runs your plugin chain (EQ, room correction, dynamics, upmix, …)
  · per-output DSP profiles (each device keeps its own chain)
        │
        ▼
Your speakers / headphones / audio interface
```

- On **macOS**, a CoreAudio HAL driver (`SotFHAL.driver`) presents the
  virtual device and hands audio to the daemon over encrypted shared
  memory (ChaCha20-Poly1305). A menu-bar app (**SotF Systemwide**) controls
  output device, volume, and the plugin chain.
- On **Linux**, the daemon captures through the default input — typically a
  PipeWire/PulseAudio monitor source (`SOTF_CAPTURE_DEVICE` selects
  another endpoint) — and is managed as a systemd user service.
- On **Windows**, route the source apps to a virtual cable. Set
  `SOTF_CAPTURE_DEVICE` to its full recording endpoint name and select a
  separate playback device. Without a unique configured input, capture stays idle.

Highlights:

- Same plugin chain and per-device profiles as the SOTF players: pick a
  different output and its stored EQ/DSP is recalled automatically.
- Linux: the installer adds a "SotF Virtual" PipeWire sink — select it
  as the system output and your apps play through SotF. The daemon
  never captures your microphone by mistake.
- Feedback-safe by construction: virtual/loopback devices can never be
  selected as the physical output, and if your chosen interface is
  unplugged or powered off, playback falls back to a safe physical
  device (with that device's own profile) until yours comes back.
- Sample-rate aware: if the output interface won't run the configured
  rate, the daemon negotiates one it supports instead of playing at the
  wrong speed.
- Runs as a per-user background service (LaunchAgent on macOS, systemd
  user unit on Linux), starts at login, and is controlled over a local
  JSON IPC socket — no network exposure.

### Downloads

| Platform | File |
| --- | --- |
| macOS (Apple Silicon) | `sotf-systemwide-*-macos-arm64.pkg` |
| Linux x86_64 / ARM64 | `sotf-systemwide-*-linux-*.run` (installer), `sotf-systemwide_*.deb`, or `.tar.gz` |
| Windows x64 / ARM64 | `sotf-systemwide-*-windows-*.zip` (`sotf-daemon.exe`) |

Verify downloads against `SHA256SUMS-*.txt` published with the release.

### Install notes

- **macOS**: run the `.pkg`, then select **SotF Virtual Audio** as the
  system output (System Settings → Sound) and pick your real output
  device in the SotF Systemwide menu-bar app. Logs live in
  `~/Library/Logs/SotF/`.
- **Linux**: run `chmod +x sotf-systemwide-*.run && ./sotf-systemwide-*.run`
  (or `sudo dpkg -i sotf-systemwide_*.deb`) to deploy `sotf-daemon`,
  `sotf-tray` (UI + autostart), `sotf-ctl` (CLI), the systemd user unit, and
  the `SotF Virtual` PipeWire sink. Configure from the tray UI or with
  `sotf-ctl config --help`.
- **Windows**: unzip and run `sotf-daemon.exe` from a terminal; see the
  bundled `README.txt` for capture-device setup.

SotF Systemwide is part of the [SOTF](https://github.com/pierreaubert/sotf)
project and is licensed under GPL-3.0-or-later.

## Annex B: Glossary and acronyms

| Term | Definition |
|---|---|
| <a id="glossary-hal"></a>HAL | Hardware Abstraction Layer. On macOS, the CoreAudio HAL driver presents the SotF virtual device and exchanges audio with the daemon through shared memory. |
| <a id="glossary-ipc"></a>IPC | Inter-process communication. The daemon accepts JSON line commands over a per-user Unix domain socket or a Windows named pipe. |
| <a id="glossary-dsp"></a>DSP | Digital signal processing. The plugin chain applies effects such as equalization and upmixing to captured audio. |
| <a id="glossary-ae"></a>AEAD | Authenticated encryption with associated data. ChaCha20-Poly1305 provides the encrypted HAL transport. |

