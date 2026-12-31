//! Process-tree and screen fallback when an agent has not reported through a hook.

use super::{claude, codex, pi};
use std::cell::OnceCell;
use std::collections::HashMap;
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

/// Lazy and scoped to one sweep: sessions share a single process listing.
/// Only the agent type and its ancestors survive parsing, never command lines.
#[derive(Default)]
pub struct Scan(OnceCell<HashMap<i32, AgentKind>>);

impl Scan {
    pub fn find(&self, pid: i32) -> Option<AgentKind> {
        self.0
            .get_or_init(|| agent_ancestors(&process_table()))
            .get(&pid)
            .copied()
    }
}

fn agent_ancestors(table: &HashMap<i32, ProcInfo>) -> HashMap<i32, AgentKind> {
    let mut kinds = HashMap::new();
    for (&pid, info) in table {
        if let Some(kind) = info.agent {
            kinds.insert(pid, kind);
        }
    }
    for info in table.values() {
        let Some(kind) = info.agent else { continue };
        let mut parent = info.ppid;
        while parent > 0 && !kinds.contains_key(&parent) {
            let Some(ancestor) = table.get(&parent) else {
                break;
            };
            kinds.insert(parent, kind);
            parent = ancestor.ppid;
        }
    }
    kinds
}

pub fn kind_from_cmd(cmd: &[String]) -> Option<AgentKind> {
    cmd.iter().find_map(|part| kind_from_text(part))
}

fn kind_from_text(text: &str) -> Option<AgentKind> {
    text.split_whitespace().find_map(kind_from_token)
}

fn kind_from_token(token: &str) -> Option<AgentKind> {
    if claude::looks_like_process(token) {
        return Some(AgentKind::Claude);
    }
    if codex::looks_like_process(token) {
        return Some(AgentKind::Codex);
    }
    if pi::looks_like_process(token) {
        return Some(AgentKind::Pi);
    }
    None
}

struct ProcInfo {
    ppid: i32,
    agent: Option<AgentKind>,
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
        out.insert(
            pid,
            ProcInfo {
                ppid,
                agent: kind_from_text(&command),
            },
        );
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
        let agent = parts.find_map(kind_from_token);
        out.insert(pid, ProcInfo { ppid, agent });
    }
    out
}

/// Conservative screen check for a prompt that needs the user.
pub fn screen_needs_user(agent: AgentKind, screen: &str) -> bool {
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
    // Codex's welcome screen lists /permissions even when the editor is idle.
    if agent == AgentKind::Codex {
        if codex::screen_needs_user(&tail) {
            return true;
        }
    } else if tail.contains("permission") || tail.contains("approve") {
        return true;
    }
    const NEEDLES: &[&str] = &[
        "do you want to proceed",
        "allow this",
        "[y/n]",
        "yes, and",
        "waiting for approval",
        "press enter to continue",
    ];
    NEEDLES.iter().any(|n| tail.contains(n))
}

/// Fallback status from recent terminal activity and the visible screen.
pub fn fallback_status(recent_output: bool, needs_user: bool) -> &'static str {
    if needs_user {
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
            kind_from_cmd(&["claude".into(), "--resume".into()]),
            Some(AgentKind::Claude)
        );
        assert_eq!(
            kind_from_cmd(&["/usr/local/bin/codex".into()]),
            Some(AgentKind::Codex)
        );
        assert_eq!(
            kind_from_cmd(&["pi".into(), "--session".into(), "abc".into()]),
            Some(AgentKind::Pi)
        );
        assert_eq!(
            kind_from_cmd(&[
                "node".into(),
                "/opt/pi-coding-agent/dist/bundle/cli.js".into()
            ]),
            Some(AgentKind::Pi)
        );
        assert_eq!(kind_from_cmd(&["sh".into()]), None);
    }

    #[test]
    fn one_scan_covers_siblings_without_crossing_session_trees() {
        let table = HashMap::from([
            (
                10,
                ProcInfo {
                    ppid: 1,
                    agent: None,
                },
            ),
            (
                11,
                ProcInfo {
                    ppid: 10,
                    agent: None,
                },
            ),
            (
                12,
                ProcInfo {
                    ppid: 11,
                    agent: Some(AgentKind::Pi),
                },
            ),
            (
                20,
                ProcInfo {
                    ppid: 1,
                    agent: Some(AgentKind::Codex),
                },
            ),
            (
                30,
                ProcInfo {
                    ppid: 1,
                    agent: None,
                },
            ),
        ]);
        let scan = Scan(OnceCell::from(agent_ancestors(&table)));
        assert_eq!(scan.find(10), Some(AgentKind::Pi));
        assert_eq!(scan.find(20), Some(AgentKind::Codex));
        assert_eq!(scan.find(30), None);
    }

    #[test]
    fn codex_help_is_not_a_dialog_but_review_and_resume_are() {
        let needs_user = |text| screen_needs_user(AgentKind::Codex, text);
        assert!(!needs_user(
            "/permissions - choose what Codex is allowed to do\n? for shortcuts"
        ));
        assert!(needs_user(
            "Hooks need review\n1. Review hooks\n2. Trust all and continue"
        ));
        assert!(needs_user(
            "Working directory · resume\n1. Use session directory\n2. Use current directory"
        ));
        assert!(needs_user("Would you like to run the following command?"));
    }

    #[test]
    fn fallback_prefers_a_permission_prompt() {
        assert_eq!(
            fallback_status(
                true,
                screen_needs_user(AgentKind::Claude, "Do you want to proceed?\n1. Yes\n")
            ),
            "waiting"
        );
        assert_eq!(fallback_status(true, false), "working");
        assert_eq!(fallback_status(false, false), "idle");
        let mut screen = String::from("Do you want to proceed?\n");
        screen.push_str(&"\n".repeat(20));
        assert_eq!(
            fallback_status(false, screen_needs_user(AgentKind::Claude, &screen)),
            "waiting"
        );
    }
}
