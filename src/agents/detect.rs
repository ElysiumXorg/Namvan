// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Process-tree and screen fallback when an agent has not reported through a hook.

use super::{claude, codex, pi};
use std::cell::OnceCell;
use std::collections::HashMap;
#[cfg(target_os = "linux")]
use std::fs;
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
use std::process::Command;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentKind {
    Claude,
    Codex,
    CodexExec,
    Pi,
}

impl AgentKind {
    pub fn as_str(self) -> &'static str {
        match self {
            AgentKind::Claude => "claude",
            AgentKind::Codex | AgentKind::CodexExec => "codex",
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
    kind_from_argv(cmd.iter().map(String::as_str))
}

/// Inspect an executable or an interpreter's script, never a command string,
/// option value or arbitrary argument (including `namvan hook pi` itself).
fn kind_from_argv<'a>(mut args: impl Iterator<Item = &'a str>) -> Option<AgentKind> {
    let mut program = args.next()?;
    if program.rsplit('/').next()? == "env" {
        program = args.find(|arg| {
            !arg.contains('=') && !matches!(*arg, "-i" | "--ignore-environment" | "--")
        })?;
    }
    if matches!(
        program.rsplit('/').next()?,
        "node" | "nodejs" | "bun" | "sh" | "bash" | "zsh"
    ) {
        program = args.next()?;
        if program.starts_with('-') {
            return None;
        }
    }
    let kind = kind_from_token(program)?;
    if kind == AgentKind::Codex && codex::is_exec(args) {
        return Some(AgentKind::CodexExec);
    }
    Some(kind)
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

#[cfg(target_os = "linux")]
fn process_table() -> HashMap<i32, ProcInfo> {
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
        let agent = if cmdline.is_empty() {
            fs::read_to_string(format!("/proc/{pid}/comm"))
                .ok()
                .and_then(|name| kind_from_token(name.trim()))
        } else {
            kind_from_argv(String::from_utf8_lossy(&cmdline).split_terminator('\0'))
        };
        out.insert(pid, ProcInfo { ppid, agent });
    }
    out
}

#[cfg(target_os = "linux")]
fn parse_ppid(stat: &str) -> Option<i32> {
    let end = stat.rfind(')')?;
    let rest = stat.get(end + 2..)?;
    rest.split_whitespace().nth(1)?.parse().ok()
}

/// Walk only this daemon's descendants, including jobs in other process
/// groups. Even a PID-filtered `ps` can stall input and loses argv boundaries.
#[cfg(target_os = "macos")]
fn process_table() -> HashMap<i32, ProcInfo> {
    let mut out = HashMap::new();
    let root = std::process::id() as i32;
    let capacity = unsafe { libc::proc_listchildpids(root, std::ptr::null_mut(), 0) };
    let arg_max = unsafe { libc::sysconf(libc::_SC_ARG_MAX) };
    if capacity <= 0 || arg_max <= 0 {
        return out;
    }
    let mut buf = vec![0u8; arg_max as usize];
    let mut children = vec![0i32; capacity as usize + 1];
    let mut pids = vec![root];
    let mut i = 0;
    while i < pids.len() {
        let n = unsafe {
            libc::proc_listchildpids(
                pids[i],
                children.as_mut_ptr().cast(),
                std::mem::size_of_val(&children[..]) as i32,
            )
        };
        for &child in children.iter().take(n.max(0) as usize) {
            if child > 0 && child != root && !out.contains_key(&child) {
                let agent = macos_agent(child, &mut buf);
                out.insert(
                    child,
                    ProcInfo {
                        ppid: pids[i],
                        agent,
                    },
                );
                pids.push(child);
            }
        }
        i += 1;
    }
    out
}

#[cfg(target_os = "macos")]
fn macos_agent(pid: i32, buf: &mut [u8]) -> Option<AgentKind> {
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    let mut len = buf.len();
    let rc = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            mib.len() as u32,
            buf.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    // The kernel can also return environment bytes. Never interpret those
    // as arguments, and wipe the scratch space even on a partial read.
    let agent = if rc == 0 && len <= buf.len() {
        kind_from_procargs(&buf[..len])
    } else {
        len = buf.len();
        None
    };
    unsafe { libc::memset_s(buf.as_mut_ptr().cast(), buf.len(), 0, len) };
    agent
}

#[cfg(target_os = "macos")]
fn kind_from_procargs(data: &[u8]) -> Option<AgentKind> {
    // Native argc, executable path, NUL padding, then argc NUL-terminated strings.
    let argc = i32::from_ne_bytes(data.get(..4)?.try_into().ok()?);
    if argc <= 0 {
        return None;
    }
    let path = &data[4..];
    let padding = &path[path.iter().position(|&b| b == 0)?..];
    let argv = &padding[padding.iter().position(|&b| b != 0)?..];
    let args = argv.split_inclusive(|&b| b == 0).take(argc as usize);
    kind_from_argv(args.map_while(|arg| std::str::from_utf8(arg.strip_suffix(&[0])?).ok()))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn process_table() -> HashMap<i32, ProcInfo> {
    let mut out = HashMap::new();
    let mut ps = Command::new("ps");
    ps.arg("-ax");
    let Ok(output) = ps.args(["-o", "pid=,ppid=,command="]).output() else {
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
        let agent = kind_from_argv(parts);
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
    fn exec_mode_follows_the_codex_program_not_arbitrary_arguments() {
        for args in [
            &["codex", "exec"][..],
            &[
                "/bin/sh",
                "/tools/codex",
                "--no-daemon",
                "exec",
                "--ephemeral",
            ],
            &["env", "MODE=x", "node", "/bin/codex", "e"],
        ] {
            assert_eq!(
                kind_from_argv(args.iter().copied()),
                Some(AgentKind::CodexExec)
            );
        }
        assert_eq!(AgentKind::CodexExec.as_str(), "codex");
        assert_eq!(kind_from_argv(["sh", "-c", "codex exec"].into_iter()), None);
        assert_eq!(
            kind_from_argv(["pi", "exec"].into_iter()),
            Some(AgentKind::Pi)
        );
    }

    #[test]
    fn only_program_and_supported_script_positions_identify_an_agent() {
        for args in [
            &["printf", "pi"][..],
            &["echo", "start claude"],
            &["sh", "-c", "codex", "pi"],
            &["namvan", "hook", "pi"],
            &["node", "other.js", "claude"],
            &["env", "TERM=pi", "printf", "codex"],
            &["node", "-e", "pi"],
            &["/opt/pi-coding-agent/tools/printer"],
            &["/bin/echo", "/bin/claude"],
        ] {
            let cmd = args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
            assert_eq!(kind_from_cmd(&cmd), None, "{args:?}");
        }
        assert_eq!(
            kind_from_cmd(&["/usr/bin/env".into(), "TERM=xterm".into(), "pi".into()]),
            Some(AgentKind::Pi)
        );
        assert_eq!(
            kind_from_cmd(&["/bin/sh".into(), "/opt/bin/codex".into()]),
            Some(AgentKind::Codex)
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_preserves_script_paths_and_stops_at_argc() {
        let kind = |argc: i32, tail: &[u8]| {
            let mut raw = argc.to_ne_bytes().to_vec();
            raw.extend_from_slice(b"/bin/sh\0\0\0");
            raw.extend_from_slice(tail);
            kind_from_procargs(&raw)
        };
        assert_eq!(kind(2, b"sh\0/agent tools/pi\0"), Some(AgentKind::Pi));
        assert_eq!(kind(2, b"sh\0/pi tools/helper\0"), None);
        assert_eq!(kind(1, b"sh\0DIR=/tools/pi\0"), None);
        assert_eq!(kind(2, b"sh\0/tools/pi"), None);
        assert_eq!(kind(0, b"pi\0"), None);
        assert_eq!(kind_from_procargs(&[]), None);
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
