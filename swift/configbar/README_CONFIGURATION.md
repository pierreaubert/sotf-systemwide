# ConfigBar - HAL Audio Configuration

**Date:** 2026-12-27
**Version:** 0.1
**Author:** SotF project maintainers


The Swift menu-bar app provides a GUI for configuring the HAL driver and audio routing. It configures input channels, output device, output channels, and volume, and it applies changes to the daemon over a Unix socket.

## Input configuration

Configure how many channels to capture from macOS applications. The input channel count ranges from 1 to 32 with a default of 2 for stereo. Common settings:

- 1 = Mono
- 2 = Stereo (most common)
- 4 = Quadraphonic
- 6 = 5.1 surround
- 8 = 7.1 surround

## Output configuration

Configure where and how audio goes to speakers. Select the output device from available audio devices. The output channel count ranges from 1 to 32 with a default of 2 for stereo. Adjust playback volume from 0 to 100 percent in real time with visual feedback.

Common output configurations:

- 2 channels = Stereo speakers or headphones
- 5 channels = 5.0 surround (no subwoofer)
- 6 channels = 5.1 surround (with subwoofer)

## Opening the window

1. Start the daemon with `cargo run --release --bin sotf_daemon`.
2. Launch the menu-bar app: `/Applications/AutoEQ.app`.
3. Click the speaker icon in the menu bar.

## Configuring HAL channels

1. Open the configuration window.
2. Under HAL Input, select the number of input channels.
3. Under Audio Output, select the output device and channel count.
4. Changes apply immediately.

The status bar shows the current configuration: `HAL: 2ch in -> 2ch out`.

## Example configurations

Scenario 1: Stereo passthrough (default). HAL input 2 channels, output 2 channels. Standard stereo audio from apps to stereo speakers.

Scenario 2: Stereo to 5.0 upmix. HAL input 2 channels, output 5 channels. Convert stereo audio to surround sound. Add the `upmixer` plugin for spatial processing.

Scenario 3: 5.1 surround passthrough. HAL input 6 channels, output 6 channels. Apps producing 5.1 audio to 5.1 speakers.

Scenario 4: Downmix to headphones. HAL input 6 channels, output 2 channels. Convert 5.1 content to stereo for headphones. Add the `matrix` plugin for proper downmixing.

## Audio flow

```
macOS App (Safari, Spotify, etc.) outputs audio
         |
         v
HAL Driver buffer (virtual audio device, configured_input_channels)
         |
         v
hal_input plugin reads configured_input_channels (source plugin)
         |
         v
Plugin Chain (optional: EQ, Upmixer, etc.)
         |
         v
hal_output plugin writes configured_output_channels (loopback, optional monitoring)
         |
         v
Physical Audio Device (Speakers/Headphones, configured_output_channels)
```

The audio engine supports two modes. File playback mode uses a decoder thread for audio files, a processing thread for the plugin chain, and a playback thread for hardware. HAL playback mode sends empty frames from the decoder thread in silent source mode. The HAL input plugin reads from the HAL buffer and generates audio. When `input_channels: 0` is set in the engine config, the daemon automatically starts silent source mode. Empty frames then trigger the HAL input plugin to read from the HAL driver buffer. The HAL input plugin is a source plugin: 0 input channels to N output channels, and it does not need a file.

## JSON API

The menu-bar app communicates with the daemon via Unix socket. When you change the channel configuration, it sends:

```json
{
  "command": "load_plugins",
  "plugins": [
    {
      "plugin_type": "hal_input",
      "parameters": {
        "channels": 2
      }
    },
    {
      "plugin_type": "hal_output",
      "parameters": {
        "channels": 2
      }
    }
  ]
}
```

Extend this with additional plugins, for example an `eq` peak filter at 1000.0 Hz with Q 1.5 and gain 3.0 dB plus an `upmixer` with mode `stereo_to_5_0` before `hal_output` with 5 channels.

## Building and installing

```bash
cd src-configbar
./scripts/build.sh
```

This creates `/Applications/AutoEQ.app`.

```bash
cd src-configbar
./scripts/install-all.sh
```

This installs the menu-bar app to `/Applications/`, installs the Launch agent to start on login, and configures permissions.

## Troubleshooting

"No devices found" means the daemon is not running. Start it with `cargo run --release --bin sotf_daemon`.

"Failed to load plugin chain" points at the daemon logs. Common issues are an invalid channel count (must be 1 to 32), HAL not initialized (the daemon should auto-initialize), or a plugin configuration error.

When changes do not apply, restart the daemon:

```bash
# Stop daemon
pkill sotf_daemon

# Start daemon
cargo run --release --bin sotf_daemon
```

## Advanced usage

Use the "Edit Plugins" button to create linear processing racks with parametric EQ, compressor, limiter, noise gate, crossover, matrix mixer, upmixer, and loudness compensation. Loading an engine graph artifact (`{"graph":{"nodes":[...],"edges":[...]}}`) switches the same window to the graph editor. It preserves node IDs and routing and supports add, remove, reorder, connect, disconnect, parameter editing, and per-node bypass. Invalid candidates are rejected without replacing the active graph.

Use "Save Configuration..." to export the current rack or graph as JSON. Use "Load Configuration..." to restore it without flattening graph topology.

## System requirements

- macOS 12.0 or later (Monterey or later)
- Swift 5.9 or later
- Running `sotf_daemon` with HAL initialized

## See also

- [Daemon Documentation](../../src-audio/bin/README_DAEMON.md)
- [HAL Driver Documentation](../../src-hal/README.md)
- [Plugin Documentation](../../src-audio/src/plugins/README.md)

## Annex A: Original ConfigBar configuration guide

The Swift menubar app provides an easy-to-use GUI for configuring the HAL driver and audio routing.

## Features

### HAL Input Configuration

Configure how many channels to capture from macOS applications:

- **Input Channels**: 1-32 channels (default: 2 for stereo)
- Common settings:
  - 1 = Mono
  - 2 = Stereo (most common)
  - 4 = Quadraphonic
  - 6 = 5.1 surround
  - 8 = 7.1 surround

### Audio Output Configuration

Configure where and how audio is sent to speakers:

- **Output Device**: Select from available audio devices
- **Output Channels**: 1-32 channels (default: 2 for stereo)
- **Volume Control**: Adjust playback volume (0-100%)

Common output configurations:
- 2 channels = Stereo speakers/headphones
- 5 channels = 5.0 surround (no subwoofer)
- 6 channels = 5.1 surround (with subwoofer)

### Volume Control

Real-time volume adjustment with visual feedback (0-100%).

## Usage

### Opening the Configuration Window

1. Start the daemon: `cargo run --release --bin sotf_daemon`
2. Launch the menubar app: `/Applications/AutoEQ.app`
3. Click the speaker icon in the menu bar

### Configuring HAL Channels

1. Open the configuration window
2. Under "HAL Input", select the number of input channels
3. Under "Audio Output", select the output device and channel count
4. Changes are applied immediately

The status bar shows the current configuration: `HAL: 2ch in → 2ch out`

### Example Configurations

#### Scenario 1: Stereo Passthrough (Default)
- **HAL Input**: 2 channels
- **Output**: 2 channels
- **Use case**: Standard stereo audio from apps → stereo speakers

#### Scenario 2: Stereo to 5.0 Upmix
- **HAL Input**: 2 channels
- **Output**: 5 channels
- **Use case**: Convert stereo audio to surround sound
- **Additional**: Add `upmixer` plugin for spatial processing

#### Scenario 3: 5.1 Surround Passthrough
- **HAL Input**: 6 channels
- **Output**: 6 channels
- **Use case**: Apps producing 5.1 audio → 5.1 speakers

#### Scenario 4: Downmix to Headphones
- **HAL Input**: 6 channels
- **Output**: 2 channels
- **Use case**: Convert 5.1 content to stereo for headphones
- **Additional**: Add `matrix` plugin for proper downmixing

## Audio Flow

```
┌─────────────────┐
│  macOS App      │ (Safari, Spotify, etc.)
│  Outputs Audio  │
└────────┬────────┘
         │
         ▼
┌─────────────────┐
│  HAL Driver     │ Virtual Audio Device
│  Buffer         │ configured_input_channels
└────────┬────────┘
         │
         ▼
┌─────────────────┐
│  hal_input      │ Plugin reads configured_input_channels
│  plugin         │ (Source plugin - generates audio)
└────────┬────────┘
         │
         ▼
┌─────────────────┐
│  Plugin Chain   │ (Optional: EQ, Upmixer, etc.)
│  (if any)       │
└────────┬────────┘
         │
         ▼
┌─────────────────┐
│  hal_output     │ Plugin writes configured_output_channels
│  plugin         │ (Loopback - optional monitoring)
└────────┬────────┘
         │
         ▼
┌─────────────────┐
│  Physical       │ Speakers/Headphones
│  Audio Device   │ configured_output_channels
└─────────────────┘
```

### Technical Implementation

The audio engine supports two modes:

**File Playback Mode** (normal operation):
- Decoder thread reads and decodes audio files
- Processing thread applies plugin chain
- Playback thread outputs to hardware

**HAL Playback Mode** (for live audio routing):
- Decoder thread sends empty frames (silent source mode)
- HAL input plugin reads from HAL buffer and generates audio
- Processing thread applies plugin chain
- Playback thread outputs to hardware

The HAL input plugin is a **source plugin** (0 input channels → N output channels) that doesn't need a file. When `input_channels: 0` is set in the engine config, the daemon automatically starts silent source mode, where empty frames trigger the HAL input plugin to read from the HAL driver buffer.

## JSON API

The menubar app communicates with the daemon via Unix socket. When you change the channel configuration, it sends:

```json
{
  "command": "load_plugins",
  "plugins": [
    {
      "plugin_type": "hal_input",
      "parameters": {
        "channels": 2
      }
    },
    {
      "plugin_type": "hal_output",
      "parameters": {
        "channels": 2
      }
    }
  ]
}
```

You can extend this with additional plugins:

```json
{
  "command": "load_plugins",
  "plugins": [
    {
      "plugin_type": "hal_input",
      "parameters": {"channels": 2}
    },
    {
      "plugin_type": "eq",
      "parameters": {
        "filters": [
          {"filter_type": "peak", "frequency": 1000.0, "q": 1.5, "gain_db": 3.0}
        ]
      }
    },
    {
      "plugin_type": "upmixer",
      "parameters": {"mode": "stereo_to_5_0"}
    },
    {
      "plugin_type": "hal_output",
      "parameters": {"channels": 5}
    }
  ]
}
```

## Building the App

```bash
cd src-configbar
./scripts/build.sh
```

This creates `/Applications/AutoEQ.app`

## Installation

```bash
cd src-configbar
./scripts/install-all.sh
```

This installs:
1. The menubar app to `/Applications/`
2. Launch agent to start on login
3. Configures permissions

## Troubleshooting

### "No devices found"

The daemon is not running. Start it:
```bash
cargo run --release --bin sotf_daemon
```

### "Failed to load plugin chain"

Check the daemon logs. Common issues:
- Invalid channel count (must be 1-32)
- HAL not initialized (daemon should auto-initialize)
- Plugin configuration error

### Changes not applying

Restart the daemon:
```bash
# Stop daemon
pkill sotf_daemon

# Start daemon
cargo run --release --bin sotf_daemon
```

## Advanced Usage

### Custom Plugin Chains

Use the "Edit Plugins" button to create linear processing racks with:
- Parametric EQ
- Compressor
- Limiter
- Noise gate
- Crossover
- Matrix mixer
- Upmixer
- Loudness compensation

Loading an engine graph artifact (`{"graph":{"nodes":[...],"edges":[...]}}`)
switches the same window to the graph editor. It preserves node IDs and routing
and supports add/remove/reorder, connect/disconnect, parameter editing, and
per-node bypass. Invalid candidates are rejected without replacing the active
graph.

### Saving Configurations

Use "Save Configuration..." to export the current rack or graph as JSON.
Use "Load Configuration..." to restore it without flattening graph topology.

## System Requirements

- macOS 12.0+ (Monterey or later)
- Swift 5.9+
- Running sotf_daemon with HAL initialized

## See Also

- [Daemon Documentation](../../src-audio/bin/README_DAEMON.md)
- [HAL Driver Documentation](../../src-hal/README.md)
- [Plugin Documentation](../../src-audio/src/plugins/README.md)

## Annex B: Glossary and acronyms

| Term | Definition |
|---|---|
| <a id="glossary-hal"></a>HAL | Hardware Abstraction Layer. On macOS, the CoreAudio HAL driver presents the SotF virtual device and exchanges audio with the daemon through shared memory. |
| <a id="glossary-ipc"></a>IPC | Inter-process communication. The daemon accepts JSON line commands over a per-user Unix domain socket or a Windows named pipe. |
| <a id="glossary-dsp"></a>DSP | Digital signal processing. The plugin chain applies effects such as equalization and upmixing to captured audio. |
| <a id="glossary-json"></a>JSON | JavaScript Object Notation. The wire format for one command or response per line on the control socket. |

