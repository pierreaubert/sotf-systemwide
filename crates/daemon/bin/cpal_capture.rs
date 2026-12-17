//! Cross-platform audio capture driver backed by `cpal` input streams.
//!
//! This is the capture path for Linux and Windows, where no privileged
//! system-audio tap exists like the macOS CoreAudio HAL driver:
//!
//! - Linux: `cpal` opens the input the driver manager resolved (a
//!   monitor/virtual source, an explicit `SOTF_CAPTURE_DEVICE`, or —
//!   only under `SOTF_SYSTEMWIDE_DRIVER=cpal` — the legacy default
//!   input). The default input on a stock PipeWire desktop is a
//!   microphone, never the system mix, so unguarded default capture
//!   would feed the room back into the speakers; see
//!   [`CaptureSelection`].
//! - Windows: open the recording side of the configured virtual cable.
//!   Using an independent cable keeps the daemon's playback out of its
//!   own capture stream. With no configured input the driver stays idle.
//! - macOS without the `hal` feature: only via `SOTF_SYSTEMWIDE_DRIVER=cpal`,
//!   then the default input (microphone/line-in); the manager default there
//!   is `NullDriver`.
//!
//! The realtime input callback converts every hardware sample format to `f32`
//! and writes it into a bounded `rtrb` SPSC ring in one bulk chunk;
//! `read_audio` drains complete interleaved frames in one bulk chunk. The
//! ring never grows without bound: a block that does not fit whole is
//! dropped and counted (`overflow_count`), so a stalled consumer degrades
//! to counted loss instead of memory growth or producer-side eviction.
//! The callback only `try_lock`s the producer endpoint, so it never blocks
//! the realtime thread; endpoint locks are held only for the bulk
//! chunk copy, never across consumer processing.
//!
//! The module depends only on external crates (`cpal`, `driver_common`,
//! `parking_lot`, `rtrb`, `log`), never on other daemon modules, so the
//! full file compiles standalone against the real crates for verification.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Sample, SampleFormat, SizedSample, Stream, StreamConfig};
use driver_common::{
    AudioDriver, CaptureInput, CaptureSource, ConfigResult, DriverConfig, DriverError, DriverStatus,
};
use parking_lot::Mutex;
use rtrb::RingBuffer;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

#[derive(Debug, Default)]
struct CaptureDiagnostics {
    xruns: AtomicU64,
    fatal_kind: AtomicU8,
}

// The callback only records atomics; the control thread reports these events.
fn record_capture_error(
    kind: cpal::ErrorKind,
    failed: &AtomicBool,
    diagnostics: &CaptureDiagnostics,
) {
    if kind == cpal::ErrorKind::Xrun {
        diagnostics.xruns.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let code = match kind {
        cpal::ErrorKind::DeviceNotAvailable => 1,
        cpal::ErrorKind::StreamInvalidated => 2,
        cpal::ErrorKind::HostUnavailable => 3,
        cpal::ErrorKind::BackendError => 4,
        _ => 5,
    };
    diagnostics.fatal_kind.store(code, Ordering::Release);
    failed.store(true, Ordering::Release);
}

/// Select the capture endpoint. Windows requires the full recording endpoint name.
pub const CAPTURE_DEVICE_ENV: &str = "SOTF_CAPTURE_DEVICE";

const MIN_SAMPLE_RATE: u32 = 8_000;
const MAX_SAMPLE_RATE: u32 = 192_000;
const MIN_BUFFER_FRAMES: u32 = 64;
const MAX_BUFFER_FRAMES: u32 = 8_192;
const MAX_CHANNELS: u32 = 32;
const DEFAULT_BUFFER_FRAMES: u32 = 512;
/// Queue capacity as a multiple of one driver buffer (`frames * channels`).
const RING_CAPACITY_MULTIPLE: usize = 8;

/// Bounded SPSC sample ring shared as `Arc<CaptureQueue>`.
///
/// The single producer is the device callback (`try_lock` only, bulk
/// `write_chunk_uninit` + one `commit` per block); the single consumer is
/// the processing path draining via `CaptureInput`/`read_audio` (bulk
/// `read_chunk` + one `commit_all`). Each endpoint sits behind its own
/// mutex only because the endpoints must be shared through the `Arc` and
/// replaced atomically on resize: the producer mutex is never taken by
/// consumer-only operations (and vice versa), so in steady state neither
/// lock is contended and neither is held across processing. Lock order
/// wherever both are taken (`clear`, `resize`) is producer, then consumer.
///
/// Capacity is fixed at construction (samples). `resize` swaps in a fresh
/// ring under both endpoint locks and discards queued samples, matching
/// the previous clear-on-reconfigure semantics; a callback that loses the
/// `try_lock` race during the swap drops and counts its block. Poison
/// recovery takes the endpoint back via `into_inner`: an uncommitted
/// write chunk never advanced the ring tail, so the ring stays consistent.
#[derive(Debug)]
pub(crate) struct CaptureQueue {
    producer: std::sync::Mutex<rtrb::Producer<f32>>,
    consumer: std::sync::Mutex<rtrb::Consumer<f32>>,
}

impl CaptureQueue {
    pub(crate) fn with_capacity_samples(capacity: usize) -> Self {
        let capacity = capacity.max(1);
        let (producer, consumer) = RingBuffer::<f32>::new(capacity);
        let queue = Self {
            producer: std::sync::Mutex::new(producer),
            consumer: std::sync::Mutex::new(consumer),
        };
        // Some std backends (including Darwin pthread mutexes) lazily allocate
        // their backing object. Initialize both endpoints on this control
        // thread before publishing the queue to a fresh device callback thread.
        drop(queue.producer.lock());
        drop(queue.consumer.lock());
        queue
    }

    pub(crate) fn capacity_samples(&self) -> usize {
        self.lock_producer().buffer().capacity()
    }

    pub(crate) fn len_samples(&self) -> usize {
        self.lock_consumer().slots()
    }

    pub(crate) fn clear(&self) {
        let _producer = self.lock_producer();
        let mut consumer = self.lock_consumer();
        let slots = consumer.slots();
        if let Ok(chunk) = consumer.read_chunk(slots) {
            chunk.commit_all();
        }
    }

    pub(crate) fn resize(&self, capacity: usize) {
        let capacity = capacity.max(1);
        let (producer, consumer) = RingBuffer::<f32>::new(capacity);
        let mut producer_guard = self.lock_producer();
        let mut consumer_guard = self.lock_consumer();
        *producer_guard = producer;
        *consumer_guard = consumer;
    }

    /// Take the producer endpoint. Control/test paths only; the realtime
    /// callback uses `try_lock_producer` and must never block.
    pub(crate) fn lock_producer(&self) -> std::sync::MutexGuard<'_, rtrb::Producer<f32>> {
        Self::recover(self.producer.lock())
    }

    fn try_lock_producer(&self) -> Option<std::sync::MutexGuard<'_, rtrb::Producer<f32>>> {
        match self.producer.try_lock() {
            Ok(producer) => Some(producer),
            Err(std::sync::TryLockError::WouldBlock) => None,
            Err(std::sync::TryLockError::Poisoned(poisoned)) => Some(Self::recover(Err(poisoned))),
        }
    }

    fn lock_consumer(&self) -> std::sync::MutexGuard<'_, rtrb::Consumer<f32>> {
        Self::recover(self.consumer.lock())
    }

    fn recover<T>(
        result: std::sync::LockResult<std::sync::MutexGuard<'_, T>>,
    ) -> std::sync::MutexGuard<'_, T> {
        result.unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    #[cfg(test)]
    fn seed_samples(&self, samples: &[f32]) {
        let mut producer = self.lock_producer();
        assert!(
            producer.slots() >= samples.len(),
            "seed overflows ring: {} samples into {} slots",
            samples.len(),
            producer.slots()
        );
        let _ = producer.push_partial_slice(samples);
    }
}

#[cfg(target_os = "linux")]
const DRIVER_NAME: &str = "PipeWire monitor (cpal)";
#[cfg(target_os = "windows")]
const DRIVER_NAME: &str = "WASAPI capture (cpal)";
#[cfg(not(any(target_os = "linux", target_os = "windows")))]
const DRIVER_NAME: &str = "CoreAudio capture (cpal)";

#[derive(Debug)]
struct CaptureState {
    initialized: bool,
    engine_ready: bool,
    installed: bool,
    wanted_rate: u32,
    wanted_channels: u32,
    wanted_frames: u32,
    actual_rate: u32,
    actual_channels: u32,
    actual_frames: u32,
}

/// `cpal`-backed [`AudioDriver`] for Linux/Windows (/macOS without HAL).
///
/// See the module docs for the platform mapping and queue discipline.
/// How the capture endpoint was chosen for this driver instance.
///
/// The driver manager resolves system-audio safety (monitor/virtual
/// source vs physical microphone) before construction; this driver
/// only executes the decision so the file stays free of daemon
/// policy and shared-device-layer dependencies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureSelection {
    /// Historical behavior: `SOTF_CAPTURE_DEVICE` or the default
    /// input. Used for the explicit `SOTF_SYSTEMWIDE_DRIVER=cpal`
    /// escape hatch on Linux and macOS.
    Legacy,
    /// Capture from exactly this enumerated device name.
    #[cfg_attr(
        not(any(target_os = "linux", target_os = "windows", test)),
        expect(
            dead_code,
            reason = "Exact system-audio routing is selected on Linux and Windows"
        )
    )]
    Device(String),
    /// Do not capture: no system-audio endpoint is available. The
    /// string is the user-facing reason, logged at startup; status
    /// reports the driver as not installed instead of capturing a
    /// microphone by mistake.
    #[cfg_attr(
        not(any(target_os = "linux", target_os = "windows", test)),
        expect(
            dead_code,
            reason = "Exact system-audio routing is selected on Linux and Windows"
        )
    )]
    Inactive(String),
}

pub struct CpalCaptureDriver {
    selection: CaptureSelection,
    state: Arc<Mutex<CaptureState>>,
    queue: Arc<CaptureQueue>,
    queue_capacity_samples: Arc<AtomicUsize>,
    overflow_drops: Arc<AtomicU64>,
    stream_failed: Arc<AtomicBool>,
    diagnostics: Arc<CaptureDiagnostics>,
    next_reconnect: Instant,
    stream: Option<Stream>,
}

impl std::fmt::Debug for CpalCaptureDriver {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = self.state.lock();
        formatter
            .debug_struct("CpalCaptureDriver")
            .field("state", &*state)
            .field("queued_samples", &self.queue.len_samples())
            .field("stream_live", &self.stream.is_some())
            .finish()
    }
}

impl CpalCaptureDriver {
    /// Create an uninitialized driver with device-default format wants.
    pub fn new() -> Self {
        #[cfg(target_os = "windows")]
        let selection =
            windows_capture_selection(std::env::var(CAPTURE_DEVICE_ENV).ok().as_deref());
        #[cfg(not(target_os = "windows"))]
        let selection = CaptureSelection::Legacy;
        Self::with_selection(selection)
    }

    /// Create a driver bound to a manager-resolved endpoint decision.
    pub fn with_selection(selection: CaptureSelection) -> Self {
        Self {
            selection,
            state: Arc::new(Mutex::new(CaptureState {
                initialized: false,
                engine_ready: false,
                installed: false,
                wanted_rate: 0,
                wanted_channels: 0,
                wanted_frames: DEFAULT_BUFFER_FRAMES,
                actual_rate: 48_000,
                actual_channels: 2,
                actual_frames: DEFAULT_BUFFER_FRAMES,
            })),
            queue: Arc::new(CaptureQueue::with_capacity_samples(
                DEFAULT_BUFFER_FRAMES as usize * 2 * RING_CAPACITY_MULTIPLE,
            )),
            queue_capacity_samples: Arc::new(AtomicUsize::new(
                DEFAULT_BUFFER_FRAMES as usize * 2 * RING_CAPACITY_MULTIPLE,
            )),
            overflow_drops: Arc::new(AtomicU64::new(0)),
            stream_failed: Arc::new(AtomicBool::new(false)),
            diagnostics: Arc::new(CaptureDiagnostics::default()),
            next_reconnect: Instant::now(),
            stream: None,
        }
    }

    /// Number of complete captured frames dropped on overflow or contention.
    #[cfg(test)]
    pub fn overflow_count(&self) -> u64 {
        self.overflow_drops.load(Ordering::Relaxed)
    }

    /// Push samples as the realtime callback would (test seam).
    ///
    /// Applies the same drop-whole-block rule as the input callback so
    /// queue discipline is testable without audio hardware.
    #[cfg(test)]
    fn push_test_samples(&self, samples: &[f32]) {
        push_samples(
            &self.queue,
            &self.queue_capacity_samples,
            &self.overflow_drops,
            self.state.lock().actual_channels as usize,
            samples.iter().copied(),
        );
    }

    fn capture_active(&self) -> bool {
        let state = self.state.lock();
        state.installed
            && state.engine_ready
            && self.stream.is_some()
            && !self.stream_failed.load(Ordering::Acquire)
    }

    fn refresh_capacity(&self, frames: u32, channels: u32) {
        let capacity = (frames as usize)
            .saturating_mul(channels.max(1) as usize)
            .saturating_mul(RING_CAPACITY_MULTIPLE)
            .max(1);
        // Ring capacity is fixed per ring; resize discards queued samples,
        // matching the previous clear-on-reconfigure semantics.
        self.queue.resize(capacity);
        self.queue_capacity_samples
            .store(self.queue.capacity_samples(), Ordering::Relaxed);
    }
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn windows_capture_selection(name: Option<&str>) -> CaptureSelection {
    match name.map(str::trim).filter(|name| !name.is_empty()) {
        Some(name) => CaptureSelection::Device(name.to_owned()),
        None => CaptureSelection::Inactive(format!(
            "set {CAPTURE_DEVICE_ENV} or select a virtual cable in sotf-tray / sotf-ctl set-capture-device"
        )),
    }
}

fn select_named_device<T>(devices: Vec<(T, String)>, wanted: &str, legacy: bool) -> Option<T> {
    if legacy {
        let needle = wanted.to_ascii_lowercase();
        let index = devices
            .iter()
            .position(|(_, name)| name == wanted)
            .or_else(|| {
                devices
                    .iter()
                    .position(|(_, name)| name.to_ascii_lowercase().contains(&needle))
            })?;
        return devices.into_iter().nth(index).map(|(device, _)| device);
    }
    let mut matches = devices
        .into_iter()
        .filter(|(_, name)| name.eq_ignore_ascii_case(wanted));
    let (device, _) = matches.next()?;
    matches.next().is_none().then_some(device)
}

impl Default for CpalCaptureDriver {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug)]
struct CpalCaptureReader {
    state: Arc<Mutex<CaptureState>>,
    queue: Arc<CaptureQueue>,
    failed: Arc<AtomicBool>,
}

impl CaptureInput for CpalCaptureReader {
    fn configuration(&self) -> DriverConfig {
        let state = self.state.lock();
        DriverConfig::new(
            state.actual_rate,
            state.actual_frames,
            state.actual_channels,
        )
    }

    fn available_frames(&self) -> usize {
        let state = self.state.lock();
        if !state.installed || self.failed.load(Ordering::Acquire) {
            return 0;
        }
        self.queue.len_samples() / state.actual_channels.max(1) as usize
    }

    fn read_frames(&self, buffer: &mut [f32], expected: DriverConfig) -> usize {
        let state = self.state.lock();
        let actual = DriverConfig::new(
            state.actual_rate,
            state.actual_frames,
            state.actual_channels,
        );
        if !state.installed || self.failed.load(Ordering::Acquire) || actual != expected {
            return 0;
        }
        drain_frames(&self.queue, state.actual_channels as usize, buffer)
    }
}

/// Push one converted block into the ring (shared by the realtime
/// callback and the test seam so both obey one discipline).
///
/// Bulk discipline: a single `write_chunk_uninit` + `commit` per block,
/// never per-sample ring operations. If the whole block does not fit in
/// the currently free slots (or the configured capacity), the block is
/// dropped whole and its frames are counted; the producer never blocks
/// and never evicts older samples. Conversion and the finiteness
/// sanitize happen in the same single pass that fills the chunk slots,
/// so no sample is scanned twice on the realtime path.
pub(crate) fn push_samples(
    queue: &Arc<CaptureQueue>,
    capacity: &Arc<AtomicUsize>,
    drops: &Arc<AtomicU64>,
    channels: usize,
    mut samples: impl ExactSizeIterator<Item = f32>,
) {
    if channels == 0 || channels > MAX_CHANNELS as usize {
        return;
    }
    let frames = samples.len() / channels;
    if frames == 0 {
        return;
    }
    let block_samples = frames * channels;
    let Some(mut producer) = queue.try_lock_producer() else {
        drops.fetch_add(frames as u64, Ordering::Relaxed);
        return;
    };
    // The ring capacity is fixed at construction/resize on the control
    // thread. The atomic mirrors it for callers that snapshot geometry;
    // taking the minimum keeps a stale atomic from ever overrunning it.
    let cap = (capacity
        .load(Ordering::Relaxed)
        .min(producer.buffer().capacity())
        / channels)
        * channels;
    if cap < channels || block_samples > cap || block_samples > producer.slots() {
        drops.fetch_add(frames as u64, Ordering::Relaxed);
        return;
    }
    let Ok(mut chunk) = producer.write_chunk_uninit(block_samples) else {
        drops.fetch_add(frames as u64, Ordering::Relaxed);
        return;
    };
    let (first, second) = chunk.as_mut_slices();
    for slot in first.iter_mut().chain(second.iter_mut()) {
        // The caller uses slice iterators, so `next` always yields; the
        // fallback keeps a misbehaving iterator from panicking on the
        // realtime path. Non-finite samples must not leak into DSP.
        let sample = samples
            .next()
            .filter(|sample| sample.is_finite())
            .unwrap_or(0.0);
        slot.write(sample);
    }
    // SAFETY: every slot in the chunk was initialized above: the iterator
    // is exact-size with `block_samples` items for this block, and any
    // shortfall falls back to `0.0`, so all slots hold a valid `f32`.
    unsafe { chunk.commit(block_samples) };
}

/// Drain complete interleaved frames from `queue` into `buffer`.
///
/// One bulk `read_chunk` + `commit_all`: writes exactly
/// `frames * channels` samples and never touches the partial-frame tail;
/// returns the frame count. An empty queue (underrun) returns `0` and
/// leaves `buffer` untouched.
pub(crate) fn drain_frames(queue: &CaptureQueue, channels: usize, buffer: &mut [f32]) -> usize {
    let channels = channels.max(1);
    let complete_samples = buffer.len() - (buffer.len() % channels);
    if complete_samples == 0 {
        return 0;
    }
    let mut consumer = queue.lock_consumer();
    // The producer only ever adds samples, so a count taken from `slots`
    // cannot shrink under us before `read_chunk`.
    let frames = (complete_samples / channels).min(consumer.slots() / channels);
    if frames == 0 {
        return 0;
    }
    let samples = frames * channels;
    let Ok(chunk) = consumer.read_chunk(samples) else {
        return 0;
    };
    let (first, second) = chunk.as_slices();
    let (dst_first, dst_second) = buffer[..samples].split_at_mut(first.len());
    dst_first.copy_from_slice(first);
    dst_second.copy_from_slice(second);
    chunk.commit_all();
    frames
}

/// Prepare the production sample-conversion and bounded-queue callback.
pub(crate) fn make_input_callback<T: Copy + 'static>(
    queue: Arc<CaptureQueue>,
    capacity: Arc<AtomicUsize>,
    drops: Arc<AtomicU64>,
    channels: usize,
    convert: fn(T) -> f32,
) -> impl FnMut(&[T]) + Send + 'static {
    move |data| {
        push_samples(
            &queue,
            &capacity,
            &drops,
            channels,
            data.iter().map(|sample| convert(*sample)),
        );
    }
}

struct StreamSink {
    queue: Arc<CaptureQueue>,
    capacity: Arc<AtomicUsize>,
    drops: Arc<AtomicU64>,
    failed: Arc<AtomicBool>,
    diagnostics: Arc<CaptureDiagnostics>,
}

/// Build an input stream converting hardware samples of type `T` to `f32`.
///
/// Conversion is a `fn` parameter rather than a generic `Sample` bound because
/// `f32: FromSample<T>` only holds per concrete format, not generically; each
/// `build_stream` arm below passes a closure over its concrete sample type.
fn build_stream_for_format<T>(
    device: &cpal::Device,
    config: &StreamConfig,
    sink: StreamSink,
    convert: fn(T) -> f32,
) -> Result<Stream, cpal::Error>
where
    T: SizedSample + Copy + 'static,
{
    let StreamSink {
        queue,
        capacity,
        drops,
        failed,
        diagnostics,
    } = sink;
    let mut callback =
        make_input_callback(queue, capacity, drops, config.channels as usize, convert);
    device.build_input_stream(
        *config,
        move |data: &[T], _| callback(data),
        move |error| record_capture_error(error.kind(), &failed, &diagnostics),
        None,
    )
}

fn build_stream(
    device: &cpal::Device,
    config: &StreamConfig,
    format: SampleFormat,
    sink: StreamSink,
) -> Result<Stream, cpal::Error> {
    // `SampleFormat` is non-exhaustive, so the wildcard arm is required: a
    // future format degrades to "unsupported config" instead of breaking the
    // match.
    match format {
        SampleFormat::I8 => build_stream_for_format::<i8>(device, config, sink, |s| s.to_sample()),
        SampleFormat::I16 => {
            build_stream_for_format::<i16>(device, config, sink, |s| s.to_sample())
        }
        SampleFormat::I24 => {
            build_stream_for_format::<cpal::I24>(device, config, sink, |s| s.to_sample())
        }
        SampleFormat::I32 => {
            build_stream_for_format::<i32>(device, config, sink, |s| s.to_sample())
        }
        SampleFormat::I64 => {
            build_stream_for_format::<i64>(device, config, sink, |s| s.to_sample())
        }
        SampleFormat::U8 => build_stream_for_format::<u8>(device, config, sink, |s| s.to_sample()),
        SampleFormat::U16 => {
            build_stream_for_format::<u16>(device, config, sink, |s| s.to_sample())
        }
        SampleFormat::U24 => {
            build_stream_for_format::<cpal::U24>(device, config, sink, |s| s.to_sample())
        }
        SampleFormat::U32 => {
            build_stream_for_format::<u32>(device, config, sink, |s| s.to_sample())
        }
        SampleFormat::U64 => {
            build_stream_for_format::<u64>(device, config, sink, |s| s.to_sample())
        }
        SampleFormat::F32 => {
            build_stream_for_format::<f32>(device, config, sink, |s| s.to_sample())
        }
        SampleFormat::F64 => {
            build_stream_for_format::<f64>(device, config, sink, |s| s.to_sample())
        }
        _ => Err(cpal::ErrorKind::UnsupportedConfig.into()),
    }
}

/// Validate a configuration request; `0` keeps the current value.
pub(crate) fn validate_config(config: DriverConfig) -> Result<(), DriverError> {
    if config.sample_rate != 0 && !(MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE).contains(&config.sample_rate)
    {
        return Err(DriverError::invalid_config(
            "sample_rate",
            format!(
                "unsupported capture rate {} (allowed: 0 or {MIN_SAMPLE_RATE}..={MAX_SAMPLE_RATE})",
                config.sample_rate
            ),
        ));
    }
    if config.channel_count != 0 && !(1..=MAX_CHANNELS).contains(&config.channel_count) {
        return Err(DriverError::invalid_config(
            "channel_count",
            format!(
                "unsupported capture channels {} (allowed: 0 or 1..={MAX_CHANNELS})",
                config.channel_count
            ),
        ));
    }
    if config.buffer_frames != 0
        && !(MIN_BUFFER_FRAMES..=MAX_BUFFER_FRAMES).contains(&config.buffer_frames)
    {
        return Err(DriverError::invalid_config(
            "buffer_frames",
            format!(
                "unsupported capture buffer {} (allowed: 0 or {MIN_BUFFER_FRAMES}..={MAX_BUFFER_FRAMES})",
                config.buffer_frames
            ),
        ));
    }
    Ok(())
}

impl AudioDriver for CpalCaptureDriver {
    fn initialize(&mut self) -> Result<(), DriverError> {
        if self.state.lock().initialized {
            return Ok(());
        }
        if let CaptureSelection::Inactive(reason) = &self.selection {
            log::error!("[CpalCapture] Capture inactive: {reason}");
            self.state.lock().initialized = true;
            return Ok(());
        }
        let host = cpal::default_host();
        let wanted_device = match &self.selection {
            CaptureSelection::Device(name) => Some(name.clone()),
            _ => std::env::var(CAPTURE_DEVICE_ENV)
                .ok()
                .filter(|name| !name.trim().is_empty()),
        };

        let device = match wanted_device {
            Some(wanted) => {
                let found = host.input_devices().ok().and_then(|devices| {
                    let named: Vec<_> = devices
                        .filter_map(|device| {
                            device
                                .description()
                                .ok()
                                .map(|description| (device, description.name().to_string()))
                        })
                        .collect();
                    select_named_device(named, &wanted, self.selection == CaptureSelection::Legacy)
                });
                match found {
                    Some(device) => device,
                    None if matches!(self.selection, CaptureSelection::Device(_)) => {
                        log::warn!(
                            "[CpalCapture] No unique input named '{wanted}'; waiting for endpoint"
                        );
                        self.state.lock().initialized = true;
                        return Ok(());
                    }
                    None => {
                        return Err(DriverError::invalid_config(
                            "capture_device",
                            format!("capture device '{wanted}' not found among input devices"),
                        ));
                    }
                }
            }
            None => match host.default_input_device() {
                Some(device) => device,
                None => {
                    log::warn!("[CpalCapture] No default input device; capture inactive");
                    self.state.lock().initialized = true;
                    return Ok(());
                }
            },
        };

        let device_name = device
            .description()
            .map(|description| description.name().to_string())
            .unwrap_or_else(|_| "<unknown>".to_string());
        let supported: Vec<cpal::SupportedStreamConfigRange> = match device
            .supported_input_configs()
        {
            Ok(configs) => configs
                .filter(|range| {
                    (1..=MAX_CHANNELS).contains(&(range.channels() as u32))
                        && range.min_sample_rate() <= MAX_SAMPLE_RATE
                        && range.max_sample_rate() >= MIN_SAMPLE_RATE
                })
                .collect(),
            Err(error) => {
                log::warn!("[CpalCapture] Cannot query input configs for '{device_name}': {error}");
                self.state.lock().initialized = true;
                return Ok(());
            }
        };
        if supported.is_empty() {
            log::warn!("[CpalCapture] Device '{device_name}' reports no input configs");
            self.state.lock().initialized = true;
            return Ok(());
        }

        let (wanted_rate, wanted_channels, wanted_frames) = {
            let state = self.state.lock();
            (
                state.wanted_rate,
                state.wanted_channels,
                state.wanted_frames,
            )
        };

        // Prefer ranges with an exact channel match, then any range, so a
        // stereo want does not land on an 8-channel config while a stereo
        // one exists.
        let mut ordered: Vec<&cpal::SupportedStreamConfigRange> = supported.iter().collect();
        ordered.sort_by_key(|range| {
            if wanted_channels == 0 || range.channels() as u32 == wanted_channels {
                0u8
            } else {
                1u8
            }
        });
        // Prefer a range covering the wanted rate; otherwise fall back to
        // the device default config, then to the first range at its max.
        let mut negotiated = ordered
            .iter()
            .filter_map(|range| {
                if wanted_rate == 0 {
                    None
                } else {
                    range
                        .try_with_sample_rate(wanted_rate)
                        .map(|config| (*range, config))
                }
            })
            .next();
        if negotiated.is_none() {
            if let Ok(default) = device.default_input_config()
                && (MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE).contains(&default.sample_rate())
            {
                negotiated = ordered
                    .iter()
                    .find(|range| {
                        range.channels() == default.channels()
                            && range.sample_format() == default.sample_format()
                    })
                    .map(|range| (*range, default));
            }
            if negotiated.is_none() {
                let range = ordered[0];
                negotiated = range
                    .try_with_sample_rate(range.max_sample_rate().min(MAX_SAMPLE_RATE))
                    .map(|config| (range, config));
            }
        }
        let Some((range, supported_config)) = negotiated else {
            // Unreachable: `supported` is non-empty and every fallback above
            // produces a candidate. Degrade to inactive instead of panicking.
            log::warn!("[CpalCapture] No usable input config for '{device_name}'");
            self.state.lock().initialized = true;
            return Ok(());
        };

        // A config range carries a fixed channel count: requesting fewer
        // channels than the range offers is not a valid stream config, so an
        // unset or unavailable explicit want negotiates the native layout.
        let actual_channels = range.channels() as u32;
        let requested_frames = wanted_frames.max(MIN_BUFFER_FRAMES);
        let actual_frames = match range.buffer_size() {
            cpal::SupportedBufferSize::Range { min, max } if min <= max => {
                requested_frames.clamp(*min, *max)
            }
            cpal::SupportedBufferSize::Range { .. } => {
                return Err(DriverError::invalid_config(
                    "buffer_frames",
                    "invalid capture buffer range",
                ));
            }
            cpal::SupportedBufferSize::Unknown => requested_frames,
        };
        if !(1..=MAX_BUFFER_FRAMES).contains(&actual_frames) {
            return Err(DriverError::invalid_config(
                "buffer_frames",
                "capture buffer outside supported processing bounds",
            ));
        }
        let stream_config = StreamConfig {
            channels: actual_channels as cpal::ChannelCount,
            sample_rate: supported_config.sample_rate(),
            buffer_size: cpal::BufferSize::Fixed(actual_frames),
        };
        // The built config carries the honored rate (wanted, device default,
        // or range maximum) — report exactly what the stream runs at.
        let actual_rate = stream_config.sample_rate;
        self.refresh_capacity(wanted_frames.max(actual_frames), actual_channels);
        self.stream_failed.store(false, Ordering::Release);
        match build_stream(
            &device,
            &stream_config,
            supported_config.sample_format(),
            StreamSink {
                queue: Arc::clone(&self.queue),
                capacity: Arc::clone(&self.queue_capacity_samples),
                drops: Arc::clone(&self.overflow_drops),
                failed: Arc::clone(&self.stream_failed),
                diagnostics: Arc::clone(&self.diagnostics),
            },
        ) {
            Ok(stream) => {
                {
                    let mut state = self.state.lock();
                    state.actual_rate = actual_rate;
                    state.actual_channels = actual_channels;
                    state.actual_frames = actual_frames;
                }
                if let Err(error) = stream.play() {
                    log::warn!("[CpalCapture] Cannot start '{device_name}': {error}");
                    self.state.lock().initialized = true;
                    return Ok(());
                }
                // The stream must be owned or capture stops when this arm
                // returns: dropping it here silently degrades every read to
                // zeros (`stream.is_none()` gates `capture_active`).
                self.stream = Some(stream);
                {
                    let mut state = self.state.lock();
                    state.initialized = true;
                    state.installed = true;
                    state.actual_rate = actual_rate;
                    state.actual_channels = actual_channels;
                    state.actual_frames = actual_frames;
                }
                log::info!(
                    "[CpalCapture] Capturing from '{device_name}': {actual_rate}Hz, {actual_channels}ch"
                );
                Ok(())
            }
            Err(error) => {
                log::warn!("[CpalCapture] Cannot open '{device_name}': {error}");
                self.state.lock().initialized = true;
                Ok(())
            }
        }
    }

    fn shutdown(&mut self) {
        if let Some(stream) = self.stream.take() {
            let _ = stream.pause();
        }
        let mut state = self.state.lock();
        state.initialized = false;
        state.installed = false;
        self.queue.clear();
    }

    fn status(&self) -> DriverStatus {
        let state = self.state.lock();
        let healthy = state.installed && !self.stream_failed.load(Ordering::Acquire);
        let capture_active = healthy && state.engine_ready && self.stream.is_some();
        DriverStatus::new(
            true,
            healthy,
            capture_active,
            state.actual_rate,
            state.actual_channels,
            state.actual_frames,
            DRIVER_NAME,
            healthy,
            0,
        )
    }

    fn read_audio(&mut self, buffer: &mut [f32]) -> usize {
        if !self.capture_active() {
            buffer.fill(0.0);
            return 0;
        }
        let channels = self.state.lock().actual_channels as usize;
        drain_frames(&self.queue, channels, buffer)
    }

    fn capture_source(&self) -> Option<CaptureSource> {
        Some(CaptureSource::new(CpalCaptureReader {
            state: Arc::clone(&self.state),
            queue: Arc::clone(&self.queue),
            failed: Arc::clone(&self.stream_failed),
        }))
    }

    fn available_frames(&self) -> usize {
        if self.stream_failed.load(Ordering::Acquire) {
            return 0;
        }
        let channels = self.state.lock().actual_channels.max(1) as usize;
        self.queue.len_samples() / channels
    }

    fn sample_rate(&self) -> u32 {
        self.state.lock().actual_rate
    }

    fn channel_count(&self) -> u32 {
        self.state.lock().actual_channels
    }

    fn request_config(&mut self, config: DriverConfig) -> ConfigResult {
        if let Err(error) = validate_config(config) {
            return ConfigResult::Error(error);
        }
        let (rate, channels, frames) = {
            let mut state = self.state.lock();
            if config.sample_rate != 0 {
                state.wanted_rate = config.sample_rate;
            }
            if config.channel_count != 0 {
                state.wanted_channels = config.channel_count;
            }
            if config.buffer_frames != 0 {
                state.wanted_frames = config.buffer_frames;
                self.refresh_capacity(state.wanted_frames, state.actual_channels.max(1));
            }
            (
                state.wanted_rate,
                state.wanted_channels,
                state.wanted_frames,
            )
        };

        // Without a live stream there is nothing to renegotiate yet; the
        // wants normally apply at the next `initialize`. But `initialize`
        // is one-shot from main(): a degraded first attempt (endpoint not
        // enumerated yet at boot) latched `initialized` with no stream and
        // no retry ever came. Retry initialization here so a PipeWire or
        // WASAPI endpoint appearing seconds later starts capturing.
        if self.stream.is_none() {
            if !self.state.lock().initialized {
                // Configuration before initialize records intent only.
                return ConfigResult::Accepted;
            }
            if !self.state.lock().installed {
                self.state.lock().initialized = false;
                if let Err(error) = self.initialize() {
                    return ConfigResult::Error(error);
                }
            }
            if self.stream.is_none() {
                return ConfigResult::Error(DriverError::not_available(
                    "capture endpoint unavailable",
                ));
            }
            let state = self.state.lock();
            return ConfigResult::negotiated(
                state.actual_rate,
                state.actual_frames,
                state.actual_channels,
            );
        }

        // Rebuild the stream so the running capture honors the request.
        self.stream = None;
        self.queue.clear();
        // Temporarily clear `initialized` so `initialize` rebuilds.
        self.state.lock().initialized = false;
        self.state.lock().installed = false;
        if let Err(error) = self.initialize() {
            return ConfigResult::Error(error);
        }
        if self.stream.is_none() {
            return ConfigResult::Error(DriverError::not_available("capture endpoint unavailable"));
        }
        let state = self.state.lock();
        let negotiated_rate = if rate != 0 { rate } else { state.actual_rate };
        let negotiated_channels = if channels != 0 {
            channels
        } else {
            state.actual_channels
        };
        let negotiated_frames = if frames != 0 {
            frames
        } else {
            state.actual_frames
        };
        if state.actual_rate == negotiated_rate
            && state.actual_channels == negotiated_channels
            && state.actual_frames == negotiated_frames
        {
            ConfigResult::Accepted
        } else {
            ConfigResult::negotiated(
                state.actual_rate,
                state.actual_frames,
                state.actual_channels,
            )
        }
    }

    fn poll_config_change(&mut self) -> Option<DriverConfig> {
        let xruns = self.diagnostics.xruns.swap(0, Ordering::AcqRel);
        if xruns > 0 {
            log::warn!("[CpalCapture] {xruns} capture discontinuity event(s); keeping stream open");
        }
        let fatal = self.diagnostics.fatal_kind.swap(0, Ordering::AcqRel);
        if fatal != 0 {
            let kind = match fatal {
                1 => "DeviceNotAvailable",
                2 => "StreamInvalidated",
                3 => "HostUnavailable",
                4 => "BackendError",
                _ => "other",
            };
            log::warn!("[CpalCapture] Fatal capture stream event: {kind}; reconnecting");
        }
        let now = Instant::now();
        let needs_reconnect = !matches!(self.selection, CaptureSelection::Inactive(_))
            && self.state.lock().initialized
            && (self.stream.is_none() || self.stream_failed.load(Ordering::Acquire));
        if needs_reconnect && now >= self.next_reconnect {
            // Reconnect is control-thread work. Callback errors publish only
            // an atomic flag, so neither logging nor device discovery runs on IO.
            self.next_reconnect = now + Duration::from_secs(1);
            self.stream = None;
            {
                let mut state = self.state.lock();
                state.initialized = false;
                state.installed = false;
            }
            if let Err(error) = self.initialize() {
                self.state.lock().initialized = true;
                log::warn!("[CpalCapture] Reconnect pending: {error}");
            }
            if self.stream.is_some() && !self.stream_failed.load(Ordering::Acquire) {
                let state = self.state.lock();
                return Some(DriverConfig::new(
                    state.actual_rate,
                    state.actual_frames,
                    state.actual_channels,
                ));
            }
        }
        None
    }

    fn acknowledge_config_change(&mut self, _actual: DriverConfig, _result: ConfigResult) {}

    fn set_engine_ready(&mut self, ready: bool) {
        self.state.lock().engine_ready = ready;
    }
}

impl Drop for CpalCaptureDriver {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_capture_requires_a_named_endpoint_and_never_falls_back_to_the_mic() {
        for missing in [None, Some(""), Some("  ")] {
            let mut driver = CpalCaptureDriver::with_selection(windows_capture_selection(missing));
            driver.initialize().unwrap();
            assert!(!driver.status().driver_installed);
            assert!(driver.stream.is_none());
            assert!(driver.poll_config_change().is_none());
        }
        assert_eq!(
            windows_capture_selection(Some("  Cable Output  ")),
            CaptureSelection::Device("Cable Output".into())
        );
        let inputs = vec![
            (0, "Cable Output Microphone".into()),
            (1, "Cable Output".into()),
        ];
        assert_eq!(select_named_device(inputs, "cable output", false), Some(1));
        let unplugged = vec![(0, "Cable Output Microphone".into())];
        assert_eq!(select_named_device(unplugged, "Cable Output", false), None);
        let ambiguous = vec![(0, "Cable Output".into()), (1, "Cable Output".into())];
        assert_eq!(select_named_device(ambiguous, "Cable Output", false), None);
    }

    #[test]
    fn rejects_out_of_range_config_with_field_names() {
        let mut driver = CpalCaptureDriver::new();
        let rate = driver.request_config(DriverConfig::with_sample_rate(7_999));
        assert!(matches!(
            rate,
            ConfigResult::Error(DriverError::InvalidConfig { .. })
        ));
        let channels = driver.request_config(DriverConfig::with_channel_count(33));
        assert!(matches!(
            channels,
            ConfigResult::Error(DriverError::InvalidConfig { .. })
        ));
        let frames = driver.request_config(DriverConfig::with_buffer_frames(63));
        assert!(matches!(
            frames,
            ConfigResult::Error(DriverError::InvalidConfig { .. })
        ));
        // Zeros keep current values and are always accepted.
        assert_eq!(
            driver.request_config(DriverConfig::keep_current()),
            ConfigResult::Accepted
        );
    }

    #[test]
    fn drain_writes_complete_frames_and_preserves_tail() {
        let queue = CaptureQueue::with_capacity_samples(16);
        queue.seed_samples(&[1.0f32, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0]);
        let mut buffer = vec![f32::NAN; 7];
        // 7 queued samples at 2 channels: 3 frames written, tail untouched.
        assert_eq!(drain_frames(&queue, 2, &mut buffer), 3);
        assert_eq!(buffer[..6], [1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
        assert!(buffer[6].is_nan(), "partial-frame tail must stay untouched");
        assert_eq!(queue.len_samples(), 1);
    }

    #[test]
    fn drain_reports_underrun_without_touching_buffer() {
        let queue = CaptureQueue::with_capacity_samples(16);
        queue.seed_samples(&[1.0f32]);
        let mut buffer = vec![9.0; 4];
        assert_eq!(drain_frames(&queue, 2, &mut buffer), 0);
        assert_eq!(buffer, vec![9.0; 4]);
        assert_eq!(queue.len_samples(), 1);
    }

    #[test]
    fn inactive_driver_silences_output() {
        // No stream can exist without hardware; reads degrade to silence.
        let mut driver = CpalCaptureDriver::new();
        driver.push_test_samples(&[0.5, 0.5]);
        let mut buffer = vec![f32::NAN; 2];
        assert_eq!(driver.read_audio(&mut buffer), 0);
        assert_eq!(buffer, vec![0.0; 2]);
    }

    #[test]
    fn overflow_drops_new_blocks_and_counts() {
        let driver = CpalCaptureDriver::new();
        driver.state.lock().actual_channels = 1;
        driver.refresh_capacity(64, 1);
        // Nine 64-sample blocks into a 512-sample ring: the first eight
        // fill it, the ninth is dropped whole and counted in frames.
        for block in 0..9 {
            driver.push_test_samples(&vec![block as f32; 64]);
        }
        assert_eq!(driver.overflow_count(), 64);
        assert_eq!(driver.available_frames(), 512);
        let mut retained = vec![f32::NAN; 512];
        assert_eq!(drain_frames(&driver.queue, 1, &mut retained), 512);
        assert_eq!(retained[0], 0.0, "oldest block is retained, not evicted");
        assert_eq!(retained[511], 7.0, "last retained block is block 7");
    }

    #[test]
    fn full_queue_drops_new_blocks_and_counts_without_growing() {
        // Producer (test thread) fills faster than the withheld consumer:
        // memory stays bounded at capacity, whole new blocks are dropped
        // and counted, the oldest retained samples are untouched, and the
        // producer never blocks (join is timeout-guarded).
        let driver = CpalCaptureDriver::new();
        driver.state.lock().actual_channels = 1;
        driver.refresh_capacity(64, 1); // capacity: 64 * 1 * 8 = 512 samples
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let queue = Arc::clone(&driver.queue);
        let capacity = Arc::clone(&driver.queue_capacity_samples);
        let drops = Arc::clone(&driver.overflow_drops);
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let producer = std::thread::spawn(move || {
            let mut block = 0.0f32;
            while !worker_stop.load(Ordering::Acquire) {
                push_samples(&queue, &capacity, &drops, 1, std::iter::repeat_n(block, 64));
                block += 1.0;
            }
            let _ = done_tx.send(());
        });
        std::thread::sleep(Duration::from_millis(200));
        stop.store(true, Ordering::Release);
        done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("producer must never block on a full queue");
        producer.join().expect("producer joined");
        assert_eq!(driver.available_frames(), 512, "queue stays bounded");
        assert!(
            driver.overflow_count() > 0,
            "dropped blocks must be counted"
        );
        let mut first = [f32::NAN; 64];
        assert_eq!(drain_frames(&driver.queue, 1, &mut first), 64);
        assert_eq!(first, [0.0; 64], "oldest retained block is untouched");
    }

    #[test]
    fn callback_queue_preserves_stereo_frames_without_growing() {
        let driver = CpalCaptureDriver::new();
        driver.refresh_capacity(64, 2); // capacity: 64 * 2 * 8 = 1024 samples
        let reserved = driver.queue.capacity_samples();
        // Nine 64-frame stereo blocks: eight fill the ring, the ninth is
        // dropped whole. Retained samples keep their exact order/values.
        for block in 0..9i32 {
            let samples: Vec<f32> = (block * 128..block * 128 + 128)
                .map(|index| index as f32)
                .collect();
            driver.push_test_samples(&samples);
        }
        assert_eq!(
            driver.queue.capacity_samples(),
            reserved,
            "callback must use the fixed ring storage"
        );
        assert_eq!(driver.queue.len_samples(), 1024);
        assert_eq!(
            driver.overflow_count(),
            64,
            "the dropped block is counted in frames"
        );
        let mut retained = vec![f32::NAN; 1024];
        assert_eq!(drain_frames(&driver.queue, 2, &mut retained), 512);
        assert_eq!(retained[0], 0.0);
        assert_eq!(retained[1], 1.0);
        assert_eq!(retained[1023], 1023.0);
    }

    #[test]
    fn callback_contention_counts_complete_frames_and_never_waits() {
        let driver = CpalCaptureDriver::new();
        // Holding the producer endpoint forces the callback's `try_lock`
        // to fail, exactly as a concurrent resize/clear would.
        let _producer = driver.queue.lock_producer();
        push_samples(
            &driver.queue,
            &driver.queue_capacity_samples,
            &driver.overflow_drops,
            2,
            [0.0; 101].into_iter(),
        );
        assert_eq!(driver.overflow_count(), 50);
    }

    #[test]
    fn callback_poison_recovery_preserves_ring_and_capacity() {
        let driver = CpalCaptureDriver::new();
        driver.refresh_capacity(64, 2);
        let reserved = driver.queue.capacity_samples();
        let interrupted = Arc::clone(&driver.queue);
        assert!(
            std::thread::spawn(move || {
                // Hold the producer endpoint through unwinding to simulate
                // the callback dying mid-operation; no chunk was committed.
                let _guard = interrupted.lock_producer();
                panic!("interrupted producer");
            })
            .join()
            .is_err()
        );
        let mut callback = make_input_callback(
            Arc::clone(&driver.queue),
            Arc::clone(&driver.queue_capacity_samples),
            Arc::clone(&driver.overflow_drops),
            2,
            |sample: f32| sample,
        );
        callback(&[1.0, 2.0, 3.0, 4.0]);
        let mut output = [99.0; 6];
        assert_eq!(drain_frames(&driver.queue, 2, &mut output), 2);
        assert_eq!(output, [1.0, 2.0, 3.0, 4.0, 99.0, 99.0]);
        assert_eq!(driver.queue.capacity_samples(), reserved);
    }

    #[test]
    fn callback_sanitizes_non_finite_samples() {
        let driver = CpalCaptureDriver::new();
        driver.push_test_samples(&[f32::NAN, f32::INFINITY]);
        let mut output = [9.0; 2];
        assert_eq!(drain_frames(&driver.queue, 2, &mut output), 1);
        assert_eq!(output, [0.0, 0.0]);
    }

    #[test]
    fn callback_samples_reach_engine_dsp_and_device_free_output() {
        use sotf_audio::manager::AudioEngineManager;
        use std::sync::atomic::AtomicBool;
        use std::time::{Duration, Instant};

        let driver = CpalCaptureDriver::new();
        driver.state.lock().installed = true;
        let source = driver.capture_source().expect("capture source");
        let mut callback = make_input_callback(
            Arc::clone(&driver.queue),
            Arc::clone(&driver.queue_capacity_samples),
            Arc::clone(&driver.overflow_drops),
            2,
            |sample: i16| sample.to_sample::<f32>(),
        );
        let mut manager = AudioEngineManager::new();
        manager
            .start_driver_playback_with_source(
                None,
                vec![sotf_audio::PluginConfig::new(
                    "gain",
                    serde_json::json!({"gain_db": -6.020599913279624}),
                )],
                2,
                48_000,
                128,
                2,
                sotf_audio::SinkType::LabNull,
                Some(source),
            )
            .expect("start capture pipeline");
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let producer = std::thread::spawn(move || {
            let mut pcm = [0_i16; 256];
            for frame in pcm.as_chunks_mut::<2>().0 {
                frame.copy_from_slice(&[16_384, -8_192]);
            }
            while !worker_stop.load(Ordering::Acquire) {
                callback(&pcm);
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        let observed = loop {
            let peak = manager.get_engine_state().playback_peak_max_linear;
            if peak > 0.01 || Instant::now() >= deadline {
                break peak;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        stop.store(true, Ordering::Release);
        producer.join().expect("producer joined");
        manager.stop().expect("pipeline stopped");
        assert!(
            (observed - 0.25).abs() < 0.001,
            "expected callback PCM through gain, peak={observed}"
        );
    }

    #[test]
    fn engine_source_drains_the_actual_capture_queue_and_rejects_geometry_drift() {
        let driver = CpalCaptureDriver::new();
        driver.state.lock().installed = true;
        let source = driver.capture_source().unwrap();
        let geometry = source.configuration();
        driver.push_test_samples(&[0.25, -0.5, 0.75, -1.0]);
        let mut output = [0.0; 4];
        let mut stale = geometry;
        stale.channel_count = 1;
        assert_eq!(source.read_frames(&mut output, stale), 0);
        assert_eq!(
            source.available_frames(),
            2,
            "stale geometry must not consume PCM"
        );
        assert_eq!(source.read_frames(&mut output, geometry), 2);
        assert_eq!(output, [0.25, -0.5, 0.75, -1.0]);
        assert_eq!(source.available_frames(), 0);
    }

    #[test]
    fn transient_capture_xrun_keeps_queue_available_but_device_loss_invalidates_it() {
        let driver = CpalCaptureDriver::new();
        driver.state.lock().installed = true;
        let source = driver.capture_source().unwrap();
        driver.push_test_samples(&[0.25, -0.5]);
        record_capture_error(
            cpal::ErrorKind::Xrun,
            &driver.stream_failed,
            &driver.diagnostics,
        );
        assert_eq!(driver.diagnostics.xruns.load(Ordering::Acquire), 1);
        assert!(!driver.stream_failed.load(Ordering::Acquire));
        let mut pcm = [0.0; 2];
        assert_eq!(source.read_frames(&mut pcm, source.configuration()), 1);
        assert_eq!(pcm, [0.25, -0.5]);
        driver.push_test_samples(&[0.75, -1.0]);
        record_capture_error(
            cpal::ErrorKind::DeviceNotAvailable,
            &driver.stream_failed,
            &driver.diagnostics,
        );
        assert!(driver.stream_failed.load(Ordering::Acquire));
        assert_eq!(driver.diagnostics.fatal_kind.load(Ordering::Acquire), 1);
        record_capture_error(
            cpal::ErrorKind::Xrun,
            &driver.stream_failed,
            &driver.diagnostics,
        );
        assert!(driver.stream_failed.load(Ordering::Acquire));
        assert_eq!(source.available_frames(), 0);
        assert_eq!(source.read_frames(&mut pcm, source.configuration()), 0);
    }

    #[test]
    fn stream_error_immediately_invalidates_public_status_and_queue_visibility() {
        let driver = CpalCaptureDriver::new();
        driver.state.lock().installed = true;
        driver.push_test_samples(&[0.5, 0.5]);
        driver.stream_failed.store(true, Ordering::Release);
        assert!(!driver.status().driver_installed);
        assert!(!driver.status().driver_ready);
        assert_eq!(driver.available_frames(), 0);
    }

    #[test]
    fn respects_engine_ready_gate() {
        let mut driver = CpalCaptureDriver::new();
        {
            let mut state = driver.state.lock();
            state.installed = true;
            state.engine_ready = false;
            state.actual_channels = 1;
        }
        driver.push_test_samples(&[0.5, 0.5]);
        let mut buffer = vec![9.0; 2];
        assert_eq!(driver.read_audio(&mut buffer), 0);
        // Inactive drivers report silence.
        assert_eq!(buffer, vec![0.0; 2]);
    }

    #[test]
    #[ignore = "requires an explicitly selected physical capture endpoint"]
    fn installed_capture_always_holds_live_stream() {
        // Invariant: `installed` must imply an owned input stream. If the
        // built stream is ever dropped instead of stored, capture silently
        // degrades to zeros while reporting itself installed. Headless CI
        // exercises the degrade arm (`installed == false`); hardware hosts
        // exercise the live arm.
        let mut driver = CpalCaptureDriver::new();
        let _ = driver.initialize();
        let state = driver.state.lock();
        assert_eq!(
            driver.stream.is_some(),
            state.installed,
            "installed capture must own its input stream"
        );
    }

    #[test]
    #[ignore = "requires an explicitly selected physical capture endpoint"]
    fn conforms_to_audio_driver_contract_without_hardware() {
        // Headless CI has no input device; initialize degrades to
        // installed=false and the trait contract must still hold.
        driver_common::test_support::assert_audio_driver_contract(CpalCaptureDriver::new())
            .expect("CpalCaptureDriver contract");
    }
}
