// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Framed local protocol spoken on the Unix socket.
//!
//! After a one-line handshake (`NAMVAN 1\n` both ways), every message is:
//!
//! ```text
//! u32be payload_len | u8 kind | payload[payload_len]
//! ```
//!
//! Control payloads are UTF-8 JSON objects. PTY payloads are raw bytes.

use crate::json::{self, Value};
use crate::limits::MAX_FRAME_BYTES;
use std::io::{self, Read, Write};

pub const HANDSHAKE: &[u8] = b"NAMVAN 1\n";

pub const KIND_REQ: u8 = 1;
pub const KIND_RESP: u8 = 2;
pub const KIND_EVENT: u8 = 3;
pub const KIND_PTY_OUT: u8 = 4;
pub const KIND_PTY_IN: u8 = 5;
pub const KIND_RESIZE: u8 = 6;
pub const KIND_DETACH: u8 = 7;
pub const KIND_SCREEN: u8 = 8;

#[derive(Debug, Clone)]
pub struct Frame {
    pub kind: u8,
    pub payload: Vec<u8>,
}

impl Frame {
    pub fn json(kind: u8, value: &Value) -> Self {
        Self {
            kind,
            payload: value.stringify().into_bytes(),
        }
    }

    pub fn parse_json(&self) -> Result<Value, String> {
        let s = std::str::from_utf8(&self.payload).map_err(|_| "frame is not UTF-8".to_string())?;
        json::parse(s)
    }
}

pub fn encode_frame(frame: &Frame) -> io::Result<Vec<u8>> {
    if frame.payload.len() > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "frame payload too large",
        ));
    }
    let mut out = Vec::with_capacity(5 + frame.payload.len());
    out.extend_from_slice(&(frame.payload.len() as u32).to_be_bytes());
    out.push(frame.kind);
    out.extend_from_slice(&frame.payload);
    Ok(out)
}

/// Try to pop one frame from `buf`. Returns `Ok(None)` if more bytes are needed.
pub fn pop_frame(buf: &mut Vec<u8>) -> Result<Option<Frame>, String> {
    if buf.len() < 5 {
        return Ok(None);
    }
    let len = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
    if len > MAX_FRAME_BYTES {
        return Err("frame payload too large".into());
    }
    if buf.len() < 5 + len {
        return Ok(None);
    }
    let kind = buf[4];
    let payload = buf[5..5 + len].to_vec();
    buf.drain(..5 + len);
    Ok(Some(Frame { kind, payload }))
}

pub fn write_frame<W: Write>(w: &mut W, frame: &Frame) -> io::Result<()> {
    let bytes = encode_frame(frame)?;
    w.write_all(&bytes)
}

pub fn read_handshake_line<R: Read>(r: &mut R) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    let mut b = [0u8; 1];
    loop {
        r.read_exact(&mut b)?;
        line.push(b[0]);
        if b[0] == b'\n' {
            return Ok(line);
        }
        if line.len() > 64 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "handshake line too long",
            ));
        }
    }
}

pub fn resize_payload(rows: u16, cols: u16) -> Vec<u8> {
    let mut p = Vec::with_capacity(4);
    p.extend_from_slice(&rows.to_be_bytes());
    p.extend_from_slice(&cols.to_be_bytes());
    p
}

pub fn parse_resize(payload: &[u8]) -> Option<(u16, u16)> {
    if payload.len() != 4 {
        return None;
    }
    let rows = u16::from_be_bytes([payload[0], payload[1]]);
    let cols = u16::from_be_bytes([payload[2], payload[3]]);
    Some((rows, cols))
}

pub fn req(id: i64, op: &str) -> Value {
    let mut v = Value::obj();
    v.set("id", json::n(id));
    v.set("op", json::s(op));
    v
}

pub fn ok(id: i64) -> Value {
    let mut v = Value::obj();
    v.set("id", json::n(id));
    v.set("ok", json::b(true));
    v
}

pub fn err(id: i64, message: &str) -> Value {
    let mut v = Value::obj();
    v.set("id", json::n(id));
    v.set("ok", json::b(false));
    v.set("error", json::s(message));
    v
}

pub fn event(name: &str) -> Value {
    let mut v = Value::obj();
    v.set("event", json::s(name));
    v
}
