//! v0.1 checks for persistence, resume safety, and release commands.

use std::fs;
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
        let home = std::env::temp_dir().join(format!("namvan-rel-{stamp}"));
        let user_home = std::env::temp_dir().join(format!("namvan-rel-home-{stamp}"));
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&user_home).unwrap();
        let h = Self { home, user_home };
        h.run_ok(&["daemon", "start"]);
        h
    }

    fn without_daemon() -> Self {
        let id = NEXT.fetch_add(1, Ordering::SeqCst);
        let stamp = format!("{}-{}-{}", std::process::id(), id, now_nanos());
        let home = std::env::temp_dir().join(format!("namvan-rel-{stamp}"));
        let user_home = std::env::temp_dir().join(format!("namvan-rel-home-{stamp}"));
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&user_home).unwrap();
        Self { home, user_home }
    }

    fn cmd(&self) -> Command {
        let mut c = Command::new(bin());
        c.arg("--home").arg(&self.home);
        c.env("NAMVAN_HOME", &self.home);
        c.env("HOME", &self.user_home);
        c.env_remove("NAMVAN_SESSION");
        c.env_remove("NAMVAN_PARENT");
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

fn wait_screen(h: &Harness, name: &str, needle: &str) {
    let start = Instant::now();
    loop {
        let out = h.cmd().args(["screen", name]).output().expect("screen");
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
fn version_doctor_and_completions() {
    let out = Command::new(bin()).arg("--version").output().unwrap();
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "namvan 0.2.0");

    let bash = Command::new(bin())
        .args(["completions", "bash"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&bash.stdout).contains("complete -F _namvan"));

    let h = Harness::new();
    let doctor = h.cmd().arg("doctor").output().unwrap();
    let text = String::from_utf8_lossy(&doctor.stdout);
    assert!(text.contains("ok version 0.2.0"), "{text}");
    assert!(text.contains("ok daemon"), "{text}");
}

#[test]
fn storage_skips_idle_snapshot_but_saves_new_output() {
    use std::os::unix::fs::MetadataExt;

    let h = Harness::new();
    h.run_ok(&["start", "--name", "quiet", "--", "cat"]);
    let state = h.home.join("state.json");
    let original = fs::File::open(&state).unwrap();
    // Wait past the periodic screen checkpoint without any terminal output.
    thread::sleep(Duration::from_secs(6));
    h.run_ok(&["ping"]);
    assert_eq!(
        original.metadata().unwrap().ino(),
        fs::metadata(&state).unwrap().ino(),
        "the daemon replaced an unchanged snapshot"
    );
    h.run_ok(&["send", "quiet", "--", "screen-update"]);
    let start = Instant::now();
    while !fs::read_to_string(&state)
        .unwrap()
        .contains("screen-update")
    {
        assert!(start.elapsed() < Duration::from_secs(8), "lost PTY output");
        thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn storage_prune_keeps_live_sessions_and_saved_conversations() {
    let h = Harness::without_daemon();
    fs::write(
        h.home.join("state.json"),
        r#"{"sessions":[{"name":"saved-agent","agent":"pi"},{"name":"keep"}]}"#,
    )
    .unwrap();
    h.run_ok(&["start", "--name", "active-shell", "--", "cat"]);
    set_layout(&h.home);
    assert_eq!(h.run_ok(&["prune"]).trim(), "removed 1");
    assert!(read_layout(&h.home).contains("\"layout\":null"));
    assert!(h.run_ok(&["info", "active-shell"]).contains("running"));
    assert_eq!(h.run_ok(&["prune"]).trim(), "removed 0");
    h.run_ok(&["daemon", "stop"]);
    let list = h.run_ok(&["list"]);
    assert!(list.contains("saved-agent"));
    assert!(!list.contains("keep"));
}

#[test]
fn storage_cleans_partial_font_downloads_and_extractions() {
    use std::os::unix::fs::PermissionsExt;

    let h = Harness::without_daemon();
    let curl = h.user_home.join("curl");
    let unzip = h.user_home.join("unzip");
    fs::write(
        &curl,
        "#!/bin/sh\nprintf partial > \"$3\"\nexit \"$CURL_RESULT\"\n",
    )
    .unwrap();
    fs::write(
        &unzip,
        "#!/bin/sh\nmkdir \"$5\"\nprintf partial > \"$5/font.ttf\"\nexit 1\n",
    )
    .unwrap();
    for stub in [&curl, &unzip] {
        fs::set_permissions(stub, fs::Permissions::from_mode(0o755)).unwrap();
    }
    for (result, expected) in [("1", "could not download"), ("0", "could not unpack")] {
        let output = h
            .cmd()
            .env("PATH", format!("{}:/usr/bin:/bin", h.user_home.display()))
            .env("TMPDIR", &h.home)
            .env("CURL_RESULT", result)
            .args(["font", "install"])
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains(expected));
        assert_eq!(fs::read_dir(&h.home).unwrap().count(), 0);
    }
}

#[test]
fn storage_rotates_nonempty_daemon_logs_only() {
    let h = Harness::without_daemon();
    let log = h.home.join("namvan.log");
    let previous = h.home.join("namvan.log.previous");
    fs::write(&log, "previous diagnostic").unwrap();
    h.run_ok(&["daemon", "start"]);
    assert_eq!(
        fs::read_to_string(&previous).unwrap(),
        "previous diagnostic"
    );
    assert_eq!(fs::metadata(&log).unwrap().len(), 0);
    h.run_ok(&["daemon", "stop"]);
    h.run_ok(&["daemon", "start"]);
    assert_eq!(
        fs::read_to_string(&previous).unwrap(),
        "previous diagnostic"
    );
}

#[test]
fn restart_restores_layout_and_does_not_rerun_commands() {
    let h = Harness::new();
    let marker = h.home.join("ran-once");
    let script = format!(
        "printf 'KEEP-SCREEN\\n'; printf ran >> '{}'; sleep 30",
        marker.display()
    );
    h.run_ok(&["start", "--name", "keep", "--", "sh", "-c", &script]);
    wait_screen(&h, "keep", "KEEP-SCREEN");
    set_layout(&h.home);
    let start = Instant::now();
    loop {
        if marker.exists() {
            break;
        }
        if start.elapsed() > Duration::from_secs(3) {
            panic!("command did not run");
        }
        thread::sleep(Duration::from_millis(30));
    }
    let before = fs::read_to_string(&marker).unwrap();
    h.run_ok(&["daemon", "stop"]);
    assert!(h.home.join("state.json").exists());
    h.run_ok(&["daemon", "start"]);
    let list = h.run_ok(&["list"]);
    assert!(list.contains("keep"), "{list}");
    assert!(list.contains("exited"), "{list}");
    let screen = h.run_ok(&["screen", "keep"]);
    assert!(screen.contains("KEEP-SCREEN"), "{screen}");
    thread::sleep(Duration::from_millis(200));
    let after = fs::read_to_string(&marker).unwrap();
    assert_eq!(before, after, "restored daemon reran the saved command");
    let layout = read_layout(&h.home);
    assert!(layout.contains("\"keep\""), "{layout}");
}

fn set_layout(home: &std::path::Path) {
    let script = r#"
import json, socket, struct, sys
home = sys.argv[1]
s = socket.socket(socket.AF_UNIX)
s.connect(home + "/namvan.sock")
assert s.recv(16).startswith(b"NAMVAN 1")
s.sendall(b"NAMVAN 1\n")
req = {"id": 1, "op": "layout_set", "layout": {"active": 0, "sidebar": 30, "collapsed": False, "tabs": [{"title": "keep", "focus": 0, "root": {"kind": "leaf", "session": "keep"}}]}}
payload = json.dumps(req).encode()
s.sendall(struct.pack(">I", len(payload)) + b"\x01" + payload)
hdr = s.recv(5)
n = struct.unpack(">I", hdr[:4])[0]
body = b""
while len(body) < n:
    body += s.recv(n - len(body))
assert b"\"ok\":true" in body, body
"#;
    let out = Command::new("python3")
        .arg("-c")
        .arg(script)
        .arg(home)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn read_layout(home: &std::path::Path) -> String {
    let script = r#"
import json, socket, struct, sys
home = sys.argv[1]
s = socket.socket(socket.AF_UNIX)
s.connect(home + "/namvan.sock")
assert s.recv(16).startswith(b"NAMVAN 1")
s.sendall(b"NAMVAN 1\n")
payload = json.dumps({"id": 1, "op": "layout_get"}).encode()
s.sendall(struct.pack(">I", len(payload)) + b"\x01" + payload)
hdr = s.recv(5)
n = struct.unpack(">I", hdr[:4])[0]
body = b""
while len(body) < n:
    body += s.recv(n - len(body))
print(body.decode())
"#;
    let out = Command::new("python3")
        .arg("-c")
        .arg(script)
        .arg(home)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn resume_uses_constructed_agent_command() {
    let h = Harness::without_daemon();
    let stub_dir = h.user_home.join("bin");
    fs::create_dir_all(&stub_dir).unwrap();
    let stub = stub_dir.join("claude");
    fs::write(
        &stub,
        "#!/bin/sh\nprintf 'RESUME-ARGS:%s\\n' \"$*\"\nsleep 20\n",
    )
    .unwrap();
    let mut perm = fs::metadata(&stub).unwrap().permissions();
    use std::os::unix::fs::PermissionsExt;
    perm.set_mode(0o755);
    fs::set_permissions(&stub, perm).unwrap();

    let path = format!(
        "{}:{}",
        stub_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let started_daemon = h
        .cmd()
        .env("PATH", &path)
        .args(["daemon", "start"])
        .output()
        .unwrap();
    assert!(
        started_daemon.status.success(),
        "{}",
        String::from_utf8_lossy(&started_daemon.stderr)
    );
    let started = h
        .cmd()
        .env("PATH", &path)
        .args([
            "start",
            "--name",
            "agent",
            "--",
            "claude",
            "--dangerously-skip-permissions",
        ])
        .output()
        .unwrap();
    assert!(
        started.status.success(),
        "{}",
        String::from_utf8_lossy(&started.stderr)
    );
    wait_screen(&h, "agent", "RESUME-ARGS:--dangerously-skip-permissions");

    let hook = h
        .cmd()
        .env("NAMVAN_SESSION", "agent")
        .args(["hook", "claude"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut hook = hook;
    use std::io::Write;
    hook.stdin
        .as_mut()
        .unwrap()
        .write_all(br#"{"hook_event_name":"SessionStart","session_id":"sess-42"}"#)
        .unwrap();
    let status = hook.wait().unwrap();
    assert!(status.success());

    h.run_ok(&["daemon", "stop"]);
    // Daemon inherits PATH from this process only if we set it before start.
    // Restart with the stub directory first on PATH.
    let start = h
        .cmd()
        .env("PATH", &path)
        .args(["daemon", "start"])
        .output()
        .unwrap();
    assert!(
        start.status.success(),
        "{}",
        String::from_utf8_lossy(&start.stderr)
    );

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
    wait_screen(&h, "agent", "RESUME-ARGS:--resume sess-42");
    let screen = h.run_ok(&["screen", "agent"]);
    assert!(
        !screen.contains("dangerously-skip-permissions"),
        "resume replayed a risky flag: {screen}"
    );
}
