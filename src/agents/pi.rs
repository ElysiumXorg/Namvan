// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Pi status from official extension events.
//!
//! The extension reports the documented event name. `agent_settled` is the
//! idle signal; `ui_prompt_start` is the documented waiting span.

/// Map a pi extension event to a namvan status.
///
/// `busy` is true while a run is in progress, so the end of a UI prompt can
/// return to `working` or `idle`.
pub fn status_for_event(event: &str, busy: bool) -> Option<&'static str> {
    match event {
        "session_start" => Some("idle"),
        "before_agent_start" | "agent_start" | "turn_start" | "tool_execution_start" => {
            Some("working")
        }
        "ui_prompt_start" => Some("waiting"),
        "ui_prompt_end" => Some(if busy { "working" } else { "idle" }),
        "agent_settled" => Some("idle"),
        // session_shutdown also fires for reload, new, resume, and fork while
        // pi keeps running. Process exit is what marks the session done.
        _ => None,
    }
}

/// True when an executable or script path is the pi coding agent.
///
/// npm installs run as `node .../pi-coding-agent/.../cli.js`. A standalone
/// binary is named `pi`. `pip` and other names that merely contain `pi` do not match.
pub fn looks_like_process(text: &str) -> bool {
    let base = text.rsplit('/').next().unwrap_or(text);
    matches!(base, "pi" | "pi-coding-agent")
        || (base == "cli.js" && text.split('/').any(|part| part == "pi-coding-agent"))
}

/// Extension written by `namvan agents setup`. The marker lets uninstall
/// remove only this file.
pub const EXTENSION_MARKER: &str = "namvan-status-extension";

pub fn extension_source(namvan_bin: &str) -> String {
    let bin = js_string(namvan_bin);
    format!(
        r#"// {marker}
// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7: see NOTICE.md (namvan about).
// Reports pi status to namvan. Does nothing unless this process is inside a namvan session.
const NAMVAN = {bin};

export default function (pi) {{
  let busy = false;

  const report = async (eventName, ctx) => {{
    if (!process.env.NAMVAN_SESSION) return;
    let sessionId = "";
    try {{
      sessionId = ctx.sessionManager.getSessionId() || "";
    }} catch (_err) {{}}
    const payload = JSON.stringify({{
      hook_event_name: eventName,
      session_id: sessionId,
      busy,
    }});
    try {{
      await pi.exec(NAMVAN, ["hook", "pi", payload], {{ timeout: 2000 }});
    }} catch (_err) {{}}
  }};

  pi.on("session_start", async (_event, ctx) => {{
    busy = false;
    await report("session_start", ctx);
  }});
  pi.on("before_agent_start", async (_event, ctx) => {{
    busy = true;
    await report("before_agent_start", ctx);
  }});
  pi.on("agent_start", async (_event, ctx) => {{
    busy = true;
    await report("agent_start", ctx);
  }});
  pi.on("tool_execution_start", async (_event, ctx) => {{
    busy = true;
    await report("tool_execution_start", ctx);
  }});
  pi.on("ui_prompt_start", async (_event, ctx) => {{
    await report("ui_prompt_start", ctx);
  }});
  pi.on("ui_prompt_end", async (_event, ctx) => {{
    await report("ui_prompt_end", ctx);
  }});
  pi.on("agent_settled", async (_event, ctx) => {{
    busy = false;
    await report("agent_settled", ctx);
  }});
}}
"#,
        marker = EXTENSION_MARKER,
        bin = bin,
    )
}

fn js_string(text: &str) -> String {
    let mut out = String::from("\"");
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_extension_events() {
        assert_eq!(status_for_event("agent_start", true), Some("working"));
        assert_eq!(status_for_event("ui_prompt_start", true), Some("waiting"));
        assert_eq!(status_for_event("ui_prompt_end", true), Some("working"));
        assert_eq!(status_for_event("ui_prompt_end", false), Some("idle"));
        assert_eq!(status_for_event("agent_settled", false), Some("idle"));
        assert_eq!(status_for_event("session_shutdown", false), None);
        assert_eq!(status_for_event("message_update", true), None);
    }

    #[test]
    fn detects_npm_and_standalone_pi() {
        assert!(looks_like_process("pi"));
        assert!(looks_like_process("/home/ubuntu/.local/bin/pi"));
        assert!(looks_like_process(
            "/home/ubuntu/.local/lib/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js"
        ));
        assert!(!looks_like_process("pip"));
        assert!(!looks_like_process("python"));
    }
}
