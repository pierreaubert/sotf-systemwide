//! Check zeroed allocation and reallocation through the observer window.

#[path = "../../src/allocation.rs"]
mod allocation;

use allocation::Window;
use std::alloc::{Layout, alloc_zeroed, dealloc, realloc};

fn main() {
    let layout = Layout::from_size_align(64, 16).unwrap();
    let grown_layout = Layout::from_size_align(128, 16).unwrap();
    let window = Window::begin();
    // SAFETY: layouts are valid and only initialized prefix bytes are read.
    // A failed realloc frees the original allocation before panicking.
    unsafe {
        let pointer = std::hint::black_box(alloc_zeroed(layout));
        assert!(!pointer.is_null());
        assert!(std::slice::from_raw_parts(pointer, 64)
            .iter()
            .all(|byte| *byte == 0));
        let grown = std::hint::black_box(realloc(pointer, layout, 128));
        if grown.is_null() {
            dealloc(pointer, layout);
            panic!("canary realloc failed");
        }
        assert!(std::slice::from_raw_parts(grown, 64)
            .iter()
            .all(|byte| *byte == 0));
        dealloc(grown, grown_layout);
    }
    let counts = window.finish();
    assert_eq!(counts.allocations, 2);
    assert_eq!(counts.deallocations, 1);
    println!(
        "allocations: {}, deallocations: {}",
        counts.allocations, counts.deallocations
    );
}
