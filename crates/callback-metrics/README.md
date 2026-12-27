# Capture callback measurements

**Date:** 2026-12-27
**Version:** 0.1
**Author:** SotF project maintainers


`sotf-callback-metrics` measures the production CPAL capture callback closure. It imports the production CPAL driver module and invokes the same typed conversion and queue closure used by `build_input_stream`. It opens no device. This crate is a binary-only crate. It has no library target. The allocator proof is in the separate `sotf-callback-allocator-miri` crate. Use the concrete invocations below to run the measurements.

## Measurement method

Run the collector from the repository root:

```bash
just bench-cpal-capture
```

The macOS and Linux aggregate gates run it automatically. Reports default to `${CARGO_TARGET_DIR:-target}/cpal-callback-metrics/report.json`. `SOTF_CPAL_METRICS_DIR` overrides the destination. The collector uses Python 3.11 or later.

Each case runs 2,000 calls on a fresh Rust thread, including the first call in the allocation verdict. Cases cover all 12 supported sample types, 2/8/32 channels, 64/512 frames, normal draining, overflow, control-held contention, and a consumer panic leaving a partial frame. Storage, frame drops, and sample values are checked outside the observed window.

The test-only allocator forwards to `System`, matching the daemon. A known allocation and free must be observed on every worker before a zero count is accepted. Wall and thread CPU intervals are recorded separately. CPU intervals include clock, timer, and observer overhead. Source hashes, toolchain, and active workspace lock features accompany the reports.

Each case compares its slowest wall time with the period for its frame count at a reference rate of 48 kHz. To use a different rate and fail on an overrun, run:

```bash
bash scripts/bench-cpal-capture.sh --sample-rate 96000 --enforce-period
```

The report records the reference rate and every case that exceeded its period, including when the command fails the timing check.

## Boundaries

These are measurements of the daemon's closure, excluding the native CPAL backend and trampoline, foreign C allocator activity, DSP and output callbacks, and physical audio latency. They do not certify hardware deadlines. Windows ARM64 sources compile, but Windows execution requires a native host.

The allocator's memory, zeroing, realloc, saturation, and unwind checks run without native audio dependencies:

```sh
cargo +nightly miri test --manifest-path crates/callback-metrics/miri/Cargo.toml --lib
```

Neither the observer nor this executable is linked into the daemon. The installer selects the daemon binary explicitly rather than packaging all workspace executables.

## Concrete invocations

Run the collector through the just recipe:

```bash
just bench-cpal-capture
```

Run the collector with a different reference rate and period enforcement:

```bash
bash scripts/bench-cpal-capture.sh --sample-rate 96000 --enforce-period
```

Run the allocator checks under Miri:

```sh
cargo +nightly miri test --manifest-path crates/callback-metrics/miri/Cargo.toml --lib
```

Run the binary directly with a report path argument:

```bash
cargo run -p sotf-callback-metrics -- target/cpal-callback-metrics/report.json
```

## Annex A: Original callback-metrics README

Run `just bench-cpal-capture` from the repository root. The macOS and Linux
aggregate gates run it automatically. Reports default to
`${CARGO_TARGET_DIR:-target}/cpal-callback-metrics/report.json`;
`SOTF_CPAL_METRICS_DIR` overrides the destination. The collector uses Python 3.11+.

The executable imports the production CPAL driver module and invokes the same
typed conversion/queue closure used by `build_input_stream`. It opens no device.
Each case runs 2,000 calls on a fresh Rust thread, including the first call in
the allocation verdict. Cases cover all 12 supported sample types, 2/8/32
channels, 64/512 frames, normal draining, overflow, control-held contention and
a consumer panic leaving a partial frame. Storage, frame drops and sample
values are checked outside the observed window.

The test-only allocator forwards to `System`, matching the daemon. A known
allocation/free must be observed on every worker before a zero count is
accepted. Wall and thread CPU intervals are recorded separately; CPU intervals
include clock, timer and observer overhead. Source hashes, toolchain and active
workspace lock features accompany the reports.

Each case compares its slowest wall time with the period for its frame count at
a reference rate of 48 kHz. To use a different rate and fail on an overrun, run
`bash scripts/bench-cpal-capture.sh --sample-rate 96000 --enforce-period`.
The report records the reference rate and every case that exceeded its period,
including when the command fails the timing check.

These are measurements of the daemon's closure, excluding the native CPAL
backend/trampoline, foreign C allocator activity, DSP/output callbacks and
physical audio latency. They do not certify hardware deadlines. Windows ARM64
sources compile, but Windows execution requires a native host.

The allocator's memory, zeroing, realloc, saturation and unwind checks can run
without native audio dependencies:

```sh
cargo +nightly miri test --manifest-path crates/callback-metrics/miri/Cargo.toml --lib
```

Neither the observer nor this executable is linked into the daemon. The
installer selects the daemon binary explicitly rather than packaging all
workspace executables.

## Annex B: Glossary and acronyms

| Term | Definition |
|---|---|
| <a id="glossary-cpal"></a>CPAL | Cross-platform audio library. The daemon uses CPAL for physical capture and playback on non-HAL paths. |
| <a id="glossary-dsp"></a>DSP | Digital signal processing. The plugin chain applies effects such as equalization and upmixing to captured audio. |
| <a id="glossary-json"></a>JSON | JavaScript Object Notation. The wire format for one command or response per line on the control socket. |

