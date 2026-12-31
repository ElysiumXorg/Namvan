//! Stage-3 tests for agent status detection and safe message delivery.

use std::fs;
use std::io::Write;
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
        let home = std::env::temp_dir().join(format!("namvan-stage3-{stamp}"));
        let user_home = std::env::temp_dir().join(format!("namvan-stage3-home-{stamp}"));
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&user_home).unwrap();
        let h = Self { home, user_home };
        h.run_ok(&["daemon", "start"]);
        h
    }

    fn cmd(&self) -> Command {
        let mut c = Command::new(bin());
        c.arg("--home").arg(&self.home);
        c.env("NAMVAN_HOME", &self.home);
        c.env("HOME", &self.user_home);
        c.env_remove("NAMVAN_SESSION");
        c.env_remove("NAMVAN_PARENT");
        c.env_remove("CODEX_HOME");
        c.env_remove("PI_CODING_AGENT_DIR");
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

    fn run_env(&self, args: &[&str], session: &str) -> (i32, String, String) {
        let out = self
            .cmd()
            .env("NAMVAN_SESSION", session)
            .args(args)
            .output()
            .expect("run namvan");
        (
            out.status.code().unwrap_or(1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    fn info(&self, name: &str) -> String {
        self.run_ok(&["info", name, "--json"])
    }

    fn wait_info(&self, name: &str, needle: &str, timeout: Duration) -> String {
        let start = Instant::now();
        loop {
            let info = self.info(name);
            if info.contains(needle) {
                return info;
            }
            if start.elapsed() > timeout {
                panic!("timed out waiting for {needle:?} in {name}: {info}");
            }
            thread::sleep(Duration::from_millis(40));
        }
    }

    fn wait_screen_absent_then_present(&self, name: &str, needle: &str) {
        thread::sleep(Duration::from_millis(250));
        let early = self.run_ok(&["screen", name]);
        assert!(
            !early.contains(needle),
            "safe input arrived while the session was still quiet-waiting: {early}"
        );
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = self.cmd().args(["daemon", "stop"]).status();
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

fn hook(h: &Harness, session: &str, agent: &str, payload: &str) {
    let mut child = h
        .cmd()
        .env("NAMVAN_SESSION", session)
        .args(["hook", agent])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(payload.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "hook failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.stdout.is_empty(),
        "hook must print nothing, got {:?}",
        String::from_utf8_lossy(&out.stdout)
    );
}

#[test]
fn simulated_claude_and_codex_hooks_update_status() {
    let h = Harness::new();
    h.run_ok(&[
        "start",
        "--name",
        "claude-sim",
        "--",
        "sh",
        "-c",
        "sleep 20",
    ]);
    h.run_ok(&["start", "--name", "codex-sim", "--", "sh", "-c", "sleep 20"]);

    hook(
        &h,
        "claude-sim",
        "claude",
        r#"{"hook_event_name":"UserPromptSubmit","duration_ms":1.25}"#,
    );
    let info = h.wait_info(
        "claude-sim",
        "\"status\":\"working\"",
        Duration::from_secs(2),
    );
    assert!(info.contains("\"status_source\":\"hook\""), "{info}");

    hook(
        &h,
        "claude-sim",
        "claude",
        r#"{"hook_event_name":"Notification","notification_type":"permission_prompt"}"#,
    );
    let info = h.wait_info(
        "claude-sim",
        "\"status\":\"waiting\"",
        Duration::from_secs(2),
    );
    assert!(info.contains("\"unread\":true"), "{info}");

    let waited = h.run_ok(&[
        "wait",
        "claude-sim",
        "--until",
        "waiting",
        "--timeout",
        "1000",
    ]);
    assert!(waited.contains("waiting"), "{waited}");

    hook(&h, "claude-sim", "claude", r#"{"hook_event_name":"Stop"}"#);
    h.wait_info("claude-sim", "\"status\":\"idle\"", Duration::from_secs(2));

    hook(
        &h,
        "codex-sim",
        "codex",
        r#"{"hook_event_name":"PermissionRequest"}"#,
    );
    h.wait_info(
        "codex-sim",
        "\"status\":\"waiting\"",
        Duration::from_secs(2),
    );

    hook(
        &h,
        "codex-sim",
        "codex",
        r#"{"type":"agent-turn-complete"}"#,
    );
    h.wait_info("codex-sim", "\"status\":\"idle\"", Duration::from_secs(2));
}

#[test]
fn fallback_detects_agent_command_and_permission_screen() {
    let h = Harness::new();
    // Real Claude Code is not installed here. The session command contains the
    // agent name, which is the fallback signal used when hooks are absent.
    h.run_ok(&[
        "start", "--name", "named", "--", "bash", "-c", "sleep 20", "claude",
    ]);
    let info = h.wait_info("named", "\"agent\":\"claude\"", Duration::from_secs(3));
    assert!(info.contains("\"agent\":\"claude\""), "{info}");

    h.run_ok(&[
        "start",
        "--name",
        "prompt",
        "--",
        "bash",
        "-c",
        "printf 'Do you want to proceed?\\n'; sleep 20",
        "claude",
    ]);
    let info = h.wait_info("prompt", "\"status\":\"waiting\"", Duration::from_secs(4));
    assert!(info.contains("\"status_source\":\"fallback\""), "{info}");
}

#[test]
fn safe_input_waits_for_quiet_and_force_delivers_immediately() {
    let h = Harness::new();
    h.run_ok(&[
        "start",
        "--name",
        "typist",
        "--",
        "sh",
        "-c",
        "stty -echo; cat",
    ]);
    thread::sleep(Duration::from_millis(200));
    h.run_ok(&["send", "typist", "--no-enter", "--", "user-is-typing"]);

    let (code, _, err) = h.run_env(
        &["msg", "send", "typist", "--input", "--", "SAFE-MESSAGE"],
        "cli",
    );
    assert_eq!(code, 0, "{err}");
    h.wait_screen_absent_then_present("typist", "SAFE-MESSAGE");
    let start = Instant::now();
    loop {
        let screen = h.run_ok(&["screen", "typist"]);
        if screen.contains("SAFE-MESSAGE") {
            break;
        }
        if start.elapsed() > Duration::from_secs(3) {
            panic!("safe input never arrived: {screen}");
        }
        thread::sleep(Duration::from_millis(40));
    }

    h.run_ok(&["send", "typist", "--no-enter", "--", "still-typing"]);
    let (code, _, err) = h.run_env(
        &[
            "msg",
            "send",
            "typist",
            "--input",
            "--force",
            "--",
            "FORCE-MESSAGE",
        ],
        "cli",
    );
    assert_eq!(code, 0, "{err}");
    let start = Instant::now();
    loop {
        let screen = h.run_ok(&["read", "typist"]);
        if screen.contains("FORCE-MESSAGE") {
            break;
        }
        if start.elapsed() > Duration::from_secs(2) {
            panic!("force input did not arrive promptly: {screen}");
        }
        thread::sleep(Duration::from_millis(30));
    }
}

#[test]
fn child_limit_and_opt_in_setup_are_enforced() {
    let h = Harness::new();
    h.run_ok(&["start", "--name", "parent", "--", "sh", "-c", "sleep 20"]);
    for i in 0..8 {
        let name = format!("kid{i}");
        h.run_ok(&[
            "start", "--name", &name, "--parent", "parent", "--", "sh", "-c", "sleep 20",
        ]);
    }
    let out = h
        .cmd()
        .args([
            "start", "--name", "kid8", "--parent", "parent", "--", "sh", "-c", "sleep 20",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("child session limit"), "{err}");

    let settings = h.user_home.join(".claude").join("settings.json");
    fs::create_dir_all(settings.parent().unwrap()).unwrap();
    fs::write(
        &settings,
        r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"echo keep"}]}]},"theme":"dark"}"#,
    )
    .unwrap();
    let stub_dir = h.user_home.join("bin");
    fs::create_dir_all(&stub_dir).unwrap();
    let stub = stub_dir.join("claude");
    fs::write(&stub, "#!/bin/sh\nexit 0\n").unwrap();
    let mut perm = fs::metadata(&stub).unwrap().permissions();
    perm.set_mode(0o755);
    fs::set_permissions(&stub, perm).unwrap();
    let path = format!(
        "{}:{}",
        stub_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let setup = h
        .cmd()
        .env("PATH", &path)
        .args(["agents", "setup"])
        .output()
        .unwrap();
    let report = String::from_utf8_lossy(&setup.stdout);
    assert!(setup.status.success(), "{report}");
    assert!(report.contains("added"), "{report}");
    let text = fs::read_to_string(&settings).unwrap();
    assert!(text.contains("echo keep"), "{text}");
    assert!(text.contains("hook claude"), "{text}");
    let backups: Vec<_> = fs::read_dir(settings.parent().unwrap())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains("namvan-bak-"))
        .collect();
    assert!(!backups.is_empty(), "setup did not write a backup");

    let uninstall = h
        .cmd()
        .env("PATH", &path)
        .args(["agents", "uninstall"])
        .output()
        .unwrap();
    let report = String::from_utf8_lossy(&uninstall.stdout);
    assert!(uninstall.status.success(), "{report}");
    assert!(report.contains("removed"), "{report}");
    let text = fs::read_to_string(&settings).unwrap();
    assert!(text.contains("echo keep"), "{text}");
    assert!(!text.contains("hook claude"), "{text}");

    let guide = h.run_ok(&["guide"]);
    assert!(guide.contains("namvan wait"), "{guide}");
    let install = h
        .cmd()
        .env("PATH", &path)
        .args(["guide", "install"])
        .output()
        .unwrap();
    assert!(
        install.status.success(),
        "{}",
        String::from_utf8_lossy(&install.stderr)
    );
    let skill = h
        .user_home
        .join(".claude")
        .join("skills")
        .join("namvan")
        .join("SKILL.md");
    assert!(skill.exists());
    let reinstall = h
        .cmd()
        .env("PATH", &path)
        .args(["guide", "install"])
        .output()
        .unwrap();
    assert!(reinstall.status.success());
    assert_eq!(fs::read_dir(skill.parent().unwrap()).unwrap().count(), 1);
    h.run_ok(&["guide", "uninstall"]);
    assert!(!skill.exists());
}
