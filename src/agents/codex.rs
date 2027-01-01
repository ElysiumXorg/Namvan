// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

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

/// Only the subcommand selects exec mode. A prompt, resume ID or option
/// value containing `exec` does not. Stop at unfamiliar option syntax.
pub fn is_exec<'a>(mut args: impl Iterator<Item = &'a str>) -> bool {
    while let Some(arg) = args.next() {
        match arg {
            "exec" | "e" => return true,
            "--no-daemon" | "--no-alt-screen" | "--strict-config" | "--oss" | "--cloud"
            | "--search" | "--worktree" | "--approve-for-me" => {}
            "--config"
            | "--enable"
            | "--disable"
            | "--remote"
            | "--remote-auth-token-env"
            | "--env"
            | "--image"
            | "--model"
            | "--local-provider"
            | "--profile"
            | "--sandbox"
            | "--cd"
            | "--add-dir"
            | "--ask-for-approval" => {
                args.next();
            }
            _ if arg.starts_with("--") && arg.contains('=') => {}
            // Short options accept either a separate or attached value.
            _ if matches!(
                arg.as_bytes(),
                [b'-', b'c' | b'i' | b'm' | b'p' | b's' | b'C' | b'a', ..]
            ) =>
            {
                if arg.len() == 2 {
                    args.next();
                }
            }
            _ => return false,
        }
    }
    false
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
    fn exec_must_be_the_subcommand() {
        for args in [
            &["exec", "resume"][..],
            &["--no-daemon", "exec", "--ephemeral"],
            &["-C", "project space", "--model=small", "e"],
            &["-pwork", "-c", "key=value", "exec"],
        ] {
            assert!(is_exec(args.iter().copied()), "{args:?}");
        }
        for args in [
            &["--no-daemon"][..],
            &["resume", "exec"],
            &["--model", "exec"],
            &["--profile=e", "hello"],
            &["--", "exec"],
            &["explain exec"],
            &["exec-server"],
            &["--unknown", "exec"],
        ] {
            assert!(!is_exec(args.iter().copied()), "{args:?}");
        }
    }

    #[test]
    fn maps_hook_and_notify_events() {
        assert_eq!(status_for_event("PermissionRequest"), Some("waiting"));
        assert_eq!(status_for_event("agent-turn-complete"), Some("idle"));
        assert_eq!(status_for_event("UserPromptSubmit"), Some("working"));
        assert_eq!(status_for_event("nope"), None);
    }
}
