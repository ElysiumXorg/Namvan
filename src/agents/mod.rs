// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Per-agent status detection and opt-in hook setup.

pub mod claude;
pub mod codex;
pub mod detect;
pub mod pi;
pub mod setup;

use crate::json::{self, Value};

pub fn event_name(payload: &Value) -> &str {
    payload
        .get("hook_event_name")
        .and_then(Value::as_str)
        .or_else(|| payload.get("type").and_then(Value::as_str))
        .unwrap_or("")
}

/// Read a hook payload and return the namvan status it implies.
pub fn status_from_payload(agent: &str, payload: &Value) -> Option<&'static str> {
    let event = event_name(payload);
    match agent {
        "claude" => {
            let note = payload.get("notification_type").and_then(Value::as_str);
            claude::status_for_event(event, note)
        }
        "codex" => codex::status_for_event(event),
        "pi" => {
            let busy = payload
                .get("busy")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            pi::status_for_event(event, busy)
        }
        _ => None,
    }
}

pub fn parse_payload(raw: &str) -> Result<Value, String> {
    if let Ok(value) = json::parse(raw) {
        return Ok(value);
    }
    // Official hook payloads can contain floats or large integers. The protocol
    // parser rejects those, so fall back to the string fields status needs.
    let mut value = Value::obj();
    let mut found = false;
    for key in [
        "hook_event_name",
        "notification_type",
        "type",
        "session_id",
        "cwd",
    ] {
        if let Some(text) = json_string_field(raw, key) {
            value.set(key, json::s(&text));
            found = true;
        }
    }
    if found {
        Ok(value)
    } else {
        Err("hook payload is not usable JSON".into())
    }
}

fn json_string_field(raw: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let mut rest = raw;
    while let Some(at) = rest.find(&needle) {
        let after = rest[at + needle.len()..].trim_start();
        let Some(after) = after.strip_prefix(':') else {
            rest = &rest[at + needle.len()..];
            continue;
        };
        let after = after.trim_start();
        let after = after.strip_prefix('"')?;
        let mut out = String::new();
        let mut chars = after.chars();
        while let Some(ch) = chars.next() {
            match ch {
                '"' => return Some(out),
                '\\' => out.push(chars.next()?),
                _ => out.push(ch),
            }
        }
        return None;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_hook_fields_when_payload_contains_a_float() {
        let raw = r#"{"hook_event_name":"Notification","notification_type":"permission_prompt","duration_ms":1.5}"#;
        let payload = parse_payload(raw).unwrap();
        assert_eq!(status_from_payload("claude", &payload), Some("waiting"));
    }
}
