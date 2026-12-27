# sotf-callback-allocator-miri

**Date:** 2026-12-27
**Version:** 0.1
**Author:** SotF project maintainers


`sotf-callback-allocator-miri` proves the test-only allocator observer used by the callback metrics collector. It includes `crates/callback-metrics/src/allocation.rs` directly with a path attribute under `#[cfg(test)]`, so the proof runs without native audio or FFI dependencies. The observer forwards every allocation to `System` and records counts in thread-local cells while an observation window is active. This crate has a library target. It has no non-test public API. The examples in `examples/` include the same `allocation.rs` file and exercise the observer window, zeroed allocation and reallocation, unwind recovery, and multiple windows with synthetic data only.

## Running the proof

```bash
cargo +nightly miri test --manifest-path crates/callback-metrics/miri/Cargo.toml --lib
```

The proof checks memory, zeroing, realloc, saturation, and unwind behavior. The observer and this crate are not linked into the daemon.

## Examples

```bash
cargo build --examples --manifest-path crates/callback-metrics/miri/Cargo.toml
cargo run --example allocation_window --manifest-path crates/callback-metrics/miri/Cargo.toml
cargo run --example multiple_windows --manifest-path crates/callback-metrics/miri/Cargo.toml
```

The four examples cover a single observation window, zeroed allocation and reallocation, unwind recovery, and multiple independent windows. Each example uses only in-memory synthetic data and no audio device.

## Annex A: Observer detail

Observer detail

### Window API

`Window::begin` asserts that no window is active on the current thread, resets the thread-local counters, sets the active flag, and returns a window handle. `Window::finish` reads the counters, drops the handle, and returns a `Counts` value with `allocations` and `deallocations` fields. Dropping a window clears the active flag. A panic inside a window unwinds through `Drop`, so observation stops and a later window starts from zero counts.

### Allocator behavior

The `Observer` implements `GlobalAlloc` and forwards `alloc`, `alloc_zeroed`, `realloc`, and `dealloc` to `System` unchanged. Recording happens only while the active flag is set. `record` uses `saturating_add` so counters saturate at `u64::MAX` instead of overflowing. The global allocator is a static `Observer` instance. Observation uses only constant-initialized, non-allocating thread-local cells.

### Tests in the proof

The `#[cfg(test)]` module checks that a zeroed allocation reads back as zeros, that a realloc preserves the initialized prefix, and that the window reports two allocations and one deallocation. A second test sets both counters to `u64::MAX` and checks that a Box allocation and free keep both counters saturated. A third test checks that a canary allocation and free are observed, that a panic inside a caught window restores inactive observation, and that a new window reports zero counts.

## Annex B: Glossary and acronyms

| Term | Definition |
|---|---|
| <a id="glossary-cpal"></a>CPAL | Cross-platform audio library. The daemon uses CPAL for physical capture and playback on non-HAL paths. |
| <a id="glossary-dsp"></a>DSP | Digital signal processing. The plugin chain applies effects such as equalization and upmixing to captured audio. |

