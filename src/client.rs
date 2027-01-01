// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Blocking client used by the CLI: connect, auto-start, request/response, attach.

use crate::b64;
use crate::json::{self, Value};
use crate::paths;
use crate::persist;
use crate::proto::{self, Frame};
use crate::pty::{self, WinSize};
use crate::sys;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::AsRawFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

static WINCH: AtomicBool = AtomicBool::new(false);

extern "C" fn on_winch(_: libc::c_int) {
    WINCH.store(true, Ordering::SeqCst);
}

pub struct Conn {
    stream: UnixStream,
    pub inbuf: Vec<u8>,
    next_id: i64,
}

impl Conn {
    pub fn connect(home: &Path) -> io::Result<Self> {
        let sock = paths::socket_path(home);
        let mut stream = UnixStream::connect(&sock)?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        stream.set_write_timeout(Some(Duration::from_secs(5)))?;
        let line = proto::read_handshake_line(&mut stream)?;
        if line != proto::HANDSHAKE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unexpected daemon handshake",
            ));
        }
        stream.write_all(proto::HANDSHAKE)?;
        stream.flush()?;
        Ok(Self {
            stream,
            inbuf: Vec::new(),
            next_id: 1,
        })
    }

    pub fn set_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.stream.set_read_timeout(timeout)?;
        self.stream.set_write_timeout(timeout)?;
        Ok(())
    }

    pub fn last_request_id(&self) -> i64 {
        self.next_id - 1
    }

    pub fn send_request(&mut self, mut req: Value) -> io::Result<i64> {
        let id = self.next_id;
        self.next_id += 1;
        req.set("id", json::n(id));
        self.send_frame(&Frame::json(proto::KIND_REQ, &req))?;
        Ok(id)
    }

    pub fn request(&mut self, req: Value) -> io::Result<Value> {
        let id = self.send_request(req)?;
        loop {
            let frame = self.read_frame()?;
            if frame.kind == proto::KIND_EVENT {
                continue;
            }
            if frame.kind != proto::KIND_RESP {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "expected response frame",
                ));
            }
            let value = frame
                .parse_json()
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            if value.get("id").and_then(Value::as_i64) == Some(id) {
                return Ok(value);
            }
        }
    }

    pub fn send_frame(&mut self, frame: &Frame) -> io::Result<()> {
        proto::write_frame(&mut self.stream, frame)?;
        self.stream.flush()
    }

    pub fn read_frame(&mut self) -> io::Result<Frame> {
        loop {
            match proto::pop_frame(&mut self.inbuf) {
                Ok(Some(frame)) => return Ok(frame),
                Ok(None) => {}
                Err(e) => {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, e));
                }
            }
            let mut tmp = [0u8; 8192];
            let n = self.stream.read(&mut tmp)?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "daemon closed the connection",
                ));
            }
            self.inbuf.extend_from_slice(&tmp[..n]);
        }
    }

    pub fn fd(&self) -> i32 {
        self.stream.as_raw_fd()
    }

    pub fn set_nonblocking(&self, enabled: bool) -> io::Result<()> {
        self.stream.set_nonblocking(enabled)
    }

    pub fn read_some(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.stream.read(buf)
    }

    pub fn request_then_screen(
        &mut self,
        req: Value,
    ) -> io::Result<(Value, Option<crate::term::Screen>)> {
        let resp = self.request(req)?;
        if resp.get("ok").and_then(Value::as_bool) != Some(true) {
            return Ok((resp, None));
        }
        loop {
            let frame = self.read_frame()?;
            if frame.kind == proto::KIND_EVENT {
                continue;
            }
            if frame.kind != proto::KIND_SCREEN {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "expected screen frame",
                ));
            }
            let screen = crate::term::decode_screen(&frame.payload).ok();
            return Ok((resp, screen));
        }
    }
}

pub fn expect_ok(resp: &Value) -> Result<(), String> {
    if resp.get("ok").and_then(Value::as_bool) == Some(true) {
        Ok(())
    } else {
        Err(resp
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("request failed")
            .to_string())
    }
}

pub fn daemon_running(home: &Path) -> bool {
    UnixStream::connect(paths::socket_path(home)).is_ok()
}

pub fn check_version(home: &Path) -> io::Result<()> {
    let mut conn = Conn::connect(home)?;
    let resp = conn.request(proto::req(0, "ping"))?;
    expect_ok(&resp).map_err(io::Error::other)?;
    let version = resp.get("version").and_then(Value::as_str).unwrap_or("");
    if version == env!("CARGO_PKG_VERSION") {
        return Ok(());
    }
    let detail = if version.is_empty() {
        "the running daemon is older than this client".to_string()
    } else {
        format!(
            "daemon version {version} does not match client {}",
            env!("CARGO_PKG_VERSION")
        )
    };
    Err(io::Error::other(format!(
        "{detail}; run `namvan daemon stop` and start again"
    )))
}

pub fn ensure_daemon(home: &Path) -> io::Result<()> {
    paths::ensure_home(home)?;
    if daemon_running(home) {
        check_version(home)?;
        return Ok(());
    }
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(paths::lock_path(home))?;
    sys::flock_exclusive(&lock)?;
    if daemon_running(home) {
        let _ = sys::flock_unlock(&lock);
        check_version(home)?;
        return Ok(());
    }
    let mut child = spawn_daemon(home)?;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) {
        if let Some(status) = child.try_wait()? {
            return Err(io::Error::other(format!(
                "daemon exited ({status}); run namvan doctor and check namvan.log"
            )));
        }
        if daemon_running(home) {
            let _ = sys::flock_unlock(&lock);
            check_version(home)?;
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = sys::flock_unlock(&lock);
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        "daemon did not start",
    ))
}

fn spawn_daemon(home: &Path) -> io::Result<std::process::Child> {
    let exe = std::env::current_exe()?;
    // The caller holds start.lock. A quiet run shouldn't erase the last diagnostic.
    let path = paths::log_path(home);
    let previous = path.with_extension("log.previous");
    if persist::open_existing(&path)?.is_some_and(|log| log.metadata().is_ok_and(|m| m.len() != 0))
    {
        fs::rename(&path, previous)?;
    } else {
        persist::open_existing(&previous)?;
    }
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&path)?;
    persist::secure_file(&log)?;
    let log_err = log.try_clone()?;
    let mut cmd = Command::new(exe);
    cmd.arg("--home")
        .arg(home)
        .arg("daemon")
        .arg("start")
        .arg("--foreground")
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err));
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    cmd.spawn()
}

pub fn start_daemon_foreground(home: &Path) -> io::Result<()> {
    crate::daemon::run_foreground(home)
}

pub fn stop_daemon(home: &Path) -> io::Result<()> {
    if !daemon_running(home) {
        return Ok(());
    }
    let mut conn = Conn::connect(home)?;
    let resp = conn.request(proto::req(0, "shutdown"))?;
    expect_ok(&resp).map_err(io::Error::other)?;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) {
        if !daemon_running(home) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    if let Some(pid) = sys::read_pid(&paths::pid_path(home)) {
        unsafe {
            libc::kill(pid as libc::pid_t, libc::SIGTERM);
        }
    }
    Ok(())
}

pub fn decode_data(resp: &Value) -> Result<Vec<u8>, String> {
    let b64s = resp
        .get("data_b64")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing data_b64".to_string())?;
    b64::decode(b64s)
}

struct RawGuard {
    fd: i32,
    orig: libc::termios,
    active: bool,
}

impl RawGuard {
    fn enter(fd: i32) -> io::Result<Self> {
        unsafe {
            if libc::isatty(fd) != 1 {
                return Ok(Self {
                    fd,
                    orig: std::mem::zeroed(),
                    active: false,
                });
            }
            let mut orig: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(fd, &mut orig) < 0 {
                return Err(sys::last_os_error());
            }
            let mut raw = orig;
            libc::cfmakeraw(&mut raw);
            if libc::tcsetattr(fd, libc::TCSANOW, &raw) < 0 {
                return Err(sys::last_os_error());
            }
            Ok(Self {
                fd,
                orig,
                active: true,
            })
        }
    }
}

impl Drop for RawGuard {
    fn drop(&mut self) {
        if self.active {
            unsafe {
                libc::tcsetattr(self.fd, libc::TCSANOW, &self.orig);
            }
        }
    }
}

pub fn attach(home: &Path, name: &str) -> io::Result<i32> {
    ensure_daemon(home)?;
    let mut conn = Conn::connect(home)?;
    conn.set_timeout(None)?;
    let stdin_fd = io::stdin().as_raw_fd();
    let size = if unsafe { libc::isatty(stdin_fd) } == 1 {
        pty::get_winsize(stdin_fd).unwrap_or(WinSize { rows: 24, cols: 80 })
    } else {
        WinSize { rows: 24, cols: 80 }
    };
    let mut req = proto::req(0, "attach");
    req.set("name", json::s(name));
    req.set("rows", json::n(size.rows as i64));
    req.set("cols", json::n(size.cols as i64));
    let resp = conn.request(req)?;
    if let Err(e) = expect_ok(&resp) {
        eprintln!("namvan: {e}");
        return Ok(1);
    }
    eprintln!("namvan: attached to {name}; detach with Ctrl-\\");
    let _raw = RawGuard::enter(stdin_fd)?;
    unsafe {
        libc::signal(libc::SIGWINCH, on_winch as *const () as libc::sighandler_t);
    }

    let sock_fd = conn.fd();
    let mut stdin_open = true;
    loop {
        match drain_frames(&mut conn)? {
            AttachDrain::Continue => {}
            AttachDrain::Exit(code) => return Ok(code),
        }

        if WINCH.swap(false, Ordering::SeqCst) && unsafe { libc::isatty(stdin_fd) } == 1 {
            if let Ok(sz) = pty::get_winsize(stdin_fd) {
                let frame = Frame {
                    kind: proto::KIND_RESIZE,
                    payload: proto::resize_payload(sz.rows, sz.cols),
                };
                let _ = conn.send_frame(&frame);
            }
        }

        let mut fds = [
            libc::pollfd {
                fd: if stdin_open { stdin_fd } else { -1 },
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: sock_fd,
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let rc = unsafe { libc::poll(fds.as_mut_ptr(), 2, 200) };
        if rc < 0 {
            let err = sys::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }

        if stdin_open && fds[0].revents & (libc::POLLIN | libc::POLLHUP) != 0 {
            let mut buf = [0u8; 1024];
            let n =
                unsafe { libc::read(stdin_fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
            if n <= 0 {
                stdin_open = false;
            } else {
                let data = &buf[..n as usize];
                if let Some(pos) = data.iter().position(|&b| b == 0x1c) {
                    if pos > 0 {
                        let frame = Frame {
                            kind: proto::KIND_PTY_IN,
                            payload: data[..pos].to_vec(),
                        };
                        conn.send_frame(&frame)?;
                    }
                    let detach = Frame {
                        kind: proto::KIND_DETACH,
                        payload: Vec::new(),
                    };
                    conn.send_frame(&detach)?;
                    eprintln!("\r\nnamvan: detached from {name}");
                    return Ok(0);
                }
                let frame = Frame {
                    kind: proto::KIND_PTY_IN,
                    payload: data.to_vec(),
                };
                conn.send_frame(&frame)?;
            }
        }

        if fds[1].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
            match read_available(&mut conn) {
                Ok(()) => {}
                Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => {
                    eprintln!("\r\nnamvan: daemon closed the attach connection");
                    return Ok(1);
                }
                Err(err) => return Err(err),
            }
        }
    }
}

enum AttachDrain {
    Continue,
    Exit(i32),
}

fn drain_frames(conn: &mut Conn) -> io::Result<AttachDrain> {
    loop {
        match proto::pop_frame(&mut conn.inbuf) {
            Ok(Some(frame)) => match frame.kind {
                proto::KIND_PTY_OUT => {
                    let mut out = io::stdout();
                    out.write_all(&frame.payload)?;
                    out.flush()?;
                }
                proto::KIND_EVENT => {
                    if let Ok(v) = frame.parse_json() {
                        if v.get("event").and_then(Value::as_str) == Some("session_exited") {
                            let code = v.get("exit_code").and_then(Value::as_i64).unwrap_or(0);
                            eprintln!("\r\nnamvan: session exited ({code})");
                            return Ok(AttachDrain::Exit(code as i32));
                        }
                    }
                }
                _ => {}
            },
            Ok(None) => return Ok(AttachDrain::Continue),
            Err(e) => return Err(io::Error::new(io::ErrorKind::InvalidData, e)),
        }
    }
}

fn read_available(conn: &mut Conn) -> io::Result<()> {
    conn.stream.set_nonblocking(true)?;
    let mut tmp = [0u8; 8192];
    loop {
        match conn.stream.read(&mut tmp) {
            Ok(0) => {
                conn.stream.set_nonblocking(false)?;
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "daemon closed the connection",
                ));
            }
            Ok(n) => conn.inbuf.extend_from_slice(&tmp[..n]),
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => {
                let _ = conn.stream.set_nonblocking(false);
                return Err(err);
            }
        }
    }
    conn.stream.set_nonblocking(false)?;
    Ok(())
}

pub fn follow(home: &Path, name: &str) -> io::Result<i32> {
    ensure_daemon(home)?;
    let mut conn = Conn::connect(home)?;
    conn.set_timeout(None)?;
    let mut req = proto::req(0, "follow");
    req.set("name", json::s(name));
    let resp = conn.request(req)?;
    if let Err(e) = expect_ok(&resp) {
        eprintln!("namvan: {e}");
        return Ok(1);
    }
    loop {
        let frame = conn.read_frame()?;
        match frame.kind {
            proto::KIND_PTY_OUT => {
                let mut out = io::stdout();
                out.write_all(&frame.payload)?;
                out.flush()?;
            }
            proto::KIND_EVENT => {
                if let Ok(v) = frame.parse_json() {
                    if v.get("event").and_then(Value::as_str) == Some("session_exited") {
                        return Ok(0);
                    }
                }
            }
            _ => {}
        }
    }
}

/// Inherited names are launch-time labels. Send a reference that the daemon
/// resolves in the same request as the action, never a cached name lookup.
pub fn current_session() -> Option<Value> {
    if std::env::var_os("NAMVAN_SESSION_ID").is_some() || std::env::var_os("NAMVAN").is_some() {
        let mut origin = Value::obj();
        // A missing or malformed ID inside a PTY must fail, not select a namesake.
        origin.set(
            "origin",
            Value::String(std::env::var("NAMVAN_SESSION_ID").unwrap_or_default()),
        );
        return Some(origin);
    }
    // Outside a Namvan PTY, callers can still explicitly supply a name.
    std::env::var("NAMVAN_SESSION")
        .ok()
        .filter(|s| !s.is_empty())
        .map(Value::String)
}

pub fn home_from_env_or_flag(flag: Option<PathBuf>) -> io::Result<PathBuf> {
    paths::home_dir(flag.as_deref())
}
