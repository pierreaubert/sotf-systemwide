//! Print Unix socket path resolution for synthetic environment values.
//!
//! Uses `sotf_ctl::transport::unix_socket_path_from_env` with in-memory
//! inputs. No daemon, socket, network, or audio device is involved.

use std::ffi::OsString;

#[cfg(unix)]
fn main() {
    let cases = vec![
        (
            "explicit socket override wins",
            Some("/run/lab/daemon.sock"),
            Some("/tmp/runtime"),
            Some("/tmp"),
            None,
            1000,
            false,
        ),
        (
            "runtime directory appends daemon.sock",
            None,
            Some("/var/folders/lab"),
            Some("/tmp"),
            None,
            501,
            false,
        ),
        (
            "Linux prefers XDG over TMPDIR",
            None,
            None,
            Some("/tmp"),
            Some("/run/user/1000"),
            1000,
            true,
        ),
        (
            "Linux isolates a shared /tmp into sotf-<uid>",
            None,
            None,
            Some("/tmp"),
            None,
            1000,
            true,
        ),
        (
            "macOS uses a private TMPDIR directly",
            None,
            None,
            Some("/var/folders/x/T"),
            None,
            501,
            false,
        ),
        (
            "no hints falls back to /tmp/sotf-<uid>/daemon.sock",
            None,
            None,
            None,
            None,
            1000,
            true,
        ),
    ];

    for (label, socket, runtime, tmpdir, xdg, uid, prefer_xdg) in cases {
        let path = sotf_ctl::transport::unix_socket_path_from_env(
            socket.map(OsString::from),
            runtime.map(OsString::from),
            tmpdir.map(OsString::from),
            xdg.map(OsString::from),
            uid,
            prefer_xdg,
        );
        println!("{label}: {}", path.display());
    }
}

#[cfg(not(unix))]
fn main() {
    println!("Unix socket resolution is Unix-only; see transport.rs for Windows endpoints.");
    println!(
        "default timeout: {:?}",
        sotf_ctl::transport::DEFAULT_TIMEOUT
    );
}
