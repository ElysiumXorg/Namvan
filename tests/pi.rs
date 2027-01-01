// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Pi detection, status extension setup, and resume.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

static NEXT: AtomicU64 = AtomicU64::new(1);

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_namvan"))
}

struct Harness {
    home: PathBuf,
    user_home: PathBuf,
}

impl Harness {
    fn new() -> Self {
        let id = NEXT.fetch_add(1, Ordering::SeqCst);
        let stamp = format!("{}-{}-{}", std::process::id(), id, now_nanos());
        let home = std::env::temp_dir().join(format!("namvan-pi-{stamp}"));
        let user_home = std::env::temp_dir().join(format!("namvan-pi-home-{stamp}"));
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&user_home).unwrap();
        Self { home, user_home }
    }

    fn cmd(&self) -> Command {
        let mut c = Command::new(bin());
        c.arg("--home").arg(&self.home);
        c.env("NAMVAN_HOME", &self.home);
        c.env("HOME", &self.user_home);
        c.env("PI_CODING_AGENT_DIR", self.user_home.join("pi-agent"));
        c.env_remove("NAMVAN");
        c.env_remove("NAMVAN_SESSION_ID");
        c.env_remove("NAMVAN_SESSION");
        c.env_remove("NAMVAN_PARENT");
        c.env_remove("CODEX_HOME");
        c
    }

    fn run_ok(&self, args: &[&str]) -> String {
        let out = self.cmd().args(args).output().expect("run namvan");
        assert!(
            out.status.success(),
            "namvan {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = self.cmd().args(["daemon", "stop"]).output();
        let _ = fs::remove_dir_all(&self.home);
        let _ = fs::remove_dir_all(&self.user_home);
    }
}

fn now_nanos() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos()
}

fn write_exec(path: &std::path::Path, body: &str) {
    fs::write(path, body).unwrap();
    let mut perm = fs::metadata(path).unwrap().permissions();
    perm.set_mode(0o755);
    fs::set_permissions(path, perm).unwrap();
}

fn wait_info(h: &Harness, name: &str, needle: &str) -> String {
    let start = Instant::now();
    loop {
        let out = h.cmd().args(["info", name, "--json"]).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        if text.contains(needle) {
            return text;
        }
        if start.elapsed() > Duration::from_secs(3) {
            panic!("info {name} missing {needle}: {text}");
        }
        thread::sleep(Duration::from_millis(40));
    }
}

fn wait_screen(h: &Harness, name: &str, needle: &str) {
    let start = Instant::now();
    loop {
        let out = h.cmd().args(["screen", name]).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        if text.contains(needle) {
            return;
        }
        if start.elapsed() > Duration::from_secs(3) {
            panic!("screen {name} missing {needle}: {text}");
        }
        thread::sleep(Duration::from_millis(40));
    }
}

#[test]
fn pi_hook_updates_status_and_session_id() {
    let h = Harness::new();
    h.run_ok(&["daemon", "start"]);
    h.run_ok(&["start", "--name", "pi-sim", "--", "sh", "-c", "sleep 20"]);

    let mut hook = h
        .cmd()
        .env("NAMVAN_SESSION", "pi-sim")
        .args([
            "hook",
            "pi",
            r#"{"hook_event_name":"ui_prompt_start","session_id":"sesspi1","busy":true}"#,
        ])
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    assert!(hook.wait().unwrap().success());
    let info = wait_info(&h, "pi-sim", "\"status\":\"waiting\"");
    assert!(info.contains("\"agent\":\"pi\""), "{info}");
    assert!(info.contains("\"has_agent_session\":true"), "{info}");
    assert!(!info.contains("sesspi1"));
    assert!(!h.run_ok(&["list", "--json"]).contains("sesspi1"));

    let settled = h
        .cmd()
        .env("NAMVAN_SESSION", "pi-sim")
        .args([
            "hook",
            "pi",
            r#"{"hook_event_name":"agent_settled","session_id":"sesspi1","busy":false}"#,
        ])
        .output()
        .unwrap();
    assert!(settled.status.success());
    wait_info(&h, "pi-sim", "\"status\":\"idle\"");

    let waited = h
        .cmd()
        .args(["wait", "pi-sim", "--until", "idle", "--timeout", "1000"])
        .output()
        .unwrap();
    assert!(
        waited.status.success(),
        "{}",
        String::from_utf8_lossy(&waited.stderr)
    );
}

#[test]
fn detects_pi_started_from_a_shell() {
    let h = Harness::new();
    // Process discovery must preserve argv boundaries in script paths.
    let stub_dir = h.user_home.join("agent tools");
    fs::create_dir_all(&stub_dir).unwrap();
    write_exec(&stub_dir.join("pi"), "#!/bin/sh\nsleep 20\n");
    let path = format!(
        "{}:{}",
        stub_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let start = h
        .cmd()
        .env("PATH", &path)
        .args(["daemon", "start"])
        .output()
        .unwrap();
    assert!(start.status.success());
    let started = h
        .cmd()
        .env("PATH", &path)
        .args([
            "start",
            "--name",
            "shell-pi",
            "--",
            "sh",
            "-c",
            "read tool; \"$tool\"",
        ])
        .output()
        .unwrap();
    assert!(
        started.status.success(),
        "{}",
        String::from_utf8_lossy(&started.stderr)
    );
    // The launch arguments contain no agent name. Detection has to consult the process tree.
    h.run_ok(&["send", "shell-pi", "--", "pi"]);
    let info = wait_info(&h, "shell-pi", "\"agent\":\"pi\"");
    assert!(info.contains("\"agent\":\"pi\""), "{info}");
}

#[test]
fn setup_installs_pi_and_skips_missing_agents() {
    let h = Harness::new();
    let stub_dir = h.user_home.join("bin");
    fs::create_dir_all(&stub_dir).unwrap();
    write_exec(&stub_dir.join("pi"), "#!/bin/sh\nexit 0\n");
    let path = stub_dir.display().to_string();

    let foreign = h
        .user_home
        .join("pi-agent")
        .join("extensions")
        .join("other.js");
    fs::create_dir_all(foreign.parent().unwrap()).unwrap();
    fs::write(&foreign, "export default function () {}\n").unwrap();

    let setup = h
        .cmd()
        .env("PATH", &path)
        .args(["agents", "setup"])
        .output()
        .unwrap();
    let report = String::from_utf8_lossy(&setup.stdout);
    assert!(setup.status.success(), "{report}");
    assert!(report.contains("pi: installed"), "{report}");
    assert!(
        !h.user_home.join(".codex").exists(),
        "created stray codex config"
    );
    assert!(
        !h.user_home.join(".claude").exists(),
        "created stray claude config"
    );
    let extension = h
        .user_home
        .join("pi-agent")
        .join("extensions")
        .join("namvan.js");
    let text = fs::read_to_string(&extension).unwrap();
    assert!(text.contains("namvan-status-extension"), "{text}");
    assert!(text.contains("GPL-3.0-only"));
    assert!(text.contains("NOTICE.md"));
    assert!(text.contains("hook"), "{text}");
    assert!(foreign.exists());

    let again = h
        .cmd()
        .env("PATH", &path)
        .args(["agents", "setup"])
        .output()
        .unwrap();
    let again = String::from_utf8_lossy(&again.stdout);
    assert!(again.contains("already installed"), "{again}");

    let status = h
        .cmd()
        .env("PATH", &path)
        .args(["agents", "status"])
        .output()
        .unwrap();
    let status = String::from_utf8_lossy(&status.stdout);
    assert!(status.contains("pi: installed"), "{status}");
    assert!(!status.contains("codex"), "{status}");
    assert!(!status.contains("claude"), "{status}");

    let doctor = h.cmd().env("PATH", &path).arg("doctor").output().unwrap();
    let doctor = String::from_utf8_lossy(&doctor.stdout);
    assert!(!doctor.contains("codex"), "{doctor}");
    assert!(!doctor.contains("claude"), "{doctor}");

    let uninstall = h
        .cmd()
        .env("PATH", &path)
        .args(["agents", "uninstall"])
        .output()
        .unwrap();
    assert!(uninstall.status.success());
    assert!(!extension.exists());
    assert!(foreign.exists());
}

#[test]
fn setup_does_not_clobber_a_foreign_pi_extension() {
    let h = Harness::new();
    let stub_dir = h.user_home.join("bin");
    fs::create_dir_all(&stub_dir).unwrap();
    write_exec(&stub_dir.join("pi"), "#!/bin/sh\nexit 0\n");
    let path = h
        .user_home
        .join("pi-agent")
        .join("extensions")
        .join("namvan.js");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "export default function () { return 1; }\n").unwrap();

    let setup = h
        .cmd()
        .env("PATH", stub_dir.display().to_string())
        .args(["agents", "setup"])
        .output()
        .unwrap();
    let report = String::from_utf8_lossy(&setup.stdout);
    assert!(report.contains("not the namvan extension"), "{report}");
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("return 1"), "{text}");
}

#[test]
fn resume_pi_uses_session_flag_and_saved_directory() {
    let h = Harness::new();
    let stub_dir = h.user_home.join("bin");
    let work = h.user_home.join("project");
    fs::create_dir_all(&stub_dir).unwrap();
    fs::create_dir_all(&work).unwrap();
    write_exec(
        &stub_dir.join("pi"),
        "#!/bin/sh\nif [ \"$1\" = --session ]; then pwd -P > \"$HOME/resume-cwd\"; fi\nprintf 'PI-ARGS:%s\\n' \"$*\"\nsleep 20\n",
    );
    let path = format!(
        "{}:{}",
        stub_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let start = h
        .cmd()
        .env("PATH", &path)
        .args(["daemon", "start"])
        .output()
        .unwrap();
    assert!(start.status.success());
    let started = h
        .cmd()
        .env("PATH", &path)
        .current_dir(&work)
        .args([
            "start",
            "--name",
            "agent",
            "--",
            "pi",
            "--model",
            "secret-flag",
        ])
        .output()
        .unwrap();
    assert!(
        started.status.success(),
        "{}",
        String::from_utf8_lossy(&started.stderr)
    );
    wait_screen(&h, "agent", "PI-ARGS:--model secret-flag");

    let hook = h
        .cmd()
        .env("NAMVAN_SESSION", "agent")
        .args([
            "hook",
            "pi",
            r#"{"hook_event_name":"session_start","session_id":"sess-pi-9","busy":false}"#,
        ])
        .output()
        .unwrap();
    assert!(hook.status.success());
    wait_info(&h, "agent", "\"has_agent_session\":true");

    h.run_ok(&["daemon", "stop"]);
    let restart = h
        .cmd()
        .env("PATH", &path)
        .args(["daemon", "start"])
        .output()
        .unwrap();
    assert!(restart.status.success());

    let resumed = h
        .cmd()
        .env("PATH", &path)
        .args(["resume", "agent"])
        .output()
        .unwrap();
    assert!(
        resumed.status.success(),
        "{}",
        String::from_utf8_lossy(&resumed.stderr)
    );
    wait_screen(&h, "agent", "PI-ARGS:--session sess-pi-9");
    let screen = h.run_ok(&["screen", "agent"]);
    // Terminal wrapping and macOS's /var symlink must not affect the comparison.
    let cwd = fs::read_to_string(h.user_home.join("resume-cwd")).unwrap();
    assert_eq!(PathBuf::from(cwd.trim_end()), work.canonicalize().unwrap());
    assert!(
        !screen.contains("secret-flag"),
        "resume replayed the original flags: {screen}"
    );
}

#[test]
fn pi_conversation_keeps_the_directory_where_it_started_inside_a_shell() {
    let h = Harness::new();
    let project = h.user_home.join("nested project");
    fs::create_dir(&project).unwrap();
    let pi = h.user_home.join("pi");
    write_exec(
        &pi,
        r#"#!/bin/sh
"$1" hook pi '{"hook_event_name":"session_start","session_id":"from-shell"}'
"#,
    );
    // The shell changes directory both before and after the conversation. Neither
    // the initial directory nor a later sample of the shell belongs to this ID.
    h.run_ok(&[
        "start",
        "--name",
        "shell",
        "--",
        "sh",
        "-c",
        r#"cd "$HOME/nested project" && "$HOME/pi" "$1" && cd .. && echo RETURNED && cat"#,
        "sh",
        bin().to_str().unwrap(),
    ]);
    wait_screen(&h, "shell", "RETURNED");
    let info = wait_info(&h, "shell", "\"has_agent_session\":true");
    assert!(!info.contains("nested project") && !info.contains("from-shell"));
    // Let the timer sample the live shell before shutdown saves the final state.
    let start = Instant::now();
    while !fs::read_to_string(h.home.join("state.json"))
        .unwrap()
        .contains("from-shell")
    {
        assert!(start.elapsed() < Duration::from_secs(5));
        thread::sleep(Duration::from_millis(100));
    }
    h.run_ok(&["daemon", "stop"]);
    let cwd = project.canonicalize().unwrap();
    for file in ["state.json", "recovery.json"] {
        let saved = fs::read_to_string(h.home.join(file)).unwrap();
        assert!(saved.contains("\"agent_session\":\"from-shell\""), "{file}");
        assert!(
            saved.contains(&format!("\"cwd\":\"{}\"", cwd.display())),
            "{file}"
        );
    }
}

#[test]
fn failed_resume_keeps_the_saved_directory_and_id_for_retry() {
    let h = Harness::new();
    let work = h.user_home.join("project");
    let bin_dir = h.user_home.join("bin");
    fs::create_dir(&bin_dir).unwrap();
    let agent = bin_dir.join("pi");
    let ready = "#!/bin/sh\nprintf 'STARTED:%s\\n' \"$*\"\nsleep 20\n";
    write_exec(&agent, ready);
    fs::write(h.home.join("state.json"), format!(
        r#"{{"sessions":[{{"name":"retry","agent":"pi","agent_session":"saved-nine","cwd":"{}","cols":97,"rows":27}}]}}"#,
        work.display())).unwrap();
    let path = format!("{}:{}", bin_dir.display(), std::env::var("PATH").unwrap());
    let start = h
        .cmd()
        .env("PATH", &path)
        .args(["daemon", "start"])
        .output()
        .unwrap();
    assert!(start.status.success());
    let resume = || h.cmd().args(["resume", "retry"]).output().unwrap();
    assert!(!resume().status.success(), "missing working directory");
    fs::create_dir(&work).unwrap();
    write_exec(&agent, "#!/nonexistent/namvan-interpreter\n");
    assert!(!resume().status.success(), "exec failure");
    let info = h.run_ok(&["info", "retry", "--json"]);
    assert!(info.contains("\"restored\":true") && info.contains("\"cols\":97"));
    write_exec(&agent, ready);
    assert!(resume().status.success());
    wait_screen(&h, "retry", "STARTED:--session saved-nine");
    h.run_ok(&["daemon", "stop"]);
    let saved = fs::read_to_string(h.home.join("state.json")).unwrap();
    assert!(saved.contains("saved-nine") && saved.contains("project"));
}

#[test]
fn send_submits_pi_with_carriage_return() {
    let h = Harness::new();
    let stub_dir = h.user_home.join("bin");
    fs::create_dir_all(&stub_dir).unwrap();
    write_exec(
        &stub_dir.join("pi"),
        "#!/bin/sh\nstty raw -echo\nprintf 'READY\\n'\ndd bs=1 count=6 2>/dev/null | od -An -tx1\nsleep 20\n",
    );
    let path = format!(
        "{}:{}",
        stub_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let start = h
        .cmd()
        .env("PATH", &path)
        .args(["daemon", "start"])
        .output()
        .unwrap();
    assert!(start.status.success());
    let started = h
        .cmd()
        .env("PATH", &path)
        .args(["start", "--name", "pi-cr", "--", "pi"])
        .output()
        .unwrap();
    assert!(
        started.status.success(),
        "{}",
        String::from_utf8_lossy(&started.stderr)
    );
    wait_info(&h, "pi-cr", "\"agent\":\"pi\"");
    wait_screen(&h, "pi-cr", "READY");
    let sent = h
        .cmd()
        .env("PATH", &path)
        .args(["send", "pi-cr", "--", "hello"])
        .output()
        .unwrap();
    assert!(
        sent.status.success(),
        "{}",
        String::from_utf8_lossy(&sent.stderr)
    );
    wait_screen(&h, "pi-cr", "0d");
    let screen = h.run_ok(&["screen", "pi-cr"]);
    assert!(
        !screen.contains("0a"),
        "pi submit used newline instead of carriage return: {screen}"
    );
}

#[test]
fn wait_idle_does_not_return_before_a_submitted_turn() {
    let h = Harness::new();
    h.run_ok(&["daemon", "start"]);
    h.run_ok(&["start", "--name", "pi-wait", "--", "sh", "-c", "sleep 20"]);
    let idle = h
        .cmd()
        .env("NAMVAN_SESSION", "pi-wait")
        .args([
            "hook",
            "pi",
            r#"{"hook_event_name":"agent_settled","session_id":"sesswait","busy":false}"#,
        ])
        .output()
        .unwrap();
    assert!(idle.status.success());
    wait_info(&h, "pi-wait", "\"status\":\"idle\"");
    h.run_ok(&["send", "pi-wait", "--", "hello"]);

    let early = h
        .cmd()
        .args(["wait", "pi-wait", "--until", "idle", "--timeout", "400"])
        .output()
        .unwrap();
    assert!(
        !early.status.success(),
        "wait returned idle before the submitted turn could start"
    );

    let working = h
        .cmd()
        .env("NAMVAN_SESSION", "pi-wait")
        .args([
            "hook",
            "pi",
            r#"{"hook_event_name":"agent_start","session_id":"sesswait","busy":true}"#,
        ])
        .output()
        .unwrap();
    assert!(working.status.success());
    wait_info(&h, "pi-wait", "\"status\":\"working\"");
    let settled = h
        .cmd()
        .env("NAMVAN_SESSION", "pi-wait")
        .args([
            "hook",
            "pi",
            r#"{"hook_event_name":"agent_settled","session_id":"sesswait","busy":false}"#,
        ])
        .output()
        .unwrap();
    assert!(settled.status.success());
    let waited = h
        .cmd()
        .args(["wait", "pi-wait", "--until", "idle", "--timeout", "2000"])
        .output()
        .unwrap();
    assert!(
        waited.status.success(),
        "{}",
        String::from_utf8_lossy(&waited.stderr)
    );
}

#[test]
fn hook_is_quiet_when_namvan_is_down() {
    let h = Harness::new();
    let out = h
        .cmd()
        .env("NAMVAN_SESSION", "missing")
        .args([
            "hook",
            "pi",
            r#"{"hook_event_name":"agent_settled","session_id":"sesspi3","busy":false}"#,
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(out.stdout.is_empty());
    assert!(out.stderr.is_empty());
}

#[test]
fn safe_input_waits_until_pi_is_idle() {
    let h = Harness::new();
    h.run_ok(&["daemon", "start"]);
    h.run_ok(&["start", "--name", "pi-in", "--", "cat"]);
    let working = h
        .cmd()
        .env("NAMVAN_SESSION", "pi-in")
        .args([
            "hook",
            "pi",
            r#"{"hook_event_name":"agent_start","session_id":"sesspi2","busy":true}"#,
        ])
        .output()
        .unwrap();
    assert!(working.status.success());
    wait_info(&h, "pi-in", "\"status\":\"working\"");

    let mut send = h
        .cmd()
        .args([
            "msg", "send", "pi-in", "--input", "--safe", "--", "hello-pi",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    thread::sleep(Duration::from_millis(400));
    let screen = h.run_ok(&["screen", "pi-in"]);
    assert!(
        !screen.contains("hello-pi"),
        "safe input arrived while pi was working: {screen}"
    );

    let idle = h
        .cmd()
        .env("NAMVAN_SESSION", "pi-in")
        .args([
            "hook",
            "pi",
            r#"{"hook_event_name":"agent_settled","session_id":"sesspi2","busy":false}"#,
        ])
        .output()
        .unwrap();
    assert!(idle.status.success());
    let status = send.wait().unwrap();
    assert!(status.success());
    wait_screen(&h, "pi-in", "hello-pi");
    let _ = send.stdin.take();
}
