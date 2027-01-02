// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! One scratch chat per task. Never send RPC to an interactive PTY.

use crate::{models, projects::Projects};
use serde_json::{json, Value};
use std::io::{self, BufRead, BufReader, Write};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use tauri::{ipc::Channel, State};

#[derive(Default)]
pub struct Chat {
    input: Arc<Mutex<Option<ChildStdin>>>,
    reader: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl Chat {
    pub fn shutdown(&self) {
        // Pi can still write final RPC events after stdin EOF. Drain stdout
        // and reap it before the application closes its file descriptors.
        if let Some(mut input) = self.input.lock().unwrap().take() {
            let _ = input.write_all(b"{\"type\":\"abort\"}\n");
        }
        if let Some(reader) = self.reader.lock().unwrap().take() {
            let _ = reader.join();
        }
    }

    fn send(&self, record: Value) -> Result<(), String> {
        let mut guard = self.input.lock().unwrap();
        let stdin = guard.as_mut().ok_or("Pi is not running")?;
        let line = format!("{record}\n");
        stdin
            .write_all(line.as_bytes())
            .map_err(|e| format!("Writing to Pi: {e}"))
    }

    fn open(&self, command: &mut Command, events: Channel<Value>) -> Result<(), String> {
        let mut guard = self.input.lock().unwrap();
        if guard.is_some() {
            return Err("Pi is already running".into());
        }
        let mut child = command
            .args(["--mode", "rpc", "--no-session"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Could not start pi on PATH: {e}"))?;
        *guard = child.stdin.take();
        let stdout = child.stdout.take().unwrap();
        let input = self.input.clone();
        let reader = std::thread::spawn(move || {
            let result = read_events(BufReader::new(stdout), &events);
            let unexpected = input.lock().unwrap().take().is_some();
            let status = child.wait();
            if !unexpected {
                return;
            }
            let message = match result {
                Err(error) => error.to_string(),
                Ok(()) => match status {
                    Ok(code) => {
                        format!("Pi exited ({code}). The next message starts a fresh chat.")
                    }
                    Err(error) => error.to_string(),
                },
            };
            let _ = events.send(json!({"type":"closed", "message":message}));
        });
        *self.reader.lock().unwrap() = Some(reader);
        Ok(())
    }
}

fn read_events(input: impl BufRead, events: &Channel<Value>) -> io::Result<()> {
    for line in input.lines() {
        let event = serde_json::from_str(&line?).map_err(|e| {
            io::Error::new(io::ErrorKind::InvalidData, format!("Invalid Pi RPC: {e}"))
        })?;
        if let Some(update) = project(&event) {
            // The window may already have gone away while Pi shuts down.
            let _ = events.send(update);
        }
    }
    Ok(())
}

// Project just the parts the client displays, not full sessions, reasoning,
// command arguments, environment data or large tool results.
fn project(record: &Value) -> Option<Value> {
    let kind = record["type"].as_str()?;
    let message = &record["message"];
    let update = &record["assistantMessageEvent"];
    Some(match kind {
        "agent_start" => json!({"type":"started"}),
        "agent_settled" => json!({"type":"settled", "aborted":record["aborted"]}),
        "message_update" if update["type"] == "text_delta" => {
            json!({"type":"delta", "text":update["delta"]})
        }
        "message_end" if message["role"] == "assistant" => {
            let text = message["content"]
                .as_array()?
                .iter()
                .filter(|block| block["type"] == "text")
                .filter_map(|block| block["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n");
            let mut result = json!({"type":"final", "text":text, "error":message["errorMessage"]});
            if let Some(total) = message["usage"]["totalTokens"].as_u64() {
                result["tokens"] = json!(total);
            }
            result
        }
        "tool_execution_start" | "tool_execution_end" => {
            let mut tool = json!({
                "type":"tool", "id":record["toolCallId"], "name":record["toolName"],
                "state": if kind == "tool_execution_start" { "running" }
                    else if record["isError"] == true { "failed" } else { "done" }
            });
            if tool["state"] == "done"
                && matches!(record["toolName"].as_str(), Some("edit" | "write"))
            {
                if let Some(patch) = record["result"]["details"]["patch"].as_str() {
                    tool["patch"] = json!(patch);
                }
            }
            tool
        }
        "extension_ui_request" => match record["method"].as_str()? {
            "notify" => json!({"type":"notice", "text":message}),
            "confirm" | "select" | "input" | "editor" => json!({
                "type":"dialog", "id":record["id"], "method":record["method"],
                "title":record["title"], "message":message, "options":record["options"],
                "prefill":record["prefill"], "placeholder":record["placeholder"],
                "timeout":record["timeout"]
            }),
            _ => return None,
        },
        "response" if record["success"] == false => json!({
            "type":"rejected", "command":record["command"], "text":record["error"]
        }),
        "response" if record["command"] == "get_commands" => {
            let Some(commands) = record["data"]["commands"].as_array() else {
                return Some(
                    json!({"type":"rejected","command":"get_commands","text":"Invalid Pi command catalog."}),
                );
            };
            let items: Vec<_> = commands
                .iter()
                .filter_map(|command| {
                    let name = command["name"].as_str()?.strip_prefix("skill:")?;
                    (command["source"] == "skill"
                        && !name.is_empty()
                        && !name.contains(char::is_whitespace))
                    .then(|| json!({"name":name,"description":command["description"].as_str()}))
                })
                .collect();
            json!({"type":"catalog","kind":"skills","items":items})
        }
        "response" if record["command"] == "get_available_models" => {
            let models: Vec<_> = record["data"]["models"]
                .as_array()?
                .iter()
                .filter_map(models::pi)
                .collect();
            json!({"type":"models", "models":models})
        }
        "response" if record["command"] == "get_state" => {
            json!({"type":"model", "model":models::pi(&record["data"]["model"])})
        }
        "response" if record["command"] == "set_model" => {
            json!({"type":"model", "model":models::pi(&record["data"])})
        }
        "response"
            if record["command"] == "prompt" && record["data"]["disposition"] == "handled" =>
        {
            json!({"type":"handled"})
        }
        "response" if record["command"] == "new_session" => {
            json!({"type":"reset", "cancelled":record["data"]["cancelled"]})
        }
        _ => return None,
    })
}

#[tauri::command]
pub async fn open_pi(
    projects: State<'_, Projects>,
    project_id: usize,
    task_id: usize,
    events: Channel<Value>,
) -> Result<(), String> {
    let task = projects.task(project_id, task_id)?;
    task.pi
        .open(&mut crate::projects::agent("pi", task.directory()?), events)
}

#[tauri::command]
pub async fn pi_skills(
    projects: State<'_, Projects>,
    project_id: usize,
    task_id: usize,
) -> Result<(), String> {
    projects
        .task(project_id, task_id)?
        .pi
        .send(json!({"type":"get_commands"}))
}

#[tauri::command]
pub async fn pi_models(
    projects: State<'_, Projects>,
    project_id: usize,
    task_id: usize,
) -> Result<(), String> {
    let task = projects.task(project_id, task_id)?;
    task.pi.send(json!({"type":"get_state"}))?;
    task.pi.send(json!({"type":"get_available_models"}))
}

#[tauri::command]
pub async fn pi_set_model(
    projects: State<'_, Projects>,
    project_id: usize,
    task_id: usize,
    provider: String,
    model_id: String,
) -> Result<(), String> {
    projects
        .task(project_id, task_id)?
        .pi
        .send(json!({"type":"set_model", "provider":provider, "modelId":model_id}))
}

fn prompt_record(message: String, images: &[String]) -> Result<Value, String> {
    let mut prompt = json!({"type":"prompt", "message":message});
    if !images.is_empty() {
        let mut blocks = Vec::new();
        for image in images {
            let (mime, data) = image
                .strip_prefix("data:image/")
                .and_then(|s| s.split_once(";base64,"))
                .ok_or("Invalid image attachment")?;
            blocks.push(json!({"type":"image", "mimeType":format!("image/{mime}"), "data":data}));
        }
        prompt["images"] = Value::Array(blocks);
    }
    Ok(prompt)
}

#[tauri::command]
pub async fn prompt(
    projects: State<'_, Projects>,
    project_id: usize,
    task_id: usize,
    message: String,
    images: Vec<String>,
) -> Result<(), String> {
    let task = projects.task(project_id, task_id)?;
    task.directory()?;
    task.pi.send(prompt_record(message, &images)?)
}

fn dialog_reply(id: String, value: Value) -> Result<Value, String> {
    let mut reply = json!({"type":"extension_ui_response", "id":id});
    match value {
        Value::Bool(_) => reply["confirmed"] = value,
        Value::String(_) => reply["value"] = value,
        Value::Null => reply["cancelled"] = Value::Bool(true),
        _ => return Err("Invalid dialog response".into()),
    }
    Ok(reply)
}

#[tauri::command]
pub async fn answer(
    projects: State<'_, Projects>,
    project_id: usize,
    task_id: usize,
    id: String,
    value: Value,
) -> Result<(), String> {
    projects
        .task(project_id, task_id)?
        .pi
        .send(dialog_reply(id, value)?)
}

#[tauri::command]
pub async fn abort(
    projects: State<'_, Projects>,
    project_id: usize,
    task_id: usize,
) -> Result<(), String> {
    projects
        .task(project_id, task_id)?
        .pi
        .send(json!({"type":"abort"}))
}

#[tauri::command]
pub async fn reset_chat(
    projects: State<'_, Projects>,
    project_id: usize,
    task_id: usize,
) -> Result<(), String> {
    projects
        .task(project_id, task_id)?
        .pi
        .send(json!({"type":"new_session"}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_uses_pi_image_blocks_and_models_wait_for_the_ack() {
        let record = prompt_record("look".into(), &["data:image/png;base64,YQ==".into()]).unwrap();
        assert_eq!(
            record["images"][0],
            json!({"type":"image","mimeType":"image/png","data":"YQ=="})
        );
        assert!(prompt_record("look".into(), &["not an image".into()]).is_err());
        let ack = json!({"type":"response","success":true,"command":"set_model","data":{"id":"x","provider":"p"}});
        assert_eq!(project(&ack).unwrap()["model"]["id"], "x");
    }

    #[test]
    fn shutdown_drains_the_final_event_after_eof() {
        let (tx, rx) = std::sync::mpsc::channel();
        let events = Channel::new(move |body| {
            if let tauri::ipc::InvokeResponseBody::Json(data) = body {
                tx.send(serde_json::from_str::<Value>(&data).unwrap())
                    .unwrap();
            }
            Ok(())
        });
        let mut command = Command::new("sh");
        command.args([
            "-c",
            r#"cat >/dev/null; echo '{"type":"agent_settled","aborted":true}'"#,
        ]);
        let chat = Chat::default();
        chat.open(&mut command, events).unwrap();
        chat.shutdown();
        assert_eq!(
            rx.try_recv().unwrap(),
            json!({"type":"settled", "aborted":true})
        );
        assert!(chat.send(json!({"type":"abort"})).is_err());
    }

    #[test]
    fn projects_only_visible_text_and_tool_status() {
        let message = json!({"type":"message_end", "message": {"role":"assistant", "content":[
            {"type":"thinking", "thinking":"not visible"}, {"type":"text", "text":"ok"}
        ]}});
        assert_eq!(
            project(&message),
            Some(json!({"type":"final", "text":"ok", "error":null}))
        );
        let tool = json!({"type":"tool_execution_end", "toolCallId":"a", "toolName":"read",
            "isError":true, "args":{"path":"not visible"}, "result":"not visible"});
        assert_eq!(
            project(&tool),
            Some(json!({"type":"tool", "name":"read", "id":"a", "state":"failed"}))
        );
    }

    #[test]
    fn only_report_successful_edit_patches_and_numeric_usage() {
        let mut event = json!({"type":"tool_execution_end", "toolName":"edit", "toolCallId":"i",
            "result":{"details":{"patch":"a patch", "other":"not visible"}}});
        assert_eq!(
            project(&event).unwrap(),
            json!({"type":"tool", "name":"edit", "id":"i",
            "state":"done", "patch":"a patch"})
        );
        event["isError"] = json!(true);
        assert!(project(&event).unwrap().get("patch").is_none());
        event["isError"] = json!(false);
        event["toolName"] = json!("bash");
        assert!(project(&event).unwrap().get("patch").is_none());
        let event = json!({"type":"message_end", "message":{"role":"assistant", "content":[],
            "usage":{"totalTokens":123, "other":"not visible"}}});
        assert_eq!(
            project(&event).unwrap(),
            json!({"type":"final", "text":"", "error":null, "tokens":123})
        );
    }

    #[test]
    fn skill_picker_omits_commands_and_source_paths() {
        let reply = json!({"type":"response","command":"get_commands","success":true,"data":{"commands":[
            {"name":"skill:review","source":"skill","description":"Check","sourceInfo":{"path":"private"}},
            {"name":"other","source":"extension"}, {"name":"skill:fake","source":"prompt"}
        ]}});
        assert_eq!(
            project(&reply).unwrap(),
            json!({"type":"catalog","kind":"skills","items":[{"name":"review","description":"Check"}]})
        );
    }

    #[test]
    fn acceptance_and_agent_end_are_not_completion() {
        assert_eq!(
            project(
                &json!({"type":"response","command":"prompt","success":true,"data":{"disposition":"started"}})
            ),
            None
        );
        assert_eq!(project(&json!({"type":"agent_end","willRetry":true})), None);
        assert_eq!(
            project(&json!({"type":"agent_settled","aborted":false})).unwrap()["type"],
            "settled"
        );
    }

    #[test]
    fn dialog_answers_preserve_ids_and_distinguish_no_from_cancel() {
        for (value, field) in [
            (json!(false), "confirmed"),
            (json!("line\ntwo"), "value"),
            (Value::Null, "cancelled"),
        ] {
            let response = dialog_reply("req".into(), value.clone()).unwrap();
            assert_eq!(response["id"], "req");
            assert_eq!(
                response[field],
                if value.is_null() { json!(true) } else { value }
            );
            assert_eq!(response.to_string().lines().count(), 1);
        }
        assert!(dialog_reply("req".into(), json!({})).is_err());
    }
}
