//! Portable IPC client and diagnostics library for `sotf-daemon`.
//!
//! Shared by the `sotf-ctl` CLI, installer smoke checks (replacing Python in
//! macOS `.pkg` scripts), and future cross-platform tray/GUI clients.

pub mod cli;
pub mod smoke;
pub mod transport;
