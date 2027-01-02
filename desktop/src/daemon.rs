// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

use crate::projects::Projects;
use namvan::{expect_ok, json, paths, proto, Conn};
use serde_json::{json, Value};
use std::io;
use std::process::Command;
use std::thread;
use std::time::Duration;
use tauri::ipc::Channel;

fn request(conn: &mut Conn, req: json::Value) -> io::Result<json::Value> {
    let reply = conn.request(req)?;
    expect_ok(&reply).map_err(io::Error::other)?;
    Ok(reply)
}

pub(crate) fn connect() -> io::Result<Conn> {
    let mut conn = Conn::connect(&paths::home_dir(None)?)?;
    let ping = request(&mut conn, proto::req(0, "ping"))?;
    if ping.get("version").and_then(json::Value::as_str) != Some(namvan::VERSION) {
        return Err(io::Error::other(format!(
            "Daemon version mismatch. Desktop requires Namvan {}.",
            namvan::VERSION
        )));
    }
    Ok(conn)
}

fn snapshot(conn: &mut Conn) -> io::Result<Value> {
    let reply = request(conn, proto::req(0, "list"))?;
    project(&reply)
}

fn project(reply: &json::Value) -> io::Result<Value> {
    let rows = reply
        .get("sessions")
        .and_then(json::Value::as_array)
        .ok_or_else(|| io::Error::other("Invalid session list"))?;
    // Project only fields used by the sidebar. Elapsed time changes on every
    // list call, but should not wake the webview when everything is quiet.
    let sessions: Vec<_> = rows
        .iter()
        .map(|s| {
            let text = |key| s.get(key).and_then(json::Value::as_str);
            let number = |key| s.get(key).and_then(json::Value::as_i64);
            let flag = |key| s.get(key).and_then(json::Value::as_bool) == Some(true);
            json!({
                "name": text("name"), "pid": number("pid"), "agent": text("agent"),
                "parent": text("parent"), "status": text("status"), "source": text("status_source"),
                "running": text("state") == Some("running"), "exitCode": number("exit_code"),
                "private": flag("private"), "unread": flag("unread"), "restored": flag("restored"),
                "cols": number("cols"), "rows": number("rows")
            })
        })
        .collect();
    Ok(
        json!({"sessions": sessions, "warning": reply.get("state_warning").and_then(json::Value::as_str)}),
    )
}

fn observe(mut publish: impl FnMut(Value) -> bool) -> io::Result<()> {
    let mut conn = connect()?;
    request(&mut conn, proto::req(0, "subscribe"))?;
    // Subscribe before listing. Some changes (close, prune, seen) don't emit
    // events. A quiet read timeout reconciles those without a second socket.
    conn.set_timeout(Some(Duration::from_secs(2)))?;
    loop {
        if !publish(snapshot(&mut conn)?) {
            return Ok(());
        }
        match conn.read_frame() {
            Ok(frame) if frame.kind == proto::KIND_EVENT => {}
            Ok(_) => return Err(io::Error::other("Unexpected daemon frame")),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) => {}
            Err(e) => return Err(e),
        }
    }
}

#[tauri::command]
pub fn monitor(events: Channel<Value>) {
    thread::spawn(move || {
        let mut previous = Value::Null;
        let mut publish = |state: Value| {
            if state == previous {
                return true;
            }
            previous = state.clone();
            events.send(state).is_ok()
        };
        while let Err(error) = observe(&mut publish) {
            let offline = matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            );
            if !publish(json!({"sessions": [], "offline": offline, "error": error.to_string()})) {
                break;
            }
            thread::sleep(Duration::from_secs(2));
        }
    });
}

#[tauri::command]
pub async fn start_daemon() -> Result<(), String> {
    let output = Command::new("namvan")
        .args(["daemon", "start"])
        .output()
        .map_err(|e| format!("Could not start namvan on PATH: {e}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    Ok(())
}

#[tauri::command]
pub async fn new_session(
    projects: tauri::State<'_, Projects>,
    project_id: usize,
    task_id: usize,
    program: String,
    name: String,
    private: bool,
) -> Result<Value, String> {
    let executable = match program.as_str() {
        "pi" | "codex" | "claude" | "kiro-cli" | "agy" => program,
        "shell" => std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into()),
        _ => return Err("Unknown program".into()),
    };
    let task = projects.task(project_id, task_id)?;
    start(task.directory()?, &name, private, &[&executable])
}

#[tauri::command]
pub async fn run_automation(
    projects: tauri::State<'_, Projects>,
    project_id: usize,
    task_id: usize,
    script: String,
) -> Result<Value, String> {
    if script.trim().is_empty() || script.contains('\0') {
        return Err("Enter a shell command.".into());
    }
    let task = projects.task(project_id, task_id)?;
    start(task.directory()?, "", true, &["/bin/sh", "-c", &script])
}

fn start(folder: &str, name: &str, private: bool, args: &[&str]) -> Result<Value, String> {
    let mut req = proto::req(0, "start");
    if let Some(parent) = namvan::current_session() {
        req.set("parent", parent);
    }
    req.set(
        "cmd",
        json::Value::Array(args.iter().map(|s| json::s(s)).collect()),
    );
    req.set("name", json::s(name));
    req.set("private", json::b(private));
    req.set("cwd", json::s(folder));
    let mut conn = connect().map_err(|e| e.to_string())?;
    let reply = request(&mut conn, req).map_err(|e| e.to_string())?;
    let session = reply.get("session").ok_or("No session returned")?;
    let name = session
        .get("name")
        .and_then(json::Value::as_str)
        .ok_or("Missing session name")?;
    let pid = session
        .get("pid")
        .and_then(json::Value::as_i64)
        .ok_or("Missing process ID")?;
    Ok(json!({"name":name,"pid":pid}))
}

// Inspect the final screen only on request. Do not retain output in the monitor.
#[tauri::command]
pub async fn final_screen(name: String, pid: i64) -> Result<String, String> {
    let mut conn = connect().map_err(|e| e.to_string())?;
    let mut get = |op: &str| {
        let mut req = proto::req(0, op);
        req.set("name", json::s(&name));
        request(&mut conn, req).map_err(|e| e.to_string())
    };
    let verify = |reply: json::Value| {
        let session = reply.get("session").ok_or("Missing session")?;
        if session.get("pid").and_then(json::Value::as_i64) == Some(pid)
            && session.get("state").and_then(json::Value::as_str) == Some("exited")
        {
            Ok(())
        } else {
            Err("Session changed. Select it again.")
        }
    };
    verify(get("info")?)?;
    let reply = get("screen")?;
    verify(get("info")?)?;
    Ok(reply
        .get("text")
        .and_then(json::Value::as_str)
        .ok_or("No screen returned")?
        .into())
}

#[tauri::command]
pub async fn rename_session(name: String, new_name: String) -> Result<(), String> {
    let mut req = proto::req(0, "rename");
    req.set("name", json::s(&name));
    req.set("new_name", json::s(&new_name));
    let mut conn = connect().map_err(|e| e.to_string())?;
    request(&mut conn, req).map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_displayed_changes_wake_the_sidebar() {
        let mut row = json::Value::obj();
        row.set("name", json::s("demo"));
        row.set("private", json::b(true));
        let view = |row: &json::Value| {
            let mut reply = proto::ok(1);
            reply.set("sessions", json::Value::Array(vec![row.clone()]));
            project(&reply).unwrap()
        };
        let first = view(&row);
        assert_eq!(first["sessions"][0]["private"], true);
        row.set("cwd", json::s("not visible"));
        row.set("agent_session", json::s("not visible"));
        row.set("age_secs", json::n(500));
        row.set("status_secs", json::n(20));
        assert_eq!(first, view(&row));
        row.set("status", json::s("waiting"));
        assert_ne!(first, view(&row));
        assert!(project(&proto::ok(0)).is_err());
    }
}
