// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Stage-2 tests for the full-screen UI and screen restoration after reattach.

use std::fs;
use std::io::{Read, Write};
use std::os::unix::io::{FromRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

static NEXT: AtomicU64 = AtomicU64::new(1);

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_namvan"))
}

struct Harness {
    home: PathBuf,
}

impl Harness {
    fn new() -> Self {
        let id = NEXT.fetch_add(1, Ordering::SeqCst);
        let home = std::env::temp_dir().join(format!(
            "namvan-ui-{}-{}-{}",
            std::process::id(),
            id,
            now_nanos()
        ));
        fs::create_dir_all(&home).unwrap();
        let h = Self { home };
        h.run_ok(&["daemon", "start"]);
        h
    }

    fn cmd(&self) -> Command {
        let mut c = Command::new(bin());
        c.arg("--home").arg(&self.home);
        c.env("NAMVAN_HOME", &self.home);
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

    fn wait_screen(&self, name: &str, needle: &str, timeout: Duration) -> String {
        let start = Instant::now();
        loop {
            let out = self.run_ok(&["screen", name]);
            if out.contains(needle) {
                return out;
            }
            if start.elapsed() > timeout {
                panic!("timed out waiting for {needle:?} on screen {name}; got {out:?}");
            }
            thread::sleep(Duration::from_millis(40));
        }
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = self.cmd().args(["daemon", "stop"]).status();
        let _ = fs::remove_dir_all(&self.home);
    }
}

fn now_nanos() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos()
}

struct UiPty {
    master: RawFd,
    child: Child,
    buf: Vec<u8>,
}

impl UiPty {
    fn spawn(home: &Path, rows: u16, cols: u16) -> Self {
        let (master, slave) = open_test_pty(rows, cols);
        let child = Command::new(bin())
            .arg("--home")
            .arg(home)
            .env("TERM", "xterm-256color")
            .env("NAMVAN_HOME", home)
            .stdin(unsafe { Stdio::from_raw_fd(libc_dup(slave)) })
            .stdout(unsafe { Stdio::from_raw_fd(libc_dup(slave)) })
            .stderr(unsafe { Stdio::from_raw_fd(slave) })
            .spawn()
            .unwrap();
        Self {
            master,
            child,
            buf: Vec::new(),
        }
    }

    fn write_all(&mut self, data: &[u8]) {
        let mut off = 0;
        while off < data.len() {
            let n = unsafe { libc_write(self.master, data[off..].as_ptr(), data.len() - off) };
            assert!(n > 0, "pty write failed");
            off += n as usize;
        }
    }

    fn drain_for(&mut self, timeout: Duration) {
        let start = Instant::now();
        let mut tmp = [0u8; 4096];
        set_nonblock(self.master);
        let mut fd = libc::pollfd {
            fd: self.master,
            events: libc::POLLIN,
            revents: 0,
        };
        while let Some(left) = timeout.checked_sub(start.elapsed()) {
            let rc = unsafe { libc::poll(&mut fd, 1, left.as_millis() as i32) };
            if rc < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            assert!(rc >= 0, "PTY poll: {}", std::io::Error::last_os_error());
            if rc == 0 || fd.revents & libc::POLLIN == 0 {
                break;
            }
            let n = unsafe { libc_read(self.master, tmp.as_mut_ptr(), tmp.len()) };
            if n <= 0 {
                break;
            }
            self.buf.extend_from_slice(&tmp[..n as usize]);
        }
    }

    fn wait_for(&mut self, needle: &str, timeout: Duration) {
        let start = Instant::now();
        while start.elapsed() < timeout {
            // Read a burst before decoding: on macOS one redraw spans many reads.
            self.drain_for(Duration::from_millis(20));
            if plain(&self.buf).contains(needle) {
                return;
            }
        }
        panic!(
            "timed out waiting for {needle:?}; got {:?}",
            plain(&self.buf)
        );
    }

    fn wait_exit(&mut self, timeout: Duration) -> std::process::ExitStatus {
        let start = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            if start.elapsed() > timeout {
                let _ = self.child.kill();
                panic!("UI did not exit; output {:?}", plain(&self.buf));
            }
            self.drain_for(Duration::from_millis(20));
        }
    }

    fn resize(&mut self, rows: u16, cols: u16) {
        set_winsize(self.master, rows, cols);
        unsafe {
            libc::kill(self.child.id() as i32, libc::SIGWINCH);
        }
    }
}

impl Drop for UiPty {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        unsafe {
            libc_close(self.master);
        }
    }
}

fn plain(buf: &[u8]) -> String {
    let text = String::from_utf8_lossy(buf);
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' {
            match chars.peek() {
                Some('[') => {
                    chars.next();
                    for c in chars.by_ref() {
                        if ('\u{40}'..='\u{7e}').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    for c in chars.by_ref() {
                        if c == '\u{7}' {
                            break;
                        }
                    }
                }
                Some(_) => {
                    chars.next();
                }
                None => {}
            }
            continue;
        }
        if !ch.is_control() {
            out.push(ch);
        }
    }
    out
}

#[test]
fn ui_without_panes_restores_terminal_when_daemon_stops() {
    let h = Harness::new();
    let mut ui = UiPty::spawn(&h.home, 24, 100);
    ui.wait_for("No sessions yet.", Duration::from_secs(4));
    h.run_ok(&["daemon", "stop"]);
    ui.drain_for(Duration::from_millis(500));
    assert!(!ui.wait_exit(Duration::from_secs(2)).success());
    assert!(ui.buf.windows(8).any(|w| w == b"\x1b[?1049l"));
}

#[test]
fn ui_help_shows_legal_notices() {
    let h = Harness::new();
    let mut ui = UiPty::spawn(&h.home, 24, 80);
    ui.wait_for("No sessions yet.", Duration::from_secs(4));
    ui.write_all(b"\x02?");
    ui.wait_for("j/k scroll", Duration::from_secs(2));
    ui.write_all(&[b'j'; 16]);
    ui.wait_for("namvan about", Duration::from_secs(2));
    let text = plain(&ui.buf);
    assert!(text.contains("Copyright © 2026-2027 Debi Kurnia"));
    assert!(text.contains("GPL-3.0-only"));
    assert!(text.contains("NO WARRANTY"));
    ui.write_all(b"q\x02d");
    assert!(ui.wait_exit(Duration::from_secs(3)).success());
}

#[test]
fn ui_stays_interactive_during_a_delayed_list_response() {
    let h = Harness::new();
    h.run_ok(&["start", "--name", "test", "--", "cat"]);
    let mut ui = UiPty::spawn(&h.home, 28, 100);
    ui.wait_for("Ctrl-B commands", Duration::from_secs(4));
    let pid = fs::read_to_string(h.home.join("namvan.pid"))
        .unwrap()
        .trim()
        .parse::<i32>()
        .unwrap();
    assert!(pid > 1);
    struct Resume(i32);
    impl Drop for Resume {
        fn drop(&mut self) {
            unsafe {
                libc::kill(self.0, libc::SIGCONT);
            }
        }
    }
    assert_eq!(unsafe { libc::kill(pid, libc::SIGSTOP) }, 0);
    let resume = Resume(pid);
    // Delay the background refresh beyond the control socket's read timeout.
    ui.drain_for(Duration::from_millis(2900));
    ui.write_all(b"\x02?");
    ui.drain_for(Duration::from_millis(400));
    drop(resume);
    assert!(plain(&ui.buf).contains("any other key closes"));
    ui.write_all(b"qback-online\r");
    ui.wait_for("back-online", Duration::from_secs(3));
    ui.buf.clear();
    h.run_ok(&["start", "--name", "after-pause", "--", "cat"]);
    ui.wait_for("after-pause", Duration::from_secs(3));
    ui.write_all(b"\x02d");
    assert!(ui.wait_exit(Duration::from_secs(3)).success());
}

#[test]
fn ui_age_ticks_do_not_repaint_a_quiet_pane() {
    let h = Harness::new();
    h.run_ok(&[
        "start",
        "--name",
        "quiet",
        "--",
        "sh",
        "-c",
        "echo STATIONARY; exec cat",
    ]);
    let mut ui = UiPty::spawn(&h.home, 28, 100);
    ui.wait_for("STATIONARY", Duration::from_secs(4));
    ui.drain_for(Duration::from_millis(300));
    ui.buf.clear();
    ui.drain_for(Duration::from_millis(1800));
    let text = plain(&ui.buf);
    assert!(text.contains("quiet"), "sidebar age was not refreshed");
    assert!(
        !text.contains("STATIONARY"),
        "age update redrew the terminal"
    );
    ui.buf.clear();
    ui.write_all(b"\x02b");
    ui.wait_for("STATIONARY", Duration::from_secs(3));
    ui.drain_for(Duration::from_millis(300));
    ui.buf.clear();
    ui.drain_for(Duration::from_millis(1300));
    assert!(ui.buf.is_empty(), "collapsed sidebar caused a repaint");
    ui.write_all(b"still-live\r");
    ui.wait_for("still-live", Duration::from_secs(3));
    ui.write_all(b"\x02d");
    assert!(ui.wait_exit(Duration::from_secs(3)).success());
}

#[test]
fn ui_keeps_split_color_and_utf8_sequences_between_reads() {
    let h = Harness::new();
    h.run_ok(&[
        "start",
        "--name",
        "stream",
        "--",
        "sh",
        "-c",
        r"stty -echo; echo READY; read a; printf 'part:\033[3';
          read b; printf '2mGREEN-\346'; read c; printf '\274\242!\033[0m'; exec cat",
    ]);
    let mut ui = UiPty::spawn(&h.home, 28, 100);
    // Wait for each chunk to be painted, not just written to the PTY.
    for marker in ["READY", "part:", "GREEN-"] {
        ui.wait_for(marker, Duration::from_secs(4));
        ui.buf.clear();
        ui.write_all(b"\r");
    }
    ui.wait_for("!", Duration::from_secs(3));
    let text = plain(&ui.buf);
    assert!(text.contains("part:GREEN-漢!"), "{text}");
    assert!(ui.buf.windows(5).any(|w| w == b"\x1b[32m"));
}

#[test]
fn ui_live_edit_does_not_repaint_other_rows() {
    let h = Harness::new();
    h.run_ok(&[
        "start",
        "--name",
        "edit",
        "--",
        "sh",
        "-c",
        r"stty -echo; printf 'STATIONARY\noriginal'; read a; printf '\rEDITED\033[K'; exec cat",
    ]);
    let mut ui = UiPty::spawn(&h.home, 28, 100);
    ui.wait_for("original", Duration::from_secs(4));
    ui.buf.clear();
    ui.write_all(b"\r");
    ui.wait_for("EDITED", Duration::from_secs(3));
    assert!(!plain(&ui.buf).contains("STATIONARY"));
    // Closing an overlay still needs a complete repaint.
    ui.write_all(b"\x02?");
    ui.wait_for("any other key closes", Duration::from_secs(3));
    ui.buf.clear();
    ui.write_all(b"q");
    ui.wait_for("STATIONARY", Duration::from_secs(3));
    ui.wait_for("EDITED", Duration::from_secs(3));
}

#[test]
fn ui_reattached_in_alternate_screen_returns_to_the_original_shell() {
    let h = Harness::new();
    h.run_ok(&[
        "start",
        "--name",
        "alternate",
        "--",
        "sh",
        "-c",
        r"stty -echo; printf 'PRIMARY\033[?1049hALTERNATE'; read a; printf '\033[?1049l-BACK'; exec cat",
    ]);
    h.wait_screen("alternate", "ALTERNATE", Duration::from_secs(3));
    let mut ui = UiPty::spawn(&h.home, 28, 100);
    ui.wait_for("ALTERNATE", Duration::from_secs(4));
    ui.buf.clear();
    ui.write_all(b"\r");
    ui.wait_for("PRIMARY-BACK", Duration::from_secs(3));
}

#[test]
fn ui_private_session_survives_detach_but_never_reaches_disk() {
    let h = Harness::new();
    let mut ui = UiPty::spawn(&h.home, 24, 100);
    ui.wait_for("No sessions yet.", Duration::from_secs(4));
    ui.write_all(b"\x02p");
    ui.wait_for("new private session name", Duration::from_secs(3));
    ui.write_all(b"scratch\r");
    ui.wait_for("empty for shell", Duration::from_secs(3));
    ui.write_all(b"cat\r");
    ui.wait_for("private · scratch", Duration::from_secs(4));
    ui.write_all(b"\x02d");
    assert!(ui.wait_exit(Duration::from_secs(3)).success());
    assert!(h.run_ok(&["info", "scratch"]).contains("[private]"));
    h.run_ok(&["daemon", "stop"]);
    assert!(!h.home.join("state.json").exists());
    assert!(!h.home.join("recovery.json").exists());
}

#[test]
fn ui_resumes_only_the_selected_conversation() {
    use std::os::unix::fs::PermissionsExt;
    let h = Harness::new();
    h.run_ok(&["daemon", "stop"]);
    let pi = h.home.join("pi");
    fs::write(&pi, "#!/bin/sh\nprintf 'RESUMED:%s\\n' \"$*\"\ncat\n").unwrap();
    fs::set_permissions(&pi, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(h.home.join("state.json"), r#"{"sessions":[{"name":"first","agent":"pi","agent_session":"one"},{"name":"second","agent":"pi","agent_session":"two"}]}"#).unwrap();
    let path = format!("{}:/usr/bin:/bin", h.home.display());
    assert!(h
        .cmd()
        .env("PATH", path)
        .args(["daemon", "start"])
        .status()
        .unwrap()
        .success());
    let mut ui = UiPty::spawn(&h.home, 24, 100);
    ui.wait_for("Resume pi session?", Duration::from_secs(4));
    ui.write_all(b"y");
    ui.wait_for("RESUMED:--session one", Duration::from_secs(4));
    ui.write_all(b"n");
    ui.write_all(b"\x02d");
    assert!(ui.wait_exit(Duration::from_secs(3)).success());
    assert!(h.run_ok(&["info", "first"]).contains("running"));
    assert!(h
        .run_ok(&["info", "second", "--json"])
        .contains("\"restored\":true"));
}

#[test]
fn ui_shows_sidebar_live_output_and_waiting_marker() {
    let h = Harness::new();
    h.run_ok(&[
        "start",
        "--name",
        "alpha",
        "--",
        "sh",
        "-c",
        "printf 'ALPHA-READY\\n'; cat",
    ]);
    h.run_ok(&[
        "start",
        "--name",
        "beta",
        "--parent",
        "alpha",
        "--",
        "sh",
        "-c",
        "printf 'BETA-READY\\n'; cat",
    ]);
    h.wait_screen("alpha", "ALPHA-READY", Duration::from_secs(3));
    h.wait_screen("beta", "BETA-READY", Duration::from_secs(3));
    let status = h
        .cmd()
        .env("NAMVAN_SESSION", "beta")
        .args(["status", "waiting"])
        .status()
        .unwrap();
    assert!(status.success());

    let mut ui = UiPty::spawn(&h.home, 28, 100);
    ui.wait_for("ALPHA-READY", Duration::from_secs(4));
    ui.wait_for("Ctrl-B", Duration::from_secs(2));
    let text = plain(&ui.buf);
    assert!(text.contains("alpha"), "{text}");
    assert!(text.contains("beta"), "{text}");
    assert!(text.contains("Ctrl-B"), "{text}");
    assert!(text.contains('!'), "waiting marker missing: {text}");

    ui.write_all(b"typed-live\n");
    ui.wait_for("typed-live", Duration::from_secs(3));

    ui.write_all(b"\x02j");
    ui.wait_for("BETA-READY", Duration::from_secs(3));

    ui.write_all(b"\x02d");
    let status = ui.wait_exit(Duration::from_secs(3));
    assert!(status.success(), "detach failed: {status:?}");
    let list = h.run_ok(&["list"]);
    assert!(list.contains("running"), "{list}");
}

#[test]
fn ui_create_rename_scroll_resize_and_stop() {
    let h = Harness::new();
    h.run_ok(&[
        "start",
        "--name",
        "hist",
        "--",
        "sh",
        "-c",
        "i=0; while [ $i -lt 40 ]; do printf 'LINE-%02d\\n' $i; i=$((i+1)); done; cat",
    ]);
    h.wait_screen("hist", "LINE-39", Duration::from_secs(3));

    let mut ui = UiPty::spawn(&h.home, 24, 90);
    ui.wait_for("LINE-39", Duration::from_secs(4));
    ui.wait_for("hist", Duration::from_secs(2));

    ui.write_all(b"\x02[");
    ui.wait_for("SCROLL", Duration::from_secs(2));
    ui.write_all(b"k");
    ui.drain_for(Duration::from_millis(400));
    // Page back far enough to reach the first printed line.
    for _ in 0..8 {
        ui.write_all(b"\x1b[5~");
        ui.drain_for(Duration::from_millis(150));
    }
    let scrolled = plain(&ui.buf);
    assert!(
        scrolled.contains("LINE-00"),
        "scrollback did not show earlier output: {scrolled}"
    );
    ui.write_all(b"\x1b");
    ui.drain_for(Duration::from_millis(200));

    ui.resize(20, 80);
    let start = Instant::now();
    loop {
        let info = h.run_ok(&["info", "hist", "--json"]);
        if info.contains("\"rows\":16") && info.contains("\"cols\":46") {
            break;
        }
        if start.elapsed() > Duration::from_secs(3) {
            panic!("resize did not reach the UI pane: {info}");
        }
        // Keep consuming redraws while polling the daemon. An unread PTY can
        // otherwise block the UI before it handles SIGWINCH or the next key.
        ui.drain_for(Duration::from_millis(40));
    }

    ui.write_all(b"\x02n");
    ui.wait_for("new session name", Duration::from_secs(2));
    ui.write_all(b"extra\r");
    ui.wait_for("command", Duration::from_secs(2));
    ui.write_all(b"sh -c 'printf EXTRA-READY; cat'\r");
    ui.wait_for("EXTRA-READY", Duration::from_secs(4));
    let list = h.run_ok(&["list"]);
    assert!(list.contains("extra"), "{list}");

    ui.write_all(b"\x02r");
    ui.wait_for("rename to", Duration::from_secs(2));
    ui.write_all(b"renamed\r");
    let start = Instant::now();
    loop {
        let list = h.run_ok(&["list"]);
        if list.contains("renamed") {
            break;
        }
        if start.elapsed() > Duration::from_secs(3) {
            panic!("rename failed: {list}");
        }
        ui.drain_for(Duration::from_millis(40));
    }

    ui.write_all(b"\x02x");
    ui.wait_for("stop this session", Duration::from_secs(2));
    ui.write_all(b"y");
    let start = Instant::now();
    loop {
        let list = h.run_ok(&["list"]);
        if list.contains("renamed") && list.contains("exited") {
            break;
        }
        if start.elapsed() > Duration::from_secs(3) {
            panic!("stop failed: {list}");
        }
        ui.drain_for(Duration::from_millis(40));
    }

    ui.write_all(b"\x02d");
    let status = ui.wait_exit(Duration::from_secs(3));
    assert!(status.success(), "detach failed: {status:?}");
}

#[test]
fn ui_reattach_restores_screen_colors_alt_and_wide_chars() {
    let h = Harness::new();
    h.run_ok(&[
        "start",
        "--name",
        "paint",
        "--",
        "sh",
        "-c",
        "printf '\\033[31mREDTEXT\\033[0m\\nWIDE:漢\\n'; printf '\\033[?1049h\\033[HALT-SCREEN'; sleep 30",
    ]);
    h.wait_screen("paint", "ALT-SCREEN", Duration::from_secs(3));

    let before = watch_snapshot(&h.home, "paint");
    assert!(before.text.contains("ALT-SCREEN"), "{}", before.text);
    assert!(before.alt, "expected alternate screen");

    let mut ui = UiPty::spawn(&h.home, 26, 96);
    ui.wait_for("ALT-SCREEN", Duration::from_secs(4));
    ui.write_all(b"\x02d");
    let status = ui.wait_exit(Duration::from_secs(3));
    assert!(status.success(), "first detach failed: {status:?}");

    let mut ui = UiPty::spawn(&h.home, 26, 96);
    ui.wait_for("ALT-SCREEN", Duration::from_secs(4));
    let raw = String::from_utf8_lossy(&ui.buf);
    assert!(
        raw.contains("ALT-SCREEN") || plain(&ui.buf).contains("ALT-SCREEN"),
        "reattach lost alternate screen"
    );
    ui.write_all(b"\x02d");
    let status = ui.wait_exit(Duration::from_secs(3));
    assert!(status.success(), "second detach failed: {status:?}");

    let after = watch_snapshot(&h.home, "paint");
    assert!(after.text.contains("ALT-SCREEN"), "{}", after.text);
    assert!(after.alt);

    let list = h.run_ok(&["list"]);
    assert!(list.contains("running"), "{list}");
}

#[test]
fn split_layout_survives_detach_and_close_removes_exited() {
    let h = Harness::new();
    h.run_ok(&[
        "start",
        "--name",
        "review",
        "--",
        "sh",
        "-c",
        "printf 'REVIEW-PANE\\n'; cat",
    ]);
    h.run_ok(&[
        "start",
        "--name",
        "dev",
        "--",
        "sh",
        "-c",
        "printf 'DEV-PANE\\n'; cat",
    ]);
    h.wait_screen("review", "REVIEW-PANE", Duration::from_secs(3));
    h.wait_screen("dev", "DEV-PANE", Duration::from_secs(3));

    let mut ui = UiPty::spawn(&h.home, 32, 120);
    ui.wait_for("DEV-PANE", Duration::from_secs(4));
    ui.write_all(b"\x02%");
    ui.wait_for("REVIEW-PANE", Duration::from_secs(3));
    ui.write_all(b"\x02d");
    let status = ui.wait_exit(Duration::from_secs(3));
    assert!(status.success(), "detach failed: {status:?}");

    let mut ui = UiPty::spawn(&h.home, 32, 120);
    ui.wait_for("DEV-PANE", Duration::from_secs(4));
    ui.wait_for("REVIEW-PANE", Duration::from_secs(3));
    ui.write_all(b"\x02d");
    let status = ui.wait_exit(Duration::from_secs(3));
    assert!(status.success(), "second detach failed: {status:?}");

    h.run_ok(&["stop", "dev"]);
    let start = Instant::now();
    loop {
        let list = h.run_ok(&["list"]);
        if list.contains("dev") && list.contains("exited") {
            break;
        }
        if start.elapsed() > Duration::from_secs(3) {
            panic!("dev did not exit: {list}");
        }
        thread::sleep(Duration::from_millis(40));
    }
    h.run_ok(&["close", "dev"]);
    let list = h.run_ok(&["list"]);
    assert!(!list.contains("dev"), "{list}");
    assert!(list.contains("review"), "{list}");
}

#[test]
fn watch_restores_primary_screen_after_detach() {
    let h = Harness::new();
    h.run_ok(&[
        "start",
        "--name",
        "primary",
        "--",
        "sh",
        "-c",
        "printf '\\033[32mGREENTEXT\\033[0m WIDE:漢\\n'; sleep 30",
    ]);
    h.wait_screen("primary", "GREENTEXT", Duration::from_secs(3));

    let first = watch_snapshot(&h.home, "primary");
    assert!(first.text.contains("GREENTEXT"), "{}", first.text);
    assert!(first.text.contains('漢'), "{}", first.text);
    assert_eq!(first.green_g, Some(2), "green SGR was not preserved");

    let mut ui = UiPty::spawn(&h.home, 24, 90);
    ui.wait_for("GREENTEXT", Duration::from_secs(4));
    ui.wait_for("漢", Duration::from_secs(2));
    let raw = ui.buf.clone();
    assert!(
        raw.windows(5).any(|w| w == b"\x1b[32m"),
        "UI did not emit the restored green color"
    );
    ui.write_all(b"\x02d");
    assert!(ui.wait_exit(Duration::from_secs(3)).success());

    let second = watch_snapshot(&h.home, "primary");
    assert!(second.text.contains("GREENTEXT"), "{}", second.text);
    assert!(second.text.contains('漢'), "{}", second.text);
    assert_eq!(second.green_g, Some(2));

    let mut ui = UiPty::spawn(&h.home, 24, 90);
    ui.wait_for("GREENTEXT", Duration::from_secs(4));
    ui.wait_for("漢", Duration::from_secs(2));
    ui.write_all(b"\x02d");
    assert!(ui.wait_exit(Duration::from_secs(3)).success());
}

struct Snapshot {
    text: String,
    alt: bool,
    green_g: Option<u8>,
}

fn watch_snapshot(home: &Path, name: &str) -> Snapshot {
    let mut stream = UnixStream::connect(home.join("namvan.sock")).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut line = Vec::new();
    let mut b = [0u8; 1];
    loop {
        stream.read_exact(&mut b).unwrap();
        line.push(b[0]);
        if b[0] == b'\n' {
            break;
        }
    }
    assert_eq!(line, b"NAMVAN 1\n");
    stream.write_all(b"NAMVAN 1\n").unwrap();
    let req = format!("{{\"id\":1,\"op\":\"watch\",\"name\":\"{name}\",\"rows\":24,\"cols\":80}}");
    write_frame(&mut stream, 1, req.as_bytes());
    let mut saw_resp = false;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        let (kind, payload) = read_frame(&mut stream);
        if kind == 2 {
            saw_resp = true;
            let text = String::from_utf8_lossy(&payload);
            assert!(text.contains("\"ok\":true"), "{text}");
        } else if kind == 8 {
            assert!(saw_resp, "screen arrived before watch response");
            return decode_snapshot(&payload);
        }
    }
    panic!("watch did not return a screen snapshot");
}

fn write_frame(stream: &mut UnixStream, kind: u8, payload: &[u8]) {
    let mut frame = Vec::new();
    frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    frame.push(kind);
    frame.extend_from_slice(payload);
    stream.write_all(&frame).unwrap();
}

fn read_frame(stream: &mut UnixStream) -> (u8, Vec<u8>) {
    let mut hdr = [0u8; 5];
    stream.read_exact(&mut hdr).unwrap();
    let len = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as usize;
    let mut payload = vec![0u8; len];
    stream.read_exact(&mut payload).unwrap();
    (hdr[4], payload)
}

fn decode_snapshot(data: &[u8]) -> Snapshot {
    assert!(data.len() >= 17, "short snapshot");
    let cols = u16::from_be_bytes([data[0], data[1]]) as usize;
    let rows = u16::from_be_bytes([data[2], data[3]]) as usize;
    let flags = data[8];
    let count = u32::from_be_bytes([data[13], data[14], data[15], data[16]]) as usize;
    let mut i = 17;
    let mut text = String::new();
    let mut green_g = None;
    for n in 0..count {
        let ch = char::from_u32(u32::from_be_bytes([
            data[i],
            data[i + 1],
            data[i + 2],
            data[i + 3],
        ]))
        .unwrap_or('\u{fffd}');
        let width = data[i + 4];
        i += 6;
        let (fg_kind, fg_val, next) = read_color(data, i);
        i = next;
        let (_bg_kind, _bg_val, next) = read_color(data, i);
        i = next;
        if ch == 'G' && fg_kind == 1 {
            green_g = Some(fg_val);
        }
        if width != 0 {
            text.push(ch);
        }
        if cols > 0 && (n + 1) % cols == 0 {
            text.push('\n');
        }
    }
    let _ = rows;
    Snapshot {
        text,
        alt: flags & 2 != 0,
        green_g,
    }
}

fn read_color(data: &[u8], i: usize) -> (u8, u8, usize) {
    match data[i] {
        0 => (0, 0, i + 1),
        1 => (1, data[i + 1], i + 2),
        2 => (2, 0, i + 4),
        other => panic!("bad color {other}"),
    }
}

fn open_test_pty(rows: u16, cols: u16) -> (RawFd, RawFd) {
    unsafe {
        let master = libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY);
        assert!(master >= 0);
        assert_eq!(libc::grantpt(master), 0);
        assert_eq!(libc::unlockpt(master), 0);
        let name = ptsname_portable(master);
        let slave = libc::open(name.as_ptr(), libc::O_RDWR | libc::O_NOCTTY);
        assert!(slave >= 0);
        set_winsize(master, rows, cols);
        (master, slave)
    }
}

fn set_winsize(fd: RawFd, rows: u16, cols: u16) {
    let ws = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    unsafe {
        libc::ioctl(fd, libc::TIOCSWINSZ, &ws);
    }
}

fn ptsname_portable(master: RawFd) -> std::ffi::CString {
    #[cfg(target_os = "linux")]
    unsafe {
        let mut buf = [0u8; 128];
        assert_eq!(
            libc::ptsname_r(master, buf.as_mut_ptr() as *mut libc::c_char, buf.len()),
            0
        );
        let end = buf.iter().position(|&c| c == 0).unwrap();
        std::ffi::CString::new(&buf[..end]).unwrap()
    }
    #[cfg(not(target_os = "linux"))]
    unsafe {
        let ptr = libc::ptsname(master);
        assert!(!ptr.is_null());
        std::ffi::CStr::from_ptr(ptr).to_owned()
    }
}

unsafe fn libc_close(fd: i32) {
    libc::close(fd);
}
unsafe fn libc_read(fd: i32, buf: *mut u8, count: usize) -> isize {
    libc::read(fd, buf as *mut libc::c_void, count)
}
unsafe fn libc_write(fd: i32, buf: *const u8, count: usize) -> isize {
    libc::write(fd, buf as *const libc::c_void, count)
}
unsafe fn libc_dup(fd: i32) -> i32 {
    libc::dup(fd)
}
fn set_nonblock(fd: i32) {
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
    }
}
