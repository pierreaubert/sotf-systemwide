//! Build the daemon fallback loudness payload for synthetic channel counts.
//!
//! Mirrors `empty_loudness_json` in `bin/sotf_daemon/consts.rs`: channels
//! clamp to 1..=32, loudness values stay at -60.0, true peaks at -120.0,
//! and measurement flags stay false.

const MAX_HAL_CHANNELS: usize = 32;

fn empty_loudness_json(channels: usize) -> String {
    let channels = channels.clamp(1, MAX_HAL_CHANNELS);
    let channel_peaks = vec!["0.0"; channels].join(",");
    let true_peaks = vec!["-120.0"; channels].join(",");
    format!(
        "{{\"momentary\":-60.0,\"short_term\":-60.0,\"integrated\":-60.0,\"peak\":0.0,\"channel_peaks\":[{channel_peaks}],\"true_peaks_dbtp\":[{true_peaks}],\"correlation_lr\":null,\"measurement_valid\":false,\"measurement_enabled\":false,\"query_error_generation\":0,\"channel_layout_is_compliant\":{},\"true_peak_is_compliant\":false,\"integrated_window_seconds\":3600}}",
        channels <= 2
    )
}

fn main() {
    for channels in [0usize, 1, 2, 8, 33, 64] {
        let json = empty_loudness_json(channels);
        println!("input channels {channels}: {json}");
    }
    assert!(empty_loudness_json(0).contains("\"channel_peaks\":[0.0]"));
    assert!(empty_loudness_json(2).contains("\"channel_layout_is_compliant\":true"));
    assert!(empty_loudness_json(8).contains("\"channel_layout_is_compliant\":false"));
    println!("fallback payload shape passes");
}
