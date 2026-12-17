//! Native PipeWire system-audio capture driver (Linux).
//!
//! Systemwide needs the *system mix*, i.e. a sink's monitor ports.
//! Through ALSA those are unreachable (the default input is a
//! microphone), so on PipeWire desktops this driver captures the
//! SotF Virtual sink's monitor directly: an input stream targeted at
//! the sink node with `stream.capture-sink=true`.
//!
//! Shape mirrors `cpal_capture`: a realtime callback pushes f32
//! samples into the same bounded rtrb queue, the control
//! thread owns lifecycle, and `CaptureSource` exposes the queue to
//! the engine decoder. If PipeWire or the virtual sink is missing,
//! the driver stays *inactive* (initialized, not installed) instead
//! of capturing a microphone by mistake; the cpal driver remains
//! available via `SOTF_SYSTEMWIDE_DRIVER=cpal` for explicit setups.

mod pcm;

use crate::cpal_capture::{CAPTURE_DEVICE_ENV, CaptureQueue, drain_frames, validate_config};
use driver_common::{
    AudioDriver, CaptureInput, CaptureSource, ConfigResult, DriverConfig, DriverError, DriverStatus,
};
use parking_lot::Mutex;
use pcm::StreamData;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::SyncSender;
use std::time::{Duration, Instant};

/// Node name of the installer-provisioned virtual sink (see
/// builds/linux/10-sotf-virtual-sink.conf). Keep in sync.
pub(crate) const SOTF_VIRTUAL_SINK_NAME: &str = "sotf-virtual";
/// Its human-readable description, as shown in sound settings.
pub(crate) const SOTF_VIRTUAL_SINK_DESCRIPTION: &str = "SotF Virtual";

const DRIVER_NAME: &str = "PipeWire monitor (native)";
const DEFAULT_BUFFER_FRAMES: u32 = 512;
const RECONNECT_INTERVAL: Duration = Duration::from_secs(1);

/// SPA audio channel ids in ALSA's fixed order (FL FR RL RR FC LFE
/// SL SR), the same contract the ALSA measurement path uses, so a
/// stream index means the same position on both backends.
const ALSA_SPA_POSITIONS: [u32; 8] = [3, 4, 12, 13, 5, 6, 7, 8];

#[derive(Debug)]
struct PwCaptureState {
    initialized: bool,
    installed: bool,
    engine_ready: bool,
    wanted_rate: u32,
    wanted_channels: u32,
    wanted_frames: u32,
    actual_rate: u32,
    actual_channels: u32,
    actual_frames: u32,
}

impl Default for PwCaptureState {
    fn default() -> Self {
        Self {
            initialized: false,
            installed: false,
            engine_ready: false,
            wanted_rate: 0,
            wanted_channels: 0,
            wanted_frames: DEFAULT_BUFFER_FRAMES,
            actual_rate: 48_000,
            actual_channels: 2,
            actual_frames: DEFAULT_BUFFER_FRAMES,
        }
    }
}

#[derive(Debug)]
struct PwCaptureReader {
    state: Arc<Mutex<PwCaptureState>>,
    queue: Arc<CaptureQueue>,
    failed: Arc<AtomicBool>,
}

impl CaptureInput for PwCaptureReader {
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

enum ThreadCommand {
    Quit,
}

struct Running {
    join: Option<std::thread::JoinHandle<()>>,
    quit: pipewire::channel::Sender<ThreadCommand>,
}

pub struct PipeWireCaptureDriver {
    capture_device: Option<String>,
    state: Arc<Mutex<PwCaptureState>>,
    queue: Arc<CaptureQueue>,
    queue_capacity_samples: Arc<AtomicUsize>,
    overflow_drops: Arc<AtomicU64>,
    stream_failed: Arc<AtomicBool>,
    running: Option<Running>,
    next_reconnect: Instant,
}

impl std::fmt::Debug for PipeWireCaptureDriver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = self.state.lock();
        f.debug_struct("PipeWireCaptureDriver")
            .field("capture_device", &self.capture_device)
            .field("installed", &state.installed)
            .field("actual_rate", &state.actual_rate)
            .field("actual_channels", &state.actual_channels)
            .field("running", &self.running.is_some())
            .finish_non_exhaustive()
    }
}

impl PipeWireCaptureDriver {
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn new() -> Self {
        Self::with_capture_device(crate::configured::configured_capture_device())
    }

    pub fn with_capture_device(capture_device: Option<String>) -> Self {
        Self {
            capture_device,
            state: Arc::new(Mutex::new(PwCaptureState::default())),
            queue: Arc::new(CaptureQueue::with_capacity_samples(
                DEFAULT_BUFFER_FRAMES as usize * 2 * 8,
            )),
            queue_capacity_samples: Arc::new(AtomicUsize::new(
                DEFAULT_BUFFER_FRAMES as usize * 2 * 8,
            )),
            overflow_drops: Arc::new(AtomicU64::new(0)),
            stream_failed: Arc::new(AtomicBool::new(false)),
            running: None,
            next_reconnect: Instant::now(),
        }
    }

    fn refresh_capacity(&self, frames: u32, channels: u32) {
        let capacity = (frames as usize)
            .saturating_mul(channels.max(1) as usize)
            .saturating_mul(8)
            .max(1);
        // Ring capacity is fixed per ring; resize discards queued samples,
        // matching the previous clear-on-reconfigure semantics.
        self.queue.resize(capacity);
        self.queue_capacity_samples
            .store(capacity, Ordering::Relaxed);
    }

    fn capture_active(&self) -> bool {
        let state = self.state.lock();
        state.installed
            && state.engine_ready
            && self.running.is_some()
            && !self.stream_failed.load(Ordering::Acquire)
    }

    fn stop_thread(&mut self) {
        if let Some(mut running) = self.running.take() {
            let _ = running.quit.send(ThreadCommand::Quit);
            if let Some(join) = running.join.take() {
                let _ = join.join();
            }
        }
    }
}

/// Build SPA channel position array for 1..=64 channels.
///
/// Channels 0..8 follow ALSA's fixed order (FL FR RL RR FC LFE SL SR);
/// channels 8..64 use distinct `SPA_AUDIO_CHANNEL_AUX0 + offset` ids so
/// PipeWire never sees duplicate channel positions on >8ch multichannel setups.
fn build_spa_channel_positions(channels: u32) -> [u32; 64] {
    let mut position = [0_u32; 64];
    let count = (channels as usize).min(position.len());
    for (idx, slot) in position.iter_mut().take(count).enumerate() {
        *slot = if idx < ALSA_SPA_POSITIONS.len() {
            ALSA_SPA_POSITIONS[idx]
        } else {
            libspa_sys::SPA_AUDIO_CHANNEL_AUX0 + (idx - ALSA_SPA_POSITIONS.len()) as u32
        };
    }
    position
}

/// Create a transient runtime `sotf-virtual` null sink owned by this daemon's
/// PipeWire connection when the static drop-in is absent (e.g. AppImage or
/// before the user restarts PipeWire after `.deb` install).
fn create_runtime_virtual_sink(
    core: &pipewire::core::Core,
    mainloop: &pipewire::main_loop::MainLoop,
    rate: u32,
    channels: u32,
) -> Option<(pipewire::node::Node, u32)> {
    let props = pipewire::properties::properties! {
        "factory.name" => "support.null-audio-sink",
        "node.name" => SOTF_VIRTUAL_SINK_NAME,
        "node.description" => SOTF_VIRTUAL_SINK_DESCRIPTION,
        "media.class" => "Audio/Sink",
        "audio.channels" => channels.to_string(),
        "audio.rate" => rate.to_string(),
        "object.linger" => "false",
    };
    let node = match core.create_object::<pipewire::node::Node>("adapter", &props) {
        Ok(node) => node,
        Err(error) => {
            log::warn!(
                "[PipeWireCapture] Could not create dynamic {SOTF_VIRTUAL_SINK_NAME} sink: {error}"
            );
            return None;
        }
    };
    let sink_id = resolve_sink_id(core, mainloop, None)?;
    log::info!(
        "[PipeWireCapture] Provisioned dynamic runtime '{SOTF_VIRTUAL_SINK_DESCRIPTION}' sink (node {sink_id})"
    );
    Some((node, sink_id))
}

/// Resolve the capture sink: explicit `SOTF_CAPTURE_DEVICE` match by
/// node.name/description first, then the SotF Virtual sink.
fn resolve_sink_id(
    core: &pipewire::core::Core,
    mainloop: &pipewire::main_loop::MainLoop,
    explicit: Option<&str>,
) -> Option<u32> {
    let registry = core.get_registry().ok()?;
    let found: Arc<Mutex<Option<u32>>> = Arc::new(Mutex::new(None));
    let found_clone = Arc::clone(&found);
    let explicit_owned = explicit.map(str::to_string);
    let _listener = registry
        .add_listener_local()
        .global(move |global| {
            if global.type_ != pipewire::types::ObjectType::Node {
                return;
            }
            let Some(props) = global.props else { return };
            if !props.get("media.class").unwrap_or("").contains("Sink") {
                return;
            }
            let name = props.get("node.name").unwrap_or("");
            let description = props.get("node.description").unwrap_or("");
            let matches = match explicit_owned.as_deref() {
                Some(wanted) => name == wanted || description == wanted,
                None => {
                    name == SOTF_VIRTUAL_SINK_NAME || description == SOTF_VIRTUAL_SINK_DESCRIPTION
                }
            };
            if matches {
                *found_clone.lock() = Some(global.id);
            }
        })
        .register();
    let pending = core.sync(0).ok()?;
    let synced = Arc::new(AtomicBool::new(false));
    let synced_clone = Arc::clone(&synced);
    let _core_listener = core
        .add_listener_local()
        .done(move |id, seq| {
            if id == pipewire::core::PW_ID_CORE && seq == pending {
                synced_clone.store(true, Ordering::Release);
            }
        })
        .register();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !synced.load(Ordering::Acquire) && Instant::now() < deadline {
        mainloop.loop_().iterate(Duration::from_millis(100));
    }
    *found.lock()
}

#[allow(clippy::too_many_arguments)]
fn run_capture_thread(
    rate: u32,
    channels: u32,
    frames: u32,
    explicit_device: Option<String>,
    state: Arc<Mutex<PwCaptureState>>,
    queue: Arc<CaptureQueue>,
    capacity: Arc<AtomicUsize>,
    drops: Arc<AtomicU64>,
    failed: Arc<AtomicBool>,
    ready: SyncSender<Result<(), String>>,
    quit_rx: pipewire::channel::Receiver<ThreadCommand>,
) {
    let fail = |ready: &SyncSender<Result<(), String>>, message: String| {
        let _ = ready.send(Err(message));
    };
    pipewire::init();
    let mainloop = match pipewire::main_loop::MainLoop::new(None) {
        Ok(mainloop) => mainloop,
        Err(error) => return fail(&ready, format!("PipeWire main loop: {error}")),
    };
    let context = match pipewire::context::Context::new(&mainloop) {
        Ok(context) => context,
        Err(error) => return fail(&ready, format!("PipeWire context: {error}")),
    };
    let core = match context.connect(None) {
        Ok(core) => core,
        Err(error) => {
            return fail(
                &ready,
                format!("PipeWire connect failed (is pipewire running?): {error}"),
            );
        }
    };

    // Server death is reported on the core and need not produce a stream error.
    let core_failed = Arc::clone(&failed);
    let _core_listener = core
        .add_listener_local()
        .error(move |id, _, res, _| {
            if id == pipewire::core::PW_ID_CORE && res == -libc::EPIPE {
                core_failed.store(true, Ordering::Release);
            }
        })
        .register();
    let mut _runtime_virtual_sink: Option<pipewire::node::Node> = None;
    let sink_id = match resolve_sink_id(&core, &mainloop, explicit_device.as_deref()) {
        Some(id) => id,
        None if explicit_device.is_none() => {
            if let Some((node, id)) = create_runtime_virtual_sink(&core, &mainloop, rate, channels)
            {
                _runtime_virtual_sink = Some(node);
                id
            } else {
                return fail(
                    &ready,
                    "no system-audio sink found: the SotF Virtual sink is missing and could not \
                     be created dynamically on PipeWire"
                        .to_string(),
                );
            }
        }
        None => {
            return fail(
                &ready,
                "no system-audio sink found: requested capture sink was not found on PipeWire"
                    .to_string(),
            );
        }
    };

    let node_latency = format!("{frames}/{rate}");
    let stream = match pipewire::stream::Stream::new(
        &core,
        "sotf-systemwide-capture",
        pipewire::properties::properties! {
            *pipewire::keys::MEDIA_TYPE => "Audio",
            *pipewire::keys::MEDIA_CATEGORY => "Capture",
            *pipewire::keys::MEDIA_ROLE => "Music",
            *pipewire::keys::NODE_DESCRIPTION => "SotF Systemwide Capture",
            *pipewire::keys::NODE_LATENCY => node_latency.as_str(),
            *pipewire::keys::STREAM_CAPTURE_SINK => "true",
        },
    ) {
        Ok(stream) => stream,
        Err(error) => return fail(&ready, format!("PipeWire stream create: {error}")),
    };

    let data = StreamData {
        queue: Arc::clone(&queue),
        capacity: Arc::clone(&capacity),
        drops: Arc::clone(&drops),
        channels: channels as usize,
    };
    let failed_clone = Arc::clone(&failed);
    let state_for_param = Arc::clone(&state);
    let listener = stream
        .add_local_listener_with_user_data(data)
        .state_changed(move |_, _, _old, new| {
            if matches!(
                new,
                pipewire::stream::StreamState::Error(_)
                    | pipewire::stream::StreamState::Unconnected
            ) {
                failed_clone.store(true, Ordering::Release);
            }
        })
        .param_changed(move |_, data, id, param| {
            if id != libspa_sys::SPA_PARAM_Format {
                return;
            }
            let Some(pod) = param else {
                return;
            };
            let mut info = libspa::param::audio::AudioInfoRaw::new();
            if info.parse(pod).is_ok() {
                let negotiated_rate = info.rate();
                let negotiated_channels = info.channels();
                if negotiated_rate > 0 && negotiated_channels > 0 {
                    data.channels = negotiated_channels as usize;
                    let mut st = state_for_param.lock();
                    if st.actual_rate != negotiated_rate
                        || st.actual_channels != negotiated_channels
                    {
                        log::info!(
                            "[PipeWireCapture] Negotiated stream format: {}Hz, {}ch",
                            negotiated_rate,
                            negotiated_channels
                        );
                        st.actual_rate = negotiated_rate;
                        st.actual_channels = negotiated_channels;
                    }
                }
            }
        })
        .process(|stream, data| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let Some(plane) = buffer.datas_mut().first_mut() else {
                return;
            };
            let chunk = plane.chunk();
            let offset = chunk.offset() as usize;
            let size = chunk.size() as usize;
            let stride = chunk.stride();
            // libspa 0.8 only names CORRUPTED. SPA_CHUNK_FLAG_EMPTY (bit 1)
            // also denotes a chunk whose audio payload should be silence.
            const SPA_CHUNK_FLAG_EMPTY: i32 = 1 << 1;
            let silent = chunk.flags().bits()
                & (libspa::buffer::ChunkFlags::CORRUPTED.bits() | SPA_CHUNK_FLAG_EMPTY)
                != 0;
            if let Some(bytes) = plane.data() {
                data.push_chunk(bytes, offset, size, stride, silent);
            }
        })
        .register();
    let _listener = match listener {
        Ok(listener) => listener,
        Err(error) => return fail(&ready, format!("PipeWire stream listener: {error}")),
    };

    let position = build_spa_channel_positions(channels);
    let mut audio_info = libspa::param::audio::AudioInfoRaw::new();
    audio_info.set_format(libspa::param::audio::AudioFormat::F32LE);
    audio_info.set_rate(rate);
    audio_info.set_channels(channels);
    audio_info.set_position(position);

    let values: Vec<u8> = match libspa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &libspa::pod::Value::Object(libspa::pod::Object {
            type_: libspa_sys::SPA_TYPE_OBJECT_Format,
            id: libspa_sys::SPA_PARAM_EnumFormat,
            properties: audio_info.into(),
        }),
    ) {
        Ok((cursor, _)) => cursor.into_inner(),
        Err(error) => return fail(&ready, format!("PipeWire format pod: {error}")),
    };
    let mut params =
        [libspa::pod::Pod::from_bytes(&values).expect("serialized pod bytes must parse back")];

    if let Err(error) = stream.connect(
        libspa::utils::Direction::Input,
        Some(sink_id),
        pipewire::stream::StreamFlags::AUTOCONNECT
            | pipewire::stream::StreamFlags::MAP_BUFFERS
            | pipewire::stream::StreamFlags::RT_PROCESS,
        &mut params,
    ) {
        return fail(&ready, format!("PipeWire capture connect: {error}"));
    }

    {
        let mut state = state.lock();
        state.actual_rate = rate;
        state.actual_channels = channels;
        state.actual_frames = frames;
        state.installed = true;
    }
    log::info!(
        "[PipeWireCapture] Capturing system audio from sink node {sink_id}: {rate}Hz, {channels}ch"
    );
    let _ = ready.send(Ok(()));

    let mainloop_quit = mainloop.clone();
    let _quit_receiver = quit_rx.attach(mainloop.loop_(), move |_command| {
        mainloop_quit.quit();
    });
    mainloop.run();
}

impl AudioDriver for PipeWireCaptureDriver {
    fn initialize(&mut self) -> Result<(), DriverError> {
        if self.state.lock().initialized {
            return Ok(());
        }
        let (rate, channels, frames) = {
            let state = self.state.lock();
            (
                if state.wanted_rate == 0 {
                    48_000
                } else {
                    state.wanted_rate
                },
                if state.wanted_channels == 0 {
                    2
                } else {
                    state.wanted_channels
                },
                state.wanted_frames,
            )
        };
        self.refresh_capacity(frames, channels);
        self.stream_failed.store(false, Ordering::Release);

        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<Result<(), String>>(1);
        let (quit_tx, quit_rx) = pipewire::channel::channel::<ThreadCommand>();
        let explicit_device = self.capture_device.clone().or_else(|| {
            std::env::var(CAPTURE_DEVICE_ENV)
                .ok()
                .filter(|name| !name.trim().is_empty())
        });
        let thread_state = Arc::clone(&self.state);
        let thread_queue = Arc::clone(&self.queue);
        let thread_capacity = Arc::clone(&self.queue_capacity_samples);
        let thread_drops = Arc::clone(&self.overflow_drops);
        let thread_failed = Arc::clone(&self.stream_failed);
        let join = std::thread::Builder::new()
            .name("sotf-pipewire-capture".to_string())
            .spawn(move || {
                run_capture_thread(
                    rate,
                    channels,
                    frames,
                    explicit_device,
                    thread_state,
                    thread_queue,
                    thread_capacity,
                    thread_drops,
                    thread_failed,
                    ready_tx,
                    quit_rx,
                );
            })
            .map_err(|e| {
                DriverError::not_available(format!("pipewire capture thread spawn: {e}"))
            })?;

        match ready_rx.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok(())) => {
                self.running = Some(Running {
                    join: Some(join),
                    quit: quit_tx,
                });
                self.state.lock().initialized = true;
                Ok(())
            }
            Ok(Err(message)) => {
                let _ = join.join();
                log::warn!("[PipeWireCapture] Capture inactive: {message}");
                self.state.lock().initialized = true;
                Ok(())
            }
            Err(_) => {
                let _ = quit_tx.send(ThreadCommand::Quit);
                let _ = join.join();
                log::warn!("[PipeWireCapture] Capture inactive: stream not ready within 10s");
                self.state.lock().initialized = true;
                Ok(())
            }
        }
    }

    fn shutdown(&mut self) {
        self.stop_thread();
        let mut state = self.state.lock();
        state.initialized = false;
        state.installed = false;
        self.queue.clear();
    }

    fn status(&self) -> DriverStatus {
        let state = self.state.lock();
        let healthy = state.installed && !self.stream_failed.load(Ordering::Acquire);
        let capture_active = healthy && state.engine_ready && self.running.is_some();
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
        Some(CaptureSource::new(PwCaptureReader {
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
        let changed = {
            let mut state = self.state.lock();
            let mut changed = false;
            if config.sample_rate != 0 && config.sample_rate != state.wanted_rate {
                state.wanted_rate = config.sample_rate;
                changed = true;
            }
            if config.channel_count != 0 && config.channel_count != state.wanted_channels {
                state.wanted_channels = config.channel_count;
                changed = true;
            }
            if config.buffer_frames != 0 {
                state.wanted_frames = config.buffer_frames;
                self.refresh_capacity(state.wanted_frames, state.actual_channels.max(1));
            }
            changed
        };
        if changed && self.running.is_some() {
            // Reconnect synchronously so actual_channels/actual_rate reflect
            // the new geometry before AudioDaemon::start_pipeline_plan checks
            // CaptureSource::configuration().
            self.stop_thread();
            {
                let mut state = self.state.lock();
                state.initialized = false;
                state.installed = false;
            }
            if let Err(error) = self.initialize() {
                self.state.lock().initialized = true;
                self.stream_failed.store(true, Ordering::Release);
                return ConfigResult::Error(error);
            }
            let state = self.state.lock();
            if self.running.is_none() || !state.installed {
                self.stream_failed.store(true, Ordering::Release);
                return ConfigResult::Error(DriverError::not_available(
                    "pipewire capture reconnect failed",
                ));
            }
            if state.actual_rate != config.sample_rate_or(state.actual_rate)
                || state.actual_channels != config.channel_count_or(state.actual_channels)
            {
                return ConfigResult::negotiated(
                    state.actual_rate,
                    state.actual_frames,
                    state.actual_channels,
                );
            }
        }
        ConfigResult::Accepted
    }

    fn poll_config_change(&mut self) -> Option<DriverConfig> {
        let now = Instant::now();
        let needs_reconnect = self.state.lock().initialized
            && (self.running.is_none() || self.stream_failed.load(Ordering::Acquire));
        if needs_reconnect && now >= self.next_reconnect {
            self.next_reconnect = now + RECONNECT_INTERVAL;
            self.stop_thread();
            {
                let mut state = self.state.lock();
                state.initialized = false;
                state.installed = false;
            }
            if let Err(error) = self.initialize() {
                self.state.lock().initialized = true;
                log::warn!("[PipeWireCapture] Reconnect pending: {error}");
            }
            if self.running.is_some() && !self.stream_failed.load(Ordering::Acquire) {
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

impl Drop for PipeWireCaptureDriver {
    fn drop(&mut self) {
        self.stop_thread();
    }
}

#[cfg(test)]
mod tests;
