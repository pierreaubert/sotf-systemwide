//! Sum allocation counts across several independent observation windows.

#[path = "../../src/allocation.rs"]
mod allocation;

use allocation::Window;

fn main() {
    let mut total_allocations = 0u64;
    let mut total_deallocations = 0u64;
    for size in [16usize, 64, 256, 1024] {
        let window = Window::begin();
        drop(std::hint::black_box(vec![0u8; size]));
        let counts = window.finish();
        assert!(counts.allocations > 0);
        assert!(counts.deallocations > 0);
        total_allocations += counts.allocations;
        total_deallocations += counts.deallocations;
        println!(
            "size {size}: allocations {}, deallocations {}",
            counts.allocations, counts.deallocations
        );
    }
    println!(
        "totals: allocations {total_allocations}, deallocations {total_deallocations}"
    );
}
