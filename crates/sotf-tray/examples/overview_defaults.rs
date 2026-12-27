//! Build a `DaemonOverview` from a synthetic status value.
//!
//! Mirrors the defaults in `DaemonOverview::from_status` in
//! `src/client.rs`: stopped playback, 48 kHz, two channels, unity volume,
//! no applied output device, and no active plugins.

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
    sample_rate: u32,
    channels: u32,
    applied_output_device: Option<String>,
}

impl DaemonOverview {
    fn from_status(status: &str) -> Self {
        let playing = status == "Playing";
        Self {
            playing,
            state: match status {
                "Playing" => PlaybackState::Playing,
                "Paused" => PlaybackState::Paused,
                _ => PlaybackState::Stopped,
            },
            volume: 1.0,
            sample_rate: 48_000,
            channels: 2,
            applied_output_device: None,
        }
    }
}

fn main() {
    let stopped = DaemonOverview::from_status("Stopped");
    assert!(!stopped.playing);
    assert_eq!(stopped.state, PlaybackState::Stopped);
    assert_eq!(
        (stopped.volume, stopped.sample_rate, stopped.channels),
        (1.0, 48_000, 2)
    );
    assert!(stopped.applied_output_device.is_none());

    let playing = DaemonOverview::from_status("Playing");
    assert!(playing.playing);
    assert_eq!(playing.state, PlaybackState::Playing);

    println!("overview defaults pass: 48000 Hz, 2 channels, volume 1.0");
}
