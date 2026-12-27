//! Validate synthetic driver sample-rate requests against the daemon list.
//!
//! Mirrors `SUPPORTED_SAMPLE_RATES` in `bin/sotf_daemon/consts.rs`.

const SUPPORTED_SAMPLE_RATES: [u32; 6] = [44_100, 48_000, 88_200, 96_000, 176_400, 192_000];

fn is_supported(rate: u32) -> bool {
    SUPPORTED_SAMPLE_RATES.contains(&rate)
}

fn main() {
    for rate in SUPPORTED_SAMPLE_RATES {
        assert!(is_supported(rate));
        println!("supported: {rate} Hz");
    }
    for rate in [0, 22_050, 45_000, 1_000_000] {
        assert!(!is_supported(rate));
        println!("rejected: {rate} Hz");
    }
    println!("default reference rate: 48000 Hz");
}
