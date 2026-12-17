//! `sotf-tray` — System tray host and on-demand GPUI configuration window for `sotf-daemon`.
//!
//! Architecture:
//! - Default mode (`sotf-tray`) on Linux and Windows runs a lightweight native
//!   system tray icon (`ksni` D-Bus StatusNotifierItem on Linux; Win32
//!   `Shell_NotifyIconW` on Windows) with zero idle GPU usage.
//! - Window mode (`sotf-tray --window`, also spawned by clicking the tray icon)
//!   opens the GPUI configuration window on demand.
//! - On macOS (where the native Swift ConfigBar owns the menu bar), `sotf-tray`
//!   opens the GPUI configuration window directly for development and testing.

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod client;
mod icon;
#[cfg(target_os = "linux")]
mod tray_linux;
#[cfg(target_os = "windows")]
mod tray_windows;
mod window;

#[cfg(any(target_os = "linux", target_os = "windows"))]
use parking_lot::Mutex;
use sotf_ctl::transport::default_endpoint;
use std::path::PathBuf;
#[cfg(any(target_os = "linux", target_os = "windows"))]
use std::path::Path;
#[cfg(any(target_os = "linux", target_os = "windows"))]
use std::process::{Child, Command};
#[cfg(any(target_os = "linux", target_os = "windows"))]
use std::sync::OnceLock;

#[cfg(any(target_os = "linux", target_os = "windows"))]
static WINDOW_CHILD: OnceLock<Mutex<Option<Child>>> = OnceLock::new();

#[cfg(any(target_os = "linux", target_os = "windows"))]
pub(crate) fn spawn_config_window(endpoint: &Path) {
    let slot = WINDOW_CHILD.get_or_init(|| Mutex::new(None));
    let mut guard = slot.lock();
    if let Some(child) = guard.as_mut() {
        match child.try_wait() {
            Ok(None) => return, // GPUI window already open
            Ok(Some(_)) | Err(_) => *guard = None,
        }
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let mut cmd = Command::new(exe);
    cmd.arg("--window").arg("--socket").arg(endpoint);
    match cmd.spawn() {
        Ok(child) => *guard = Some(child),
        Err(err) => log::error!("Failed to launch sotf-tray GPUI window: {err}"),
    }
}

fn parse_args() -> (bool, PathBuf) {
    let mut args = std::env::args().skip(1);
    let mut window_mode = cfg!(target_os = "macos");
    let mut endpoint: Option<PathBuf> = None;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--window" | "-w" => window_mode = true,
            "--socket" | "-s" => {
                if let Some(path) = args.next()
                    && !path.is_empty()
                {
                    endpoint = Some(PathBuf::from(path));
                }
            }
            "--help" | "-h" => {
                eprintln!(
                    "sotf-tray — SotF Systemwide tray & GPUI configuration UI\n\n\
                     Usage: sotf-tray [--window] [--socket <path>]\n\
                       --window         Open the GPUI configuration window directly\n\
                       --socket <path>  Override daemon IPC socket / Windows pipe path"
                );
                std::process::exit(0);
            }
            _ => {}
        }
    }

    (window_mode, endpoint.unwrap_or_else(default_endpoint))
}

fn main() {
    let _ = env_logger::Builder::from_default_env()
        .filter_level(log::LevelFilter::Info)
        .try_init();

    let (window_mode, endpoint) = parse_args();
    if window_mode {
        window::run_config_window(endpoint);
        return;
    }

    #[cfg(target_os = "linux")]
    tray_linux::run_tray(endpoint);

    #[cfg(target_os = "windows")]
    tray_windows::run_tray(endpoint);

    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    window::run_config_window(endpoint);
}
