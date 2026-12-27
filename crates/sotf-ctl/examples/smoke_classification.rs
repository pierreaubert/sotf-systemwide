//! Classify synthetic daemon status payloads with `sotf_ctl::smoke`.
//!
//! Demonstrates the healthy, missing-device, fault, and settling classes
//! from in-memory JSON only. No daemon connection is made.

use serde_json::json;
use sotf_ctl::smoke::{SmokeClass, classify};
use std::collections::HashSet;

fn main() {
    let healthy = json!({
        "state": "Playing",
        "active_route": { "applied_output_device": "Built-in Output" }
    });
    let (class, detail) = classify(&healthy, None);
    assert_eq!(class, SmokeClass::Healthy);
    println!("{}: {detail}", class.as_str());

    let missing = json!({
        "state": "Stopped",
        "active_route": { "desired_output_device": "USB DAC" },
        "pipeline_recovery": { "error": "Audio device 'USB DAC' not found" }
    });
    let present: HashSet<String> = ["Built-in Output".to_string()].into_iter().collect();
    let (class, detail) = classify(&missing, Some(&present));
    assert_eq!(class, SmokeClass::MissingDevice);
    println!("{}: {detail}", class.as_str());

    let incident = json!({
        "playback_incident": { "kind": "stream_invalidated", "id": 7, "resolution": null }
    });
    let (class, detail) = classify(&incident, None);
    assert_eq!(class, SmokeClass::Settling);
    println!("{}: {detail}", class.as_str());

    let fatal = json!({ "last_error": "engine panicked" });
    let (class, detail) = classify(&fatal, None);
    assert_eq!(class, SmokeClass::Fault);
    println!("{}: {detail}", class.as_str());
}
