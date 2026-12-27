//! Command-line argument parsing and IPC request construction for `sotf-ctl`.

use crate::transport::{DEFAULT_TIMEOUT, MUTATION_TIMEOUT};
use serde_json::{Map, Value, json};
use std::path::PathBuf;
use std::time::Duration;

/// Parsed top-level `sotf-ctl` invocation.
#[derive(Debug, PartialEq)]
pub struct ParsedCli {
    pub endpoint: Option<PathBuf>,
    pub raw_json: bool,
    pub action: CliAction,
}

/// Resolved CLI action ready for execution.
#[derive(Debug, PartialEq)]
pub enum CliAction {
    Help,
    Version,
    Smoke {
        budget: Duration,
        interval: Duration,
        confirm_polls: u32,
        positional_socket: Option<PathBuf>,
    },
    Shutdown,
    Raw {
        line: String,
    },
    Command {
        payload: Value,
        timeout: Duration,
    },
}

pub const USAGE: &str = "\
sotf-ctl — Control and configure sotf-daemon (macOS / Linux / Windows)

Usage:
  sotf-ctl [--socket <path>] [--json] <command> [args...]

Global options:
  -s, --socket <path>           Override daemon IPC socket / Windows pipe path
  --json                        Print raw JSON response envelope
  -V, --version                 Print version and exit
  -h, --help                    Show this help message

Inspection:
  ping                          Check daemon responsiveness
  status                        Print daemon status
  snapshot                      Print coherent desired/applied/observed snapshot
  dump-state                    Dump full diagnostic daemon state
  driver-status                 Print audio driver status
  driver-config                 Print current audio driver configuration
  loudness                      Print current loudness readings
  metering                      Print current level metering snapshot

Configuration:
  config                        Show current driver configuration (alias: configure)
  config [--sample-rate <hz>] [--buffer-frames <n>]
         [--in-channels <n>] [--out-channels <n>] [--output-device <name>]
                                Atomically apply daemon configuration transaction
  sample-rate <hz>              Set driver sample rate (Hz)
  buffer-frames <n>             Set driver buffer size (frames)
  channels [--in <n>] [--out <n>]
                                Set pipeline input and/or output channel counts

Audio Routing & Devices:
  devices                       List available physical output devices
  set-device <name>             Select the active physical output device
  capture-devices               List available input/capture devices (Linux/Windows)
  set-capture-device <name|--clear>
                                Select or clear the persisted systemwide capture device
  set-route <device> [profile] [--uid <uid>] [--in-channels <n>] [--out-channels <n>]
                                Atomically switch output route and optional DSP profile

Playback & Volume:
  volume <0.0..=1.0>            Set master output volume scalar
  play | pause | stop           Control playback state

Plugins:
  plugins                       List active plugins
  available-plugins             List available plugin types
  add-plugin <type> [--params '<json>'] [--index <n>]
                                Add a plugin to the active chain
  remove-plugin <index>         Remove plugin at zero-based index
  update-plugin <index> '<json>'
                                Update parameters of plugin at index
  reorder-plugins <i0,i1,...>   Reorder active plugins by index permutation
  plugin-state <index> [--bypass <on|off>] [--in-channels <n>]
                                Update per-plugin bypass or input channel count
  bypass-plugin <index> <on|off>
                                Enable or disable bypass on plugin at index
  load-plugins <json-file> [--in-channels <n>] [--out-channels <n>]
                                Load a plugin list JSON file into the chain
  load-artifact <path>          Load a RoomEQ or plugin graph/rack JSON file

Output Profiles:
  profiles                      List per-output DSP profiles
  profile set <json-file>       Create or update an output profile from JSON file
  profile delete <profile-id>   Delete an output profile
  profile assign <device> <profile-id> [--uid <uid>]
                                Bind an output profile to a device

Security & Lifecycle:
  encryption [status|on|off|rotate]
                                Inspect or manage macOS HAL transport encryption
  smoke [--budget 90] [--interval 5] [--confirm 3] [socket]
                                Post-install health poll (exit 0 healthy/offline, 1 fault)
  shutdown                      Request graceful daemon shutdown
  raw '<json>'                  Send a raw JSON command line
";

/// Parse CLI arguments (excluding argv[0]).
pub fn parse_args<I, S>(iter: I) -> Result<ParsedCli, String>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut args = iter.into_iter().map(Into::into).peekable();
    let mut endpoint: Option<PathBuf> = None;
    let mut raw_json = false;

    while let Some(arg) = args.peek().map(String::as_str) {
        match arg {
            "--socket" | "-s" => {
                args.next();
                match args.next() {
                    Some(path) if !path.is_empty() => endpoint = Some(PathBuf::from(path)),
                    _ => return Err("--socket requires a path".to_string()),
                }
            }
            "--json" => {
                args.next();
                raw_json = true;
            }
            "-V" | "--version" => {
                return Ok(ParsedCli {
                    endpoint,
                    raw_json,
                    action: CliAction::Version,
                });
            }
            "-h" | "--help" => {
                return Ok(ParsedCli {
                    endpoint,
                    raw_json,
                    action: CliAction::Help,
                });
            }
            _ => break,
        }
    }

    let Some(cmd) = args.next() else {
        return Err(String::new());
    };
    let rest: Vec<String> = args.collect();

    if rest.first().map(String::as_str) == Some("--help")
        || rest.first().map(String::as_str) == Some("-h")
    {
        return Ok(ParsedCli {
            endpoint,
            raw_json,
            action: CliAction::Help,
        });
    }

    let action = match cmd.as_str() {
        "smoke" => parse_smoke(&rest)?,
        "shutdown" => CliAction::Shutdown,
        "raw" => {
            let Some(line) = rest.first() else {
                return Err("Usage: sotf-ctl raw '<json>'".to_string());
            };
            CliAction::Raw { line: line.clone() }
        }
        "ping" => CliAction::Command {
            payload: json!({"command": "ping"}),
            timeout: Duration::from_secs(5),
        },
        "status" => CliAction::Command {
            payload: json!({"command": "status"}),
            timeout: DEFAULT_TIMEOUT,
        },
        "snapshot" => CliAction::Command {
            payload: json!({"command": "get_snapshot"}),
            timeout: DEFAULT_TIMEOUT,
        },
        "dump-state" => CliAction::Command {
            payload: json!({"command": "dump_state"}),
            timeout: DEFAULT_TIMEOUT,
        },
        "driver-status" => CliAction::Command {
            payload: json!({"command": "driver_status"}),
            timeout: DEFAULT_TIMEOUT,
        },
        "driver-config" => CliAction::Command {
            payload: json!({"command": "get_driver_config"}),
            timeout: DEFAULT_TIMEOUT,
        },
        "loudness" => CliAction::Command {
            payload: json!({"command": "get_loudness"}),
            timeout: DEFAULT_TIMEOUT,
        },
        "metering" => CliAction::Command {
            payload: json!({"command": "get_metering"}),
            timeout: DEFAULT_TIMEOUT,
        },
        "config" | "configure" => parse_config(&rest)?,
        "sample-rate" => {
            let rate = parse_u32_arg(rest.first(), "Usage: sotf-ctl sample-rate <hz>")?;
            CliAction::Command {
                payload: json!({"command": "set_sample_rate", "rate": rate}),
                timeout: MUTATION_TIMEOUT,
            }
        }
        "buffer-frames" => {
            let frames = parse_u32_arg(rest.first(), "Usage: sotf-ctl buffer-frames <frames>")?;
            CliAction::Command {
                payload: json!({"command": "set_buffer_frames", "frames": frames}),
                timeout: MUTATION_TIMEOUT,
            }
        }
        "channels" => parse_channels(&rest)?,
        "devices" => CliAction::Command {
            payload: json!({"command": "list_devices"}),
            timeout: DEFAULT_TIMEOUT,
        },
        "set-device" => {
            let Some(device) = rest.first() else {
                return Err("Usage: sotf-ctl set-device <device-name>".to_string());
            };
            CliAction::Command {
                payload: json!({"command": "set_device", "device": device}),
                timeout: MUTATION_TIMEOUT,
            }
        }
        "capture-devices" => CliAction::Command {
            payload: json!({"command": "list_capture_devices"}),
            timeout: DEFAULT_TIMEOUT,
        },
        "set-capture-device" => {
            let Some(arg) = rest.first() else {
                return Err("Usage: sotf-ctl set-capture-device <device-name|--clear>".to_string());
            };
            let device = if arg == "--clear" {
                Value::Null
            } else {
                Value::String(arg.clone())
            };
            CliAction::Command {
                payload: json!({"command": "set_capture_device", "device": device}),
                timeout: MUTATION_TIMEOUT,
            }
        }
        "set-route" => parse_set_route(&rest)?,
        "volume" => {
            let Some(raw) = rest.first() else {
                return Err("Usage: sotf-ctl volume <0.0..=1.0>".to_string());
            };
            let volume: f32 = raw
                .parse()
                .map_err(|_| format!("invalid volume scalar '{raw}'"))?;
            CliAction::Command {
                payload: json!({"command": "set_volume", "volume": volume}),
                timeout: DEFAULT_TIMEOUT,
            }
        }
        "play" => CliAction::Command {
            payload: json!({"command": "play"}),
            timeout: MUTATION_TIMEOUT,
        },
        "pause" => CliAction::Command {
            payload: json!({"command": "pause"}),
            timeout: MUTATION_TIMEOUT,
        },
        "stop" => CliAction::Command {
            payload: json!({"command": "stop"}),
            timeout: MUTATION_TIMEOUT,
        },
        "plugins" => CliAction::Command {
            payload: json!({"command": "get_plugins"}),
            timeout: DEFAULT_TIMEOUT,
        },
        "available-plugins" => CliAction::Command {
            payload: json!({"command": "get_available_plugins"}),
            timeout: DEFAULT_TIMEOUT,
        },
        "add-plugin" => parse_add_plugin(&rest)?,
        "remove-plugin" => {
            let index = parse_usize_arg(rest.first(), "Usage: sotf-ctl remove-plugin <index>")?;
            CliAction::Command {
                payload: json!({"command": "remove_plugin", "index": index}),
                timeout: MUTATION_TIMEOUT,
            }
        }
        "update-plugin" => parse_update_plugin(&rest)?,
        "reorder-plugins" => parse_reorder_plugins(&rest)?,
        "plugin-state" => parse_plugin_state(&rest)?,
        "bypass-plugin" => parse_bypass_plugin(&rest)?,
        "load-plugins" => parse_load_plugins(&rest)?,
        "load-artifact" => {
            let Some(path) = rest.first() else {
                return Err("Usage: sotf-ctl load-artifact <absolute-path>".to_string());
            };
            CliAction::Command {
                payload: json!({"command": "load_plugin_artifact_path", "path": path}),
                timeout: MUTATION_TIMEOUT,
            }
        }
        "profiles" => CliAction::Command {
            payload: json!({"command": "get_output_profiles"}),
            timeout: DEFAULT_TIMEOUT,
        },
        "profile" => parse_profile(&rest)?,
        "encryption" => match rest.first().map(String::as_str).unwrap_or("status") {
            "status" => CliAction::Command {
                payload: json!({"command": "encryption_status"}),
                timeout: DEFAULT_TIMEOUT,
            },
            "on" => CliAction::Command {
                payload: json!({"command": "set_encryption", "enabled": true}),
                timeout: MUTATION_TIMEOUT,
            },
            "off" => CliAction::Command {
                payload: json!({"command": "set_encryption", "enabled": false}),
                timeout: MUTATION_TIMEOUT,
            },
            "rotate" => CliAction::Command {
                payload: json!({"command": "rotate_encryption_key"}),
                timeout: MUTATION_TIMEOUT,
            },
            other => {
                return Err(format!(
                    "Unknown encryption action '{other}' (expected status|on|off|rotate)"
                ));
            }
        },
        other => return Err(format!("Unknown command: {other}")),
    };

    Ok(ParsedCli {
        endpoint,
        raw_json,
        action,
    })
}

fn parse_smoke(rest: &[String]) -> Result<CliAction, String> {
    let mut budget_secs = 90.0_f64;
    let mut interval_secs = 5.0_f64;
    let mut confirm_polls = 3_u32;
    let mut positional_socket: Option<PathBuf> = None;
    let mut idx = 0;
    while idx < rest.len() {
        match rest[idx].as_str() {
            "--budget" if idx + 1 < rest.len() => {
                budget_secs = rest[idx + 1]
                    .parse()
                    .map_err(|_| format!("invalid --budget '{}'", rest[idx + 1]))?;
                idx += 2;
            }
            "--interval" if idx + 1 < rest.len() => {
                interval_secs = rest[idx + 1]
                    .parse()
                    .map_err(|_| format!("invalid --interval '{}'", rest[idx + 1]))?;
                idx += 2;
            }
            "--confirm" if idx + 1 < rest.len() => {
                confirm_polls = rest[idx + 1]
                    .parse()
                    .map_err(|_| format!("invalid --confirm '{}'", rest[idx + 1]))?;
                idx += 2;
            }
            other if !other.starts_with('-') && positional_socket.is_none() => {
                positional_socket = Some(PathBuf::from(other));
                idx += 1;
            }
            other => return Err(format!("Unknown smoke option: {other}")),
        }
    }
    Ok(CliAction::Smoke {
        budget: Duration::from_secs_f64(budget_secs.max(1.0)),
        interval: Duration::from_secs_f64(interval_secs.max(0.1)),
        confirm_polls: confirm_polls.max(1),
        positional_socket,
    })
}

fn parse_config(rest: &[String]) -> Result<CliAction, String> {
    if rest.is_empty() {
        return Ok(CliAction::Command {
            payload: json!({"command": "get_driver_config"}),
            timeout: DEFAULT_TIMEOUT,
        });
    }

    let mut obj = Map::new();
    obj.insert(
        "command".into(),
        Value::String("apply_configuration".into()),
    );
    let mut idx = 0;
    while idx < rest.len() {
        match rest[idx].as_str() {
            "--sample-rate" | "--rate" => {
                let val = require_value(rest, idx, "--sample-rate")?;
                let parsed: u32 = val
                    .parse()
                    .map_err(|_| format!("invalid sample rate '{val}'"))?;
                obj.insert("sample_rate".into(), json!(parsed));
                idx += 2;
            }
            "--buffer-frames" | "--buffer" => {
                let val = require_value(rest, idx, "--buffer-frames")?;
                let parsed: u32 = val
                    .parse()
                    .map_err(|_| format!("invalid buffer frames '{val}'"))?;
                obj.insert("buffer_frames".into(), json!(parsed));
                idx += 2;
            }
            "--in-channels" | "--input-channels" => {
                let val = require_value(rest, idx, "--in-channels")?;
                let parsed: usize = val
                    .parse()
                    .map_err(|_| format!("invalid input channels '{val}'"))?;
                obj.insert("input_channels".into(), json!(parsed));
                idx += 2;
            }
            "--out-channels" | "--output-channels" => {
                let val = require_value(rest, idx, "--out-channels")?;
                let parsed: usize = val
                    .parse()
                    .map_err(|_| format!("invalid output channels '{val}'"))?;
                obj.insert("output_channels".into(), json!(parsed));
                idx += 2;
            }
            "--output-device" | "--device" => {
                let val = require_value(rest, idx, "--output-device")?;
                obj.insert("output_device".into(), Value::String(val.to_string()));
                idx += 2;
            }
            other => {
                return Err(format!(
                    "Unknown config option '{other}'. Expected --sample-rate, --buffer-frames, --in-channels, --out-channels, or --output-device"
                ));
            }
        }
    }

    Ok(CliAction::Command {
        payload: Value::Object(obj),
        timeout: MUTATION_TIMEOUT,
    })
}

fn parse_channels(rest: &[String]) -> Result<CliAction, String> {
    if rest.is_empty() {
        return Err("Usage: sotf-ctl channels [--in <n>] [--out <n>]".to_string());
    }
    let mut obj = Map::new();
    obj.insert(
        "command".into(),
        Value::String("set_pipeline_channels".into()),
    );
    let mut idx = 0;
    while idx < rest.len() {
        match rest[idx].as_str() {
            "--in" | "--input" => {
                let val = require_value(rest, idx, "--in")?;
                let parsed: usize = val
                    .parse()
                    .map_err(|_| format!("invalid input channels '{val}'"))?;
                obj.insert("input_channels".into(), json!(parsed));
                idx += 2;
            }
            "--out" | "--output" => {
                let val = require_value(rest, idx, "--out")?;
                let parsed: usize = val
                    .parse()
                    .map_err(|_| format!("invalid output channels '{val}'"))?;
                obj.insert("output_channels".into(), json!(parsed));
                idx += 2;
            }
            other => {
                return Err(format!(
                    "Unknown channels option '{other}' (expected --in <n> and/or --out <n>)"
                ));
            }
        }
    }
    Ok(CliAction::Command {
        payload: Value::Object(obj),
        timeout: MUTATION_TIMEOUT,
    })
}

fn parse_set_route(rest: &[String]) -> Result<CliAction, String> {
    let Some(device) = rest.first() else {
        return Err(
            "Usage: sotf-ctl set-route <device-name> [profile-id] [--uid <uid>] [--in-channels <n>] [--out-channels <n>]"
                .to_string(),
        );
    };
    let mut obj = Map::new();
    obj.insert("command".into(), Value::String("set_output_route".into()));
    obj.insert("output_device".into(), Value::String(device.clone()));

    let mut idx = 1;
    let mut saw_positional_profile = false;
    while idx < rest.len() {
        match rest[idx].as_str() {
            "--uid" => {
                let val = require_value(rest, idx, "--uid")?;
                obj.insert("output_device_uid".into(), Value::String(val.to_string()));
                idx += 2;
            }
            "--profile" => {
                let val = require_value(rest, idx, "--profile")?;
                obj.insert("profile_id".into(), Value::String(val.to_string()));
                saw_positional_profile = true;
                idx += 2;
            }
            "--in-channels" => {
                let val = require_value(rest, idx, "--in-channels")?;
                let parsed: usize = val
                    .parse()
                    .map_err(|_| format!("invalid --in-channels '{val}'"))?;
                obj.insert("input_channels".into(), json!(parsed));
                idx += 2;
            }
            "--out-channels" => {
                let val = require_value(rest, idx, "--out-channels")?;
                let parsed: usize = val
                    .parse()
                    .map_err(|_| format!("invalid --out-channels '{val}'"))?;
                obj.insert("output_channels".into(), json!(parsed));
                idx += 2;
            }
            other if !other.starts_with('-') && !saw_positional_profile => {
                obj.insert("profile_id".into(), Value::String(other.to_string()));
                saw_positional_profile = true;
                idx += 1;
            }
            other => return Err(format!("Unknown set-route option '{other}'")),
        }
    }

    Ok(CliAction::Command {
        payload: Value::Object(obj),
        timeout: MUTATION_TIMEOUT,
    })
}

fn parse_add_plugin(rest: &[String]) -> Result<CliAction, String> {
    let Some(plugin_type) = rest.first() else {
        return Err(
            "Usage: sotf-ctl add-plugin <type> [--params '<json>'] [--index <n>]".to_string(),
        );
    };
    let mut parameters = json!({});
    let mut insert_index: Option<usize> = None;

    let mut idx = 1;
    while idx < rest.len() {
        match rest[idx].as_str() {
            "--params" => {
                let raw = require_value(rest, idx, "--params")?;
                parameters = serde_json::from_str(raw)
                    .map_err(|err| format!("invalid --params JSON: {err}"))?;
                idx += 2;
            }
            "--index" => {
                let raw = require_value(rest, idx, "--index")?;
                insert_index = Some(
                    raw.parse()
                        .map_err(|_| format!("invalid --index '{raw}'"))?,
                );
                idx += 2;
            }
            other => return Err(format!("Unknown add-plugin option '{other}'")),
        }
    }

    let mut obj = Map::new();
    obj.insert("command".into(), Value::String("add_plugin".into()));
    obj.insert(
        "plugin".into(),
        json!({
            "plugin_type": plugin_type,
            "parameters": parameters,
        }),
    );
    if let Some(i) = insert_index {
        obj.insert("index".into(), json!(i));
    }

    Ok(CliAction::Command {
        payload: Value::Object(obj),
        timeout: MUTATION_TIMEOUT,
    })
}

fn parse_update_plugin(rest: &[String]) -> Result<CliAction, String> {
    let index = parse_usize_arg(
        rest.first(),
        "Usage: sotf-ctl update-plugin <index> '<json>'",
    )?;
    let Some(raw) = rest.get(1) else {
        return Err("Usage: sotf-ctl update-plugin <index> '<json>'".to_string());
    };
    let parameters: Value =
        serde_json::from_str(raw).map_err(|err| format!("invalid parameters JSON: {err}"))?;
    Ok(CliAction::Command {
        payload: json!({
            "command": "update_plugin",
            "index": index,
            "parameters": parameters,
        }),
        timeout: MUTATION_TIMEOUT,
    })
}

fn parse_reorder_plugins(rest: &[String]) -> Result<CliAction, String> {
    let Some(raw) = rest.first() else {
        return Err("Usage: sotf-ctl reorder-plugins <i0,i1,...>".to_string());
    };
    let mut order = Vec::new();
    for part in raw.split(',') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let idx: usize = trimmed
            .parse()
            .map_err(|_| format!("invalid plugin index '{trimmed}'"))?;
        order.push(idx);
    }
    if order.is_empty() {
        return Err("reorder-plugins requires at least one index".to_string());
    }
    Ok(CliAction::Command {
        payload: json!({
            "command": "reorder_plugins",
            "order": order,
        }),
        timeout: MUTATION_TIMEOUT,
    })
}

fn parse_plugin_state(rest: &[String]) -> Result<CliAction, String> {
    let index = parse_usize_arg(
        rest.first(),
        "Usage: sotf-ctl plugin-state <index> [--bypass <on|off>] [--in-channels <n>]",
    )?;
    let mut obj = Map::new();
    obj.insert(
        "command".into(),
        Value::String("set_rack_plugin_state".into()),
    );
    obj.insert("index".into(), json!(index));

    let mut idx = 1;
    let mut saw_mutation = false;
    while idx < rest.len() {
        match rest[idx].as_str() {
            "--bypass" => {
                let raw = require_value(rest, idx, "--bypass")?;
                let bypassed = parse_bool_flag(raw)?;
                obj.insert("bypassed".into(), Value::Bool(bypassed));
                saw_mutation = true;
                idx += 2;
            }
            "--in-channels" => {
                let raw = require_value(rest, idx, "--in-channels")?;
                let parsed: usize = raw
                    .parse()
                    .map_err(|_| format!("invalid --in-channels '{raw}'"))?;
                obj.insert("input_channels".into(), json!(parsed));
                saw_mutation = true;
                idx += 2;
            }
            other => return Err(format!("Unknown plugin-state option '{other}'")),
        }
    }
    if !saw_mutation {
        return Err("plugin-state requires --bypass <on|off> and/or --in-channels <n>".to_string());
    }
    Ok(CliAction::Command {
        payload: Value::Object(obj),
        timeout: MUTATION_TIMEOUT,
    })
}

fn parse_bypass_plugin(rest: &[String]) -> Result<CliAction, String> {
    let index = parse_usize_arg(
        rest.first(),
        "Usage: sotf-ctl bypass-plugin <index> <on|off>",
    )?;
    let Some(raw) = rest.get(1) else {
        return Err("Usage: sotf-ctl bypass-plugin <index> <on|off>".to_string());
    };
    let bypassed = parse_bool_flag(raw)?;
    Ok(CliAction::Command {
        payload: json!({
            "command": "set_rack_plugin_state",
            "index": index,
            "bypassed": bypassed,
        }),
        timeout: MUTATION_TIMEOUT,
    })
}

fn parse_load_plugins(rest: &[String]) -> Result<CliAction, String> {
    let Some(path) = rest.first() else {
        return Err(
            "Usage: sotf-ctl load-plugins <json-file> [--in-channels <n>] [--out-channels <n>]"
                .to_string(),
        );
    };
    let raw = std::fs::read_to_string(path)
        .map_err(|err| format!("failed to read plugin file '{path}': {err}"))?;
    let parsed: Value =
        serde_json::from_str(&raw).map_err(|err| format!("invalid JSON in '{path}': {err}"))?;
    let plugins = match parsed {
        Value::Array(_) => parsed,
        Value::Object(ref map) if map.get("plugins").is_some_and(Value::is_array) => {
            map["plugins"].clone()
        }
        _ => {
            return Err(format!(
                "'{path}' must be a JSON array of plugins or an object with a 'plugins' array"
            ));
        }
    };

    let mut obj = Map::new();
    obj.insert("command".into(), Value::String("load_plugins".into()));
    obj.insert("plugins".into(), plugins);

    let mut idx = 1;
    while idx < rest.len() {
        match rest[idx].as_str() {
            "--in-channels" => {
                let val = require_value(rest, idx, "--in-channels")?;
                let parsed: usize = val
                    .parse()
                    .map_err(|_| format!("invalid --in-channels '{val}'"))?;
                obj.insert("input_channels".into(), json!(parsed));
                idx += 2;
            }
            "--out-channels" => {
                let val = require_value(rest, idx, "--out-channels")?;
                let parsed: usize = val
                    .parse()
                    .map_err(|_| format!("invalid --out-channels '{val}'"))?;
                obj.insert("output_channels".into(), json!(parsed));
                idx += 2;
            }
            other => return Err(format!("Unknown load-plugins option '{other}'")),
        }
    }

    Ok(CliAction::Command {
        payload: Value::Object(obj),
        timeout: MUTATION_TIMEOUT,
    })
}

fn parse_profile(rest: &[String]) -> Result<CliAction, String> {
    let Some(sub) = rest.first().map(String::as_str) else {
        return Err(
            "Usage: sotf-ctl profile <set <json-file> | delete <id> | assign <device> <id> [--uid <uid>]>"
                .to_string(),
        );
    };
    match sub {
        "set" => {
            let Some(path) = rest.get(1) else {
                return Err("Usage: sotf-ctl profile set <json-file>".to_string());
            };
            let raw = std::fs::read_to_string(path)
                .map_err(|err| format!("failed to read profile file '{path}': {err}"))?;
            let profile: Value = serde_json::from_str(&raw)
                .map_err(|err| format!("invalid profile JSON in '{path}': {err}"))?;
            Ok(CliAction::Command {
                payload: json!({
                    "command": "set_output_profile",
                    "profile": profile,
                }),
                timeout: MUTATION_TIMEOUT,
            })
        }
        "delete" => {
            let Some(profile_id) = rest.get(1) else {
                return Err("Usage: sotf-ctl profile delete <profile-id>".to_string());
            };
            Ok(CliAction::Command {
                payload: json!({
                    "command": "delete_output_profile",
                    "profile_id": profile_id,
                }),
                timeout: MUTATION_TIMEOUT,
            })
        }
        "assign" => {
            let (Some(device), Some(profile_id)) = (rest.get(1), rest.get(2)) else {
                return Err(
                    "Usage: sotf-ctl profile assign <device-name> <profile-id> [--uid <uid>]"
                        .to_string(),
                );
            };
            let mut obj = Map::new();
            obj.insert(
                "command".into(),
                Value::String("assign_output_profile".into()),
            );
            obj.insert("device_name".into(), Value::String(device.clone()));
            obj.insert("profile_id".into(), Value::String(profile_id.clone()));

            let mut idx = 3;
            while idx < rest.len() {
                match rest[idx].as_str() {
                    "--uid" => {
                        let val = require_value(rest, idx, "--uid")?;
                        obj.insert("device_uid".into(), Value::String(val.to_string()));
                        idx += 2;
                    }
                    other => return Err(format!("Unknown profile assign option '{other}'")),
                }
            }
            Ok(CliAction::Command {
                payload: Value::Object(obj),
                timeout: MUTATION_TIMEOUT,
            })
        }
        other => Err(format!(
            "Unknown profile action '{other}' (expected set|delete|assign)"
        )),
    }
}

fn require_value<'a>(rest: &'a [String], idx: usize, flag: &str) -> Result<&'a str, String> {
    rest.get(idx + 1)
        .map(String::as_str)
        .ok_or_else(|| format!("{flag} requires a value"))
}

fn parse_u32_arg(arg: Option<&String>, usage: &str) -> Result<u32, String> {
    let Some(raw) = arg else {
        return Err(usage.to_string());
    };
    raw.parse().map_err(|_| format!("invalid integer '{raw}'"))
}

fn parse_usize_arg(arg: Option<&String>, usage: &str) -> Result<usize, String> {
    let Some(raw) = arg else {
        return Err(usage.to_string());
    };
    raw.parse().map_err(|_| format!("invalid index '{raw}'"))
}

fn parse_bool_flag(raw: &str) -> Result<bool, String> {
    match raw {
        "on" | "true" | "1" | "yes" => Ok(true),
        "off" | "false" | "0" | "no" => Ok(false),
        other => Err(format!("invalid boolean '{other}' (expected on|off)")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command_payload(args: &[&str]) -> Value {
        let parsed = parse_args(args.iter().copied()).expect("args should parse");
        match parsed.action {
            CliAction::Command { payload, .. } => payload,
            other => panic!("expected Command action, got {other:?}"),
        }
    }

    #[test]
    fn config_without_flags_queries_driver_config() {
        assert_eq!(
            command_payload(&["config"]),
            json!({"command": "get_driver_config"})
        );
    }

    #[test]
    fn config_with_flags_builds_atomic_apply_configuration() {
        assert_eq!(
            command_payload(&[
                "configure",
                "--sample-rate",
                "96000",
                "--buffer-frames",
                "256",
                "--in-channels",
                "2",
                "--out-channels",
                "6",
                "--output-device",
                "USB DAC",
            ]),
            json!({
                "command": "apply_configuration",
                "sample_rate": 96000,
                "buffer_frames": 256,
                "input_channels": 2,
                "output_channels": 6,
                "output_device": "USB DAC",
            })
        );
    }

    #[test]
    fn sample_rate_buffer_and_channels_commands() {
        assert_eq!(
            command_payload(&["sample-rate", "48000"]),
            json!({"command": "set_sample_rate", "rate": 48000})
        );
        assert_eq!(
            command_payload(&["buffer-frames", "512"]),
            json!({"command": "set_buffer_frames", "frames": 512})
        );
        assert_eq!(
            command_payload(&["channels", "--in", "2", "--out", "8"]),
            json!({
                "command": "set_pipeline_channels",
                "input_channels": 2,
                "output_channels": 8,
            })
        );
    }

    #[test]
    fn plugin_management_commands() {
        assert_eq!(
            command_payload(&[
                "add-plugin",
                "gain",
                "--params",
                r#"{"gain_db": -3.0}"#,
                "--index",
                "0"
            ]),
            json!({
                "command": "add_plugin",
                "plugin": {
                    "plugin_type": "gain",
                    "parameters": {"gain_db": -3.0},
                },
                "index": 0,
            })
        );
        assert_eq!(
            command_payload(&["remove-plugin", "2"]),
            json!({"command": "remove_plugin", "index": 2})
        );
        assert_eq!(
            command_payload(&["update-plugin", "1", r#"{"gain_db": 1.5}"#]),
            json!({
                "command": "update_plugin",
                "index": 1,
                "parameters": {"gain_db": 1.5},
            })
        );
        assert_eq!(
            command_payload(&["reorder-plugins", "2,0,1"]),
            json!({"command": "reorder_plugins", "order": [2, 0, 1]})
        );
        assert_eq!(
            command_payload(&["bypass-plugin", "0", "on"]),
            json!({"command": "set_rack_plugin_state", "index": 0, "bypassed": true})
        );
        assert_eq!(
            command_payload(&["plugin-state", "1", "--bypass", "off", "--in-channels", "4"]),
            json!({
                "command": "set_rack_plugin_state",
                "index": 1,
                "bypassed": false,
                "input_channels": 4,
            })
        );
    }

    #[test]
    fn profile_and_route_commands() {
        assert_eq!(
            command_payload(&[
                "set-route",
                "Speakers",
                "living-room",
                "--uid",
                "alsa:hw:0",
                "--out-channels",
                "2",
            ]),
            json!({
                "command": "set_output_route",
                "output_device": "Speakers",
                "profile_id": "living-room",
                "output_device_uid": "alsa:hw:0",
                "output_channels": 2,
            })
        );
        assert_eq!(
            command_payload(&["profile", "assign", "Headphones", "hd650", "--uid", "u1"]),
            json!({
                "command": "assign_output_profile",
                "device_name": "Headphones",
                "profile_id": "hd650",
                "device_uid": "u1",
            })
        );
        assert_eq!(
            command_payload(&["profile", "delete", "hd650"]),
            json!({
                "command": "delete_output_profile",
                "profile_id": "hd650",
            })
        );
    }

    #[test]
    fn version_and_global_flags_parse() {
        let parsed = parse_args(["--socket", "/tmp/test.sock", "--json", "driver-status"])
            .expect("should parse");
        assert_eq!(parsed.endpoint, Some(PathBuf::from("/tmp/test.sock")));
        assert!(parsed.raw_json);
        assert!(matches!(
            parsed.action,
            CliAction::Command { ref payload, .. } if payload["command"] == "driver_status"
        ));

        let ver = parse_args(["--version"]).expect("version should parse");
        assert_eq!(ver.action, CliAction::Version);
    }

    #[test]
    fn invalid_inputs_return_errors() {
        assert!(parse_args(["config", "--sample-rate", "not-a-num"]).is_err());
        assert!(parse_args(["add-plugin", "eq", "--params", "{bad"]).is_err());
        assert!(parse_args(["plugin-state", "0"]).is_err());
        assert!(parse_args(["channels"]).is_err());
    }
}
