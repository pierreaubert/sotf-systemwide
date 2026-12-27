//! Typed IPC client over `sotf_ctl::transport` for `sotf-tray`.

use serde_json::{Value, json};
use sotf_ctl::transport::{DEFAULT_TIMEOUT, MUTATION_TIMEOUT, send_command, send_shutdown};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct OutputDevice {
    pub name: String,
    pub is_default: bool,
    pub class: String,
    pub channels: Option<u32>,
    pub sample_rate: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CaptureDevice {
    pub name: String,
    pub is_default: bool,
    pub is_selected: bool,
    pub is_virtual_candidate: bool,
    pub class: String,
    pub channels: Option<u32>,
    pub sample_rate: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ActivePlugin {
    pub plugin_type: String,
    pub bypassed: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct OutputProfileSummary {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DaemonOverview {
    pub connected: bool,
    pub error: Option<String>,
    pub state: String,
    pub driver_name: String,
    pub driver_installed: bool,
    pub capture_active: bool,
    pub sample_rate: u32,
    pub channel_count: u32,
    pub buffer_frames: u32,
    pub volume: f32,
    pub current_output_device: Option<String>,
    pub current_capture_device: Option<String>,
    pub output_devices: Vec<OutputDevice>,
    pub capture_devices: Vec<CaptureDevice>,
    pub plugins: Vec<ActivePlugin>,
    pub profiles: Vec<OutputProfileSummary>,
}

impl DaemonOverview {
    pub fn is_playing(&self) -> bool {
        self.state.eq_ignore_ascii_case("playing")
    }

    #[cfg_attr(
        not(any(target_os = "linux", target_os = "windows", test)),
        allow(dead_code)
    )]
    pub fn tray_tooltip(&self) -> String {
        if !self.connected {
            return "SotF Systemwide — Daemon Offline".to_string();
        }
        let dev = self
            .current_output_device
            .as_deref()
            .unwrap_or("Default Output");
        if !self.driver_installed {
            return format!("SotF Systemwide — Capture Setup Needed ({dev})");
        }
        format!(
            "SotF Systemwide — {} ({} Hz, {} ch) → {}",
            self.state, self.sample_rate, self.channel_count, dev
        )
    }
}

#[derive(Debug, Clone)]
pub struct DaemonClient {
    endpoint: PathBuf,
}

impl DaemonClient {
    pub fn new(endpoint: PathBuf) -> Self {
        Self { endpoint }
    }

    #[cfg_attr(not(any(target_os = "linux", target_os = "windows")), allow(dead_code))]
    pub fn endpoint(&self) -> &Path {
        &self.endpoint
    }

    pub fn fetch_overview(&self) -> DaemonOverview {
        let status_resp = match send_command(
            &self.endpoint,
            &json!({"command": "status"}),
            Duration::from_secs(3),
        ) {
            Ok(resp) => resp,
            Err(err) => {
                return DaemonOverview {
                    connected: false,
                    error: Some(err.to_string()),
                    state: "Offline".to_string(),
                    ..DaemonOverview::default()
                };
            }
        };

        if status_resp.get("success") != Some(&Value::Bool(true)) {
            let msg = status_resp
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("daemon returned error")
                .to_string();
            return DaemonOverview {
                connected: false,
                error: Some(msg),
                state: "Error".to_string(),
                ..DaemonOverview::default()
            };
        }

        let mut overview = DaemonOverview {
            connected: true,
            ..DaemonOverview::default()
        };

        if let Some(data) = status_resp.get("data") {
            overview.state = data
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or("Stopped")
                .to_string();
            overview.volume = data
                .get("volume")
                .and_then(Value::as_f64)
                .map(|v| (v as f32).clamp(0.0, 1.0))
                .unwrap_or(1.0);
            overview.current_output_device = data
                .get("output_device")
                .and_then(Value::as_str)
                .or_else(|| data.get("device").and_then(Value::as_str))
                .map(str::to_owned);
            overview.sample_rate = data
                .get("sample_rate")
                .and_then(Value::as_u64)
                .unwrap_or(48_000) as u32;
            overview.channel_count = data
                .get("num_channels")
                .or_else(|| data.get("output_channels"))
                .and_then(Value::as_u64)
                .unwrap_or(2) as u32;
        }

        if let Ok(drv) = send_command(
            &self.endpoint,
            &json!({"command": "driver_status"}),
            DEFAULT_TIMEOUT,
        ) && let Some(data) = drv.get("data")
        {
            overview.driver_name = data
                .get("driver_name")
                .and_then(Value::as_str)
                .unwrap_or("Unknown")
                .to_string();
            overview.driver_installed = data
                .get("driver_installed")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            overview.capture_active = data
                .get("capture_active")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if let Some(sr) = data.get("sample_rate").and_then(Value::as_u64)
                && sr > 0
            {
                overview.sample_rate = sr as u32;
            }
            if let Some(ch) = data.get("channel_count").and_then(Value::as_u64)
                && ch > 0
            {
                overview.channel_count = ch as u32;
            }
            if let Some(bf) = data.get("buffer_frames").and_then(Value::as_u64) {
                overview.buffer_frames = bf as u32;
            }
        }

        if let Ok(devs) = send_command(
            &self.endpoint,
            &json!({"command": "list_devices"}),
            DEFAULT_TIMEOUT,
        ) && let Some(arr) = devs
            .get("data")
            .and_then(|d| d.get("devices"))
            .and_then(Value::as_array)
        {
            overview.output_devices = arr
                .iter()
                .filter_map(|item| {
                    let name = item.get("name")?.as_str()?.to_string();
                    Some(OutputDevice {
                        name,
                        is_default: item
                            .get("is_default")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                        class: item
                            .get("class")
                            .and_then(Value::as_str)
                            .unwrap_or("physical")
                            .to_string(),
                        channels: item
                            .get("channels")
                            .and_then(Value::as_u64)
                            .map(|c| c as u32),
                        sample_rate: item
                            .get("sample_rate")
                            .and_then(Value::as_u64)
                            .map(|r| r as u32),
                    })
                })
                .collect();
        }

        if let Ok(caps) = send_command(
            &self.endpoint,
            &json!({"command": "list_capture_devices"}),
            DEFAULT_TIMEOUT,
        ) && let Some(data) = caps.get("data")
        {
            overview.current_capture_device = data
                .get("current_capture_device")
                .and_then(Value::as_str)
                .map(str::to_owned);
            if let Some(arr) = data.get("devices").and_then(Value::as_array) {
                overview.capture_devices = arr
                    .iter()
                    .filter_map(|item| {
                        let name = item.get("name")?.as_str()?.to_string();
                        Some(CaptureDevice {
                            name,
                            is_default: item
                                .get("is_default")
                                .and_then(Value::as_bool)
                                .unwrap_or(false),
                            is_selected: item
                                .get("is_selected")
                                .and_then(Value::as_bool)
                                .unwrap_or(false),
                            is_virtual_candidate: item
                                .get("is_virtual_candidate")
                                .and_then(Value::as_bool)
                                .unwrap_or(false),
                            class: item
                                .get("class")
                                .and_then(Value::as_str)
                                .unwrap_or("physical")
                                .to_string(),
                            channels: item
                                .get("channels")
                                .and_then(Value::as_u64)
                                .map(|c| c as u32),
                            sample_rate: item
                                .get("sample_rate")
                                .and_then(Value::as_u64)
                                .map(|r| r as u32),
                        })
                    })
                    .collect();
            }
        }

        if let Ok(plugs) = send_command(
            &self.endpoint,
            &json!({"command": "get_plugins"}),
            DEFAULT_TIMEOUT,
        ) && let Some(arr) = plugs
            .get("data")
            .and_then(|d| d.get("plugins"))
            .and_then(Value::as_array)
        {
            overview.plugins = arr
                .iter()
                .filter_map(|item| {
                    let plugin_type = item
                        .get("plugin_type")
                        .or_else(|| item.get("type"))
                        .and_then(Value::as_str)?
                        .to_string();
                    let bypassed = item
                        .get("bypassed")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    Some(ActivePlugin {
                        plugin_type,
                        bypassed,
                    })
                })
                .collect();
        }

        if let Ok(profs) = send_command(
            &self.endpoint,
            &json!({"command": "get_output_profiles"}),
            DEFAULT_TIMEOUT,
        ) && let Some(arr) = profs
            .get("data")
            .and_then(|d| d.get("profiles"))
            .and_then(Value::as_array)
        {
            overview.profiles = arr
                .iter()
                .filter_map(|item| {
                    let id = item.get("id")?.as_str()?.to_string();
                    let name = item
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or(&id)
                        .to_string();
                    Some(OutputProfileSummary { id, name })
                })
                .collect();
        }

        overview
    }

    pub fn play(&self) -> Result<(), String> {
        self.exec(&json!({"command": "play"}), MUTATION_TIMEOUT)
    }

    pub fn pause(&self) -> Result<(), String> {
        self.exec(&json!({"command": "pause"}), MUTATION_TIMEOUT)
    }

    pub fn stop(&self) -> Result<(), String> {
        self.exec(&json!({"command": "stop"}), MUTATION_TIMEOUT)
    }

    pub fn set_volume(&self, volume: f32) -> Result<(), String> {
        let clamped = volume.clamp(0.0, 1.0);
        self.exec(
            &json!({"command": "set_volume", "volume": clamped}),
            DEFAULT_TIMEOUT,
        )
    }

    pub fn set_output_device(&self, device: &str) -> Result<(), String> {
        self.exec(
            &json!({"command": "set_device", "device": device}),
            MUTATION_TIMEOUT,
        )
    }

    pub fn set_capture_device(&self, device: Option<&str>) -> Result<(), String> {
        self.exec(
            &json!({"command": "set_capture_device", "device": device}),
            MUTATION_TIMEOUT,
        )
    }

    pub fn set_output_route(&self, device: &str, profile_id: &str) -> Result<(), String> {
        self.exec(
            &json!({
                "command": "set_output_route",
                "output_device": device,
                "profile_id": profile_id,
            }),
            MUTATION_TIMEOUT,
        )
    }

    #[allow(dead_code)]
    pub fn shutdown_daemon(&self) -> Result<(), String> {
        send_shutdown(&self.endpoint, Duration::from_secs(5)).map_err(|e| e.to_string())
    }

    fn exec(&self, payload: &Value, timeout: Duration) -> Result<(), String> {
        let resp = send_command(&self.endpoint, payload, timeout).map_err(|e| e.to_string())?;
        if resp.get("success") == Some(&Value::Bool(true)) {
            Ok(())
        } else {
            Err(resp
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("daemon rejected command")
                .to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tooltip_reflects_connection_and_setup_states() {
        let offline = DaemonOverview::default();
        assert!(offline.tray_tooltip().contains("Offline"));

        let needs_setup = DaemonOverview {
            connected: true,
            driver_installed: false,
            current_output_device: Some("Speakers".to_string()),
            ..DaemonOverview::default()
        };
        assert!(needs_setup.tray_tooltip().contains("Setup Needed"));

        let running = DaemonOverview {
            connected: true,
            driver_installed: true,
            state: "Playing".to_string(),
            sample_rate: 48_000,
            channel_count: 2,
            current_output_device: Some("DAC".to_string()),
            ..DaemonOverview::default()
        };
        assert_eq!(
            running.tray_tooltip(),
            "SotF Systemwide — Playing (48000 Hz, 2 ch) → DAC"
        );
    }
}
