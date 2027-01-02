// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! One temporary Claude Code stream per task. Control messages and exact
//! permission inputs stay on this side of the bridge.
use crate::projects::Projects;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{ChildStdin, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use tauri::{ipc::Channel, State};

#[derive(Default)]
pub struct Chat {
    session: Arc<Mutex<Option<Session<ChildStdin>>>>,
    reader: Mutex<Option<thread::JoinHandle<()>>>,
}

impl Chat {
    fn open(&self, folder: &str, events: Channel<Value>) -> Result<(), String> {
        let mut guard = self.session.lock().unwrap();
        if guard.is_some() {
            return Err("Claude is already running".into());
        }
        let mut child = crate::projects::agent("claude", folder)
            .args([
                "-p",
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
                "--verbose",
                "--include-partial-messages",
                "--no-session-persistence",
                "--permission-prompts",
                "host",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Could not start claude on PATH: {e}"))?;
        let mut active = Session::new(child.stdin.take().unwrap(), events.clone());
        let init = active.control("init", json!({"subtype":"initialize"}));
        *guard = Some(active);
        let stdout = child.stdout.take().unwrap();
        let session = self.session.clone();
        *self.reader.lock().unwrap() = Some(thread::spawn(move || {
            let mut lines = BufReader::new(stdout).lines();
            let result = init.and_then(|_| {
                lines.try_for_each(|line| -> Result<(), String> {
                    let line = line.map_err(|e| e.to_string())?;
                    let record = serde_json::from_str(&line)
                        .map_err(|e| format!("Invalid Claude stream: {e}"))?;
                    if let Some(active) = session.lock().unwrap().as_mut() {
                        active.receive(&record)?;
                    }
                    Ok(())
                })
            });
            let unexpected = session.lock().unwrap().take().is_some();
            if result.is_err() {
                for line in lines {
                    if line.is_err() {
                        break;
                    }
                }
            }
            let status = child.wait();
            if unexpected {
                let reason = result.err().unwrap_or_else(|| match status {
                    Ok(code) => format!("Claude exited ({code})"),
                    Err(e) => e.to_string(),
                });
                let _ = events.send(json!({"type":"closed","message":format!("{reason}. The next message starts a fresh chat.")}));
            }
        }));
        Ok(())
    }

    fn with_session(
        &self,
        f: impl FnOnce(&mut Session<ChildStdin>) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut guard = self.session.lock().unwrap();
        f(guard.as_mut().ok_or("Claude is not running")?)
    }

    pub fn shutdown(&self) {
        if let Some(mut active) = self.session.lock().unwrap().take() {
            let _ = active.stop();
        }
        if let Some(reader) = self.reader.lock().unwrap().take() {
            let _ = reader.join();
        }
    }
}

struct Session<W> {
    input: W,
    events: Channel<Value>,
    active: bool,
    stopping: bool,
    replied: bool,
    models: Option<Vec<Value>>,
    selecting: Option<Value>,
    approvals: HashMap<String, Value>,
}

impl<W: Write> Session<W> {
    fn new(input: W, events: Channel<Value>) -> Self {
        Self {
            input,
            events,
            active: false,
            stopping: false,
            replied: false,
            models: None,
            selecting: None,
            approvals: HashMap::new(),
        }
    }

    fn send(&mut self, message: Value) -> Result<(), String> {
        self.input
            .write_all(format!("{message}\n").as_bytes())
            .map_err(|e| format!("Writing to Claude: {e}"))
    }

    fn emit(&self, message: Value) {
        let _ = self.events.send(message);
    }

    fn control(&mut self, id: &str, request: Value) -> Result<(), String> {
        self.send(json!({"type":"control_request","request_id":id,"request":request}))
    }

    fn prompt(&mut self, message: String, images: Vec<String>) -> Result<(), String> {
        if self.active || self.selecting.is_some() {
            return Err("Claude is already working".into());
        }
        let mut blocks = vec![json!({"type":"text","text":message})];
        for image in images {
            let (mime, data) = image
                .strip_prefix("data:")
                .and_then(|s| s.split_once(";base64,"))
                .filter(|(mime, _)| mime.starts_with("image/"))
                .ok_or("Invalid image attachment")?;
            blocks.push(
                json!({"type":"image","source":{"type":"base64","media_type":mime,"data":data}}),
            );
        }
        self.send(json!({"type":"user","message":{"role":"user","content":blocks},"parent_tool_use_id":null,"session_id":""}))?;
        self.active = true;
        self.replied = false;
        self.emit(json!({"type":"started"}));
        Ok(())
    }

    fn stop(&mut self) -> Result<(), String> {
        if self.active && !self.stopping {
            self.control("stop", json!({"subtype":"interrupt"}))?;
            self.stopping = true;
        }
        Ok(())
    }

    fn select(&mut self, id: &str) -> Result<(), String> {
        if self.active || self.selecting.is_some() {
            return Err("Claude is already working".into());
        }
        let model = self
            .models
            .iter()
            .flatten()
            .find(|m| m["id"] == id)
            .cloned()
            .ok_or("Unknown Claude model")?;
        self.control("model", json!({"subtype":"set_model","model":id}))?;
        self.selecting = Some(model);
        Ok(())
    }

    fn answer(&mut self, id: &str, value: Value) -> Result<(), String> {
        let input = self
            .approvals
            .get(id)
            .ok_or("Claude request is no longer active")?;
        let response = match value {
            Value::Bool(true) => json!({"behavior":"allow","updatedInput":input}),
            Value::Bool(false) | Value::Null => {
                json!({"behavior":"deny","message":"Declined by user"})
            }
            _ => return Err("Invalid approval decision".into()),
        };
        self.send(json!({"type":"control_response","response":{"subtype":"success","request_id":id,"response":response}}))?;
        self.approvals.remove(id);
        Ok(())
    }

    fn receive(&mut self, record: &Value) -> Result<(), String> {
        let id = record["request_id"].as_str().unwrap_or_default();
        match record["type"].as_str().unwrap_or_default() {
            "control_request" => {
                let req = &record["request"];
                if self.active
                    && !id.is_empty()
                    && req["subtype"] == "can_use_tool"
                    && req["input"].is_object()
                    && req["tool_name"].is_string()
                    && !self.approvals.contains_key(id)
                {
                    self.approvals.insert(id.to_owned(), req["input"].clone());
                    self.emit(json!({"type":"dialog", "method":"approval", "id":id,
                        "title":format!("Allow Claude to use {}?", req["tool_name"].as_str().unwrap()),
                        "message":req["input"].to_string()}));
                } else {
                    self.send(json!({"type":"control_response","response":{"subtype":"error","request_id":id,"error":"Unsupported Claude request"}}))?;
                }
            }
            "control_cancel_request" => {
                if self.approvals.remove(id).is_some() {
                    self.emit(json!({"type":"dismiss","id":id}));
                }
            }
            "control_response" => {
                let response = &record["response"];
                let ok = response["subtype"] == "success";
                match response["request_id"].as_str() {
                    Some("init") if self.models.is_none() => {
                        if !ok {
                            return Err("Claude initialization failed".into());
                        }
                        if let Some(mode) = response["response"]["current_permission_mode"].as_str()
                        {
                            self.emit(json!({"type":"permissions","mode":mode}));
                        }
                        let models: Vec<_> = response["response"]["models"].as_array().into_iter().flatten().filter_map(|model| {
                            let id = model["value"].as_str()?;
                            Some(json!({"id":id,"name":model["displayName"].as_str().unwrap_or(id),"images":true}))
                        }).collect();
                        self.emit(json!({"type":"models", "models":models}));
                        self.models = Some(models);
                    }
                    Some("model") => {
                        if let Some(model) = self.selecting.take() {
                            self.emit(if ok {json!({"type":"model","model":model})} else {json!({"type":"rejected","command":"set_model","text":"Claude could not change model."})});
                        }
                    }
                    Some("stop") if !ok && self.stopping => {
                        self.stopping = false;
                        self.emit(json!({"type":"rejected","command":"abort","text":"Claude could not stop the turn."}));
                    }
                    _ => {}
                }
            }
            _ if !self.active || record["parent_tool_use_id"].is_string() => {}
            "system" if record["subtype"] == "init" => {
                if let Some(mode) = record["permissionMode"].as_str() {
                    self.emit(json!({"type":"permissions","mode":mode}));
                }
            }
            "stream_event" if record["event"]["delta"]["type"] == "text_delta" => {
                if let Some(text) = record["event"]["delta"]["text"].as_str() {
                    self.emit(json!({"type":"delta","text":text}));
                }
            }
            "assistant" | "user" => {
                for block in record["message"]["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                {
                    match block["type"].as_str() {
                        Some("text") if record["type"] == "assistant" => {
                            if let Some(text) = block["text"].as_str() {
                                self.replied = true;
                                self.emit(json!({"type":"final","text":text}));
                            }
                        }
                        Some("tool_use") => self.emit(json!({"type":"tool","id":block["id"],"name":block["name"],"state":"running"})),
                        Some("tool_result") => self.emit(json!({"type":"tool","id":block["tool_use_id"],"name":"Tool","state":if block["is_error"] == true {"failed"} else {"done"}})),
                        _ => {}
                    }
                }
            }
            "result" => {
                let failed = record["is_error"] == true || record["subtype"] != "success";
                let text = record["result"].as_str().unwrap_or_default();
                let usage = &record["usage"];
                let tokens = [
                    "input_tokens",
                    "output_tokens",
                    "cache_creation_input_tokens",
                    "cache_read_input_tokens",
                ]
                .iter()
                .filter_map(|key| usage[*key].as_u64())
                .reduce(u64::saturating_add);
                if !self.replied && !failed && !text.is_empty() {
                    self.emit(json!({"type":"final","text":text}));
                }
                if let Some(total) = tokens {
                    self.emit(json!({"type":"usage","tokens":total}));
                }
                let error = (failed && !self.stopping).then_some({
                    if text.is_empty() {
                        "Claude turn failed"
                    } else {
                        text
                    }
                });
                self.emit(json!({"type":"settled","aborted":self.stopping,"error":error}));
                self.approvals.clear();
                self.active = false;
                self.stopping = false;
            }
            _ => {}
        }
        Ok(())
    }
}

#[tauri::command]
pub async fn open_claude(
    projects: State<'_, Projects>,
    project_id: usize,
    task_id: usize,
    events: Channel<Value>,
) -> Result<(), String> {
    let task = projects.task(project_id, task_id)?;
    task.claude.open(task.directory()?, events)
}

#[tauri::command]
pub async fn claude_models(
    projects: State<'_, Projects>,
    project_id: usize,
    task_id: usize,
) -> Result<(), String> {
    projects
        .task(project_id, task_id)?
        .claude
        .with_session(|s| {
            if let Some(models) = &s.models {
                s.emit(json!({"type":"models","models":models}));
            }
            Ok(())
        })
}

#[tauri::command]
pub async fn claude_set_model(
    projects: State<'_, Projects>,
    project_id: usize,
    task_id: usize,
    model_id: String,
) -> Result<(), String> {
    projects
        .task(project_id, task_id)?
        .claude
        .with_session(|s| s.select(&model_id))
}

#[tauri::command]
pub async fn claude_prompt(
    projects: State<'_, Projects>,
    project_id: usize,
    task_id: usize,
    message: String,
    images: Vec<String>,
) -> Result<(), String> {
    let task = projects.task(project_id, task_id)?;
    task.directory()?;
    task.claude.with_session(|s| s.prompt(message, images))
}

#[tauri::command]
pub async fn claude_answer(
    projects: State<'_, Projects>,
    project_id: usize,
    task_id: usize,
    id: String,
    value: Value,
) -> Result<(), String> {
    projects
        .task(project_id, task_id)?
        .claude
        .with_session(|s| s.answer(&id, value))
}

#[tauri::command]
pub async fn claude_abort(
    projects: State<'_, Projects>,
    project_id: usize,
    task_id: usize,
) -> Result<(), String> {
    projects
        .task(project_id, task_id)?
        .claude
        .with_session(Session::stop)
}

#[tauri::command]
pub async fn reset_claude(
    projects: State<'_, Projects>,
    project_id: usize,
    task_id: usize,
) -> Result<(), String> {
    projects.task(project_id, task_id)?.claude.shutdown();
    Ok(())
}

#[cfg(test)]
mod tests;
