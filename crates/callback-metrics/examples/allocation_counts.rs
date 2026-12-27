//! Check the allocation verdict rules used by the collector.
//!
//! A known allocation and free must be observed before a zero count is
//! accepted. Counters saturate instead of overflowing.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Counts {
    allocations: u64,
    deallocations: u64,
}

fn record(counts: &mut Counts, allocation: bool) {
    if allocation {
        counts.allocations = counts.allocations.saturating_add(1);
    } else {
        counts.deallocations = counts.deallocations.saturating_add(1);
    }
}

fn canary_seen(counts: Counts) -> bool {
    counts.allocations > 0 && counts.deallocations > 0
}

fn main() {
    let mut counts = Counts::default();
    record(&mut counts, true);
    record(&mut counts, false);
    assert!(canary_seen(counts));
    println!("canary counts: {counts:?}");

    let mut saturated = Counts {
        allocations: u64::MAX,
        deallocations: u64::MAX,
    };
    record(&mut saturated, true);
    record(&mut saturated, false);
    assert_eq!(
        saturated,
        Counts {
            allocations: u64::MAX,
            deallocations: u64::MAX
        }
    );
    println!("saturation keeps counts at u64::MAX");
}
