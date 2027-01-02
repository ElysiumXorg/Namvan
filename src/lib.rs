// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Shared local client. Connecting never starts or stops the daemon.

pub mod json;
pub mod limits;
pub mod paths;
pub mod proto;
pub mod term;

use json::Value;
use proto::Frame;
use std::io::{self, Read, Write};
use std::os::unix::io::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Inherited names are launch-time labels. Send a reference that the daemon
/// resolves in the same request as the action, never a cached name lookup.
pub fn current_session() -> Option<Value> {
    if std::env::var_os("NAMVAN_SESSION_ID").is_some() || std::env::var_os("NAMVAN").is_some() {
        let mut origin = Value::obj();
        // A missing or malformed ID inside a PTY must fail, not select a namesake.
        origin.set(
            "origin",
            Value::String(std::env::var("NAMVAN_SESSION_ID").unwrap_or_default()),
        );
        return Some(origin);
    }
    // Outside a Namvan PTY, callers can still explicitly supply a name.
    std::env::var("NAMVAN_SESSION")
        .ok()
        .filter(|s| !s.is_empty())
        .map(Value::String)
}

pub struct Conn {
    stream: UnixStream,
    pub inbuf: Vec<u8>,
    next_id: i64,
}

impl Conn {
    pub fn connect(home: &Path) -> io::Result<Self> {
        let sock = paths::socket_path(home);
        let mut stream = UnixStream::connect(&sock)?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        stream.set_write_timeout(Some(Duration::from_secs(5)))?;
        let line = proto::read_handshake_line(&mut stream)?;
        if line != proto::HANDSHAKE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unexpected daemon handshake",
            ));
        }
        stream.write_all(proto::HANDSHAKE)?;
        stream.flush()?;
        Ok(Self {
            stream,
            inbuf: Vec::new(),
            next_id: 1,
        })
    }

    pub fn set_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.stream.set_read_timeout(timeout)?;
        self.stream.set_write_timeout(timeout)?;
        Ok(())
    }

    pub fn last_request_id(&self) -> i64 {
        self.next_id - 1
    }

    pub fn send_request(&mut self, mut req: Value) -> io::Result<i64> {
        let id = self.next_id;
        self.next_id += 1;
        req.set("id", json::n(id));
        self.send_frame(&Frame::json(proto::KIND_REQ, &req))?;
        Ok(id)
    }

    pub fn request(&mut self, req: Value) -> io::Result<Value> {
        let id = self.send_request(req)?;
        loop {
            let frame = self.read_frame()?;
            if frame.kind == proto::KIND_EVENT {
                continue;
            }
            if frame.kind != proto::KIND_RESP {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "expected response frame",
                ));
            }
            let value = frame
                .parse_json()
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            if value.get("id").and_then(Value::as_i64) == Some(id) {
                return Ok(value);
            }
        }
    }

    pub fn send_frame(&mut self, frame: &Frame) -> io::Result<()> {
        proto::write_frame(&mut self.stream, frame)?;
        self.stream.flush()
    }

    pub fn read_frame(&mut self) -> io::Result<Frame> {
        loop {
            match proto::pop_frame(&mut self.inbuf) {
                Ok(Some(frame)) => return Ok(frame),
                Ok(None) => {}
                Err(e) => {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, e));
                }
            }
            let mut tmp = [0u8; 8192];
            let n = self.stream.read(&mut tmp)?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "daemon closed the connection",
                ));
            }
            self.inbuf.extend_from_slice(&tmp[..n]);
        }
    }

    /// A streaming client may write input while this connection blocks in
    /// read_frame. Keep this Conn as the sole reader, including buffered data.
    pub fn clone_writer(&self) -> io::Result<UnixStream> {
        self.stream.try_clone()
    }

    pub fn fd(&self) -> i32 {
        self.stream.as_raw_fd()
    }

    pub fn set_nonblocking(&self, enabled: bool) -> io::Result<()> {
        self.stream.set_nonblocking(enabled)
    }

    pub fn read_some(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.stream.read(buf)
    }

    pub fn request_then_screen(
        &mut self,
        req: Value,
    ) -> io::Result<(Value, Option<crate::term::Screen>)> {
        let resp = self.request(req)?;
        if resp.get("ok").and_then(Value::as_bool) != Some(true) {
            return Ok((resp, None));
        }
        loop {
            let frame = self.read_frame()?;
            if frame.kind == proto::KIND_EVENT {
                continue;
            }
            if frame.kind != proto::KIND_SCREEN {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "expected screen frame",
                ));
            }
            let screen = crate::term::decode_screen(&frame.payload).ok();
            return Ok((resp, screen));
        }
    }
}

pub fn expect_ok(resp: &Value) -> Result<(), String> {
    if resp.get("ok").and_then(Value::as_bool) == Some(true) {
        Ok(())
    } else {
        Err(resp
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("request failed")
            .to_string())
    }
}
