//! Check that a panic inside a window restores inactive observation state.

#[path = "../../src/allocation.rs"]
mod allocation;

use allocation::Window;

fn main() {
    let window = Window::begin();
    drop(std::hint::black_box(Box::new([0u8; 64])));
    let counts = window.finish();
    assert!(counts.allocations > 0 && counts.deallocations > 0);
    println!(
        "canary allocations: {}, deallocations: {}",
        counts.allocations, counts.deallocations
    );

    let result = std::panic::catch_unwind(|| {
        let _window = Window::begin();
        panic!("unwind");
    });
    assert!(result.is_err());

    let after = Window::begin().finish();
    assert_eq!(after.allocations, 0);
    assert_eq!(after.deallocations, 0);
    println!("observation restored after unwind");
}
