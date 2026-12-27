//! Convert synthetic clock readings the way `clock.rs` converts them.
//!
//! POSIX timespec seconds and nanoseconds convert to nanoseconds with
//! checked arithmetic. Windows FILETIME values are 100-nanosecond intervals
//! since 1601 and convert with a saturating multiply by 100.

fn timespec_to_ns(sec: i64, nsec: i64) -> Option<i128> {
    let seconds = i128::from(sec).checked_mul(1_000_000_000)?;
    let fraction = i128::from(nsec).checked_mul(1)?;
    seconds.checked_add(fraction)
}

fn filetime_to_ns(filetime: u64) -> i128 {
    i128::from(filetime).saturating_mul(100)
}

fn main() {
    assert_eq!(timespec_to_ns(1, 500_000_000), Some(1_500_000_000));
    assert_eq!(timespec_to_ns(0, 0), Some(0));
    assert_eq!(
        timespec_to_ns(i64::MAX, 1),
        Some(i128::from(i64::MAX) * 1_000_000_000 + 1)
    );
    println!(
        "timespec 1.5s -> {} ns",
        timespec_to_ns(1, 500_000_000).unwrap()
    );

    assert_eq!(filetime_to_ns(10_000_000), 1_000_000_000);
    assert_eq!(
        filetime_to_ns(u64::MAX),
        i128::from(u64::MAX).saturating_mul(100)
    );
    println!(
        "FILETIME 10,000,000 ticks -> {} ns",
        filetime_to_ns(10_000_000)
    );
}
