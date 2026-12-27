//! Platform Audio Driver Manager
//!
//! Manages the lifecycle of the platform-specific audio capture driver.
//! On macOS with the `hal` feature, uses the CoreAudio HAL driver. On Linux
//! and Windows, uses the `cpal`-backed capture driver (PipeWire monitor /
//! WASAPI capture). Falls back to NullDriver when no driver is available.

#[cfg(target_os = "linux")]
use crate::cpal_capture::CaptureSelection;
use crate::cpal_capture::CpalCaptureDriver;
use driver_common::{AudioDriver, ConfigResult, DriverConfig, DriverError, DriverStatus};
use sotf_audio::SinkType;

const DRIVER_OVERRIDE_ENV: &str = "SOTF_SYSTEMWIDE_DRIVER";

/// Driver Manager - handles platform driver lifecycle
pub struct DriverManager {
    driver: Box<dyn AudioDriver>,
    engine_ready: bool,
    lab_backend: bool,
    #[cfg(test)]
    test_lab_output: bool,
    #[cfg(test)]
    test_output_sink: Option<SinkType>,
}

impl DriverManager {
    /// Create a new driver manager with the appropriate platform driver.
    pub fn new() -> Self {
        let choice = std::env::var(DRIVER_OVERRIDE_ENV).ok();
        let lab_backend = choice.as_deref().is_some_and(|choice| {
            matches!(choice.trim().to_ascii_lowercase().as_str(), "fake" | "lab")
        });
        Self {
            driver: create_platform_driver_for_choice(choice.as_deref()),
            engine_ready: false,
            lab_backend,
            #[cfg(test)]
            test_lab_output: false,
            #[cfg(test)]
            test_output_sink: None,
        }
    }

    #[cfg(test)]
    pub fn from_driver(driver: Box<dyn AudioDriver>) -> Self {
        Self {
            driver,
            engine_ready: false,
            lab_backend: false,
            test_lab_output: false,
            test_output_sink: None,
        }
    }

    #[cfg(test)]
    pub fn from_driver_with_lab_output(driver: Box<dyn AudioDriver>) -> Self {
        let mut manager = Self::from_driver(driver);
        manager.test_lab_output = true;
        manager
    }

    pub fn is_lab_backend(&self) -> bool {
        self.lab_backend
    }

    #[cfg(test)]
    pub fn set_test_output(&mut self, output: sotf_audio::lab_pcm::TestOutput) {
        self.test_output_sink = Some(SinkType::TestOutput(output));
    }

    pub fn output_sink_type(&self) -> SinkType {
        #[cfg(test)]
        if let Some(sink) = &self.test_output_sink {
            return sink.clone();
        }
        #[cfg(test)]
        if self.test_lab_output {
            return SinkType::LabNull;
        }
        if self.lab_backend {
            SinkType::LabNull
        } else {
            SinkType::Cpal
        }
    }

    /// Initialize the driver and verify connectivity.
    pub fn initialize(&mut self) -> Result<(), DriverError> {
        self.driver.initialize()
    }

    /// Shut down the driver.
    pub fn shutdown(&mut self) {
        if self.engine_ready {
            self.driver.set_engine_ready(false);
            self.engine_ready = false;
        }
        self.driver.shutdown();
    }

    /// Get current driver status.
    pub fn status(&self) -> DriverStatus {
        self.driver.status()
    }

    /// Share sample transport with the engine without moving device ownership.
    pub fn capture_source(&self) -> Option<driver_common::CaptureSource> {
        self.driver.capture_source()
    }

    /// Get a mutable reference to the underlying driver.
    #[allow(dead_code)]
    pub fn driver_mut(&mut self) -> &mut dyn AudioDriver {
        &mut *self.driver
    }

    /// Get an immutable reference to the underlying driver.
    #[allow(dead_code)]
    pub fn driver(&self) -> &dyn AudioDriver {
        &*self.driver
    }

    /// Set engine_ready flag on the driver.
    pub fn set_engine_ready(&mut self, ready: bool) -> bool {
        if self.engine_ready == ready && self.driver.engine_ready_matches(ready) {
            return true;
        }
        match self.driver.set_engine_ready_checked(ready) {
            Ok(()) => {
                self.engine_ready = ready;
                true
            }
            Err(error) => {
                log::warn!("Driver readiness remains pending: {error}");
                false
            }
        }
    }

    pub fn readiness_is_current(&self) -> bool {
        self.engine_ready && self.driver.engine_ready_matches(true)
    }

    /// Poll for driver-initiated config changes.
    /// Poll without losing a cross-process request identity.
    pub fn poll_config_request(&mut self) -> Option<driver_common::DriverConfigRequest> {
        self.driver.poll_config_request()
    }

    /// Recheck an intent after waiting for debounce and the transition guard.
    pub fn config_request_is_current(&mut self, request_id: u64) -> bool {
        self.driver.config_request_is_current(request_id)
    }

    /// Whether a driver-initiated configuration request is currently pending
    /// acknowledgement without consuming it.
    pub fn has_pending_config_request(&self) -> bool {
        self.driver.has_pending_config_request()
    }

    /// Publish the result only if it still belongs to the current request.
    pub fn acknowledge_config_request(
        &mut self,
        request_id: u64,
        actual: DriverConfig,
        result: ConfigResult,
    ) -> bool {
        self.driver
            .acknowledge_config_request(request_id, actual, result)
    }

    /// Resolve a discarded mailbox request without affecting a newer identity.
    pub fn reject_superseded_config_request(&mut self, request_id: u64) {
        if request_id == 0 {
            return;
        }
        let status = self.driver.status();
        self.driver.acknowledge_config_request(
            request_id,
            DriverConfig::new(
                status.sample_rate,
                status.buffer_frames,
                status.channel_count,
            ),
            ConfigResult::error("Superseded by a newer daemon control intent"),
        );
    }

    /// Request a configuration change.
    pub fn request_config(&mut self, config: DriverConfig) -> ConfigResult {
        self.driver.request_config(config)
    }

    /// Current driver-published output volume (scalar, muted, generation),
    /// when the driver exposes an OS-visible volume control.
    pub fn output_volume(&mut self) -> Option<(f32, bool, u32)> {
        self.driver.output_volume()
    }

    /// Publish a daemon-originated volume change to the driver's control.
    /// Returns the new generation when the driver has a volume control.
    pub fn set_output_volume(&mut self, volume: f32, muted: bool) -> Option<u32> {
        self.driver.set_output_volume(volume, muted)
    }

    /// Patch a user control without replacing a concurrent mute/volume edit.
    pub fn patch_output_volume(
        &mut self,
        volume: Option<f32>,
        muted: Option<bool>,
    ) -> Option<(f32, bool, u32)> {
        self.driver.patch_output_volume(volume, muted)
    }

    /// Replace the active capture driver with one targeting `capture_device`
    /// (`None` reverts to the platform default / inactive state).
    pub fn set_capture_device(
        &mut self,
        capture_device: Option<&str>,
    ) -> Result<DriverStatus, DriverError> {
        if self.lab_backend {
            return Err(DriverError::not_available(
                "Lab backend does not support switching physical capture devices",
            ));
        }

        let choice = std::env::var(DRIVER_OVERRIDE_ENV).ok();
        let choice_lc = choice
            .as_deref()
            .map(|value| value.trim().to_ascii_lowercase());
        if matches!(choice_lc.as_deref(), Some("null")) {
            return Err(DriverError::not_available(
                "NullDriver is forced via SOTF_SYSTEMWIDE_DRIVER=null",
            ));
        }

        #[cfg(all(target_os = "macos", feature = "hal"))]
        if !matches!(choice_lc.as_deref(), Some("cpal")) {
            return Err(DriverError::not_available(
                "macOS CoreAudio HAL driver captures system audio directly via the SotF Virtual Audio device",
            ));
        }

        let prev_status = self.driver.status();
        let new_driver = create_platform_driver_with_capture(choice.as_deref(), capture_device);

        self.shutdown();
        self.driver = new_driver;
        if prev_status.sample_rate > 0 || prev_status.channel_count > 0 {
            let _ = self.driver.request_config(DriverConfig::new(
                prev_status.sample_rate,
                prev_status.buffer_frames,
                prev_status.channel_count,
            ));
        }
        self.driver.initialize()?;
        Ok(self.driver.status())
    }
}

/// Create the appropriate platform audio driver.
fn create_platform_driver_for_choice(choice: Option<&str>) -> Box<dyn AudioDriver> {
    let capture_device = crate::configured::configured_capture_device();
    create_platform_driver_with_capture(choice, capture_device.as_deref())
}

fn create_platform_driver_with_capture(
    choice: Option<&str>,
    capture_device: Option<&str>,
) -> Box<dyn AudioDriver> {
    match choice.map(|value| value.trim().to_ascii_lowercase()) {
        Some(choice) if choice == "fake" || choice == "lab" => {
            log::info!("[DriverManager] Using systemwide lab fake driver");
            return Box::new(LabDriver::new());
        }
        Some(choice) if choice == "null" => {
            log::info!(
                "[DriverManager] Forcing NullDriver via {}",
                DRIVER_OVERRIDE_ENV
            );
            return Box::new(driver_common::NullDriver::new());
        }
        Some(choice) if choice == "cpal" => {
            log::info!("[DriverManager] Forcing cpal capture driver via {DRIVER_OVERRIDE_ENV}");
            #[cfg(target_os = "windows")]
            return Box::new(CpalCaptureDriver::with_selection(
                crate::cpal_capture::windows_capture_selection(capture_device),
            ));
            #[cfg(not(target_os = "windows"))]
            {
                let _ = capture_device;
                return Box::new(CpalCaptureDriver::new());
            }
        }
        #[cfg(all(target_os = "linux", target_env = "gnu", feature = "pipewire-io"))]
        Some(choice) if choice == "pipewire" => {
            log::info!(
                "[DriverManager] Forcing native PipeWire capture driver via {DRIVER_OVERRIDE_ENV}"
            );
            return Box::new(
                crate::pipewire_capture::PipeWireCaptureDriver::with_capture_device(
                    capture_device.map(str::to_owned),
                ),
            );
        }
        Some(choice) if !choice.is_empty() => {
            log::warn!(
                "[DriverManager] Ignoring unknown {}={}",
                DRIVER_OVERRIDE_ENV,
                choice
            );
        }
        _ => {}
    }

    #[cfg(all(target_os = "macos", feature = "hal"))]
    {
        let _ = capture_device;
        log::info!("[DriverManager] Creating macOS HAL driver");
        return Box::new(driver_hal::HalDriver::new());
    }

    // Linux: the native PipeWire driver captures the SotF Virtual
    // sink's monitor directly (the only way to tap the system mix;
    // through ALSA the default input is a microphone). On non-PipeWire
    // desktops (e.g. legacy PulseAudio without a PipeWire socket), fall
    // back to the cpal capture selector automatically.
    #[cfg(all(target_os = "linux", target_env = "gnu", feature = "pipewire-io"))]
    {
        if pipewire_socket_available() {
            log::info!("[DriverManager] Creating native PipeWire capture driver");
            return Box::new(
                crate::pipewire_capture::PipeWireCaptureDriver::with_capture_device(
                    capture_device.map(str::to_owned),
                ),
            );
        }
        let selection = resolve_linux_capture_selection(capture_device);
        log::info!(
            "[DriverManager] PipeWire socket not detected; falling back to cpal capture driver (selection: {selection:?})"
        );
        return Box::new(CpalCaptureDriver::with_selection(selection));
    }

    // Linux without the native backend: resolve a system-audio
    // capture endpoint first. The cpal default input on a stock
    // PipeWire desktop is a microphone, and capturing it would feed
    // the room back into the speakers while reporting Playing; the
    // resolver only hands the driver a monitor/virtual source (or an
    // explicitly opted-in microphone).
    #[cfg(all(
        target_os = "linux",
        any(not(target_env = "gnu"), not(feature = "pipewire-io"))
    ))]
    {
        let selection = resolve_linux_capture_selection(capture_device);
        log::info!("[DriverManager] Creating cpal capture driver (selection: {selection:?})");
        return Box::new(CpalCaptureDriver::with_selection(selection));
    }

    // Windows capture through cpal input streams (WASAPI capture).
    // The driver degrades to installed=false when no input
    // device exists, so headless machines keep status-only behavior.
    #[cfg(target_os = "windows")]
    {
        let selection = crate::cpal_capture::windows_capture_selection(capture_device);
        log::info!("[DriverManager] Creating cpal capture driver (selection: {selection:?})");
        return Box::new(CpalCaptureDriver::with_selection(selection));
    }

    #[allow(unreachable_code)]
    {
        let _ = capture_device;
        // NullDriver::initialize() errors with NotAvailable; surface that
        // instead of letting the daemon look like a working capture driver.
        log::warn!(
            "[DriverManager] No platform driver available, using NullDriver: \
             audio capture is unavailable on this platform"
        );
        Box::new(driver_common::NullDriver::new())
    }
}

/// Check whether a PipeWire daemon socket is present in this session.
///
/// Used to choose native PipeWire capture on PipeWire desktops while falling
/// back cleanly to `cpal` on legacy PulseAudio-only desktops.
#[cfg(all(target_os = "linux", target_env = "gnu", feature = "pipewire-io"))]
fn pipewire_socket_available() -> bool {
    if std::env::var_os("PIPEWIRE_REMOTE").is_some_and(|v| !v.is_empty()) {
        return true;
    }
    let runtime_dir = std::env::var_os("PIPEWIRE_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()))
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            let uid = unsafe { libc::geteuid() };
            std::path::PathBuf::from(format!("/run/user/{uid}"))
        });
    runtime_dir.join("pipewire-0").exists()
}

/// Opt-in for capturing a physical microphone as the systemwide
/// source. Off by default because mic -> processing -> speakers is
/// an acoustic feedback path, not a system-audio tap.
#[cfg(target_os = "linux")]
const ALLOW_MIC_CAPTURE_ENV: &str = "SOTF_ALLOW_MIC_CAPTURE";

/// Decide the Linux capture endpoint from enumerated inputs.
/// `candidates` are (display name, stable id, endpoint class).
#[cfg(target_os = "linux")]
fn pick_capture_candidate(
    candidates: &[(String, Option<String>, sotf_audio::devices::DeviceClass)],
    explicit: Option<&str>,
    allow_mic: bool,
) -> CaptureSelection {
    use sotf_audio::devices::DeviceClass;

    if let Some(wanted) = explicit.filter(|name| !name.trim().is_empty()) {
        let needle = wanted.to_ascii_lowercase();
        let found = candidates
            .iter()
            .find(|(name, _, _)| name == wanted)
            .or_else(|| {
                candidates
                    .iter()
                    .find(|(name, _, _)| name.to_ascii_lowercase().contains(&needle))
            })
            .or_else(|| {
                candidates
                    .iter()
                    .find(|(_, id, _)| id.as_deref().is_some_and(|id| id == wanted))
            });
        return match found {
            Some((name, _, DeviceClass::Null)) => CaptureSelection::Inactive(format!(
                "capture device '{name}' is a null/discarder endpoint and cannot                  capture system audio; select a monitor/virtual source instead"
            )),
            Some((name, _, DeviceClass::Physical)) if !allow_mic => {
                CaptureSelection::Inactive(format!(
                    "capture device '{name}' is a physical microphone input;                      systemwide would feed the room back into the speakers.                      Select a monitor/virtual source, or set                      {ALLOW_MIC_CAPTURE_ENV}=1 to use it anyway"
                ))
            }
            Some((name, _, _)) => CaptureSelection::Device(name.clone()),
            // Keep the historical not-found error from the driver.
            None => CaptureSelection::Device(wanted.to_string()),
        };
    }

    let virtuals: Vec<&(String, Option<String>, DeviceClass)> = candidates
        .iter()
        .filter(|(_, _, class)| *class == DeviceClass::Virtual)
        .collect();
    if let Some((name, _, _)) = virtuals
        .iter()
        .find(|(name, _, _)| name.to_ascii_lowercase().contains("sotf"))
        .or_else(|| virtuals.first())
    {
        return CaptureSelection::Device(name.clone());
    }
    if allow_mic {
        return CaptureSelection::Legacy;
    }
    CaptureSelection::Inactive(
        "no system-audio capture source found (no monitor/virtual input).          The installer adds the SotF Virtual PipeWire sink; after installing          it, restart PipeWire (systemctl --user restart pipewire.service)          so its monitor source appears, or set SOTF_CAPTURE_DEVICE to a          monitor source."
            .to_string(),
    )
}

#[cfg(target_os = "linux")]
fn resolve_linux_capture_selection(explicit: Option<&str>) -> CaptureSelection {
    let allow_mic = std::env::var(ALLOW_MIC_CAPTURE_ENV).is_ok_and(|value| value == "1");
    match sotf_audio::devices::list_input_devices() {
        Ok(inputs) => {
            let candidates: Vec<(String, Option<String>, sotf_audio::devices::DeviceClass)> =
                inputs
                    .iter()
                    .map(|device| {
                        (
                            device.name.clone(),
                            device.device_id.clone(),
                            device.device_class(),
                        )
                    })
                    .collect();
            pick_capture_candidate(&candidates, explicit, allow_mic)
        }
        Err(error) => {
            log::warn!("[DriverManager] Capture device enumeration failed: {error}");
            // Enumeration failure must not silently degrade to the
            // default microphone either.
            if allow_mic {
                CaptureSelection::Legacy
            } else {
                CaptureSelection::Inactive(format!("cannot enumerate capture devices: {error}"))
            }
        }
    }
}

#[derive(Debug)]
struct LabDriver {
    status: DriverStatus,
    phase: std::sync::Arc<parking_lot::Mutex<f32>>,
    capture_config: std::sync::Arc<parking_lot::Mutex<DriverConfig>>,
    capture_initialized: std::sync::Arc<std::sync::atomic::AtomicBool>,
    engine_ready: bool,
    idle_marker: Option<std::path::PathBuf>,
}

impl LabDriver {
    fn new() -> Self {
        Self {
            status: DriverStatus::new(
                true,
                true,
                false,
                48_000,
                2,
                512,
                "Systemwide Lab Driver",
                true,
                0,
            ),
            phase: std::sync::Arc::new(parking_lot::Mutex::new(0.0)),
            capture_config: std::sync::Arc::new(parking_lot::Mutex::new(DriverConfig::new(
                48_000, 512, 2,
            ))),
            capture_initialized: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            engine_ready: false,
            idle_marker: std::env::var_os("SOTF_SYSTEMWIDE_RUNTIME_DIR")
                .map(|dir| std::path::PathBuf::from(dir).join("lab-capture-idle")),
        }
    }

    fn capture_active(&self) -> bool {
        self.status.capture_active
            && !self
                .idle_marker
                .as_ref()
                .is_some_and(|marker| marker.exists())
    }
}

#[derive(Debug)]
struct LabCaptureInput {
    phase: std::sync::Arc<parking_lot::Mutex<f32>>,
    config: std::sync::Arc<parking_lot::Mutex<DriverConfig>>,
    initialized: std::sync::Arc<std::sync::atomic::AtomicBool>,
    idle_marker: Option<std::path::PathBuf>,
}

impl driver_common::CaptureInput for LabCaptureInput {
    fn configuration(&self) -> DriverConfig {
        *self.config.lock()
    }

    fn available_frames(&self) -> usize {
        if self.initialized.load(std::sync::atomic::Ordering::Acquire)
            && !self.idle_marker.as_ref().is_some_and(|path| path.exists())
        {
            4096
        } else {
            0
        }
    }

    fn read_frames(&self, buffer: &mut [f32], expected: DriverConfig) -> usize {
        let config = self.config.lock();
        if *config != expected
            || self.available_frames() == 0
            || config.sample_rate == 0
            || config.channel_count == 0
        {
            return 0;
        }
        let channels = config.channel_count as usize;
        let frames = buffer.len() / channels;
        let step = 440.0 / config.sample_rate as f32;
        let mut phase = self.phase.lock();
        for frame in buffer[..frames * channels].chunks_exact_mut(channels) {
            let sample = (*phase * std::f32::consts::TAU).sin() * 0.1;
            *phase = (*phase + step) % 1.0;
            frame.fill(sample);
        }
        frames
    }
}

impl AudioDriver for LabDriver {
    fn initialize(&mut self) -> Result<(), DriverError> {
        self.status.capture_active = true;
        self.capture_initialized
            .store(true, std::sync::atomic::Ordering::Release);
        Ok(())
    }

    fn shutdown(&mut self) {
        self.status.capture_active = false;
        self.capture_initialized
            .store(false, std::sync::atomic::Ordering::Release);
    }

    fn status(&self) -> DriverStatus {
        let mut status = self.status.clone();
        status.capture_active = self.capture_active();
        status
    }

    fn read_audio(&mut self, buffer: &mut [f32]) -> usize {
        if !self.capture_active() || !self.engine_ready || self.status.sample_rate == 0 {
            buffer.fill(0.0);
            return 0;
        }

        let channels = self.status.channel_count.max(1) as usize;
        let sample_rate = self.status.sample_rate as f32;
        let step = 440.0 / sample_rate;
        let mut phase = self.phase.lock();

        let complete_samples = buffer.len() - (buffer.len() % channels);
        for frame in buffer[..complete_samples].chunks_exact_mut(channels) {
            let sample = (*phase * std::f32::consts::TAU).sin() * 0.1;
            *phase = (*phase + step) % 1.0;
            for out in frame {
                *out = sample;
            }
        }

        complete_samples / channels
    }

    fn capture_source(&self) -> Option<driver_common::CaptureSource> {
        Some(driver_common::CaptureSource::new(LabCaptureInput {
            phase: std::sync::Arc::clone(&self.phase),
            config: std::sync::Arc::clone(&self.capture_config),
            initialized: std::sync::Arc::clone(&self.capture_initialized),
            idle_marker: self.idle_marker.clone(),
        }))
    }

    fn available_frames(&self) -> usize {
        if self.capture_active() {
            self.status.buffer_frames as usize
        } else {
            0
        }
    }

    fn sample_rate(&self) -> u32 {
        self.status.sample_rate
    }

    fn channel_count(&self) -> u32 {
        self.status.channel_count
    }

    fn request_config(&mut self, config: DriverConfig) -> ConfigResult {
        if config.sample_rate != 0 {
            self.status.sample_rate = config.sample_rate;
        }
        if config.buffer_frames != 0 {
            self.status.buffer_frames = config.buffer_frames;
        }
        if config.channel_count != 0 {
            self.status.channel_count = config.channel_count;
        }
        *self.capture_config.lock() = DriverConfig::new(
            self.status.sample_rate,
            self.status.buffer_frames,
            self.status.channel_count,
        );
        ConfigResult::Accepted
    }

    fn poll_config_change(&mut self) -> Option<DriverConfig> {
        None
    }

    fn acknowledge_config_change(&mut self, _actual: DriverConfig, _result: ConfigResult) {}

    fn set_engine_ready(&mut self, ready: bool) {
        self.engine_ready = ready;
    }
}

/// Get driver status (convenience function matching old API)
pub fn get_driver_status(manager: &DriverManager) -> DriverStatus {
    manager.status()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    struct CountingDriver {
        ready_calls: Arc<AtomicUsize>,
        ready: bool,
        ready_failures: usize,
        init_failures: usize,
    }

    #[test]
    fn injected_driver_lab_output_is_explicit_and_keeps_driver_identity() {
        let driver = || CountingDriver {
            ready_calls: Arc::new(AtomicUsize::new(0)),
            ready: false,
            ready_failures: 0,
            init_failures: 0,
        };
        let ordinary = DriverManager::from_driver(Box::new(driver()));
        assert_eq!(ordinary.output_sink_type(), SinkType::Cpal);
        assert!(!ordinary.is_lab_backend());

        let isolated = DriverManager::from_driver_with_lab_output(Box::new(driver()));
        assert_eq!(isolated.output_sink_type(), SinkType::LabNull);
        assert!(!isolated.is_lab_backend());
        assert_eq!(isolated.status().driver_name, "counting");
    }

    impl AudioDriver for CountingDriver {
        fn initialize(&mut self) -> Result<(), DriverError> {
            if self.init_failures > 0 {
                self.init_failures -= 1;
                return Err(DriverError::not_available("injected init failure"));
            }
            Ok(())
        }
        fn shutdown(&mut self) {}
        fn status(&self) -> DriverStatus {
            DriverStatus::new(true, true, false, 48_000, 2, 512, "counting", self.ready, 0)
        }
        fn read_audio(&mut self, buffer: &mut [f32]) -> usize {
            buffer.fill(0.0);
            0
        }
        fn available_frames(&self) -> usize {
            0
        }
        fn sample_rate(&self) -> u32 {
            48_000
        }
        fn channel_count(&self) -> u32 {
            2
        }
        fn request_config(&mut self, _config: DriverConfig) -> ConfigResult {
            ConfigResult::Accepted
        }
        fn poll_config_change(&mut self) -> Option<DriverConfig> {
            None
        }
        fn acknowledge_config_change(&mut self, _actual: DriverConfig, _result: ConfigResult) {}
        fn set_engine_ready(&mut self, ready: bool) {
            self.ready_calls.fetch_add(1, Ordering::Relaxed);
            self.ready = ready;
        }
        fn set_engine_ready_checked(&mut self, ready: bool) -> Result<(), DriverError> {
            if ready && self.ready_failures > 0 {
                self.ready_failures -= 1;
                return Err(DriverError::not_available("injected unavailable mapping"));
            }
            self.set_engine_ready(ready);
            Ok(())
        }
        fn engine_ready_matches(&self, ready: bool) -> bool {
            self.ready == ready
        }
    }

    #[test]
    fn set_engine_ready_is_idempotent_and_shutdown_clears_state() {
        let calls = Arc::new(AtomicUsize::new(0));
        let driver = CountingDriver {
            ready_calls: Arc::clone(&calls),
            ready: false,
            ready_failures: 0,
            init_failures: 0,
        };
        let mut manager = DriverManager::from_driver(Box::new(driver));

        manager.set_engine_ready(true);
        manager.set_engine_ready(true);
        manager.set_engine_ready(false);
        manager.set_engine_ready(false);
        assert_eq!(calls.load(Ordering::Relaxed), 2);

        manager.set_engine_ready(true);
        manager.shutdown();
        assert_eq!(calls.load(Ordering::Relaxed), 4);
    }

    #[test]
    fn failed_or_lost_readiness_publication_is_retried() {
        let calls = Arc::new(AtomicUsize::new(0));
        let mut manager = DriverManager::from_driver(Box::new(CountingDriver {
            ready_calls: Arc::clone(&calls),
            ready: false,
            ready_failures: 1,
            init_failures: 0,
        }));
        assert!(!manager.set_engine_ready(true));
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        assert!(manager.set_engine_ready(true));
        assert!(manager.set_engine_ready(true));
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        // An externally replaced mapping may lose a previously cached flag.
        manager.driver_mut().set_engine_ready(false);
        assert!(manager.set_engine_ready(true));
        assert_eq!(calls.load(Ordering::Relaxed), 3);
    }

    // S0 (headless tier): initialization must be repeatable and its
    // failures loud + recoverable. The lab tier repeats this matrix
    // against the real HAL/daemon; this tier pins the manager
    // contract that tier relies on.
    #[test]
    fn repeated_initialize_shutdown_cycles_stay_consistent() {
        let calls = Arc::new(AtomicUsize::new(0));
        let mut manager = DriverManager::from_driver(Box::new(CountingDriver {
            ready_calls: Arc::clone(&calls),
            ready: false,
            ready_failures: 0,
            init_failures: 0,
        }));

        for cycle in 0..50 {
            manager
                .initialize()
                .unwrap_or_else(|e| panic!("initialize cycle {cycle}: {e}"));
            assert!(manager.set_engine_ready(true), "ready cycle {cycle}");
            assert!(manager.status().driver_ready);
            manager.shutdown();
            assert!(!manager.status().driver_ready, "after shutdown {cycle}");
        }
        // Ready on + shutdown off per cycle, no duplicate publishes.
        assert_eq!(calls.load(Ordering::Relaxed), 100);
    }

    #[test]
    fn initialize_failures_are_loud_and_recoverable() {
        let mut manager = DriverManager::from_driver(Box::new(CountingDriver {
            ready_calls: Arc::new(AtomicUsize::new(0)),
            ready: false,
            ready_failures: 0,
            init_failures: 3,
        }));

        for attempt in 0..3 {
            let error = manager
                .initialize()
                .expect_err("injected init failure must surface");
            assert!(
                matches!(error, DriverError::NotAvailable { .. }),
                "attempt {attempt}: {error:?}"
            );
            assert!(!manager.status().driver_ready);
        }
        manager.initialize().expect("init recovers after failures");
        assert!(manager.set_engine_ready(true));
        manager.shutdown();
    }

    #[test]
    fn test_driver_manager_creation() {
        let manager = DriverManager::new();
        let status = manager.status();
        // macOS+hal selects the HAL driver, Linux/Windows select the cpal
        // capture driver; both report platform support. Other configurations
        // fall back to NullDriver.
        #[cfg(any(
            all(target_os = "macos", feature = "hal"),
            target_os = "linux",
            target_os = "windows"
        ))]
        assert!(status.platform_supported);
        #[cfg(not(any(
            all(target_os = "macos", feature = "hal"),
            target_os = "linux",
            target_os = "windows"
        )))]
        assert!(!status.platform_supported);
        let _ = status;
    }

    #[test]
    fn driver_override_can_force_cpal_capture_driver() {
        let driver = create_platform_driver_for_choice(Some("cpal"));
        let status = driver.status();
        assert!(status.platform_supported);
    }

    #[test]
    fn driver_override_can_force_lab_driver_without_installed_hal() {
        let mut driver = create_platform_driver_for_choice(Some("lab"));
        driver.initialize().expect("lab driver initializes");
        driver.set_engine_ready(true);

        let status = driver.status();
        assert_eq!(status.driver_name, "Systemwide Lab Driver");
        assert!(status.platform_supported);
        assert!(status.driver_installed);
        assert!(status.capture_active);

        let mut buffer = vec![0.0; (status.buffer_frames * status.channel_count) as usize];
        let expected_frames = buffer.len() / status.channel_count as usize;
        assert_eq!(driver.available_frames(), status.buffer_frames as usize);
        assert_eq!(driver.read_audio(&mut buffer), expected_frames);
        assert!(buffer.iter().any(|sample| *sample != 0.0));
    }

    #[test]
    fn lab_driver_never_writes_or_reports_a_partial_frame() {
        let mut driver = create_platform_driver_for_choice(Some("lab"));
        driver.initialize().expect("lab driver initializes");
        driver.set_engine_ready(true);

        let mut buffer = vec![f32::NAN; 7];
        assert_eq!(driver.read_audio(&mut buffer), 3);
        assert!(buffer[..6].iter().all(|sample| sample.is_finite()));
        assert!(
            buffer[6].is_nan(),
            "partial-frame tail must remain untouched"
        );
    }

    #[test]
    fn lab_engine_source_produces_audio_before_readiness_and_stops_with_driver() {
        let mut driver = LabDriver::new();
        let source = driver.capture_source().expect("explicit lab source");
        assert_eq!(source.available_frames(), 0);
        driver.initialize().expect("initialize capture");
        let geometry = source.configuration();
        let mut pcm = [f32::NAN; 7];
        assert_eq!(source.read_frames(&mut pcm, geometry), 3);
        assert_eq!(pcm[0], pcm[1]);
        assert_eq!(pcm[2], pcm[3]);
        assert!(pcm[2] > 0.0);
        assert!(pcm[6].is_nan());
        driver.request_config(DriverConfig::new(96_000, 256, 4));
        assert_eq!(source.read_frames(&mut pcm, geometry), 0);
        driver.shutdown();
        assert_eq!(source.available_frames(), 0);
        assert_eq!(source.read_frames(&mut pcm, source.configuration()), 0);
    }

    #[test]
    fn lab_driver_conforms_to_audio_driver_contract() {
        driver_common::test_support::assert_audio_driver_contract(LabDriver::new())
            .expect("LabDriver contract");
    }

    #[test]
    fn driver_override_can_force_null_driver() {
        let mut driver = create_platform_driver_for_choice(Some("null"));
        let status = driver.status();

        assert_eq!(status.driver_name, "None");
        assert!(!status.platform_supported);
        let error = driver
            .initialize()
            .expect_err("forced NullDriver must not report successful initialization");
        assert!(matches!(error, DriverError::NotAvailable { .. }), "{error}");
        let result = driver.request_config(DriverConfig::new(48_000, 512, 2));
        assert!(
            matches!(
                result,
                ConfigResult::Error(DriverError::NotAvailable { .. })
            ),
            "{result:?}"
        );
    }
}

#[cfg(all(test, target_os = "linux"))]
mod capture_pick_tests {
    use super::pick_capture_candidate;
    use crate::cpal_capture::CaptureSelection;
    use sotf_audio::devices::DeviceClass;

    fn candidates() -> Vec<(String, Option<String>, DeviceClass)> {
        vec![
            (
                "USB Audio Front Microphone".to_string(),
                Some("alsa:plughw:CARD=0,DEV=0".to_string()),
                DeviceClass::Physical,
            ),
            (
                "Monitor of USB Audio Speakers".to_string(),
                Some("alsa:pulse".to_string()),
                DeviceClass::Virtual,
            ),
            (
                "SotF Virtual".to_string(),
                Some("alsa:pipewire".to_string()),
                DeviceClass::Virtual,
            ),
        ]
    }

    #[test]
    fn auto_pick_prefers_sotf_virtual_monitor() {
        assert_eq!(
            pick_capture_candidate(&candidates(), None, false),
            CaptureSelection::Device("SotF Virtual".to_string())
        );
    }

    #[test]
    fn auto_pick_without_monitor_is_inactive_not_microphone() {
        let only_mic = &candidates()[..1];
        match pick_capture_candidate(only_mic, None, false) {
            CaptureSelection::Inactive(reason) => {
                assert!(
                    reason.contains("no system-audio capture source"),
                    "{reason}"
                );
            }
            other => panic!("expected Inactive, got {other:?}"),
        }
        assert_eq!(
            pick_capture_candidate(only_mic, None, true),
            CaptureSelection::Legacy
        );
    }

    #[test]
    fn explicit_microphone_requires_opt_in() {
        match pick_capture_candidate(&candidates(), Some("USB Audio Front Microphone"), false) {
            CaptureSelection::Inactive(reason) => {
                assert!(reason.contains("SOTF_ALLOW_MIC_CAPTURE=1"), "{reason}");
            }
            other => panic!("expected Inactive, got {other:?}"),
        }
        assert_eq!(
            pick_capture_candidate(&candidates(), Some("USB Audio Front Microphone"), true),
            CaptureSelection::Device("USB Audio Front Microphone".to_string())
        );
    }

    #[test]
    fn explicit_unknown_device_keeps_driver_not_found_error() {
        assert_eq!(
            pick_capture_candidate(&candidates(), Some("no such thing"), false),
            CaptureSelection::Device("no such thing".to_string())
        );
    }
}
