//! Process-tree and screen fallback when an agent has not reported through a hook.

use super::{claude, codex, pi};
use std::collections::{HashMap, HashSet};
#[cfg(target_os = "linux")]
use std::fs;
#[cfg(not(target_os = "linux"))]
use std::process::Command;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentKind {
    Claude,
    Codex,
    Pi,
}

impl AgentKind {
    pub fn as_str(self) -> &'static str {
        match self {
            AgentKind::Claude => "claude",
            AgentKind::Codex => "codex",
            AgentKind::Pi => "pi",
        }
    }
}

/// Return the agent running in this session, if the session command or a
/// descendant process looks like Claude Code, Codex, or pi.
pub fn detect_agent(session_pid: i32, cmd: &[String]) -> Option<AgentKind> {
    if let Some(kind) = kind_from_cmd(cmd) {
        return Some(kind);
    }
    let table = process_table();
    let mut stack = vec![session_pid];
    let mut seen = HashSet::new();
    while let Some(pid) = stack.pop() {
        if !seen.insert(pid) {
            continue;
        }
        if let Some(info) = table.get(&pid) {
            if let Some(kind) = kind_from_text(&info.command) {
                return Some(kind);
            }
            for (child, child_info) in &table {
                if child_info.ppid == pid {
                    stack.push(*child);
                }
            }
        }
    }
    None
}

fn kind_from_cmd(cmd: &[String]) -> Option<AgentKind> {
    cmd.iter().find_map(|part| kind_from_text(part))
}

fn kind_from_text(text: &str) -> Option<AgentKind> {
    for token in text.split_whitespace() {
        if claude::looks_like_process(token) {
            return Some(AgentKind::Claude);
        }
        if codex::looks_like_process(token) {
            return Some(AgentKind::Codex);
        }
        if pi::looks_like_process(token) {
            return Some(AgentKind::Pi);
        }
    }
    None
}

struct ProcInfo {
    ppid: i32,
    command: String,
}

fn process_table() -> HashMap<i32, ProcInfo> {
    #[cfg(target_os = "linux")]
    {
        linux_table()
    }
    #[cfg(not(target_os = "linux"))]
    {
        ps_table()
    }
}

#[cfg(target_os = "linux")]
fn linux_table() -> HashMap<i32, ProcInfo> {
    let mut out = HashMap::new();
    let Ok(entries) = fs::read_dir("/proc") else {
        return out;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(|s| s.parse::<i32>().ok()) else {
            continue;
        };
        let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        let ppid = parse_ppid(&stat).unwrap_or(0);
        let cmdline = fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
        let command = if cmdline.is_empty() {
            fs::read_to_string(format!("/proc/{pid}/comm"))
                .unwrap_or_default()
                .trim()
                .to_string()
        } else {
            String::from_utf8_lossy(&cmdline).replace('\0', " ")
        };
        out.insert(pid, ProcInfo { ppid, command });
    }
    out
}

#[cfg(target_os = "linux")]
fn parse_ppid(stat: &str) -> Option<i32> {
    let end = stat.rfind(')')?;
    let rest = stat.get(end + 2..)?;
    rest.split_whitespace().nth(1)?.parse().ok()
}

#[cfg(not(target_os = "linux"))]
fn ps_table() -> HashMap<i32, ProcInfo> {
    let mut out = HashMap::new();
    let Ok(output) = Command::new("ps")
        .args(["-axo", "pid=,ppid=,command="])
        .output()
    else {
        return out;
    };
    let text = String::from_utf8_lossy(&output.stdout);
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(pid) = parts.next().and_then(|s| s.parse().ok()) else {
            continue;
        };
        let Some(ppid) = parts.next().and_then(|s| s.parse().ok()) else {
            continue;
        };
        let command = parts.collect::<Vec<_>>().join(" ");
        out.insert(pid, ProcInfo { ppid, command });
    }
    out
}

/// Conservative screen check for a prompt that needs the user.
pub fn screen_needs_user(screen: &str) -> bool {
    let tail: String = screen
        .lines()
        .rev()
        .filter(|line| !line.trim().is_empty())
        .take(12)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join("\n")
        .to_ascii_lowercase();
    const NEEDLES: &[&str] = &[
        "do you want to proceed",
        "allow this",
        "permission",
        "approve",
        "[y/n]",
        "yes, and",
        "waiting for approval",
        "press enter to continue",
    ];
    NEEDLES.iter().any(|n| tail.contains(n))
}

/// Fallback status from recent terminal activity and the visible screen.
pub fn fallback_status(recent_output: bool, screen: &str) -> &'static str {
    if screen_needs_user(screen) {
        "waiting"
    } else if recent_output {
        "working"
    } else {
        "idle"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_agent_names_in_commands() {
        assert_eq!(
            detect_agent(1, &["claude".into(), "--resume".into()]),
            Some(AgentKind::Claude)
        );
        assert_eq!(
            detect_agent(1, &["/usr/local/bin/codex".into()]),
            Some(AgentKind::Codex)
        );
        assert_eq!(
            detect_agent(1, &["pi".into(), "--session".into(), "abc".into()]),
            Some(AgentKind::Pi)
        );
        assert_eq!(
            detect_agent(
                1,
                &[
                    "node".into(),
                    "/opt/pi-coding-agent/dist/bundle/cli.js".into()
                ]
            ),
            Some(AgentKind::Pi)
        );
        // A pid that is not running, so the process-tree walk cannot see
        // unrelated Claude or Codex processes on the machine.
        assert_eq!(detect_agent(999_999, &["sh".into()]), None);
    }

    #[test]
    fn fallback_prefers_a_permission_prompt() {
        assert_eq!(
            fallback_status(true, "Do you want to proceed?\n1. Yes\n"),
            "waiting"
        );
        assert_eq!(fallback_status(true, "compiling\n"), "working");
        assert_eq!(fallback_status(false, "ready\n"), "idle");
        let mut screen = String::from("Do you want to proceed?\n");
        screen.push_str(&"\n".repeat(20));
        assert_eq!(fallback_status(false, &screen), "waiting");
    }
}
