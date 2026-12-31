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
        let h = Self::without_daemon();
        h.run_ok(&["daemon", "start"]);
        h
    }

    fn saving_screens() -> Self {
        let h = Self::without_daemon();
        fs::write(h.home.join("config"), "save_screen=yes\n").unwrap();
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
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        concat!("namvan ", env!("CARGO_PKG_VERSION"))
    );

    let bash = Command::new(bin())
        .args(["completions", "bash"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&bash.stdout).contains("complete -F _namvan"));

    let h = Harness::new();
    let doctor = h.cmd().arg("doctor").output().unwrap();
    let text = String::from_utf8_lossy(&doctor.stdout);
    assert!(
        text.contains(concat!("ok version ", env!("CARGO_PKG_VERSION"))),
        "{text}"
    );
    assert!(text.contains("ok daemon"), "{text}");
}

#[test]
fn storage_skips_idle_snapshot_but_saves_new_output() {
    use std::os::unix::fs::MetadataExt;

    let h = Harness::saving_screens();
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
fn privacy_defaults_hide_arguments_and_do_not_record_output() {
    let h = Harness::new();
    h.run_ok(&[
        "start",
        "--name",
        "demo",
        "--",
        "/bin/sh",
        "-c",
        "echo screen-marker; cat",
        "argument-marker",
    ]);
    wait_screen(&h, "demo", "screen-marker");
    for args in [
        &["list"][..],
        &["list", "--json"],
        &["info", "demo"],
        &["info", "demo", "--json"],
    ] {
        let text = h.run_ok(args);
        assert!(text.contains("sh"));
        assert!(!text.contains("marker") && !text.contains("/bin/") && !text.contains("\"cwd\""));
    }
    h.run_ok(&["daemon", "stop"]);
    for file in ["state.json", "recovery.json"] {
        let text = fs::read_to_string(h.home.join(file)).unwrap();
        assert!(text.contains("demo"));
        assert!(
            !text.contains("marker") && !text.contains("\"screen\"") && !text.contains("/bin/")
        );
    }
    assert!(!h.run_ok(&["screen", "demo"]).contains("screen-marker"));
}

#[test]
fn privacy_migrates_legacy_snapshots_without_replaying_sensitive_text() {
    let h = Harness::without_daemon();
    fs::write(h.home.join("state.json"), r#"{"version":1,"sessions":[{"name":"old","cmd":["/bin/sh","-c","legacy-argument"],"screen":"legacy-output","cwd":"legacy-directory"}]}"#).unwrap();
    let info = h.run_ok(&["info", "old", "--json"]);
    assert!(info.contains("\"cmd\":[\"sh\"]"));
    assert!(!info.contains("legacy-") && !h.run_ok(&["screen", "old"]).contains("legacy-"));
    for file in ["state.json", "recovery.json"] {
        let text = fs::read_to_string(h.home.join(file)).unwrap();
        assert!(text.contains("\"version\":2"));
        assert!(!text.contains("legacy-") && !text.contains("/bin/"));
    }
}

#[test]
fn privacy_excludes_private_children_and_layout_even_with_screen_saving() {
    let h = Harness::saving_screens();
    h.run_ok(&["start", "--private", "--name", "keep", "--", "cat"]);
    h.run_ok(&["start", "--parent", "keep", "--name", "nested", "--", "cat"]);
    assert!(h
        .run_ok(&["info", "nested", "--json"])
        .contains("\"private\":true"));
    set_layout(&h.home);
    assert!(read_layout(&h.home).contains("keep"));
    h.run_ok(&["start", "--name", "public", "--", "cat"]);
    h.run_ok(&["daemon", "stop"]);
    for file in ["state.json", "recovery.json"] {
        let state = fs::read_to_string(h.home.join(file)).unwrap();
        assert!(state.contains("public"));
        assert!(!state.contains("keep") && !state.contains("nested"));
    }
    let list = h.run_ok(&["list"]);
    assert!(!list.contains("keep") && !list.contains("nested"));
}

#[test]
fn recovery_keeps_metadata_but_not_screens_when_the_snapshot_breaks() {
    let h = Harness::saving_screens();
    h.run_ok(&[
        "start",
        "--name",
        "keep",
        "--",
        "sh",
        "-c",
        "echo visible-marker; cat",
    ]);
    wait_screen(&h, "keep", "visible-marker");
    set_layout(&h.home);
    h.run_ok(&["daemon", "stop"]);
    let state = h.home.join("state.json");
    assert!(fs::read_to_string(&state)
        .unwrap()
        .contains("visible-marker"));
    assert!(!fs::read_to_string(h.home.join("recovery.json"))
        .unwrap()
        .contains("visible-marker"));
    fs::write(&state, b"{broken").unwrap();
    assert!(h.run_ok(&["list"]).contains("keep"));
    assert!(read_layout(&h.home).contains("keep"));
    assert!(h.run_ok(&["list", "--json"]).contains("state_warning"));
    h.run_ok(&["close", "keep"]);
    h.run_ok(&["daemon", "stop"]);
    fs::write(&state, b"{}").unwrap();
    assert!(!h.run_ok(&["list"]).contains("keep"));
}

#[test]
fn recovery_never_overwrites_unreadable_state_without_a_valid_copy() {
    let h = Harness::without_daemon();
    let path = h.home.join("state.json");
    fs::write(&path, b"{broken").unwrap();
    let out = h.cmd().args(["daemon", "start"]).output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("doctor"));
    assert_eq!(fs::read(&path).unwrap(), b"{broken");
}

#[test]
fn recovery_reports_failed_writes_and_retries() {
    let h = Harness::new();
    let tmp = h.home.join("state.tmp");
    fs::create_dir(&tmp).unwrap();
    h.run_ok(&["start", "--name", "pending", "--", "cat"]);
    let status = h.cmd().args(["daemon", "status"]).output().unwrap();
    assert!(String::from_utf8_lossy(&status.stderr).contains("not saved"));
    fs::remove_dir(tmp).unwrap();
    let start = Instant::now();
    while h.run_ok(&["list", "--json"]).contains("state_warning") {
        assert!(start.elapsed() < Duration::from_secs(5));
        thread::sleep(Duration::from_millis(100));
    }
    assert!(fs::read_to_string(h.home.join("state.json"))
        .unwrap()
        .contains("pending"));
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
    let h = Harness::saving_screens();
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
