// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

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
        c.env_remove("NAMVAN");
        c.env_remove("NAMVAN_SESSION_ID");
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
    let h = Harness::without_daemon();
    let version = concat!("namvan ", env!("CARGO_PKG_VERSION"));
    assert_eq!(h.run_ok(&["-V"]).trim(), version);
    let about = h.run_ok(&["--version"]);
    assert_eq!(about.lines().next(), Some(version));
    assert_eq!(h.run_ok(&["version"]), about);
    assert_eq!(h.run_ok(&["about"]), about);
    for notice in [
        "Copyright © 2026-2027 Debi Kurnia",
        "Tilik 0.2.0",
        "GPL-3.0-only",
        "NO WARRANTY",
        "/LICENSE",
        "/NOTICE.md",
        "/TRADEMARKS.md",
    ] {
        assert!(about.contains(notice), "missing {notice} in {about}");
    }
    assert!(!h.home.join("namvan.sock").exists());

    let bash = Command::new(bin())
        .args(["completions", "bash"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&bash.stdout).contains("complete -F _namvan"));

    h.run_ok(&["daemon", "start"]);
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
fn privacy_implicit_actions_follow_the_live_session_across_name_reuse() {
    let h = Harness::saving_screens();
    h.run_ok(&[
        "start", "--private", "--name", "first", "--", "sh", "-c",
        r#"read -r go
           "$1" whoami
           "$1" msg recv
           "$1" status waiting
           echo MANUAL
           read -r go
           "$1" hook pi '{"hook_event_name":"agent_start","session_id":"hidden-pi-id"}'
           "$1" msg recv
           "$1" msg send first -- reply
           "$1" start --name nested -- sh -c 'echo child-marker; read -r go; "$1" whoami; cat' sh "$1"
           echo FINISHED; cat"#,
        "sh", bin().to_str().unwrap(),
    ]);
    h.run_ok(&["rename", "first", "second"]);
    h.run_ok(&["msg", "send", "second", "--", "before-reuse"]);
    h.run_ok(&["send", "second", "--", "next"]);
    wait_screen(&h, "second", "MANUAL");
    let output = h.run_ok(&["read", "second"]);
    assert!(output.contains("session=second parent=-") && output.contains("before-reuse"));
    assert!(h
        .run_ok(&["info", "second", "--json"])
        .contains("\"status\":\"waiting\""));

    h.run_ok(&["start", "--name", "first", "--", "cat"]);
    h.run_ok(&["msg", "send", "first", "--", "replacement-mail"]);
    h.run_ok(&["msg", "send", "second", "--", "private-mail"]);
    h.run_ok(&["send", "second", "--", "next"]);
    wait_screen(&h, "second", "FINISHED");
    let output = h.run_ok(&["read", "second"]);
    assert!(output.contains("private-mail") && !output.contains("replacement-mail"));
    let recv = || h.run_ok(&["msg", "recv", "--session", "first"]);
    assert!(recv().contains("replacement-mail"));
    assert!(recv().contains("\"from\":\"second\""));
    assert!(h
        .run_ok(&["info", "first", "--json"])
        .contains("\"agent\":null"));
    assert!(h
        .run_ok(&["info", "second", "--json"])
        .contains("\"agent\":\"pi\""));
    assert!(h
        .run_ok(&["info", "nested", "--json"])
        .contains("\"private\":true"));
    h.run_ok(&["rename", "second", "third"]);
    h.run_ok(&["send", "nested", "--", "next"]);
    wait_screen(&h, "nested", "session=nested parent=third");
    h.run_ok(&["daemon", "stop"]);
    assert!(h
        .run_ok(&["info", "first", "--json"])
        .contains("\"agent\":null"));
    for file in ["state.json", "recovery.json"] {
        let saved = fs::read_to_string(h.home.join(file)).unwrap();
        for marker in [
            "third",
            "nested",
            "child-marker",
            "hidden-pi-id",
            "private-mail",
        ] {
            assert!(!saved.contains(marker), "{file}: {marker}");
        }
    }
}

#[test]
fn privacy_stale_origin_never_falls_back_to_the_launch_name() {
    let h = Harness::new();
    h.run_ok(&["start", "--name", "replacement", "--", "cat"]);
    h.run_ok(&["msg", "send", "replacement", "--", "untouched"]);
    let stale = |args: &[&str]| {
        h.cmd()
            .env("NAMVAN", "1")
            .env("NAMVAN_SESSION", "replacement")
            .env("NAMVAN_SESSION_ID", "expired")
            .args(args)
            .output()
            .unwrap()
    };
    for args in [
        &["msg", "recv"][..],
        &["start", "--", "cat"],
        &["status", "idle"],
        &["whoami"],
        &["msg", "send", "replacement", "--", "bad"],
    ] {
        assert!(!stale(args).status.success());
    }
    let missing = h
        .cmd()
        .env("NAMVAN", "1")
        .env("NAMVAN_SESSION", "replacement")
        .args(["msg", "recv"])
        .output()
        .unwrap();
    assert!(!missing.status.success());
    let hook = stale(&[
        "hook",
        "claude",
        r#"{"hook_event_name":"SessionStart","session_id":"stale"}"#,
    ]);
    assert!(hook.status.success() && hook.stderr.is_empty());
    let info = h.run_ok(&["info", "replacement", "--json"]);
    assert!(info.contains("\"agent\":null") && info.contains("\"mailbox\":1"));
    assert!(stale(&["msg", "recv", "--session", "replacement"])
        .status
        .success());
    assert!(stale(&["start", "--no-parent", "--", "cat"])
        .status
        .success());
}

#[test]
fn privacy_close_and_prune_detach_children_before_parent_name_reuse() {
    for removal in [&["close", "parent"][..], &["prune"]] {
        let h = Harness::new();
        h.run_ok(&["start", "--private", "--name", "parent", "--", "cat"]);
        h.run_ok(&[
            "start",
            "--parent",
            "parent",
            "--name",
            "hidden",
            "--",
            "sh",
            "-c",
            r#"read -r go; "$1" whoami; exit 7"#,
            "sh",
            bin().to_str().unwrap(),
        ]);
        h.run_ok(&["stop", "parent"]);
        h.run_ok(&["wait", "parent", "--until", "done"]);
        h.run_ok(removal);
        h.run_ok(&["start", "--name", "parent", "--", "cat"]);
        let child = h.run_ok(&["info", "hidden", "--json"]);
        assert!(child.contains("\"parent\":null") && child.contains("\"private\":true"));
        h.run_ok(&["send", "hidden", "--", "finish"]);
        h.run_ok(&["wait", "hidden", "--until", "done"]);
        assert!(h
            .run_ok(&["read", "hidden"])
            .contains("session=hidden parent=-"));
        assert!(h
            .run_ok(&["info", "parent", "--json"])
            .contains("\"mailbox\":0"));
    }
}

#[test]
fn privacy_safe_input_stops_at_session_end_without_touching_mail() {
    let h = Harness::saving_screens();
    h.run_ok(&[
        "start",
        "--name",
        "editor",
        "--",
        "sh",
        "-c",
        r#"stty -echo
           "$1" hook codex '{"hook_event_name":"UserPromptSubmit","session_id":"turn-one"}'
           echo BUSY; read -r go
           "$1" hook codex '{"hook_event_name":"SessionEnd","session_id":"turn-one"}'
           echo READER; exec cat"#,
        "sh",
        bin().to_str().unwrap(),
    ]);
    wait_screen(&h, "editor", "BUSY");
    h.run_ok(&["msg", "send", "editor", "--", "ordinary-mail"]);
    h.run_ok(&[
        "msg",
        "send",
        "editor",
        "--input",
        "--safe",
        "--",
        "pending-marker",
    ]);
    h.run_ok(&["send", "editor", "--", "switch"]);
    wait_screen(&h, "editor", "READER");
    assert!(!h
        .cmd()
        .args(["msg", "send", "editor", "--input", "--", "after-done"])
        .output()
        .unwrap()
        .status
        .success());
    h.run_ok(&["send", "editor", "--", "control"]);
    wait_screen(&h, "editor", "control");
    assert!(!h.run_ok(&["read", "editor"]).contains("pending-marker"));
    assert!(h
        .run_ok(&["info", "editor", "--json"])
        .contains("\"cancelled_input\":1"));
    assert!(h
        .run_ok(&["msg", "recv", "--session", "editor"])
        .contains("ordinary-mail"));
    h.run_ok(&["daemon", "stop"]);
    h.run_ok(&["daemon", "start"]);
    for file in ["state.json", "recovery.json"] {
        assert!(!fs::read_to_string(h.home.join(file))
            .unwrap()
            .contains("pending-marker"));
    }
}

#[test]
fn privacy_safe_input_does_not_follow_exec_on_the_same_pty() {
    let h = Harness::new();
    h.run_ok(&[
        "start",
        "--name",
        "reader",
        "--",
        "sh",
        "-c",
        "stty -echo; echo FIRST; read -r go; echo NEXT; exec cat",
    ]);
    wait_screen(&h, "reader", "FIRST");
    // Hold the queue across exec without racing the 700 ms typing delay.
    // Neither the process group, PID nor reported conversation changes.
    let hook = |event: &str| {
        let payload = format!(r#"{{"hook_event_name":"{event}","session_id":"same"}}"#);
        assert!(h
            .cmd()
            .env("NAMVAN_SESSION", "reader")
            .args(["hook", "pi", &payload])
            .output()
            .unwrap()
            .status
            .success());
    };
    hook("agent_start");
    h.run_ok(&["msg", "send", "reader", "--input", "--", "not-for-cat"]);
    h.run_ok(&["send", "reader", "--", "finish"]);
    wait_screen(&h, "reader", "NEXT");
    h.run_ok(&["send", "reader", "--", "cat-ready"]);
    wait_screen(&h, "reader", "cat-ready");
    hook("agent_settled");
    let start = Instant::now();
    while !h.run_ok(&["info", "reader"]).contains("cancelled input: 1") {
        assert!(start.elapsed() < Duration::from_secs(3));
        thread::sleep(Duration::from_millis(40));
    }
    h.run_ok(&["msg", "send", "reader", "--input", "--", "control"]);
    wait_screen(&h, "reader", "control");
    assert!(!h.run_ok(&["read", "reader"]).contains("not-for-cat"));
}

#[test]
fn privacy_safe_input_does_not_follow_another_conversation() {
    let h = Harness::new();
    for name in ["ordinary", "private"] {
        let mut start = vec!["start", "--name", name];
        if name == "private" {
            start.push("--private");
        }
        start.extend(["--", "cat"]);
        h.run_ok(&start);
        let hook = |payload: &str| {
            assert!(h
                .cmd()
                .env("NAMVAN_SESSION", name)
                .args(["hook", "pi", payload])
                .output()
                .unwrap()
                .status
                .success())
        };
        hook(r#"{"hook_event_name":"agent_start","session_id":"one"}"#);
        h.run_ok(&["msg", "send", name, "--input", "--", "discard-me"]);
        hook(r#"{"hook_event_name":"agent_settled","session_id":"two"}"#);
        h.run_ok(&["msg", "send", name, "--input", "--", "control"]);
        wait_screen(&h, name, "control");
        assert!(!h.run_ok(&["read", name]).contains("discard-me"));
        assert!(h
            .run_ok(&["info", name, "--json"])
            .contains("\"cancelled_input\":1"));
    }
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
fn recovery_failed_second_write_cannot_revive_closed_or_pruned_metadata() {
    for removal in [&["close", "discard"][..], &["prune"]] {
        let h = Harness::without_daemon();
        let state = h.home.join("state.json");
        let recovery = h.home.join("recovery.json");
        let record = if removal[0] == "close" {
            r#"{"name":"discard","agent":"pi","agent_session":"old-id"}"#
        } else {
            r#"{"name":"discard"}"#
        };
        fs::write(&state, format!(r#"{{"sessions":[{record}]}}"#)).unwrap();
        h.run_ok(&["daemon", "start"]);
        assert!(fs::read_to_string(&recovery).unwrap().contains("discard"));
        let blocked = h.home.join("recovery.tmp");
        fs::create_dir(&blocked).unwrap();
        let out = h.cmd().args(removal).output().unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("not saved"));
        assert!(!h.run_ok(&["list"]).contains("discard"));
        assert!(!fs::read_to_string(&state).unwrap().contains("discard"));
        assert!(!recovery.exists());
        h.run_ok(&["daemon", "stop"]);
        fs::remove_dir(blocked).unwrap();
        if removal[0] == "close" {
            fs::remove_file(&state).unwrap();
            assert!(!h.run_ok(&["list"]).contains("discard"));
        } else {
            fs::write(&state, b"{").unwrap();
            assert!(!h
                .cmd()
                .args(["daemon", "start"])
                .output()
                .unwrap()
                .status
                .success());
        }
    }
}

#[test]
fn recovery_primary_write_failure_keeps_the_last_valid_copy() {
    let h = Harness::without_daemon();
    let recovery = h.home.join("recovery.json");
    let data = r#"{"sessions":[{"name":"survivor"}]}"#;
    fs::write(&recovery, data).unwrap();
    fs::create_dir(h.home.join("state.tmp")).unwrap();
    assert!(h.run_ok(&["list", "--json"]).contains("state_warning"));
    assert_eq!(fs::read_to_string(recovery).unwrap(), data);
}

#[test]
fn privacy_agent_switch_without_id_drops_the_old_id_and_directory() {
    let h = Harness::new();
    let project = h.user_home.join("old-project");
    fs::create_dir(&project).unwrap();
    h.run_ok(&["start", "--name", "switch", "--", "sh", "-c",
        r#"cd "$HOME/old-project"; "$1" hook pi '{"hook_event_name":"session_start","session_id":"old-pi"}'
           echo FIRST; read -r go; cd ..
           "$1" hook codex '{"hook_event_name":"SessionStart"}'
           echo NEXT; cat"#, "sh", bin().to_str().unwrap()]);
    wait_screen(&h, "switch", "FIRST");
    assert!(h
        .run_ok(&["info", "switch", "--json"])
        .contains("\"has_agent_session\":true"));
    h.run_ok(&["send", "switch", "--", "next"]);
    wait_screen(&h, "switch", "NEXT");
    h.run_ok(&["daemon", "stop"]);
    let info = h.run_ok(&["info", "switch", "--json"]);
    assert!(info.contains("\"agent\":\"codex\"") && info.contains("\"has_agent_session\":false"));
    for file in ["state.json", "recovery.json"] {
        let saved = fs::read_to_string(h.home.join(file)).unwrap();
        assert!(!saved.contains("old-project") && !saved.contains("old-pi"));
        assert!(saved.contains(&h.user_home.canonicalize().unwrap().display().to_string()));
    }
}

#[test]
fn privacy_argument_names_do_not_save_agent_metadata() {
    let h = Harness::new();
    h.run_ok(&["start", "--name", "printer", "--", "printf", "%s", "pi"]);
    h.run_ok(&["wait", "printer", "--until", "done"]);
    h.run_ok(&[
        "start",
        "--name",
        "reader",
        "--",
        "sh",
        "-c",
        "echo codex; read -r input",
        "claude",
    ]);
    wait_screen(&h, "reader", "codex");
    h.run_ok(&["send", "reader", "--no-enter", "--", "text"]);
    thread::sleep(Duration::from_millis(900));
    h.run_ok(&["daemon", "stop"]);
    h.run_ok(&["daemon", "start"]);
    for file in ["state.json", "recovery.json"] {
        let saved = fs::read_to_string(h.home.join(file)).unwrap();
        assert!(!saved.contains("\"agent\"") && !saved.contains("\"cwd\""));
    }
}

#[test]
fn storage_repairs_reused_files_and_cleans_only_superseded_temps() {
    use std::os::unix::fs::PermissionsExt;
    let h = Harness::without_daemon();
    let snapshots = ["state.json", "recovery.json"];
    let temps = ["state.tmp", "recovery.tmp"];
    let logs = ["namvan.log", "namvan.log.previous"];
    let loose =
        |file| fs::set_permissions(h.home.join(file), fs::Permissions::from_mode(0o644)).unwrap();
    let check = || {
        for file in snapshots.into_iter().chain(logs) {
            assert_eq!(
                fs::metadata(h.home.join(file))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600,
                "{file}"
            );
        }
        for tmp in temps {
            assert!(!h.home.join(tmp).exists());
        }
    };
    fs::write(h.home.join("namvan.log"), "old diagnostic").unwrap();
    loose("namvan.log");
    h.run_ok(&["daemon", "start"]);
    for tmp in temps {
        fs::write(h.home.join(tmp), "stale").unwrap();
        loose(tmp);
    }
    h.run_ok(&["start", "--name", "one", "--", "cat"]);
    h.run_ok(&["daemon", "stop"]);
    check();
    for tmp in temps {
        fs::write(h.home.join(tmp), "stale").unwrap();
    }
    for file in snapshots.into_iter().chain(logs) {
        loose(file);
    }
    h.run_ok(&["daemon", "start"]);
    check();
    assert!(h.run_ok(&["list"]).contains("one"));
}

#[test]
fn recovery_preserves_unverified_temps_when_no_snapshot_is_usable() {
    let h = Harness::without_daemon();
    let data = r#"{"sessions":[{"name":"only-copy"}]}"#;
    let temp = h.home.join("state.tmp");
    fs::write(&temp, data).unwrap();
    for broken in [false, true] {
        if broken {
            fs::write(h.home.join("state.json"), "{").unwrap();
        }
        assert!(!h
            .cmd()
            .args(["daemon", "start"])
            .output()
            .unwrap()
            .status
            .success());
        assert_eq!(fs::read_to_string(&temp).unwrap(), data);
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
fn restart_after_daemon_kill_restores_only_committed_public_sessions() {
    let h = Harness::without_daemon();
    let mut daemon = h
        .cmd()
        .args(["daemon", "start", "--foreground"])
        .spawn()
        .unwrap();
    let start = Instant::now();
    while !h.home.join("namvan.pid").exists() {
        assert!(daemon.try_wait().unwrap().is_none());
        assert!(start.elapsed() < Duration::from_secs(4));
        thread::sleep(Duration::from_millis(20));
    }
    h.run_ok(&[
        "start",
        "--name",
        "regular",
        "--",
        "sh",
        "-c",
        r#"echo once >> "$NAMVAN_HOME/launches"; echo READY; exec cat"#,
    ]);
    wait_screen(&h, "regular", "READY");
    h.run_ok(&["start", "--private", "--name", "hidden", "--", "cat"]);
    h.run_ok(&["msg", "send", "regular", "--", "volatile"]);
    daemon.kill().unwrap();
    daemon.wait().unwrap();
    let list = h.run_ok(&["list", "--json"]);
    assert!(list.contains("regular") && !list.contains("hidden"));
    assert!(list.contains("\"restored\":true") && list.contains("\"state\":\"exited\""));
    assert!(list.contains("\"mailbox\":0"));
    assert_eq!(
        fs::read_to_string(h.home.join("launches")).unwrap(),
        "once\n"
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
