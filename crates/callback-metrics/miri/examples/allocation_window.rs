//! Measure allocations inside one observation window with the production
//! allocator observer. All data stays in memory and no audio device is used.

#[path = "../../src/allocation.rs"]
mod allocation;

use allocation::Window;

fn main() {
    let window = Window::begin();
    drop(std::hint::black_box(Box::new([0u8; 64])));
    drop(std::hint::black_box(vec![1u8; 128]));
    let counts = window.finish();
    assert!(counts.allocations > 0);
    assert!(counts.deallocations > 0);
    println!(
        "allocations: {}, deallocations: {}",
        counts.allocations, counts.deallocations
    );
    // Observation is off after the window finishes.
    drop(std::hint::black_box(Box::new(1u8)));
    let quiet = Window::begin().finish();
    assert_eq!(quiet.allocations, 0);
    assert_eq!(quiet.deallocations, 0);
    println!("quiet window: no counts recorded");
}
