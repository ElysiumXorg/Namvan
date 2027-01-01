// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Opt-in, non-destructive installation of Claude Code, Codex, and pi status hooks.

use crate::agents::pi;
use crate::json::{self, Value};
use crate::persist::backup;
use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub fn setup(namvan_bin: &Path) -> io::Result<String> {
    let mut report = String::new();
    let mut any = false;
    if on_path("claude") {
        any = true;
        install_hooks(
            &claude_settings_path()?,
            &hook_command(namvan_bin, "claude"),
            claude_events(),
            &mut report,
        )?;
    }
    if on_path("codex") {
        any = true;
        install_hooks(
            &codex_hooks_path()?,
            &hook_command(namvan_bin, "codex"),
            codex_events(),
            &mut report,
        )?;
        report.push_str("Codex may ask you to trust the new hooks with /hooks before they run.\n");
    }
    if on_path("pi") {
        any = true;
        install_pi_extension(namvan_bin, &mut report)?;
    }
    if !any {
        report.push_str("no supported agent is installed\n");
    } else {
        report.push_str(
            "Existing hooks were left in place. Backups were written beside each changed file.\n",
        );
    }
    Ok(report)
}

pub fn uninstall() -> io::Result<String> {
    let mut report = String::new();
    remove_hooks_if_present(&claude_settings_path()?, "claude", &mut report)?;
    remove_hooks_if_present(&codex_hooks_path()?, "codex", &mut report)?;
    remove_pi_extension(&mut report)?;
    if report.is_empty() {
        report.push_str("no namvan agent hooks were installed\n");
    }
    Ok(report)
}

pub fn status() -> io::Result<String> {
    let mut report = String::new();
    if on_path("claude") {
        report.push_str(&describe(&claude_settings_path()?, "claude")?);
    }
    if on_path("codex") {
        report.push_str(&describe(&codex_hooks_path()?, "codex")?);
    }
    if on_path("pi") {
        report.push_str(&describe_pi()?);
    }
    if report.is_empty() {
        report.push_str("no supported agent is installed\n");
    }
    Ok(report)
}

/// True when `name` is an executable on PATH.
pub fn on_path(name: &str) -> bool {
    let Ok(path) = env::var("PATH") else {
        return false;
    };
    path.split(':').any(|dir| {
        if dir.is_empty() {
            return false;
        }
        let candidate = Path::new(dir).join(name);
        candidate.is_file()
    })
}

pub fn pi_agent_dir() -> io::Result<PathBuf> {
    if let Ok(dir) = env::var("PI_CODING_AGENT_DIR") {
        if !dir.is_empty() {
            return Ok(PathBuf::from(dir));
        }
    }
    Ok(home()?.join(".pi").join("agent"))
}

fn pi_extension_path() -> io::Result<PathBuf> {
    Ok(pi_agent_dir()?.join("extensions").join("namvan.js"))
}

fn claude_events() -> &'static [&'static str] {
    &[
        "SessionStart",
        "UserPromptSubmit",
        "PreToolUse",
        "PostToolUse",
        "PermissionRequest",
        "Notification",
        "Stop",
        "StopFailure",
        "Interrupt",
        "SessionEnd",
    ]
}

fn codex_events() -> &'static [&'static str] {
    &[
        "SessionStart",
        "UserPromptSubmit",
        "PreToolUse",
        "PostToolUse",
        "PermissionRequest",
        "Stop",
        "Interrupt",
        "SessionEnd",
    ]
}

fn hook_command(namvan_bin: &Path, agent: &str) -> String {
    format!(
        "{} hook {agent}",
        shell_quote(&namvan_bin.display().to_string())
    )
}

fn shell_quote(text: &str) -> String {
    if text
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "/._-".contains(c))
    {
        text.to_string()
    } else {
        format!("'{}'", text.replace('\'', "'\\''"))
    }
}

fn claude_settings_path() -> io::Result<PathBuf> {
    Ok(home()?.join(".claude").join("settings.json"))
}

fn codex_hooks_path() -> io::Result<PathBuf> {
    if let Ok(dir) = env::var("CODEX_HOME") {
        if !dir.is_empty() {
            return Ok(PathBuf::from(dir).join("hooks.json"));
        }
    }
    Ok(home()?.join(".codex").join("hooks.json"))
}

fn home() -> io::Result<PathBuf> {
    env::var("HOME")
        .map(PathBuf::from)
        .map_err(|_| io::Error::new(io::ErrorKind::NotFound, "HOME is not set"))
}

fn install_hooks(
    path: &Path,
    command: &str,
    events: &[&str],
    report: &mut String,
) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let existed = path.try_exists()?;
    let original = if existed {
        fs::read_to_string(path)?
    } else {
        String::new()
    };
    let mut root = if original.trim().is_empty() {
        Value::obj()
    } else {
        json::parse(&original).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?
    };
    if !matches!(root, Value::Object(_)) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} is not a JSON object", path.display()),
        ));
    }
    let mut hooks = root.get("hooks").cloned().unwrap_or_else(Value::obj);
    if !matches!(hooks, Value::Object(_)) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} hooks is not an object", path.display()),
        ));
    }
    let mut added = 0;
    for event in events {
        let mut groups = match hooks.get(event) {
            Some(Value::Array(items)) => items.clone(),
            Some(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{} hook {event} is not an array", path.display()),
                ))
            }
            None => Vec::new(),
        };
        if groups.iter().any(|group| group_has_command(group, command)) {
            hooks.set(event, Value::Array(groups));
            continue;
        }
        groups.push(hook_group(command));
        hooks.set(event, Value::Array(groups));
        added += 1;
    }
    if added == 0 {
        report.push_str(&format!("{} already has namvan hooks\n", path.display()));
        return Ok(());
    }
    if existed {
        backup(path, original.as_bytes())?;
    }
    root.set("hooks", hooks);
    fs::write(path, pretty(&root))?;
    report.push_str(&format!(
        "added {added} namvan hook groups to {}\n",
        path.display()
    ));
    Ok(())
}

fn remove_hooks_if_present(path: &Path, agent: &str, report: &mut String) -> io::Result<()> {
    if !path.exists() {
        return Ok(());
    }
    remove_hooks(path, agent, report)
}

fn remove_hooks(path: &Path, agent: &str, report: &mut String) -> io::Result<()> {
    if !path.exists() {
        report.push_str(&format!("{} is not present\n", path.display()));
        return Ok(());
    }
    let original = fs::read_to_string(path)?;
    let mut root =
        json::parse(&original).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let Some(Value::Object(events)) = root.get("hooks").cloned() else {
        report.push_str(&format!("{} has no namvan hooks\n", path.display()));
        return Ok(());
    };
    let mut hooks = Value::obj();
    let mut removed = 0;
    for (event, value) in events {
        let Value::Array(groups) = value else {
            hooks.set(&event, value);
            continue;
        };
        let mut kept = Vec::new();
        for group in groups {
            if is_namvan_group(&group, agent) {
                removed += 1;
            } else {
                kept.push(group);
            }
        }
        if !kept.is_empty() {
            hooks.set(&event, Value::Array(kept));
        }
    }
    if removed == 0 {
        report.push_str(&format!("{} has no namvan hooks\n", path.display()));
        return Ok(());
    }
    backup(path, original.as_bytes())?;
    if matches!(&hooks, Value::Object(fields) if fields.is_empty()) {
        if let Value::Object(fields) = &mut root {
            fields.retain(|(k, _)| k != "hooks");
        }
    } else {
        root.set("hooks", hooks);
    }
    fs::write(path, pretty(&root))?;
    report.push_str(&format!(
        "removed {removed} namvan hook groups from {}\n",
        path.display()
    ));
    Ok(())
}

fn install_pi_extension(namvan_bin: &Path, report: &mut String) -> io::Result<()> {
    let path = pi_extension_path()?;
    let source = pi::extension_source(&namvan_bin.display().to_string());
    if path.exists() {
        let current = fs::read_to_string(&path)?;
        if !current.contains(pi::EXTENSION_MARKER) {
            report.push_str(&format!(
                "left {} because it is not the namvan extension\n",
                path.display()
            ));
            return Ok(());
        }
        if current == source {
            report.push_str(&format!("pi: already installed ({})\n", path.display()));
            return Ok(());
        }
        backup(&path, current.as_bytes())?;
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&path, source)?;
    report.push_str(&format!("pi: installed ({})\n", path.display()));
    Ok(())
}

fn remove_pi_extension(report: &mut String) -> io::Result<()> {
    let path = pi_extension_path()?;
    if !path.exists() {
        return Ok(());
    }
    let current = fs::read_to_string(&path)?;
    if !current.contains(pi::EXTENSION_MARKER) {
        report.push_str(&format!(
            "left {} because it is not the namvan extension\n",
            path.display()
        ));
        return Ok(());
    }
    fs::remove_file(&path)?;
    report.push_str(&format!("pi: removed ({})\n", path.display()));
    Ok(())
}

fn describe_pi() -> io::Result<String> {
    let path = pi_extension_path()?;
    if path.exists() {
        let text = fs::read_to_string(&path)?;
        if text.contains(pi::EXTENSION_MARKER) {
            return Ok(format!("pi: installed ({})\n", path.display()));
        }
    }
    Ok(format!("pi: not installed ({})\n", path.display()))
}

fn describe(path: &Path, agent: &str) -> io::Result<String> {
    if !path.exists() {
        return Ok(format!("{agent}: not installed ({})\n", path.display()));
    }
    let text = fs::read_to_string(path)?;
    let root = json::parse(&text).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let installed = matches!(root.get("hooks"), Some(Value::Object(events)) if events.iter().any(|(_, value)| {
        value.as_array().is_some_and(|groups| groups.iter().any(|group| is_namvan_group(group, agent)))
    }));
    if installed {
        Ok(format!("{agent}: installed ({})\n", path.display()))
    } else {
        Ok(format!("{agent}: not installed ({})\n", path.display()))
    }
}

fn hook_group(command: &str) -> Value {
    let mut handler = Value::obj();
    handler.set("type", json::s("command"));
    handler.set("command", json::s(command));
    let mut group = Value::obj();
    group.set("hooks", Value::Array(vec![handler]));
    group
}

fn group_has_command(group: &Value, command: &str) -> bool {
    group
        .get("hooks")
        .and_then(Value::as_array)
        .is_some_and(|items| {
            items
                .iter()
                .any(|item| item.get("command").and_then(Value::as_str) == Some(command))
        })
}

// Another program can also have a `hook claude` or `hook codex` subcommand.
// Never remove a mixed group or a command belonging to a different executable.
fn is_namvan_group(group: &Value, agent: &str) -> bool {
    let Some([item]) = group.get("hooks").and_then(Value::as_array) else {
        return false;
    };
    let Some(cmd) = item.get("command").and_then(Value::as_str) else {
        return false;
    };
    let Some(bin) = cmd.strip_suffix(&format!(" hook {agent}")) else {
        return false;
    };
    let bin = bin
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .unwrap_or(bin);
    bin == "namvan" || (bin.starts_with('/') && bin.ends_with("/namvan"))
}

fn pretty(value: &Value) -> String {
    let mut out = String::new();
    write_pretty(value, 0, &mut out);
    out.push('\n');
    out
}

fn write_pretty(value: &Value, indent: usize, out: &mut String) {
    match value {
        Value::Object(fields) if fields.is_empty() => out.push_str("{}"),
        Value::Object(fields) => {
            out.push_str("{\n");
            for (i, (k, v)) in fields.iter().enumerate() {
                out.push_str(&"  ".repeat(indent + 1));
                out.push_str(&json::Value::String(k.clone()).stringify());
                out.push_str(": ");
                write_pretty(v, indent + 1, out);
                if i + 1 != fields.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str(&"  ".repeat(indent));
            out.push('}');
        }
        Value::Array(items) if items.is_empty() => out.push_str("[]"),
        Value::Array(items) => {
            out.push_str("[\n");
            for (i, item) in items.iter().enumerate() {
                out.push_str(&"  ".repeat(indent + 1));
                write_pretty(item, indent + 1, out);
                if i + 1 != items.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str(&"  ".repeat(indent));
            out.push(']');
        }
        other => out.push_str(&other.stringify()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_is_additive_and_uninstall_removes_only_namvan_hooks() {
        let dir = std::env::temp_dir().join(format!("namvan-setup-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join(".claude")).unwrap();
        fs::write(
            dir.join(".claude").join("settings.json"),
            r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"echo keep"}]},{"hooks":[{"type":"command","command":"/tmp/other hook claude"}]}]},"theme":"dark"}"#,
        )
        .unwrap();
        // The functions read HOME. This unit test checks the merge helpers through
        // a direct install into a file path instead.
        let path = dir.join(".claude").join("settings.json");
        let mut report = String::new();
        install_hooks(&path, "/tmp/namvan hook claude", &["Stop"], &mut report).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("echo keep"), "{text}");
        assert!(text.contains("/tmp/namvan hook claude"), "{text}");
        assert!(text.contains("theme"), "{text}");
        remove_hooks(&path, "claude", &mut report).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("echo keep"), "{text}");
        assert!(!text.contains("/tmp/namvan hook claude"), "{text}");
        assert!(text.contains("/tmp/other hook claude"), "{text}");
        let _ = fs::remove_dir_all(&dir);
    }
}
