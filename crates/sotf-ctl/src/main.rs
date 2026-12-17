//! `sotf-ctl` — Cross-platform command-line control tool for `sotf-daemon`.

use serde_json::{Value, json};
use sotf_ctl::smoke::run_smoke_poll;
use sotf_ctl::transport::{
    DEFAULT_TIMEOUT, MUTATION_TIMEOUT, default_endpoint, send_command, send_raw_line, send_shutdown,
};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

fn print_usage() {
    eprintln!(
        "\
sotf-ctl — Control and inspect sotf-daemon (macOS / Linux / Windows)

Usage:
  sotf-ctl [--socket <path>] [--json] <command> [args...]

Commands:
  ping                          Check daemon responsiveness
  status                        Print daemon status
  snapshot                      Print coherent desired/applied/observed snapshot
  devices                       List available physical output devices
  set-device <name>             Select the active physical output device
  capture-devices               List available input/capture devices (Linux/Windows)
  set-capture-device <name|--clear>
                                Select or clear the persisted systemwide capture device
  set-route <device> [profile]  Switch output route (and optional profile ID)
  volume <0.0..=1.0>            Set master output volume scalar
  play | pause | stop           Control playback state
  plugins                       List active plugins
  load-artifact <path>          Load a RoomEQ or plugin graph/rack JSON file
  profiles                      List per-output DSP profiles
  encryption [status|on|off|rotate]
                                Inspect or manage macOS HAL transport encryption
  smoke [--budget 90] [--interval 5] [--confirm 3]
                                Post-install health poll (exit 0 healthy/offline, 1 fault)
  shutdown                      Request graceful daemon shutdown
  raw '<json>'                  Send a raw JSON command line
"
    );
}

fn format_response(value: &Value, raw_json: bool) {
    if raw_json {
        println!(
            "{}",
            serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
        );
        return;
    }
    let ok = value
        .get("success")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !ok {
        let error = value
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("unknown daemon error");
        eprintln!("Error: {error}");
        return;
    }
    if let Some(data) = value.get("data") {
        println!(
            "{}",
            serde_json::to_string_pretty(data).unwrap_or_else(|_| data.to_string())
        );
    } else {
        println!("OK");
    }
}

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1).peekable();
    let mut endpoint: Option<PathBuf> = None;
    let mut raw_json = false;

    while let Some(arg) = args.peek().map(String::as_str) {
        match arg {
            "--socket" | "-s" => {
                args.next();
                match args.next() {
                    Some(path) if !path.is_empty() => endpoint = Some(PathBuf::from(path)),
                    _ => {
                        eprintln!("Error: --socket requires a path");
                        return ExitCode::from(2);
                    }
                }
            }
            "--json" => {
                args.next();
                raw_json = true;
            }
            "-h" | "--help" => {
                print_usage();
                return ExitCode::SUCCESS;
            }
            _ => break,
        }
    }

    let Some(cmd) = args.next() else {
        print_usage();
        return ExitCode::from(2);
    };
    let endpoint = endpoint.unwrap_or_else(default_endpoint);
    let rest: Vec<String> = args.collect();

    if cmd == "smoke" {
        let mut budget_secs = 90.0_f64;
        let mut interval_secs = 5.0_f64;
        let mut confirm_polls = 3_u32;
        let mut positional_socket: Option<PathBuf> = None;
        let mut idx = 0;
        while idx < rest.len() {
            match rest[idx].as_str() {
                "--budget" if idx + 1 < rest.len() => {
                    budget_secs = rest[idx + 1].parse().unwrap_or(90.0);
                    idx += 2;
                }
                "--interval" if idx + 1 < rest.len() => {
                    interval_secs = rest[idx + 1].parse().unwrap_or(5.0);
                    idx += 2;
                }
                "--confirm" if idx + 1 < rest.len() => {
                    confirm_polls = rest[idx + 1].parse().unwrap_or(3);
                    idx += 2;
                }
                other if !other.starts_with('-') && positional_socket.is_none() => {
                    positional_socket = Some(PathBuf::from(other));
                    idx += 1;
                }
                other => {
                    eprintln!("Unknown smoke option: {other}");
                    return ExitCode::from(2);
                }
            }
        }
        let target = positional_socket.unwrap_or(endpoint);
        let code = run_smoke_poll(
            &target,
            Duration::from_secs_f64(budget_secs.max(1.0)),
            Duration::from_secs_f64(interval_secs.max(0.1)),
            confirm_polls.max(1),
        );
        return ExitCode::from(code as u8);
    }

    if cmd == "shutdown" {
        return match send_shutdown(&endpoint, Duration::from_secs(5)) {
            Ok(()) => {
                if !raw_json {
                    println!("Shutdown requested");
                }
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("Error: {error}");
                ExitCode::FAILURE
            }
        };
    }

    if cmd == "raw" {
        let Some(line) = rest.first() else {
            eprintln!("Usage: sotf-ctl raw '<json>'");
            return ExitCode::from(2);
        };
        return match send_raw_line(&endpoint, line, MUTATION_TIMEOUT) {
            Ok(resp) => {
                format_response(&resp, true);
                if resp.get("success") == Some(&Value::Bool(true)) {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::FAILURE
                }
            }
            Err(error) => {
                eprintln!("Error: {error}");
                ExitCode::FAILURE
            }
        };
    }

    let (payload, timeout) = match cmd.as_str() {
        "ping" => (json!({"command": "ping"}), Duration::from_secs(5)),
        "status" => (json!({"command": "status"}), DEFAULT_TIMEOUT),
        "snapshot" => (json!({"command": "get_snapshot"}), DEFAULT_TIMEOUT),
        "devices" => (json!({"command": "list_devices"}), DEFAULT_TIMEOUT),
        "set-device" => {
            let Some(device) = rest.first() else {
                eprintln!("Usage: sotf-ctl set-device <device-name>");
                return ExitCode::from(2);
            };
            (
                json!({"command": "set_device", "device": device}),
                MUTATION_TIMEOUT,
            )
        }
        "capture-devices" => (json!({"command": "list_capture_devices"}), DEFAULT_TIMEOUT),
        "set-capture-device" => {
            let Some(arg) = rest.first() else {
                eprintln!("Usage: sotf-ctl set-capture-device <device-name|--clear>");
                return ExitCode::from(2);
            };
            let device = if arg == "--clear" {
                Value::Null
            } else {
                Value::String(arg.clone())
            };
            (
                json!({"command": "set_capture_device", "device": device}),
                MUTATION_TIMEOUT,
            )
        }
        "set-route" => {
            let Some(device) = rest.first() else {
                eprintln!("Usage: sotf-ctl set-route <device-name> [profile-id]");
                return ExitCode::from(2);
            };
            let mut obj = json!({"command": "set_output_route", "output_device": device});
            if let Some(profile) = rest.get(1) {
                obj["profile_id"] = Value::String(profile.clone());
            }
            (obj, MUTATION_TIMEOUT)
        }
        "volume" => {
            let Some(raw) = rest.first() else {
                eprintln!("Usage: sotf-ctl volume <0.0..=1.0>");
                return ExitCode::from(2);
            };
            let Ok(volume) = raw.parse::<f32>() else {
                eprintln!("Error: invalid volume scalar '{raw}'");
                return ExitCode::from(2);
            };
            (
                json!({"command": "set_volume", "volume": volume}),
                DEFAULT_TIMEOUT,
            )
        }
        "play" => (json!({"command": "play"}), MUTATION_TIMEOUT),
        "pause" => (json!({"command": "pause"}), MUTATION_TIMEOUT),
        "stop" => (json!({"command": "stop"}), MUTATION_TIMEOUT),
        "plugins" => (json!({"command": "get_plugins"}), DEFAULT_TIMEOUT),
        "load-artifact" => {
            let Some(path) = rest.first() else {
                eprintln!("Usage: sotf-ctl load-artifact <absolute-path>");
                return ExitCode::from(2);
            };
            (
                json!({"command": "load_plugin_artifact_path", "path": path}),
                MUTATION_TIMEOUT,
            )
        }
        "profiles" => (json!({"command": "get_output_profiles"}), DEFAULT_TIMEOUT),
        "encryption" => match rest.first().map(String::as_str).unwrap_or("status") {
            "status" => (json!({"command": "encryption_status"}), DEFAULT_TIMEOUT),
            "on" => (
                json!({"command": "set_encryption", "enabled": true}),
                MUTATION_TIMEOUT,
            ),
            "off" => (
                json!({"command": "set_encryption", "enabled": false}),
                MUTATION_TIMEOUT,
            ),
            "rotate" => (json!({"command": "rotate_encryption_key"}), MUTATION_TIMEOUT),
            other => {
                eprintln!("Unknown encryption action '{other}' (expected status|on|off|rotate)");
                return ExitCode::from(2);
            }
        },
        other => {
            eprintln!("Unknown command: {other}");
            print_usage();
            return ExitCode::from(2);
        }
    };

    match send_command(&endpoint, &payload, timeout) {
        Ok(resp) => {
            format_response(&resp, raw_json);
            if resp.get("success") == Some(&Value::Bool(true)) {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(error) => {
            eprintln!("Error: {error}");
            ExitCode::FAILURE
        }
    }
}
