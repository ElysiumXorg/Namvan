// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Only send picker fields to the webview. Pi model definitions can contain
//! provider headers; Codex's catalog ID need not be its turn model name.

use serde_json::{json, Value};

fn images(input: &Value) -> bool {
    input
        .as_array()
        .is_some_and(|items| items.iter().any(|v| v == "image"))
}

pub fn pi(model: &Value) -> Option<Value> {
    let id = model["id"].as_str()?;
    Some(json!({"id":id, "provider":model["provider"].as_str()?,
        "name":model["name"].as_str().unwrap_or(id), "images":images(&model["input"])}))
}

pub fn codex(model: &Value) -> Option<Value> {
    if model["hidden"] == true {
        return None;
    }
    let id = model["model"].as_str()?;
    Some(
        json!({"id":id,"name":model["displayName"].as_str().unwrap_or(id),
        "images":images(&model["inputModalities"])}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalogs_only_expose_display_fields_and_wire_ids() {
        let model = json!({"id":"catalog", "model":"turn", "provider":"cloud", "input":["image"],
            "headers":{"example":"private"}, "inputModalities":["text"]});
        assert_eq!(
            pi(&model).unwrap(),
            json!({"name":"catalog","provider":"cloud","id":"catalog","images":true})
        );
        assert_eq!(
            codex(&model).unwrap(),
            json!({"name":"turn","id":"turn","images":false})
        );
        assert!(codex(&json!({"model":"hidden","hidden":true})).is_none());
    }
}
