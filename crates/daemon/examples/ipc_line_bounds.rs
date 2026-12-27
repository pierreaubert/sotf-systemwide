//! Read JSON lines with the daemon IPC byte bound.
//!
//! Replicates the pure `read_ipc_line_bounded` rules from
//! `bin/sotf_daemon/types.rs`: a 64 KiB limit, empty lines, invalid UTF-8,
//! and EOF. Input comes from in-memory byte slices. No socket is opened.

use std::io::{BufRead, BufReader};

const MAX_IPC_COMMAND_BYTES: usize = 64 * 1024;

#[derive(Debug, PartialEq, Eq)]
enum IpcLine {
    Eof,
    Empty,
    TooLarge,
    InvalidUtf8,
    Line(String),
}

fn read_ipc_line_bounded<R: BufRead>(
    reader: &mut R,
    buffer: &mut Vec<u8>,
) -> std::io::Result<IpcLine> {
    buffer.clear();
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            if buffer.is_empty() {
                return Ok(IpcLine::Eof);
            }
            break;
        }
        let bytes_to_consume = match available.iter().position(|&b| b == b'\n') {
            Some(index) => index + 1,
            None => available.len(),
        };
        if buffer.len().saturating_add(bytes_to_consume) > MAX_IPC_COMMAND_BYTES {
            reader.consume(bytes_to_consume);
            return Ok(IpcLine::TooLarge);
        }
        buffer.extend_from_slice(&available[..bytes_to_consume]);
        reader.consume(bytes_to_consume);
        if buffer.last() == Some(&b'\n') {
            break;
        }
    }
    while matches!(buffer.last(), Some(b'\n' | b'\r')) {
        buffer.pop();
    }
    let line = match std::str::from_utf8(buffer) {
        Ok(line) => line.trim(),
        Err(_) => return Ok(IpcLine::InvalidUtf8),
    };
    if line.is_empty() {
        Ok(IpcLine::Empty)
    } else {
        Ok(IpcLine::Line(line.to_string()))
    }
}

fn main() {
    let mut buffer = Vec::new();

    let mut ok = BufReader::new(&b"{\"command\":\"ping\"}\n"[..]);
    assert_eq!(
        read_ipc_line_bounded(&mut ok, &mut buffer).unwrap(),
        IpcLine::Line("{\"command\":\"ping\"}".to_string())
    );

    let mut empty = BufReader::new(&b"\n"[..]);
    assert_eq!(
        read_ipc_line_bounded(&mut empty, &mut buffer).unwrap(),
        IpcLine::Empty
    );

    let mut eof = BufReader::new(&b""[..]);
    assert_eq!(
        read_ipc_line_bounded(&mut eof, &mut buffer).unwrap(),
        IpcLine::Eof
    );

    let mut bad = BufReader::new(&b"\xff\xfe\n"[..]);
    assert_eq!(
        read_ipc_line_bounded(&mut bad, &mut buffer).unwrap(),
        IpcLine::InvalidUtf8
    );

    let oversized = vec![b'a'; MAX_IPC_COMMAND_BYTES + 1];
    let mut big = BufReader::new(oversized.as_slice());
    assert_eq!(
        read_ipc_line_bounded(&mut big, &mut buffer).unwrap(),
        IpcLine::TooLarge
    );
    println!("IPC line bound: {MAX_IPC_COMMAND_BYTES} bytes");
    println!("line, empty, eof, invalid UTF-8, and oversized cases pass");
}
