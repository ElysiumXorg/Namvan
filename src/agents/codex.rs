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

/// Codex treats a burst of typed text and Enter as a multiline paste.
/// Explicit paste boundaries keep the final Enter outside the prompt.
pub fn submit(data: Vec<u8>) -> Vec<u8> {
    let text = data.strip_suffix(b"\n").unwrap_or(&data);
    let text = text.strip_suffix(b"\r").unwrap_or(text);
    if text.is_empty() {
        return vec![b'\r'];
    }
    [b"\x1b[200~", text, b"\x1b[201~\r"].concat()
}

pub fn screen_needs_user(tail: &str) -> bool {
    [
        "permission required",
        "permission request",
        "approve this",
        "would you like to run the following command",
        "trust this folder?",
        "hooks need review",
        "working directory · resume",
        "1. use session directory",
    ]
    .iter()
    .any(|phrase| tail.contains(phrase))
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
