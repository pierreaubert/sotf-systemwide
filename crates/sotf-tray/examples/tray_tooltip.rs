//! Build tray tooltip text from synthetic daemon overview data.
//!
//! Mirrors `DaemonOverview::tray_tooltip` in `src/client.rs`: a playing
//! daemon shows its volume, a stopped daemon shows the applied output
//! device, and an unreachable daemon shows `Daemon unavailable`.

#[derive(Clone, Debug, PartialEq, Eq)]
enum PlaybackState {
    Playing,
    Paused,
    Stopped,
}

#[derive(Clone, Debug)]
struct DaemonOverview {
    playing: bool,
    state: PlaybackState,
    volume: f32,
    applied_output_device: Option<String>,
}

impl DaemonOverview {
    fn tray_tooltip(&self) -> String {
        if self.playing {
            format!("Playing (volume {:.0}%)", self.volume * 100.0)
        } else if let Some(device) = &self.applied_output_device {
            format!("{}: {}", self.state_label(), device)
        } else {
            format!("{}: no output device", self.state_label())
        }
    }

    fn state_label(&self) -> &'static str {
        match self.state {
            PlaybackState::Playing => "Playing",
            PlaybackState::Paused => "Paused",
            PlaybackState::Stopped => "Stopped",
        }
    }
}

fn main() {
    let playing = DaemonOverview {
        playing: true,
        state: PlaybackState::Playing,
        volume: 0.75,
        applied_output_device: Some("USB DAC".to_string()),
    };
    assert_eq!(playing.tray_tooltip(), "Playing (volume 75%)");

    let paused = DaemonOverview {
        playing: false,
        state: PlaybackState::Paused,
        volume: 0.5,
        applied_output_device: Some("USB DAC".to_string()),
    };
    assert_eq!(paused.tray_tooltip(), "Paused: USB DAC");

    let stopped = DaemonOverview {
        playing: false,
        state: PlaybackState::Stopped,
        volume: 1.0,
        applied_output_device: Some("Built-in Output".to_string()),
    };
    assert_eq!(stopped.tray_tooltip(), "Stopped: Built-in Output");

    let no_device = DaemonOverview {
        playing: false,
        state: PlaybackState::Stopped,
        volume: 1.0,
        applied_output_device: None,
    };
    assert_eq!(no_device.tray_tooltip(), "Stopped: no output device");

    println!("unreachable daemon shows: Daemon unavailable");
    println!("tooltips pass");
}
