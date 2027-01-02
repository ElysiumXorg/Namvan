// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Keep the RPC ID (number or string) and what was requested on the Rust side.
//! The UI can answer a pending question, not construct an approval payload.

use serde_json::{json, Value};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Requests {
    dialogs: HashMap<String, (Value, Kind)>,
    patches: HashMap<String, String>,
}

enum Kind {
    Approval,
    Permissions(Value),
    Input(Vec<String>),
}

impl Requests {
    pub fn patch(&mut self, item: &Value, changes: &Value, done: bool) {
        let Some(id) = item.as_str() else { return };
        if done {
            self.patches.remove(id);
        } else if let Some(changes) = changes.as_array() {
            let text = changes
                .iter()
                .filter_map(|c| {
                    let path = c["path"].as_str()?;
                    let kind = c["kind"]["type"].as_str()?;
                    let moved = c["kind"]["move_path"]
                        .as_str()
                        .map(|p| format!(" → {p}"))
                        .unwrap_or_default();
                    let diff = c["diff"].as_str().unwrap_or_default();
                    Some(format!("{kind}: {path}{moved}\n{diff}"))
                })
                .collect::<Vec<_>>()
                .join("\n");
            self.patches.insert(id.into(), text);
        }
    }

    pub fn open(&mut self, id: &Value, method: &str, params: &Value) -> Option<Value> {
        let key = format!("{}:{id}", params["turnId"].as_str()?);
        let mut dialog = json!({"type":"dialog", "id":key, "method":"approval"});
        let mut details = Vec::new();
        for field in ["reason", "cwd"] {
            if let Some(text) = params[field].as_str() {
                details.push(text.to_owned());
            }
        }
        let kind = match method {
            "item/commandExecution/requestApproval" => {
                dialog["title"] = json!(if params["kind"] == "writeStdin" {
                    "Allow Codex to send terminal input?"
                } else {
                    "Allow this Codex command?"
                });
                if let Some(host) = params["networkApprovalContext"]["host"].as_str() {
                    details.push(format!("Network: {host}"));
                }
                if let Some(command) = params["command"].as_str() {
                    details.push(command.into());
                }
                Kind::Approval
            }
            "item/fileChange/requestApproval" => {
                dialog["title"] = json!("Allow these Codex file changes?");
                if let Some(root) = params["grantRoot"].as_str() {
                    details.push(format!("Write access: {root}"));
                }
                if let Some(patch) = self.patches.get(params["itemId"].as_str()?) {
                    details.push(patch.clone());
                }
                Kind::Approval
            }
            "item/permissions/requestApproval" => {
                dialog["title"] = json!("Allow these permissions for this turn?");
                let permissions = params["permissions"].as_object()?;
                let granted: serde_json::Map<_, _> = permissions
                    .iter()
                    .filter(|(_, v)| !v.is_null())
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                details.push(serde_json::to_string_pretty(&granted).ok()?);
                Kind::Permissions(Value::Object(granted))
            }
            "item/tool/requestUserInput" => {
                let questions = params["questions"].as_array()?;
                let ids = questions
                    .iter()
                    .map(|q| q["id"].as_str().map(str::to_owned))
                    .collect::<Option<Vec<_>>>()?;
                dialog["method"] = json!("questions");
                dialog["title"] = json!("Codex needs your input");
                dialog["fields"] = json!(questions);
                Kind::Input(ids)
            }
            _ => return None,
        };
        dialog["message"] = json!(details.join("\n\n"));
        self.dialogs.insert(key, (id.clone(), kind));
        Some(dialog)
    }

    pub fn resolve(&mut self, request: &Value) -> Option<Value> {
        let (key, _) = self.dialogs.iter().find(|(_, (id, _))| id == request)?;
        let key = key.clone();
        self.dialogs.remove(&key);
        Some(json!({"type":"dismiss", "id":key}))
    }

    pub fn answer(&mut self, key: &str, value: &Value) -> Result<Value, String> {
        let (id, kind) = self
            .dialogs
            .get(key)
            .ok_or("Codex request is no longer active")?;
        let result = match kind {
            Kind::Approval => {
                let decision = match value {
                    Value::Bool(true) => "accept",
                    Value::Bool(false) => "decline",
                    Value::Null => "cancel",
                    _ => return Err("Invalid approval decision".into()),
                };
                json!({"decision":decision})
            }
            Kind::Permissions(permissions) => {
                let granted = if value == true {
                    permissions.clone()
                } else {
                    json!({})
                };
                json!({"permissions":granted, "scope":"turn"})
            }
            Kind::Input(ids) => {
                let mut answers = json!({});
                if !value.is_null() {
                    for (i, id) in ids.iter().enumerate() {
                        let text = value[i].as_str().ok_or("Missing answer")?;
                        answers[id] = json!({"answers":[text]});
                    }
                }
                json!({"answers":answers})
            }
        };
        let response = json!({"id":id, "result":result});
        self.dialogs.remove(key);
        Ok(response)
    }
}
