//! Per-session IPC capability token generation, atomic storage, and verification.
//!
//! Before binding the control socket or named pipe, `sotf-daemon` writes a
//! fresh 256-bit cryptographically random token (64 lowercase hex characters)
//! to `<socket_path>.token` with owner-only permissions (`0600` on Unix,
//! `PrivateAcl` on Windows). Clients present it in the top-level `"auth_token"`
//! JSON field, and the daemon verifies it in constant time before dispatching
//! any command.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Number of cryptographically random bytes in each session token (256 bits).
pub const IPC_TOKEN_BYTES: usize = 32;
/// Length of the lowercase hexadecimal wire encoding of the session token.
#[cfg(test)]
pub const IPC_TOKEN_HEX_LEN: usize = IPC_TOKEN_BYTES * 2;

static NEXT_TOKEN_TEMP_ID: AtomicU64 = AtomicU64::new(0);

/// Derive the capability token file path beside `socket_path` by appending `.token`.
pub fn ipc_token_path_for_socket(socket_path: &Path) -> PathBuf {
    let mut path = socket_path.as_os_str().to_os_string();
    path.push(".token");
    PathBuf::from(path)
}

/// Active per-session IPC capability token.
///
/// Custom `Debug` always redacts the secret material, and `Drop` zeroes the
/// in-memory token buffer and removes the token file on clean shutdown.
pub struct IpcSessionToken {
    token_bytes: Vec<u8>,
    token_path: Option<PathBuf>,
}

impl fmt::Debug for IpcSessionToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IpcSessionToken")
            .field("token", &"[REDACTED]")
            .field("token_path", &self.token_path)
            .finish()
    }
}

impl Drop for IpcSessionToken {
    fn drop(&mut self) {
        // Zeroize token bytes so secrets do not linger in freed heap memory.
        for byte in &mut self.token_bytes {
            // SAFETY: `byte` is a valid, aligned mutable reference to owned memory.
            unsafe { std::ptr::write_volatile(byte, 0) };
        }
        std::sync::atomic::compiler_fence(Ordering::SeqCst);

        if let Some(ref path) = self.token_path {
            remove_token_file_safely(path);
        }
    }
}

impl IpcSessionToken {
    /// Generate a fresh 256-bit random capability token and publish it
    /// atomically to `<socket_path>.token` with owner-only permissions.
    pub fn create_for_socket(socket_path: &Path) -> io::Result<Self> {
        let token_path = ipc_token_path_for_socket(socket_path);
        let mut raw = [0u8; IPC_TOKEN_BYTES];
        fill_random_bytes(&mut raw)?;
        let token_hex = encode_lower_hex(&raw);
        for byte in &mut raw {
            // SAFETY: `byte` is a valid, aligned mutable reference to stack memory.
            unsafe { std::ptr::write_volatile(byte, 0) };
        }
        std::sync::atomic::compiler_fence(Ordering::SeqCst);

        let mut file_payload = Vec::with_capacity(token_hex.len() + 1);
        file_payload.extend_from_slice(&token_hex);
        file_payload.push(b'\n');

        let write_result = write_token_atomically(&token_path, &file_payload);
        for byte in &mut file_payload {
            // SAFETY: `byte` is a valid, aligned mutable reference to owned memory.
            unsafe { std::ptr::write_volatile(byte, 0) };
        }
        std::sync::atomic::compiler_fence(Ordering::SeqCst);

        if let Err(error) = write_result {
            let mut zero_token = token_hex;
            for byte in &mut zero_token {
                // SAFETY: `byte` is a valid, aligned mutable reference to owned memory.
                unsafe { std::ptr::write_volatile(byte, 0) };
            }
            return Err(error);
        }

        Ok(Self {
            token_bytes: token_hex,
            token_path: Some(token_path),
        })
    }

    /// Construct an in-memory token for unit tests without touching the filesystem.
    #[cfg(test)]
    pub(crate) fn from_hex_for_test(hex: &str) -> Self {
        Self {
            token_bytes: hex.as_bytes().to_vec(),
            token_path: None,
        }
    }

    /// Verify a candidate token string in constant time without logging bytes.
    pub fn verify_token(&self, candidate: &str) -> bool {
        let expected = self.token_bytes.as_slice();
        let got = candidate.as_bytes();
        let mut diff = u8::from(expected.len() != got.len());
        let shared_len = expected.len().min(got.len());
        for i in 0..shared_len {
            diff |= expected[i] ^ got[i];
        }
        std::hint::black_box(diff) == 0
    }
}

fn encode_lower_hex(bytes: &[u8]) -> Vec<u8> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = Vec::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize]);
        out.push(HEX[(b & 0x0f) as usize]);
    }
    out
}

#[cfg(unix)]
fn fill_random_bytes(dest: &mut [u8]) -> io::Result<()> {
    use std::fs::File;
    use std::io::Read;

    let mut urandom = File::open("/dev/urandom")?;
    urandom.read_exact(dest)
}

#[cfg(windows)]
fn fill_random_bytes(dest: &mut [u8]) -> io::Result<()> {
    #[link(name = "bcrypt")]
    unsafe extern "system" {
        fn BCryptGenRandom(
            algorithm: *mut core::ffi::c_void,
            buffer: *mut u8,
            length: u32,
            flags: u32,
        ) -> i32;
    }

    const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
    let len = u32::try_from(dest.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "random buffer too large"))?;
    // SAFETY: `dest` points to `len` writable bytes; null algorithm with
    // BCRYPT_USE_SYSTEM_PREFERRED_RNG uses the OS CSPRNG without opening a handle.
    let status = unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            dest.as_mut_ptr(),
            len,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status != 0 {
        return Err(io::Error::other(format!(
            "BCryptGenRandom failed with NTSTATUS 0x{status:08x}"
        )));
    }
    Ok(())
}

#[cfg(unix)]
fn write_token_atomically(token_path: &Path, payload: &[u8]) -> io::Result<()> {
    use std::fs::{self, File, OpenOptions};
    use std::io::Write;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};

    let parent = token_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "IPC capability token path has no parent directory",
            )
        })?;

    // Refuse pre-existing symlinks or non-regular files at the destination.
    match fs::symlink_metadata(token_path) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "refusing to overwrite symlinked or non-regular IPC capability token path",
            ));
        }
        Ok(meta) if meta.uid() != super::get::get_current_uid() => {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "refusing to overwrite IPC capability token owned by another user",
            ));
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }

    let file_name = token_path.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "IPC capability token path has no file name",
        )
    })?;
    let temp_path = parent.join(format!(
        ".{}.tmp-{}-{}",
        file_name.to_string_lossy(),
        std::process::id(),
        NEXT_TOKEN_TEMP_ID.fetch_add(1, Ordering::Relaxed)
    ));

    let result = (|| -> io::Result<()> {
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&temp_path)?;
        file.write_all(payload)?;
        file.sync_all()?;
        fs::set_permissions(&temp_path, fs::Permissions::from_mode(0o600))?;
        drop(file);
        fs::rename(&temp_path, token_path)?;

        let meta = fs::symlink_metadata(token_path)?;
        if meta.file_type().is_symlink()
            || !meta.is_file()
            || meta.uid() != super::get::get_current_uid()
            || meta.permissions().mode() & 0o777 != 0o600
        {
            let _ = fs::remove_file(token_path);
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "published IPC capability token failed ownership, type, or mode validation",
            ));
        }
        let _ = File::open(parent).and_then(|dir| dir.sync_all());
        Ok(())
    })();

    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result
}

#[cfg(windows)]
fn write_token_atomically(token_path: &Path, payload: &[u8]) -> io::Result<()> {
    let _ = NEXT_TOKEN_TEMP_ID.fetch_add(0, Ordering::Relaxed);
    crate::ipc_transport::write_private_windows_token_file(token_path, payload)
}

#[cfg(unix)]
fn remove_token_file_safely(token_path: &Path) {
    use std::os::unix::fs::MetadataExt;
    if let Ok(meta) = std::fs::symlink_metadata(token_path)
        && !meta.file_type().is_symlink()
        && meta.is_file()
        && meta.uid() == super::get::get_current_uid()
    {
        let _ = std::fs::remove_file(token_path);
    }
}

#[cfg(windows)]
fn remove_token_file_safely(token_path: &Path) {
    crate::ipc_transport::cleanup_windows_rendezvous(token_path);
}
