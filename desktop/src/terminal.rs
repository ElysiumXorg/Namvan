// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Explicit interactive attach, separate from the non-resizing sidebar.
//! All later input is addressed to this connection, never a session name.

use namvan::{expect_ok, json, proto, Conn};
use std::collections::HashMap;
use std::io;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::State;

#[derive(Default)]
struct Connections {
    next: usize,
    writers: HashMap<usize, UnixStream>,
}

#[derive(Default, Clone)]
pub struct Terminals(Arc<Mutex<Connections>>);

impl Terminals {
    fn insert(&self, stream: UnixStream) -> usize {
        let mut connections = self.0.lock().unwrap();
        connections.next += 1;
        let id = connections.next;
        connections.writers.insert(id, stream);
        id
    }

    fn send(&self, id: usize, kind: u8, payload: Vec<u8>) -> Result<(), String> {
        let mut connections = self.0.lock().unwrap();
        let writer = connections
            .writers
            .get_mut(&id)
            .ok_or("Terminal detached")?;
        proto::write_frame(writer, &proto::Frame { kind, payload }).map_err(|e| e.to_string())
    }

    fn detach(&self, id: usize) {
        // Closing the socket releases the attach slot and wakes our reader.
        if let Some(writer) = self.0.lock().unwrap().writers.remove(&id) {
            let _ = writer.shutdown(Shutdown::Both);
        }
    }
}

fn attach(name: &str, pid: i64, rows: u16, cols: u16) -> Result<Conn, String> {
    let mut conn = crate::daemon::connect().map_err(|e| e.to_string())?;
    let mut req = proto::req(0, "attach");
    req.set("name", json::s(name));
    req.set("rows", json::n(rows.into()));
    req.set("cols", json::n(cols.into()));
    let response = conn.request(req).map_err(|e| e.to_string())?;
    expect_ok(&response)?;
    let session = response.get("session").ok_or("Missing session")?;
    if session.get("pid").and_then(json::Value::as_i64) != Some(pid)
        || session.get("state").and_then(json::Value::as_str) != Some("running")
    {
        return Err("The selected process changed or exited. Select the session again.".into());
    }
    Ok(conn)
}

fn stream(conn: &mut Conn, events: &Channel) -> io::Result<i64> {
    loop {
        let frame = conn.read_frame()?;
        match frame.kind {
            proto::KIND_PTY_OUT => events
                .send(InvokeResponseBody::Raw(frame.payload))
                .map_err(io::Error::other)?,
            proto::KIND_EVENT => {
                let event = frame.parse_json().map_err(io::Error::other)?;
                if event.get("event").and_then(json::Value::as_str) == Some("session_exited") {
                    return Ok(event
                        .get("exit_code")
                        .and_then(json::Value::as_i64)
                        .unwrap_or(0));
                }
            }
            _ => return Err(io::Error::other("Unexpected attach frame")),
        }
    }
}

#[tauri::command]
pub async fn attach_terminal(
    terminals: State<'_, Terminals>,
    name: String,
    pid: i64,
    rows: u16,
    cols: u16,
    events: Channel,
) -> Result<usize, String> {
    let mut conn = attach(&name, pid, rows, cols)?;
    let writer = conn.clone_writer().map_err(|e| e.to_string())?;
    // Both descriptors share socket options. Keep the normal write timeout.
    writer.set_read_timeout(None).map_err(|e| e.to_string())?;
    let terminals = terminals.inner().clone();
    let id = terminals.insert(writer);
    std::thread::spawn(move || {
        let result = stream(&mut conn, &events);
        terminals.detach(id);
        let message = match result {
            Ok(code) => format!("Process exited ({code})"),
            Err(error) => format!("Terminal disconnected: {error}"),
        };
        let _ = events.send(InvokeResponseBody::Json(
            serde_json::json!({"message":message}).to_string(),
        ));
    });
    Ok(id)
}

#[tauri::command]
pub async fn terminal_input(
    terminals: State<'_, Terminals>,
    id: usize,
    data: Vec<u8>,
) -> Result<(), String> {
    terminals.send(id, proto::KIND_PTY_IN, data)
}

#[tauri::command]
pub async fn terminal_resize(
    terminals: State<'_, Terminals>,
    id: usize,
    rows: u16,
    cols: u16,
) -> Result<(), String> {
    terminals.send(id, proto::KIND_RESIZE, proto::resize_payload(rows, cols))
}

#[tauri::command]
pub async fn detach_terminal(terminals: State<'_, Terminals>, id: usize) -> Result<(), String> {
    terminals.detach(id);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn raw_input_and_resize_stay_on_one_attach_and_stale_keys_are_rejected() {
        let terminals = Terminals::default();
        let (stream, mut peer) = UnixStream::pair().unwrap();
        let id = terminals.insert(stream);
        let keys = vec![27, 91, 65, 0, 255];
        terminals
            .send(id, proto::KIND_PTY_IN, keys.clone())
            .unwrap();
        terminals
            .send(id, proto::KIND_RESIZE, proto::resize_payload(30, 90))
            .unwrap();
        terminals.detach(id);
        let mut bytes = Vec::new();
        peer.read_to_end(&mut bytes).unwrap();
        let input = proto::pop_frame(&mut bytes).unwrap().unwrap();
        assert_eq!(input.kind, proto::KIND_PTY_IN);
        assert_eq!(input.payload, keys);
        let size = proto::pop_frame(&mut bytes).unwrap().unwrap();
        assert_eq!(proto::parse_resize(&size.payload), Some((30, 90)));
        let (next, _) = UnixStream::pair().unwrap();
        assert_ne!(terminals.insert(next), id);
        assert!(terminals.send(id, proto::KIND_PTY_IN, keys).is_err());
    }
}
