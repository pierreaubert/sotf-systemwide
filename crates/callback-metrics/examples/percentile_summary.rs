//! Summarize a synthetic 2,000-call timing sample the way the collector does.
//!
//! The collector sorts the samples and reads the maximum, the 99th, 95th,
//! and 50th percentiles at fixed indices 1999, 1979, 1899, and 999.

fn main() {
    let mut samples: Vec<u64> = (0..2_000).map(|i| 10 + i as u64).collect();
    samples.sort_unstable();
    let max = samples[1999];
    let p99 = samples[1979];
    let p95 = samples[1899];
    let p50 = samples[999];
    println!(
        "n={} max={max}us p99={p99}us p95={p95}us p50={p50}us",
        samples.len()
    );
    assert_eq!((max, p99, p95, p50), (2009, 1989, 1909, 1009));

    let period_us = 1000.0 / 48.0;
    println!("48 kHz period for one frame: {period_us:.3} us");
    println!("period for 64 frames: {:.1} us", 64.0 * period_us);
    println!("period for 512 frames: {:.1} us", 512.0 * period_us);
}
