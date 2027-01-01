// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Claude Code status from official hook events.

/// Map a Claude Code hook payload to a namvan status.
///
/// Unknown events return `None` so the caller can leave the current status alone.
pub fn status_for_event(event: &str, notification_type: Option<&str>) -> Option<&'static str> {
    match event {
        "SessionStart" => Some("idle"),
        "UserPromptSubmit" | "PreToolUse" | "PostToolUse" => Some("working"),
        "PermissionRequest" => Some("waiting"),
        "Notification" => match notification_type.unwrap_or("") {
            "permission_prompt"
            | "elicitation_dialog"
            | "elicitation_url_dialog"
            | "idle_prompt"
            | "agent_needs_input" => Some("waiting"),
            "agent_completed" => Some("idle"),
            _ => None,
        },
        "Stop" | "Interrupt" => Some("idle"),
        "StopFailure" => Some("waiting"),
        "SessionEnd" => Some("done"),
        _ => None,
    }
}

pub fn looks_like_process(name: &str) -> bool {
    let base = name.rsplit('/').next().unwrap_or(name);
    base == "claude" || base.starts_with("claude-")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_hook_events() {
        assert_eq!(status_for_event("UserPromptSubmit", None), Some("working"));
        assert_eq!(
            status_for_event("Notification", Some("permission_prompt")),
            Some("waiting")
        );
        assert_eq!(status_for_event("Stop", None), Some("idle"));
        assert_eq!(status_for_event("SessionEnd", None), Some("done"));
        assert_eq!(status_for_event("SomethingElse", None), None);
    }
}
