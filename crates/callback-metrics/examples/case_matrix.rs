//! Enumerate the measurement case matrix used by the collector.
//!
//! The collector crosses 12 sample types, 2/8/32 channels, 64/512 frames,
//! and four modes (drain, overflow, contended, poisoned) for 288 cases.

const SAMPLE_TYPES: [&str; 12] = [
    "f32", "f64", "i16", "u16", "i8", "i24", "i32", "i64", "u8", "u24", "u32", "u64",
];

const MODES: [&str; 4] = ["drain", "overflow", "contended", "poisoned"];

fn main() {
    let mut count = 0usize;
    for sample_type in SAMPLE_TYPES {
        for channels in [2usize, 8, 32] {
            for frames in [64usize, 512] {
                for mode in MODES {
                    count += 1;
                    if count <= 4 || count > 288 - 2 {
                        println!(
                            "case {count}: {sample_type}, {channels}ch, {frames} frames, {mode}"
                        );
                    }
                }
            }
        }
    }
    println!("total cases: {count}");
    assert_eq!(count, 288);
}
