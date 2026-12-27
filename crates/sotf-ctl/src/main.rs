//! `sotf-ctl` — Cross-platform command-line control and configuration tool for `sotf-daemon`.

use serde_json::Value;
use sotf_ctl::cli::{CliAction, USAGE, parse_args};
use sotf_ctl::smoke::run_smoke_poll;
use sotf_ctl::transport::{
    MUTATION_TIMEOUT, default_endpoint, send_command, send_raw_line, send_shutdown,
};
use std::process::ExitCode;
use std::time::Duration;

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
    let parsed = match parse_args(std::env::args().skip(1)) {
        Ok(parsed) => parsed,
        Err(message) => {
            if !message.is_empty() {
                eprintln!("Error: {message}");
            } else {
                eprint!("{USAGE}");
            }
            return ExitCode::from(2);
        }
    };

    let endpoint = parsed.endpoint.unwrap_or_else(default_endpoint);
    let raw_json = parsed.raw_json;

    match parsed.action {
        CliAction::Help => {
            eprint!("{USAGE}");
            ExitCode::SUCCESS
        }
        CliAction::Version => {
            println!("sotf-ctl {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        CliAction::Smoke {
            budget,
            interval,
            confirm_polls,
            positional_socket,
        } => {
            let target = positional_socket.unwrap_or(endpoint);
            let code = run_smoke_poll(&target, budget, interval, confirm_polls);
            ExitCode::from(code as u8)
        }
        CliAction::Shutdown => match send_shutdown(&endpoint, Duration::from_secs(5)) {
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
        },
        CliAction::Raw { line } => match send_raw_line(&endpoint, &line, MUTATION_TIMEOUT) {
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
        },
        CliAction::Command { payload, timeout } => match send_command(&endpoint, &payload, timeout)
        {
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
        },
    }
}
