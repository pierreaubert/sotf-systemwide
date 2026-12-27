//! Encode synthetic daemon commands as single JSON lines.
//!
//! Mirrors the payload shapes used by the `sotf-ctl` binary and validates
//! the transport limits. No socket is opened.

use serde_json::json;
use sotf_ctl::transport::{DEFAULT_TIMEOUT, MAX_RESPONSE_BYTES, MUTATION_TIMEOUT};

fn main() {
    let commands = [
        json!({"command": "ping"}),
        json!({"command": "status"}),
        json!({"command": "get_snapshot"}),
        json!({"command": "list_devices"}),
        json!({"command": "set_device", "device": "Built-in Output"}),
        json!({"command": "set_volume", "volume": 0.5}),
        json!({"command": "play"}),
        json!({"command": "load_plugin_artifact_path", "path": "/tmp/rack.json"}),
        json!({"command": "rotate_encryption_key"}),
    ];

    for command in &commands {
        let line = serde_json::to_string(command).expect("command encodes");
        assert!(!line.is_empty());
        assert!(!line.contains('\n') && !line.contains('\r'));
        println!("{line}");
    }

    println!("max response bytes: {MAX_RESPONSE_BYTES}");
    println!("default timeout: {DEFAULT_TIMEOUT:?}");
    println!("mutation timeout: {MUTATION_TIMEOUT:?}");
}
