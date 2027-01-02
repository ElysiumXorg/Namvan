// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Private stdio connection to a task's Codex App Server. Never attach to
//! a CLI thread or pass arbitrary JSON-RPC methods through the webview.

mod requests;
#[cfg(test)]
mod tests;

use crate::projects::Projects;
use requests::Requests;
use serde_json::{json, Value};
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
            return Err("Codex is already running".into());
        }
        let mut child = crate::projects::agent("codex", folder)
            .arg("app-server")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Could not start codex on PATH: {e}"))?;
        *guard = Some(Session::new(child.stdin.take().unwrap(), folder.into()));
        let stdout = child.stdout.take().unwrap();
        let session = self.session.clone();
        let reader = thread::spawn(move || {
            let mut lines = BufReader::new(stdout).lines();
            let result = lines.try_for_each(|line| -> Result<(), String> {
                let line = line.map_err(|e| e.to_string())?;
                let record =
                    serde_json::from_str(&line).map_err(|e| format!("Invalid Codex RPC: {e}"))?;
                let update = match session.lock().unwrap().as_mut() {
                    Some(active) => active.receive(&record)?,
                    None => return Ok(()), // Draining after stdin EOF.
                };
                if let Some(update) = update {
                    let _ = events.send(update);
                }
                Ok(())
            });
            let unexpected = session.lock().unwrap().take().is_some();
            // Even a protocol error must close stdin and drain the server.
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
                    Ok(code) => format!("Codex exited ({code})"),
                    Err(error) => error.to_string(),
                });
                let _ = events.send(json!({"type":"closed",
                    "message":format!("{reason}. The next message starts a fresh chat.")}));
            }
        });
        *self.reader.lock().unwrap() = Some(reader);
        Ok(())
    }

    fn with_session(
        &self,
        f: impl FnOnce(&mut Session<ChildStdin>) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut guard = self.session.lock().unwrap();
        f(guard.as_mut().ok_or("Codex is not running")?)
    }

    pub fn shutdown(&self) {
        if let Some(mut session) = self.session.lock().unwrap().take() {
            let _ = session.stop();
        }
        if let Some(reader) = self.reader.lock().unwrap().take() {
            let _ = reader.join();
        }
    }
}

struct Session<W> {
    input: W,
    folder: String,
    thread: Option<String>,
    turn: Option<String>,
    first_prompt: Option<Value>,
    initialized: bool,
    catalog: Vec<Value>,
    sequence: u64,
    pending: Option<&'static str>,
    stopping: bool,
    requests: Requests,
}

type Update = Result<Option<Value>, String>;

impl<W: Write> Session<W> {
    fn new(input: W, folder: String) -> Self {
        Self {
            input,
            folder,
            thread: None,
            turn: None,
            first_prompt: None,
            initialized: false,
            catalog: Vec::new(),
            sequence: 0,
            pending: None,
            stopping: false,
            requests: Requests::default(),
        }
    }

    fn send(&mut self, record: Value) -> Result<(), String> {
        let line = format!("{record}\n");
        self.input
            .write_all(line.as_bytes())
            .map_err(|e| format!("Writing to Codex: {e}"))
    }

    // Only one client request can be outstanding. Server requests have their
    // own ID space and are dispatched by method before matching responses.
    fn request(&mut self, method: &'static str, params: Value) -> Result<(), String> {
        self.sequence += 1;
        self.send(json!({"id":self.sequence, "method":method, "params":params}))?;
        self.pending = Some(method);
        Ok(())
    }

    fn ready(&mut self) -> Result<(), String> {
        if !self.initialized {
            return self.request("initialize", json!({
                "clientInfo":{"name":"namvan_desktop", "title":"Namvan", "version":env!("CARGO_PKG_VERSION")},
                "capabilities":null
            }));
        }
        // Listing models must not create a thread or submit a turn.
        if let Some(first) = &self.first_prompt {
            let mut params = json!({"cwd":self.folder,"ephemeral":true});
            if let Some(model) = first.get("model") {
                params["model"] = model.clone();
            }
            self.request("thread/start", params)
        } else {
            self.request("model/list", json!({}))
        }
    }

    fn models(&mut self) -> Result<(), String> {
        if self.pending.is_some() || self.turn.is_some() {
            return Err("Codex is already working".into());
        }
        self.catalog.clear();
        self.ready()
    }

    fn prompt(
        &mut self,
        message: String,
        images: Vec<String>,
        model: Option<String>,
    ) -> Result<(), String> {
        if self.pending.is_some() || self.turn.is_some() {
            return Err("Codex is already working".into());
        }
        let mut input = vec![json!({"type":"text", "text":message, "text_elements":[]})];
        for image in images {
            if !image.starts_with("data:image/") {
                return Err("Invalid image attachment".into());
            }
            input.push(json!({"type":"image", "url":image}));
        }
        let mut params = json!({});
        params["input"] = Value::Array(input);
        if let Some(model) = model {
            params["model"] = Value::String(model);
        }
        if self.thread.is_none() {
            self.first_prompt = Some(params);
            return self.ready();
        }
        self.start_turn(params)
    }

    fn start_turn(&mut self, mut params: Value) -> Result<(), String> {
        params["threadId"] = json!(self.thread);
        self.request("turn/start", params)
    }

    fn stop(&mut self) -> Result<(), String> {
        if self.stopping || (self.turn.is_none() && self.pending.is_none()) {
            return Ok(());
        }
        // Stop can arrive while starting the server or awaiting the turn ID.
        if self.turn.is_some() {
            self.request(
                "turn/interrupt",
                json!({"threadId":self.thread,"turnId":self.turn}),
            )?;
        }
        self.stopping = true;
        Ok(())
    }

    fn response(&mut self, record: &Value) -> Update {
        if record["id"] != self.sequence {
            return Ok(None);
        }
        let Some(method) = self.pending.take() else {
            return Ok(None);
        };
        if let Some(error) = record.get("error") {
            let reason = error["message"].as_str().unwrap_or("Request failed");
            let text = format!("Codex {method}: {reason}");
            self.stopping = false;
            let command = match method {
                "model/list" => "models",
                "turn/start" => "prompt",
                "turn/interrupt" => "abort",
                _ => return Err(text),
            };
            return Ok(Some(
                json!({"type":"rejected", "command":command,"text":text}),
            ));
        }
        let result = &record["result"];
        match method {
            "initialize" => {
                self.send(json!({"method":"initialized"}))?;
                self.initialized = true;
                self.ready()?;
            }
            "model/list" => {
                let models = result["data"]
                    .as_array()
                    .ok_or("Invalid Codex model list")?;
                self.catalog
                    .extend(models.iter().filter_map(crate::models::codex));
                if let Some(cursor) = result["nextCursor"].as_str() {
                    self.request("model/list", json!({"cursor":cursor}))?;
                } else {
                    return Ok(Some(
                        json!({"type":"models", "models":std::mem::take(&mut self.catalog)}),
                    ));
                }
            }
            "thread/start" => {
                let thread = &result["thread"];
                if thread["ephemeral"] != true || thread["cwd"] != self.folder {
                    return Err("Codex did not start a temporary thread in this project".into());
                }
                self.thread = Some(
                    thread["id"]
                        .as_str()
                        .ok_or("No Codex thread ID")?
                        .to_owned(),
                );
                let message = self.first_prompt.take().ok_or("No pending prompt")?;
                if self.stopping {
                    self.stopping = false;
                    return Ok(Some(json!({"type":"settled", "aborted":true})));
                }
                self.start_turn(message)?;
            }
            "turn/start" => return self.started(&result["turn"]),
            _ => {}
        }
        Ok(None)
    }

    fn started(&mut self, turn: &Value) -> Update {
        self.turn = Some(turn["id"].as_str().ok_or("No Codex turn ID")?.to_owned());
        if std::mem::take(&mut self.stopping) {
            self.stop()?;
        }
        Ok(Some(json!({"type":"started"})))
    }

    fn receive(&mut self, record: &Value) -> Update {
        let Some(method) = record["method"].as_str() else {
            return self.response(record);
        };
        let params = &record["params"];
        let own_thread =
            self.thread.is_some() && params["threadId"].as_str() == self.thread.as_deref();
        let own_turn =
            own_thread && self.turn.is_some() && params["turnId"].as_str() == self.turn.as_deref();
        if let Some(id) = record.get("id") {
            if own_turn {
                if let Some(dialog) = self.requests.open(id, method, params) {
                    return Ok(Some(dialog));
                }
            }
            self.send(
                json!({"id":id,"error":{"code":-32601,"message":"Unsupported Codex request"}}),
            )?;
            return Ok(Some(
                json!({"type":"notice","text":format!("Unsupported Codex request: {method}")}),
            ));
        }
        // Account notifications have no thread ID. Only forward window
        // counters, not account, plan, credit or billing information.
        if method == "account/rateLimits/updated" {
            let limits = &params["rateLimits"];
            let windows: Vec<_> = ["primary", "secondary"]
                .iter()
                .filter_map(|key| {
                    let window = &limits[*key];
                    let used = window["usedPercent"].as_f64()?;
                    Some(
                        json!({"used":used,"minutes":window["windowDurationMins"].as_u64(),
                    "reset":window["resetsAt"].as_u64()}),
                    )
                })
                .collect();
            return Ok(Some(json!({"type":"quota", "windows":windows})));
        }
        if !own_thread {
            return Ok(None);
        }
        let turn = &params["turn"];
        match method {
            "thread/closed" => return Err("Codex closed this thread".into()),
            "serverRequest/resolved" => return Ok(self.requests.resolve(&params["requestId"])),
            // Some servers notify before replying. Treat either as the first
            // confirmation; a late acknowledgement cannot restart a turn.
            "turn/started" if self.pending == Some("turn/start") => {
                self.pending = None;
                return self.started(turn);
            }
            "turn/completed"
                if self.turn.is_some() && turn["id"].as_str() == self.turn.as_deref() =>
            {
                self.pending = None;
                self.stopping = false;
                self.turn = None;
                self.requests = Requests::default();
                let error = if turn["status"] == "failed" {
                    Some(
                        turn["error"]["message"]
                            .as_str()
                            .unwrap_or("Codex turn failed"),
                    )
                } else {
                    None
                };
                return Ok(Some(
                    json!({"type":"settled", "aborted":turn["status"] == "interrupted", "error":error}),
                ));
            }
            _ if !own_turn => return Ok(None),
            _ => {}
        }
        Ok(match method {
            "turn/diff/updated" => params["diff"]
                .as_str()
                .map(|patch| json!({"type":"patch", "patch":patch})),
            "thread/tokenUsage/updated" => params["tokenUsage"]["total"]["totalTokens"]
                .as_u64()
                .map(|total| json!({"type":"tokens", "total":total})),
            "item/agentMessage/delta" => Some(json!({"type":"delta","text":params["delta"]})),
            "item/started" | "item/completed" => {
                let item = &params["item"];
                let done = method == "item/completed";
                if item["type"] == "fileChange" {
                    self.requests.patch(&item["id"], &item["changes"], done);
                }
                project(item, done)
            }
            "item/fileChange/patchUpdated" => {
                self.requests
                    .patch(&params["itemId"], &params["changes"], false);
                None
            }
            "error" if params["willRetry"] == true => {
                Some(json!({"type":"notice", "text":"Codex is retrying…"}))
            }
            _ => None,
        })
    }
}

// No reasoning, tool inputs, stdout or raw server records in the transcript.
fn project(item: &Value, done: bool) -> Option<Value> {
    let name = match item["type"].as_str()? {
        "agentMessage" if done => {
            let mut message = json!({"type":"final", "text":item["text"]});
            // Async questions are part of a message, not server requests.
            // The answer is ordinary input on the next turn, with no RPC ID.
            if item["delivery"] == "async" {
                let mut questions = Vec::new();
                for question in item["questions"].as_array().into_iter().flatten() {
                    let Some(title) = question["title"].as_str().filter(|s| !s.trim().is_empty())
                    else {
                        continue;
                    };
                    let options: Vec<_> = question["options"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .collect();
                    questions.push(json!({"title":title, "options":options}));
                }
                if !questions.is_empty() {
                    message["followUps"] = Value::Array(questions);
                }
            }
            return Some(message);
        }
        "commandExecution" => "Command",
        "fileChange" => "File changes",
        "webSearch" => "Web search",
        "mcpToolCall" | "dynamicToolCall" | "collabAgentToolCall" => item["tool"].as_str()?,
        _ => return None,
    };
    let state = if !done {
        "running"
    } else if matches!(
        item["status"].as_str(),
        Some("failed" | "declined" | "cancelled")
    ) || item["success"] == false
    {
        "failed"
    } else {
        "done"
    };
    Some(json!({"type":"tool", "name":name, "state":state, "id":item["id"]}))
}

#[tauri::command]
pub async fn open_codex(
    projects: State<'_, Projects>,
    project_id: usize,
    task_id: usize,
    events: Channel<Value>,
) -> Result<(), String> {
    let task = projects.task(project_id, task_id)?;
    task.codex.open(task.directory()?, events)
}

#[tauri::command]
pub async fn codex_models(
    projects: State<'_, Projects>,
    project_id: usize,
    task_id: usize,
) -> Result<(), String> {
    projects
        .task(project_id, task_id)?
        .codex
        .with_session(Session::models)
}

#[tauri::command]
pub async fn codex_prompt(
    projects: State<'_, Projects>,
    project_id: usize,
    task_id: usize,
    message: String,
    images: Vec<String>,
    model: Option<String>,
) -> Result<(), String> {
    let task = projects.task(project_id, task_id)?;
    task.directory()?;
    task.codex
        .with_session(|session| session.prompt(message, images, model))
}

#[tauri::command]
pub async fn codex_answer(
    projects: State<'_, Projects>,
    project_id: usize,
    task_id: usize,
    id: String,
    value: Value,
) -> Result<(), String> {
    projects
        .task(project_id, task_id)?
        .codex
        .with_session(|session| {
            let response = session.requests.answer(&id, &value)?;
            session.send(response)
        })
}

#[tauri::command]
pub async fn codex_abort(
    projects: State<'_, Projects>,
    project_id: usize,
    task_id: usize,
) -> Result<(), String> {
    projects
        .task(project_id, task_id)?
        .codex
        .with_session(Session::stop)
}

#[tauri::command]
pub async fn reset_codex(
    projects: State<'_, Projects>,
    project_id: usize,
    task_id: usize,
) -> Result<(), String> {
    projects.task(project_id, task_id)?.codex.shutdown();
    Ok(())
}
