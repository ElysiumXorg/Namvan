//! Codex status from official hook events.
//!
//! The legacy `notify` payload uses `type: agent-turn-complete`. Hooks use
//! `hook_event_name`. Both are accepted so either official mechanism can report.

/// Map a Codex hook or notify payload to a namvan status.
pub fn status_for_event(event: &str) -> Option<&'static str> {
    match event {
        "SessionStart" => Some("idle"),
        "UserPromptSubmit" | "PreToolUse" | "PostToolUse" | "PreModelRequest" => Some("working"),
        "PermissionRequest" => Some("waiting"),
        "Stop" | "Interrupt" | "agent-turn-complete" => Some("idle"),
        "SessionEnd" => Some("done"),
        _ => None,
    }
}

pub fn looks_like_process(name: &str) -> bool {
    let base = name.rsplit('/').next().unwrap_or(name);
    base == "codex" || base.starts_with("codex-")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_hook_and_notify_events() {
        assert_eq!(status_for_event("PermissionRequest"), Some("waiting"));
        assert_eq!(status_for_event("agent-turn-complete"), Some("idle"));
        assert_eq!(status_for_event("UserPromptSubmit"), Some("working"));
        assert_eq!(status_for_event("nope"), None);
    }
}
