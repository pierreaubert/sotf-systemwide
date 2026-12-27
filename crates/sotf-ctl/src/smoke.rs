//! Native post-install smoke check for `sotf-daemon`.
//!
//! Mirrors `scripts/lib/daemon_smoke.py` in pure compiled Rust so macOS `.pkg`
//! postinstall (and Linux/Windows installers) require zero Python runtime or
//! Xcode Command Line Tools on end-user machines.

use crate::transport::{DEFAULT_TIMEOUT, endpoint_exists, send_command};
use serde_json::Value;
use std::collections::HashSet;
use std::path::Path;
use std::time::{Duration, Instant};

const DEVICE_AVAILABILITY_MARKERS: &[&str] = &[
    "not available",
    "not found",
    "needs playback stream recovery",
    "stream error reported",
    "device id changed",
];

const PING_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SmokeClass {
    Healthy,
    MissingDevice,
    Fault,
    Settling,
}

impl SmokeClass {
    pub fn as_str(&self) -> &'static str {
        match self {
            SmokeClass::Healthy => "healthy",
            SmokeClass::MissingDevice => "missing_device",
            SmokeClass::Fault => "fault",
            SmokeClass::Settling => "settling",
        }
    }
}

pub fn is_device_availability_error(text: Option<&str>) -> bool {
    let Some(text) = text else {
        return false;
    };
    let folded = text.to_ascii_lowercase();
    DEVICE_AVAILABILITY_MARKERS
        .iter()
        .any(|marker| folded.contains(marker))
}

fn status_str<'a>(status: &'a Value, path: &[&str]) -> Option<&'a str> {
    let mut node = status;
    for key in path {
        node = node.get(*key)?;
    }
    node.as_str()
}

pub fn classify(status: &Value, device_names: Option<&HashSet<String>>) -> (SmokeClass, String) {
    let recovery = status.get("pipeline_recovery").filter(|v| v.is_object());
    let applied = status_str(status, &["active_route", "applied_output_device"]);
    if let Some(engine_error) = status_str(status, &["last_error"])
        && !engine_error.is_empty()
    {
        return (
            SmokeClass::Fault,
            format!("engine failure latched: {engine_error}"),
        );
    }
    if recovery.is_none()
        && let Some(incident) = status.get("playback_incident").filter(|v| v.is_object())
        && incident.get("resolution").is_none_or(Value::is_null)
    {
        let kind = incident
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let id = incident
            .get("id")
            .and_then(Value::as_u64)
            .map(|n| n.to_string())
            .unwrap_or_else(|| "?".to_string());
        return (
            SmokeClass::Settling,
            format!("output recovery active ({kind}, incident {id})"),
        );
    }
    if let Some(applied) = applied
        && !applied.is_empty()
        && recovery.is_none()
    {
        return (
            SmokeClass::Healthy,
            format!("playback applied on '{applied}' with no recovery latch"),
        );
    }
    let Some(recovery) = recovery else {
        let state = status
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        return (
            SmokeClass::Settling,
            format!("no applied output yet (state='{state}')"),
        );
    };
    let error = recovery.get("error").and_then(Value::as_str).unwrap_or("");
    let desired = status_str(status, &["active_route", "desired_output_device"])
        .or_else(|| status_str(status, &["selected_device"]));
    if is_device_availability_error(Some(error))
        && let Some(desired) = desired
        && !desired.is_empty()
        && let Some(names) = device_names
        && !names.contains(desired)
    {
        return (
            SmokeClass::MissingDevice,
            format!("desired output '{desired}' is offline: {error}"),
        );
    }
    let kind = if is_device_availability_error(Some(error)) {
        "device-availability"
    } else {
        "terminal"
    };
    (SmokeClass::Fault, format!("{kind} fault latched: {error}"))
}

fn list_device_names(endpoint: &Path) -> Option<HashSet<String>> {
    let response = send_command(
        endpoint,
        &serde_json::json!({"command": "list_devices"}),
        DEFAULT_TIMEOUT,
    )
    .ok()?;
    if response.get("success") != Some(&Value::Bool(true)) {
        return None;
    }
    let devices = response.get("data")?.get("devices")?.as_array()?;
    let names = devices
        .iter()
        .filter_map(|device| {
            device
                .get("name")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .collect();
    Some(names)
}

fn wait_for_ping(endpoint: &Path, attempts: u32) -> Result<(), String> {
    let mut last_error = String::new();
    for _ in 0..attempts {
        match send_command(
            endpoint,
            &serde_json::json!({"command": "ping"}),
            PING_TIMEOUT,
        ) {
            Ok(_) => return Ok(()),
            Err(error) => {
                last_error = error.to_string();
                std::thread::sleep(Duration::from_secs(2));
            }
        }
    }
    Err(format!("daemon did not answer ping: {last_error}"))
}

/// Poll the daemon until healthy playback, confirmed missing-device warning, or fault.
/// Returns process exit code (`0` = install may proceed, `1` = install must fail).
pub fn run_smoke_poll(
    endpoint: &Path,
    budget: Duration,
    interval: Duration,
    confirm_polls: u32,
) -> i32 {
    println!("Daemon control endpoint: {}", endpoint.display());
    if let Err(error) = wait_for_ping(endpoint, 3) {
        println!("SMOKE FAIL: {error}");
        return 1;
    }
    println!("Daemon answered ping; polling playback status...");

    let start = Instant::now();
    let deadline = start + budget;
    let mut last_class: Option<SmokeClass> = None;
    let mut last_detail = String::new();
    let mut consecutive: u32 = 0;
    let mut last_status = Value::Object(Default::default());

    while Instant::now() < deadline {
        let elapsed = start.elapsed().as_secs();
        let total = budget.as_secs();
        match send_command(
            endpoint,
            &serde_json::json!({"command": "status"}),
            DEFAULT_TIMEOUT,
        ) {
            Ok(response) if response.get("success") == Some(&Value::Bool(true)) => {
                last_status = response.get("data").cloned().unwrap_or(Value::Null);
            }
            Ok(response) => {
                println!(
                    "[smoke {elapsed:4}s/{total}s] status query failed ({response}); retrying..."
                );
                consecutive = 0;
                std::thread::sleep(interval);
                continue;
            }
            Err(error) => {
                println!(
                    "[smoke {elapsed:4}s/{total}s] status query failed ({error}); retrying..."
                );
                if !endpoint_exists(endpoint) {
                    println!(
                        "SMOKE FAIL: daemon socket disappeared; the daemon process likely crashed. See the daemon log for details."
                    );
                    return 1;
                }
                consecutive = 0;
                std::thread::sleep(interval);
                continue;
            }
        }

        let device_names = if last_status
            .get("pipeline_recovery")
            .is_some_and(Value::is_object)
        {
            list_device_names(endpoint)
        } else {
            None
        };
        let (class, detail) = classify(&last_status, device_names.as_ref());
        if last_class.as_ref() == Some(&class) && last_detail == detail {
            consecutive += 1;
        } else {
            consecutive = 1;
        }
        last_class = Some(class.clone());
        last_detail = detail.clone();
        println!("[smoke {elapsed:4}s/{total}s] {}: {detail}", class.as_str());

        match class {
            SmokeClass::Healthy => {
                println!("SMOKE PASS: {detail}");
                return 0;
            }
            SmokeClass::MissingDevice if consecutive >= confirm_polls => {
                println!(
                    "SMOKE WARNING: daemon is healthy but the desired output device is offline ({detail}). Install continues; power the device on or select another output in SotF Systemwide."
                );
                return 0;
            }
            SmokeClass::Fault if consecutive >= confirm_polls => {
                println!("SMOKE FAIL: {detail}");
                println!("Last status: {last_status}");
                return 1;
            }
            _ => {}
        }
        std::thread::sleep(interval);
    }

    let final_devices = list_device_names(endpoint);
    let (class, detail) = classify(&last_status, final_devices.as_ref());
    match class {
        SmokeClass::Healthy => {
            println!("SMOKE PASS: {detail}");
            0
        }
        SmokeClass::MissingDevice => {
            println!(
                "SMOKE WARNING: daemon is healthy but the desired output device is offline ({detail}). Install continues; power the device on or select another output in SotF Systemwide."
            );
            0
        }
        _ => {
            println!("SMOKE FAIL: daemon did not reach healthy playback: {detail}");
            println!("Last status: {last_status}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn classify_reports_healthy_applied_output() {
        let status = json!({
            "state": "Playing",
            "active_route": { "applied_output_device": "Built-in Output" }
        });
        let (class, _) = classify(&status, None);
        assert_eq!(class, SmokeClass::Healthy);
    }

    #[test]
    fn classify_distinguishes_missing_offline_device_from_terminal_fault() {
        let status = json!({
            "state": "Stopped",
            "active_route": { "desired_output_device": "USB DAC" },
            "pipeline_recovery": { "error": "Audio device 'USB DAC' not found" }
        });
        let devices: HashSet<String> = ["Built-in Output".to_string()].into_iter().collect();
        let (class, _) = classify(&status, Some(&devices));
        assert_eq!(class, SmokeClass::MissingDevice);

        // If the device IS enumerated, the same error is a real fault.
        let present: HashSet<String> = ["USB DAC".to_string()].into_iter().collect();
        let (class_present, _) = classify(&status, Some(&present));
        assert_eq!(class_present, SmokeClass::Fault);
    }

    #[test]
    fn classify_reports_engine_error_and_active_incident() {
        let fatal = json!({ "last_error": "engine panicked" });
        assert_eq!(classify(&fatal, None).0, SmokeClass::Fault);

        let incident = json!({
            "playback_incident": { "kind": "stream_invalidated", "id": 7, "resolution": null }
        });
        assert_eq!(classify(&incident, None).0, SmokeClass::Settling);
    }
}
