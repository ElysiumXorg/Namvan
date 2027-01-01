// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Local install checks. Does not start the daemon.

use crate::agents::setup;
use crate::client::{self, Conn};
use crate::paths;
use crate::persist::{self, Config};
use crate::proto;
use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn run(home: &Path) -> i32 {
    let mut failed = 0;
    let mut lines = Vec::new();

    match env::current_exe() {
        Ok(path) => lines.push(format!("ok binary {}", path.display())),
        Err(e) => {
            failed += 1;
            lines.push(format!("fail binary: {e}"));
        }
    }
    lines.push(format!("ok version {}", env!("CARGO_PKG_VERSION")));

    if let Err(e) = paths::ensure_home(home) {
        failed += 1;
        lines.push(format!("fail home {}: {e}", home.display()));
    } else {
        match fs::metadata(home) {
            Ok(meta) => {
                let mode = meta.permissions().mode() & 0o777;
                if mode == 0o700 {
                    lines.push(format!("ok home {} mode 0700", home.display()));
                } else {
                    failed += 1;
                    lines.push(format!(
                        "fail home {} mode {mode:o}, expected 0700",
                        home.display()
                    ));
                }
            }
            Err(e) => {
                failed += 1;
                lines.push(format!("fail home {}: {e}", home.display()));
            }
        }
    }

    let cfg = Config::load(home);
    lines.push(format!(
        "ok config theme={} icons={} resume={}",
        cfg.theme, cfg.icons, cfg.resume
    ));
    match persist::load_state(home) {
        Ok(Some(saved)) if saved.recovered => lines
            .push("warning state.json unavailable; recovery.json contains usable metadata".into()),
        Ok(Some(_)) => lines.push("ok saved state".into()),
        Ok(None) => lines.push("ok no saved state yet".into()),
        Err(e) => {
            failed += 1;
            lines.push(format!("fail saved state ({:?}): preserve state.json, recovery.json and any state.tmp or recovery.tmp files, then restore a valid snapshot before restarting", e.kind()));
        }
    }

    if client::daemon_running(home) {
        match Conn::connect(home).and_then(|mut c| c.request(proto::req(0, "ping"))) {
            Ok(resp) => {
                if let Some(warning) = resp.get("state_warning").and_then(|v| v.as_str()) {
                    lines.push(format!("warning {warning}"));
                }
                let version = resp.get("version").and_then(|v| v.as_str()).unwrap_or("");
                let pid = resp.get("pid").and_then(|v| v.as_i64()).unwrap_or(0);
                if version == env!("CARGO_PKG_VERSION") {
                    lines.push(format!("ok daemon pid={pid} version={version}"));
                } else if version.is_empty() {
                    failed += 1;
                    lines.push(
                        "fail daemon is older than this client; run namvan daemon stop, then start again"
                            .into(),
                    );
                } else {
                    failed += 1;
                    lines.push(format!(
                        "fail daemon version {version} does not match client {}",
                        env!("CARGO_PKG_VERSION")
                    ));
                }
            }
            Err(e) => {
                failed += 1;
                lines.push(format!("fail daemon: {e}"));
            }
        }
        let sock = paths::socket_path(home);
        if let Ok(meta) = fs::metadata(&sock) {
            let mode = meta.permissions().mode() & 0o777;
            if mode == 0o600 {
                lines.push("ok socket mode 0600".into());
            } else {
                failed += 1;
                lines.push(format!("fail socket mode {mode:o}, expected 0600"));
            }
        }
    } else {
        lines.push("ok daemon not running".into());
    }

    check_installed("claude", &mut lines);
    check_installed("codex", &mut lines);
    check_installed("pi", &mut lines);
    match setup::status() {
        Ok(text) => {
            for line in text.lines() {
                lines.push(format!("ok hooks {line}"));
            }
        }
        Err(e) => {
            failed += 1;
            lines.push(format!("fail hooks: {e}"));
        }
    }
    if let Ok(home_dir) = env::var("HOME") {
        if setup::on_path("claude") {
            skill_line(
                &PathBuf::from(&home_dir).join(".claude/skills/namvan/SKILL.md"),
                &mut lines,
            );
        }
        if setup::on_path("pi") || setup::on_path("codex") {
            skill_line(
                &PathBuf::from(&home_dir).join(".agents/skills/namvan/SKILL.md"),
                &mut lines,
            );
        }
    }

    for line in &lines {
        println!("{line}");
    }
    if failed == 0 {
        0
    } else {
        1
    }
}

fn check_installed(name: &str, lines: &mut Vec<String>) {
    if !setup::on_path(name) {
        return;
    }
    match Command::new(name).arg("--version").output() {
        Ok(out) if out.status.success() => {
            let text = String::from_utf8_lossy(&out.stdout);
            let ver = text.lines().next().unwrap_or("").trim();
            lines.push(format!("ok {name} {ver}"));
        }
        Ok(_) => lines.push(format!("note {name} is on PATH but --version failed")),
        Err(_) => lines.push(format!("note {name} is on PATH but could not be started")),
    }
}

fn skill_line(path: &Path, lines: &mut Vec<String>) {
    if path.exists() {
        lines.push(format!("ok skill {}", path.display()));
    } else {
        lines.push(format!("note skill not installed ({})", path.display()));
    }
}
