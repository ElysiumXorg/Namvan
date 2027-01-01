// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Stage-1 integration tests against the real `namvan` binary and daemon.

use std::fs;
use std::os::unix::io::{FromRawFd, RawFd};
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
            "namvan-test-{}-{}-{}",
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

    fn run(&self, args: &[&str]) -> (i32, String, String) {
        let out = self.cmd().args(args).output().expect("run namvan");
        (
            out.status.code().unwrap_or(1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    fn run_ok(&self, args: &[&str]) -> String {
        let (code, stdout, stderr) = self.run(args);
        assert_eq!(
            code, 0,
            "namvan {:?} failed ({code}): stdout={stdout:?} stderr={stderr:?}",
            args
        );
        stdout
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

    fn wait_read_contains(&self, name: &str, needle: &str, timeout: Duration) -> String {
        let start = Instant::now();
        loop {
            let out = self.run_ok(&["read", name]);
            if out.contains(needle) {
                return out;
            }
            if start.elapsed() > timeout {
                panic!("timed out waiting for {needle:?} in session {name}; got {out:?}");
            }
            thread::sleep(Duration::from_millis(40));
        }
    }

    fn daemon_pid(&self) -> u32 {
        let text = fs::read_to_string(self.home.join("namvan.pid")).expect("pid file");
        text.trim().parse().unwrap()
    }

    fn rss_kb(&self) -> u64 {
        rss_kb(self.daemon_pid())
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

fn rss_kb(pid: u32) -> u64 {
    #[cfg(target_os = "linux")]
    {
        let status = fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("VmRSS:") {
                return rest
                    .split_whitespace()
                    .next()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0);
            }
        }
        0
    }
    #[cfg(not(target_os = "linux"))]
    {
        let out = Command::new("ps")
            .args(["-o", "rss=", "-p", &pid.to_string()])
            .output()
            .ok();
        out.and_then(|o| String::from_utf8(o.stdout).ok())
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0)
    }
}

#[test]
fn start_list_read_send_and_status() {
    let h = Harness::new();
    h.run_ok(&[
        "start",
        "--name",
        "alpha",
        "--",
        "sh",
        "-c",
        "echo READY; cat",
    ]);
    h.wait_read_contains("alpha", "READY", Duration::from_secs(3));

    let list = h.run_ok(&["list"]);
    assert!(list.contains("alpha"), "{list}");
    assert!(list.contains("running"), "{list}");

    h.run_ok(&["send", "alpha", "--", "hello-from-send"]);
    let out = h.wait_read_contains("alpha", "hello-from-send", Duration::from_secs(3));
    assert!(out.contains("READY"), "{out}");

    let (code, _, err) = h.run_env(&["status", "waiting"], "alpha");
    assert_eq!(code, 0, "{err}");
    let list = h.run_ok(&["list"]);
    assert!(list.contains("waiting"), "{list}");

    h.run_ok(&["stop", "alpha"]);
    let waited = h.run_ok(&["wait", "alpha", "--timeout", "3000"]);
    assert!(
        waited.trim().parse::<i32>().is_ok(),
        "expected exit code, got {waited:?}"
    );
    let list = h.run_ok(&["list"]);
    assert!(list.contains("exited"), "{list}");
    assert!(list.contains("done"), "{list}");
}

#[test]
fn exit_wait_tracks_the_process_not_the_name_or_agent_status() {
    let h = Harness::new();
    h.run_ok(&[
        "start",
        "--name",
        "first",
        "--",
        "sh",
        "-c",
        "read -r go; exit 17",
    ]);
    // An agent may report done while the shell is still alive.
    assert_eq!(h.run_env(&["status", "done"], "first").0, 0);
    assert_eq!(
        h.run_ok(&["wait", "first", "--until", "done"]).trim(),
        "done"
    );
    assert_ne!(h.run(&["wait", "first", "--timeout", "0"]).0, 0);
    let mut waiter = h
        .cmd()
        .args(["wait", "first", "--timeout", "4000"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    thread::sleep(Duration::from_millis(250));
    assert!(waiter.try_wait().unwrap().is_none());
    h.run_ok(&["rename", "first", "second"]);
    h.run_ok(&["start", "--name", "first", "--", "sh", "-c", "exit 42"]);
    h.run_ok(&["send", "second", "--", "finish"]);
    let out = waiter.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stdout, b"17\n");
    assert_eq!(h.run_ok(&["wait", "first"]).trim(), "42");
}

#[test]
fn exit_ends_unreachable_status_and_empty_mailbox_waits() {
    let h = Harness::new();
    h.run_ok(&["start", "--name", "worker", "--", "cat"]);
    let wait = ["wait", "worker", "--until", "idle", "--timeout", "2000"];
    let waiter = h.cmd().args(wait).stderr(Stdio::piped()).spawn().unwrap();
    thread::sleep(Duration::from_millis(150));
    h.run_ok(&["msg", "send", "worker", "--", "before-exit"]);
    h.run_ok(&["stop", "worker", "--force"]);
    assert_eq!(h.run_ok(&["wait", "worker"]).trim(), "137");
    let output = waiter.wait_with_output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("session has exited"));
    assert!(h.run(&wait).2.contains("session has exited"));
    let recv = [
        "msg",
        "recv",
        "--session",
        "worker",
        "--wait",
        "--timeout",
        "3000",
    ];
    assert!(h.run_ok(&recv).contains("before-exit"));
    let start = Instant::now();
    assert_eq!(h.run(&recv).0, 1);
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[test]
fn session_survives_client_kill() {
    let h = Harness::new();
    h.run_ok(&[
        "start",
        "--name",
        "keep",
        "--",
        "sh",
        "-c",
        "echo KEEP; cat",
    ]);
    h.wait_read_contains("keep", "KEEP", Duration::from_secs(3));

    let mut follower = h
        .cmd()
        .args(["read", "keep", "--follow"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    thread::sleep(Duration::from_millis(150));
    follower.kill().unwrap();
    let _ = follower.wait();

    h.run_ok(&["send", "keep", "--", "still-alive"]);
    h.wait_read_contains("keep", "still-alive", Duration::from_secs(3));
    let list = h.run_ok(&["list"]);
    assert!(list.contains("keep"), "{list}");
    assert!(list.contains("running"), "{list}");
}

#[test]
fn attach_and_detach() {
    let h = Harness::new();
    h.run_ok(&[
        "start",
        "--name",
        "term",
        "--",
        "sh",
        "-c",
        "echo ATTACH-READY; cat",
    ]);
    h.wait_read_contains("term", "ATTACH-READY", Duration::from_secs(3));

    let mut pty = TestPty::spawn_attach(&h.home, "term");
    pty.wait_for("ATTACH-READY", Duration::from_secs(3));
    pty.write_all(b"typed-in-attach\n");
    pty.wait_for("typed-in-attach", Duration::from_secs(3));
    pty.write_all(&[0x1c]); // Ctrl-\
    let status = pty.wait_exit(Duration::from_secs(3));
    assert!(status.success(), "attach did not exit cleanly: {status:?}");

    let list = h.run_ok(&["list"]);
    assert!(list.contains("running"), "{list}");
    h.run_ok(&["send", "term", "--", "after-detach"]);
    h.wait_read_contains("term", "after-detach", Duration::from_secs(3));
}

#[test]
fn parent_child_messaging_round_trip() {
    let h = Harness::new();
    h.run_ok(&[
        "start",
        "--name",
        "parent",
        "--",
        "sh",
        "-c",
        "echo PARENT; sleep 30",
    ]);
    h.run_ok(&[
        "start",
        "--name",
        "child",
        "--parent",
        "parent",
        "--",
        "sh",
        "-c",
        "echo CHILD; read line; echo GOT:$line; sleep 30",
    ]);
    h.wait_read_contains("parent", "PARENT", Duration::from_secs(3));
    h.wait_read_contains("child", "CHILD", Duration::from_secs(3));

    let list = h.run_ok(&["list"]);
    assert!(list.contains("child"), "{list}");
    assert!(list.contains("parent"), "{list}");

    let (code, _, err) = h.run_env(&["msg", "send", "parent", "--", "hello-parent"], "child");
    assert_eq!(code, 0, "{err}");
    let (code, stdout, err) = h.run_env(&["msg", "recv"], "parent");
    assert_eq!(code, 0, "recv failed: {stdout} {err}");
    assert!(stdout.contains("hello-parent"), "{stdout}");
    assert!(stdout.contains("\"from\":\"child\""), "{stdout}");

    let (code, _, err) = h.run_env(
        &["msg", "send", "child", "--input", "--", "ping-child"],
        "parent",
    );
    assert_eq!(code, 0, "{err}");
    h.wait_read_contains("child", "GOT:ping-child", Duration::from_secs(3));

    h.run_ok(&["stop", "child"]);
    let (code, stdout, err) = h.run_env(&["msg", "recv", "--wait", "--timeout", "3000"], "parent");
    assert_eq!(code, 0, "parent wait failed: {stdout} {err}");
    assert!(stdout.contains("child_exit"), "{stdout}");
    assert!(stdout.contains("child"), "{stdout}");
}

#[test]
fn bounded_memory_with_stalled_client() {
    let h = Harness::new();
    let idle = h.rss_kb();
    assert!(idle > 0, "could not read daemon RSS");

    h.run_ok(&[
        "start",
        "--name",
        "flood",
        "--",
        "sh",
        "-c",
        "yes 0123456789abcdef0123456789abcdef",
    ]);
    thread::sleep(Duration::from_millis(400));
    let after_fill = h.rss_kb();

    let mut stalled = h
        .cmd()
        .args(["read", "flood", "--follow"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    // Do not read the follower's stdout: the client is stalled.
    thread::sleep(Duration::from_secs(2));
    let after_stall = h.rss_kb();

    // Daemon must stay responsive while a client is stalled.
    let list = h.run_ok(&["list"]);
    assert!(list.contains("flood"), "{list}");
    let read = h.run_ok(&["read", "flood", "--bytes", "64"]);
    assert!(!read.is_empty());

    let json = h.run_ok(&["list", "--json"]);
    assert!(
        json.contains("\"scrollback_cap\"") || json.contains("flood"),
        "{json}"
    );

    // Scrollback itself is capped; a second read of the full buffer stays bounded.
    let full = h.run_ok(&["read", "flood"]);
    assert!(
        full.len() <= 512 * 1024 + 16,
        "scrollback read grew without bound: {}",
        full.len()
    );

    let _ = stalled.kill();
    let _ = stalled.wait();

    // Growth from idle to stalled must stay well below an unbounded flood.
    // 16 MiB is far above the configured caps and far below a runaway buffer.
    let growth = after_stall.saturating_sub(idle);
    assert!(
        after_stall < idle + 16 * 1024,
        "daemon RSS grew too much: idle={idle}kB fill={after_fill}kB stall={after_stall}kB growth={growth}kB"
    );
}

#[test]
fn auto_starts_daemon_on_demand() {
    let id = NEXT.fetch_add(1, Ordering::SeqCst);
    let home = std::env::temp_dir().join(format!("namvan-auto-{}-{id}", std::process::id()));
    fs::create_dir_all(&home).unwrap();
    let out = Command::new(bin())
        .arg("--home")
        .arg(&home)
        .args(["ping"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let _ = Command::new(bin())
        .arg("--home")
        .arg(&home)
        .args(["daemon", "stop"])
        .status();
    let _ = fs::remove_dir_all(&home);
}

struct TestPty {
    master: RawFd,
    child: Child,
    buf: Vec<u8>,
}

impl TestPty {
    fn spawn_attach(home: &Path, name: &str) -> Self {
        let (master, slave) = open_test_pty();
        let child = Command::new(bin())
            .arg("--home")
            .arg(home)
            .args(["attach", name])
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

    fn wait_for(&mut self, needle: &str, timeout: Duration) {
        let start = Instant::now();
        let mut tmp = [0u8; 1024];
        while start.elapsed() < timeout {
            set_nonblock(self.master);
            let n = unsafe { libc_read(self.master, tmp.as_mut_ptr(), tmp.len()) };
            if n > 0 {
                self.buf.extend_from_slice(&tmp[..n as usize]);
                if String::from_utf8_lossy(&self.buf).contains(needle) {
                    return;
                }
            } else {
                thread::sleep(Duration::from_millis(20));
            }
        }
        panic!(
            "timed out waiting for {needle:?}; got {:?}",
            String::from_utf8_lossy(&self.buf)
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
                panic!(
                    "attach did not exit; output {:?}",
                    String::from_utf8_lossy(&self.buf)
                );
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for TestPty {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        unsafe {
            libc_close(self.master);
        }
    }
}

fn open_test_pty() -> (RawFd, RawFd) {
    unsafe {
        let master = libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY);
        assert!(master >= 0);
        assert_eq!(libc::grantpt(master), 0);
        assert_eq!(libc::unlockpt(master), 0);
        let name = ptsname_portable(master);
        let slave = libc::open(name.as_ptr(), libc::O_RDWR | libc::O_NOCTTY);
        assert!(slave >= 0);
        (master, slave)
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
