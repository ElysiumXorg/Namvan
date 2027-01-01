// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Single-threaded poll daemon: PTYs, sessions, mailboxes, and clients.

use crate::agents::detect;
use crate::b64;
use crate::json::{self, Value};
use crate::layout;
use crate::limits::*;
use crate::paths;
use crate::persist;
use crate::proto::{self, Frame};
use crate::pty::{self, WinSize};
use crate::ring::Ring;
use crate::sys;
use crate::term::{self, Term};
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::hash::BuildHasher;
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::io::{AsRawFd, RawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::{Duration, Instant};

static SIGNAL_FD: AtomicI32 = AtomicI32::new(-1);

extern "C" fn on_signal(sig: libc::c_int) {
    let fd = SIGNAL_FD.load(Ordering::Relaxed);
    if fd >= 0 {
        let b = [sig as u8];
        unsafe {
            libc::write(fd, b.as_ptr() as *const libc::c_void, 1);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RunState {
    Running,
    Exited,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    Working,
    Waiting,
    Idle,
    Done,
}

impl Status {
    fn as_str(self) -> &'static str {
        match self {
            Status::Working => "working",
            Status::Waiting => "waiting",
            Status::Idle => "idle",
            Status::Done => "done",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s {
            "working" => Some(Status::Working),
            "waiting" => Some(Status::Waiting),
            "idle" => Some(Status::Idle),
            "done" => Some(Status::Done),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
struct Message {
    id: u64,
    from: String,
    to: String,
    kind: String,
    deliver: String,
    body: String,
}

struct Waiter {
    fd: RawFd,
    req_id: i64,
    deadline: Instant,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WaitFor {
    Exit,
    Status(Status),
}

impl WaitFor {
    fn on_exit(self, id: i64, code: Option<i32>) -> Value {
        let mut resp = proto::ok(id);
        match self {
            Self::Exit => resp.set(
                "exit_code",
                code.map_or(Value::Null, |n| json::n(i64::from(n))),
            ),
            Self::Status(Status::Done) => resp.set("status", json::s("done")),
            Self::Status(_) => return proto::err(id, "session has exited"),
        }
        resp
    }
}

struct StatusWaiter {
    fd: RawFd,
    req_id: i64,
    want: WaitFor,
    deadline: Instant,
}

struct PendingInput {
    job: pty::ForegroundJob,
    bytes: Vec<u8>,
    formatted: bool,
}

struct Session {
    name: String,
    origin: String,
    pid: libc::pid_t,
    master: RawFd,
    parent: Option<String>,
    program: String,
    private: bool,
    direct_agent: Option<detect::AgentKind>,
    // Live invocation mode only. Saved conversations and hooks still use "codex".
    codex_exec: bool,
    screen_prompt: Option<bool>,
    cwd: Option<String>,
    run: RunState,
    status: Status,
    status_source: &'static str,
    agent: Option<&'static str>,
    agent_session: Option<String>,
    private_conversation: Option<u64>,
    restored: bool,
    unread: bool,
    exit_code: Option<i32>,
    scrollback: Ring,
    term: Term,
    mailbox: VecDeque<Message>,
    mailbox_bytes: usize,
    pty_in: VecDeque<u8>,
    pending_input: VecDeque<PendingInput>,
    cancelled_input: usize,
    attach_fd: Option<RawFd>,
    followers: Vec<RawFd>,
    watchers: Vec<RawFd>,
    waiters: Vec<Waiter>,
    status_waiters: Vec<StatusWaiter>,
    kill_at: Option<Instant>,
    cols: u16,
    rows: u16,
    started: Instant,
    status_changed: Instant,
    last_output: Instant,
    last_user_input: Option<Instant>,
    last_hook: Option<Instant>,
    pi_dialog_job: Option<libc::pid_t>,
    last_submit: Option<Instant>,
}

impl Session {
    fn cancel_input(&mut self) {
        if !self.pending_input.is_empty() {
            self.cancelled_input += self.pending_input.len();
            self.pending_input.clear();
            self.unread = true;
        }
    }

    fn set_codex_exec(&mut self, active: bool) {
        if self.codex_exec != active {
            // The editor and a one-shot job can have the same agent label.
            self.cancel_input();
            self.codex_exec = active;
        }
    }

    /// An agent kind, its ID and its directory belong to one conversation.
    fn set_agent(&mut self, agent: Option<&'static str>) -> bool {
        if self.agent == agent {
            return false;
        }
        self.cancel_input();
        self.agent = agent;
        if agent != Some("codex") {
            self.codex_exec = false;
        }
        self.agent_session = None;
        self.private_conversation = None;
        self.last_submit = None;
        self.cwd = if self.private || agent.is_none() {
            None
        } else {
            live_cwd(self.pid)
        };
        self.screen_prompt = None;
        self.last_hook = None;
        self.pi_dialog_job = None;
        !self.private
    }
}

struct Client {
    stream: UnixStream,
    inbuf: Vec<u8>,
    hs_buf: Vec<u8>,
    handshake: bool,
    outbuf: Vec<u8>,
    out_off: usize,
    attached: Option<String>,
    following: Option<String>,
    watching: Option<String>,
    subscribed: bool,
    dead: bool,
}

pub struct Daemon {
    home: PathBuf,
    sock: PathBuf,
    listener: UnixListener,
    sessions: HashMap<String, Session>,
    clients: HashMap<RawFd, Client>,
    next_msg: u64,
    next_auto: u64,
    signal_r: RawFd,
    signal_w: RawFd,
    shutdown: bool,
    layout: Value,
    state_dirty: bool,
    save_screen: bool,
    save_error: Option<String>,
    recovered: bool,
    last_persist: Instant,
    last_scan: Instant,
    last_idle_probe: Instant,
    scan: detect::Scan,
}

pub fn run_foreground(home: &Path) -> io::Result<()> {
    sys::ignore_sigpipe();
    paths::ensure_home(home)?;
    let saved = persist::load_state(home)?;
    let mut daemon = Daemon::bind(home)?;
    if let Some(saved) = saved {
        persist::cleanup_temps(home)?;
        daemon.recovered = saved.recovered;
        daemon.restore_state(&saved.data);
        // Migrate legacy arguments and remove screens when saving is off.
        daemon.persist_now();
    }
    daemon.install_signals()?;
    daemon.write_pid()?;
    daemon.event_loop()
}

impl Daemon {
    fn bind(home: &Path) -> io::Result<Self> {
        let sock = paths::socket_path(home);
        if sock.exists() {
            if UnixStream::connect(&sock).is_ok() {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    "daemon already running",
                ));
            }
            let _ = fs::remove_file(&sock);
        }

        let listener = UnixListener::bind(&sock)?;
        fs::set_permissions(&sock, fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        sys::set_cloexec(listener.as_raw_fd())?;

        let (signal_r, signal_w) = sys::pipe_cloexec()?;

        Ok(Self {
            home: home.to_path_buf(),
            sock,
            listener,
            sessions: HashMap::new(),
            clients: HashMap::new(),
            next_msg: 1,
            next_auto: 1,
            signal_r,
            signal_w,
            shutdown: false,
            layout: Value::Null,
            state_dirty: false,
            save_screen: persist::Config::load(home).save_screen,
            save_error: None,
            recovered: false,
            last_persist: Instant::now(),
            last_scan: Instant::now(),
            last_idle_probe: Instant::now(),
            scan: detect::Scan::default(),
        })
    }

    fn install_signals(&self) -> io::Result<()> {
        SIGNAL_FD.store(self.signal_w, Ordering::SeqCst);
        unsafe {
            libc::signal(libc::SIGCHLD, on_signal as *const () as libc::sighandler_t);
            libc::signal(libc::SIGTERM, on_signal as *const () as libc::sighandler_t);
            libc::signal(libc::SIGINT, on_signal as *const () as libc::sighandler_t);
        }
        Ok(())
    }

    fn write_pid(&self) -> io::Result<()> {
        sys::write_pid(&paths::pid_path(&self.home), std::process::id())
    }

    fn event_loop(&mut self) -> io::Result<()> {
        while !(self.shutdown && self.sessions.values().all(|s| s.run == RunState::Exited)) {
            self.reap_children();
            self.enforce_kills();
            self.expire_waiters();
            self.refresh_agent_status();
            self.flush_safe_input();
            self.persist_if_due();
            self.poll_once()?;
            self.drop_dead_clients();
        }
        self.persist_now();
        self.cleanup();
        Ok(())
    }

    fn cleanup(&mut self) {
        for session in self.sessions.values_mut() {
            if session.master >= 0 {
                sys::close_fd(session.master);
                session.master = -1;
            }
        }
        let fds: Vec<RawFd> = self.clients.keys().copied().collect();
        for fd in fds {
            self.close_client(fd);
        }
        let _ = fs::remove_file(&self.sock);
        let _ = fs::remove_file(paths::pid_path(&self.home));
        SIGNAL_FD.store(-1, Ordering::SeqCst);
        sys::close_fd(self.signal_r);
        sys::close_fd(self.signal_w);
    }

    fn poll_timeout_ms(&self) -> i32 {
        let mut timeout = Duration::from_millis(250);
        let now = Instant::now();
        for session in self.sessions.values() {
            if let Some(at) = session.kill_at {
                timeout = timeout.min(at.saturating_duration_since(now));
            }
            for w in &session.waiters {
                timeout = timeout.min(w.deadline.saturating_duration_since(now));
            }
            for w in &session.status_waiters {
                timeout = timeout.min(w.deadline.saturating_duration_since(now));
                if w.want == WaitFor::Status(Status::Idle) && session.status == Status::Idle {
                    if let Some(at) = session.last_submit {
                        let ready_at = at + Duration::from_millis(SUBMIT_IDLE_GRACE_MS);
                        if ready_at > now {
                            timeout = timeout.min(ready_at - now);
                        }
                    }
                }
            }
        }
        timeout.as_millis().min(i32::MAX as u128) as i32
    }

    fn poll_once(&mut self) -> io::Result<()> {
        let mut fds: Vec<libc::pollfd> = Vec::new();
        fds.push(libc::pollfd {
            fd: self.listener.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        });
        fds.push(libc::pollfd {
            fd: self.signal_r,
            events: libc::POLLIN,
            revents: 0,
        });
        let client_ids: Vec<RawFd> = self.clients.keys().copied().collect();
        for fd in &client_ids {
            let c = &self.clients[fd];
            let mut events = libc::POLLIN;
            if c.out_off < c.outbuf.len() {
                events |= libc::POLLOUT;
            }
            fds.push(libc::pollfd {
                fd: *fd,
                events,
                revents: 0,
            });
        }
        let session_names: Vec<String> = self.sessions.keys().cloned().collect();
        let mut pty_index: Vec<(String, usize)> = Vec::new();
        for name in &session_names {
            let s = &self.sessions[name];
            if s.master < 0 {
                continue;
            }
            let mut events = libc::POLLIN;
            if !s.pty_in.is_empty() {
                events |= libc::POLLOUT;
            }
            pty_index.push((name.clone(), fds.len()));
            fds.push(libc::pollfd {
                fd: s.master,
                events,
                revents: 0,
            });
        }

        let timeout = self.poll_timeout_ms();
        let rc = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout) };
        if rc < 0 {
            let err = sys::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                return Ok(());
            }
            return Err(err);
        }

        if fds[0].revents & libc::POLLIN != 0 {
            self.accept_clients();
        }
        if fds[1].revents & libc::POLLIN != 0 {
            self.drain_signals();
        }

        for (i, fd) in client_ids.iter().enumerate() {
            let revents = fds[2 + i].revents;
            if revents == 0 {
                continue;
            }
            if revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0
                && revents & libc::POLLIN == 0
            {
                self.mark_dead(*fd);
                continue;
            }
            if revents & libc::POLLIN != 0 {
                self.read_client(*fd);
            }
            if revents & libc::POLLOUT != 0 {
                self.flush_client(*fd);
            }
        }

        for (name, idx) in pty_index {
            let revents = fds[idx].revents;
            if revents == 0 {
                continue;
            }
            if revents & libc::POLLOUT != 0 {
                self.flush_pty_in(&name);
            }
            if revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
                self.read_pty(&name);
            }
        }
        Ok(())
    }

    fn drain_signals(&mut self) {
        let mut buf = [0u8; 64];
        loop {
            let n = unsafe {
                libc::read(
                    self.signal_r,
                    buf.as_mut_ptr() as *mut libc::c_void,
                    buf.len(),
                )
            };
            if n <= 0 {
                break;
            }
            for &sig in &buf[..n as usize] {
                if sig == libc::SIGTERM as u8 || sig == libc::SIGINT as u8 {
                    self.begin_shutdown();
                }
            }
        }
    }

    fn accept_clients(&mut self) {
        loop {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if self.clients.len() >= MAX_CLIENTS {
                        drop(stream);
                        continue;
                    }
                    let fd = stream.as_raw_fd();
                    if let Err(err) = stream.set_nonblocking(true) {
                        eprintln!("namvan: set_nonblocking: {err}");
                        continue;
                    }
                    let _ = sys::set_cloexec(fd);
                    match sys::peer_uid(fd) {
                        Ok(uid) if uid == sys::current_uid() => {}
                        Ok(_) => {
                            eprintln!("namvan: rejected client with foreign uid");
                            continue;
                        }
                        Err(err) => {
                            eprintln!("namvan: peer uid: {err}");
                            continue;
                        }
                    }
                    let mut client = Client {
                        stream,
                        inbuf: Vec::new(),
                        hs_buf: Vec::new(),
                        handshake: false,
                        outbuf: Vec::new(),
                        out_off: 0,
                        attached: None,
                        following: None,
                        watching: None,
                        subscribed: false,
                        dead: false,
                    };
                    client.outbuf.extend_from_slice(proto::HANDSHAKE);
                    self.clients.insert(fd, client);
                    self.flush_client(fd);
                }
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => {
                    eprintln!("namvan: accept: {err}");
                    break;
                }
            }
        }
    }

    fn read_client(&mut self, fd: RawFd) {
        let mut tmp = [0u8; IO_CHUNK];
        let n = {
            let Some(client) = self.clients.get_mut(&fd) else {
                return;
            };
            match client.stream.read(&mut tmp) {
                Ok(0) => {
                    client.dead = true;
                    return;
                }
                Ok(n) => n,
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => return,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => return,
                Err(_) => {
                    client.dead = true;
                    return;
                }
            }
        };
        let data = tmp[..n].to_vec();
        let handshake_done = self.clients.get(&fd).map(|c| c.handshake).unwrap_or(true);
        if !handshake_done {
            self.consume_handshake(fd, &data);
            return;
        }
        if let Some(client) = self.clients.get_mut(&fd) {
            if client.inbuf.len() + data.len() > CLIENT_IN_BYTES {
                client.dead = true;
                return;
            }
            client.inbuf.extend_from_slice(&data);
        }
        self.process_frames(fd);
    }

    fn consume_handshake(&mut self, fd: RawFd, data: &[u8]) {
        let leftover = {
            let Some(client) = self.clients.get_mut(&fd) else {
                return;
            };
            client.hs_buf.extend_from_slice(data);
            if let Some(pos) = client.hs_buf.iter().position(|&b| b == b'\n') {
                if pos + 1 > 64 {
                    client.dead = true;
                    return;
                }
                let line = client.hs_buf[..=pos].to_vec();
                let rest = client.hs_buf[pos + 1..].to_vec();
                if line != proto::HANDSHAKE {
                    client.dead = true;
                    return;
                }
                client.handshake = true;
                client.hs_buf.clear();
                Some(rest)
            } else if client.hs_buf.len() > 64 {
                client.dead = true;
                None
            } else {
                None
            }
        };
        if let Some(rest) = leftover {
            if !rest.is_empty() {
                if let Some(client) = self.clients.get_mut(&fd) {
                    client.inbuf.extend_from_slice(&rest);
                }
            }
            self.process_frames(fd);
        }
    }

    fn process_frames(&mut self, fd: RawFd) {
        loop {
            let frame = {
                let Some(client) = self.clients.get_mut(&fd) else {
                    return;
                };
                match proto::pop_frame(&mut client.inbuf) {
                    Ok(Some(frame)) => frame,
                    Ok(None) => return,
                    Err(_) => {
                        client.dead = true;
                        return;
                    }
                }
            };
            self.handle_frame(fd, frame);
            if self.clients.get(&fd).map(|c| c.dead).unwrap_or(true) {
                return;
            }
        }
    }

    fn handle_frame(&mut self, fd: RawFd, frame: Frame) {
        let attached = self.clients.get(&fd).and_then(|c| c.attached.clone());
        let following = self.clients.get(&fd).and_then(|c| c.following.clone());
        let watching = self.clients.get(&fd).and_then(|c| c.watching.clone());
        match frame.kind {
            proto::KIND_REQ => match frame.parse_json() {
                Ok(v) => self.handle_request(fd, v),
                Err(e) => self.reply(fd, proto::err(0, &e)),
            },
            proto::KIND_PTY_IN => {
                if let Some(name) = attached.or(watching) {
                    if let Some(s) = self.sessions.get_mut(&name) {
                        s.last_user_input = Some(Instant::now());
                    }
                    if self.queue_pty_in(&name, &frame.payload) {
                        self.note_submit(&name, &frame.payload);
                    }
                }
            }
            proto::KIND_RESIZE => {
                if let Some(name) = attached.clone().or(watching) {
                    if let Some((rows, cols)) = proto::parse_resize(&frame.payload) {
                        self.resize_session(&name, rows, cols);
                        self.send_screen_to_watchers(&name);
                    }
                }
            }
            proto::KIND_DETACH => {
                if attached.is_some() {
                    self.detach_client(fd);
                    self.reply(fd, proto::ok(0));
                } else if watching.is_some() {
                    self.unwatch_client(fd);
                    self.reply(fd, proto::ok(0));
                } else if following.is_some() {
                    if let Some(c) = self.clients.get_mut(&fd) {
                        c.following = None;
                    }
                    self.reply(fd, proto::ok(0));
                }
            }
            _ => self.reply(fd, proto::err(0, "unexpected frame kind")),
        }
    }

    // Resolve inherited references only for implicit actions. Explicit names
    // still address today's owner of the name, including after a rename.
    fn resolve_origin(&self, req: &mut Value) -> Result<(), &'static str> {
        let field = match req.get("op").and_then(Value::as_str) {
            Some("start") => "parent",
            Some("info") => "name",
            Some("msg_send") => "from",
            Some("msg_recv" | "status") => "session",
            _ => return Ok(()),
        };
        let Some(reference @ Value::Object(_)) = req.get(field) else {
            return Ok(());
        };
        let session = reference
            .get("origin")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .and_then(|id| {
                self.sessions
                    .values()
                    .find(|s| s.run == RunState::Running && s.origin == id)
            })
            .ok_or("origin session is no longer active")?;
        req.set(field, json::s(&session.name));
        Ok(())
    }

    fn handle_request(&mut self, fd: RawFd, mut req: Value) {
        let id = req.get("id").and_then(Value::as_i64).unwrap_or(0);
        if let Err(e) = self.resolve_origin(&mut req) {
            self.reply(fd, proto::err(id, e));
            return;
        }
        let op = req.get("op").and_then(Value::as_str).unwrap_or("");
        if self
            .clients
            .get(&fd)
            .map(|c| c.attached.is_some())
            .unwrap_or(false)
            && op != "ping"
        {
            self.reply(fd, proto::err(id, "client is attached"));
            return;
        }
        match op {
            "ping" => {
                let mut resp = proto::ok(id);
                resp.set("pid", json::n(std::process::id() as i64));
                resp.set("sessions", json::n(self.sessions.len() as i64));
                resp.set("version", json::s(env!("CARGO_PKG_VERSION")));
                resp.set("protocol", json::n(1));
                self.reply(fd, resp);
            }
            "start" => self.op_start(fd, id, &req, false),
            "list" => self.op_list(fd, id),
            "read" => self.op_read(fd, id, &req),
            "send" => self.op_send(fd, id, &req),
            "attach" => self.op_attach(fd, id, &req),
            "follow" => self.op_follow(fd, id, &req),
            "stop" => self.op_stop(fd, id, &req),
            "shutdown" => {
                self.reply(fd, proto::ok(id));
                self.begin_shutdown();
            }
            "msg_send" => self.op_msg_send(fd, id, &req),
            "msg_recv" => self.op_msg_recv(fd, id, &req),
            "status" => self.op_status(fd, id, &req),
            "seen" => self.op_seen(fd, id, &req),
            "wait_status" | "wait_exit" => self.op_wait(fd, id, &req),
            "subscribe" => {
                if let Some(c) = self.clients.get_mut(&fd) {
                    c.subscribed = true;
                }
                self.reply(fd, proto::ok(id));
            }
            "info" => self.op_info(fd, id, &req),
            "rename" => self.op_rename(fd, id, &req),
            "watch" => self.op_watch(fd, id, &req),
            "screen" => self.op_screen(fd, id, &req),
            "history" => self.op_history(fd, id, &req),
            "layout_get" => self.op_layout_get(fd, id),
            "layout_set" => self.op_layout_set(fd, id, &req),
            "close" => self.op_close(fd, id, &req),
            "prune" => self.op_prune(fd, id),
            "resume" => self.op_resume(fd, id, &req),
            _ => self.reply(fd, proto::err(id, "unknown op")),
        }
    }

    fn op_start(&mut self, fd: RawFd, id: i64, req: &Value, resuming: bool) {
        if self.shutdown {
            self.reply(fd, proto::err(id, "daemon is shutting down"));
            return;
        }
        if self
            .sessions
            .values()
            .filter(|s| s.run == RunState::Running)
            .count()
            >= MAX_SESSIONS
        {
            self.reply(fd, proto::err(id, "session limit reached"));
            return;
        }
        let mut cmd = match req.get("cmd").and_then(Value::as_array) {
            Some(items) if !items.is_empty() => {
                let mut cmd = Vec::new();
                for item in items {
                    match item.as_str() {
                        Some(s) if !s.is_empty() => cmd.push(s.to_string()),
                        _ => {
                            self.reply(fd, proto::err(id, "cmd must be a non-empty string array"));
                            return;
                        }
                    }
                }
                cmd
            }
            _ => {
                self.reply(fd, proto::err(id, "cmd is required"));
                return;
            }
        };
        // A shared Codex server can run another PTY's hooks under the first
        // session's environment. Leave explicit arguments and shell input alone.
        let program = program_name(&cmd[0]);
        if cmd.len() == 1 && program == "codex" {
            cmd.push("--no-daemon".into());
        }
        let mut name = req
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if name.is_empty() {
            name = self.alloc_name();
        }
        if !paths::valid_name(&name) {
            self.reply(fd, proto::err(id, "invalid session name"));
            return;
        }
        if !resuming && self.sessions.contains_key(&name) {
            self.reply(fd, proto::err(id, "session already exists"));
            return;
        }
        let parent = req
            .get("parent")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());
        if let Some(p) = &parent {
            match self.sessions.get(p) {
                Some(s) if s.run == RunState::Running => {}
                Some(_) => {
                    self.reply(fd, proto::err(id, "parent session has exited"));
                    return;
                }
                None => {
                    self.reply(fd, proto::err(id, "parent session not found"));
                    return;
                }
            }
            let children = self
                .sessions
                .values()
                .filter(|s| s.run == RunState::Running && s.parent.as_deref() == Some(p.as_str()))
                .count();
            if children >= MAX_CHILDREN {
                self.reply(fd, proto::err(id, "child session limit reached"));
                return;
            }
        }
        let private = req.get("private").and_then(Value::as_bool).unwrap_or(false)
            || parent
                .as_ref()
                .and_then(|p| self.sessions.get(p))
                .is_some_and(|s| s.private);
        let cwd = req.get("cwd").and_then(Value::as_str).map(PathBuf::from);
        let cwd_store = cwd.as_ref().map(|p| p.display().to_string()).or_else(|| {
            std::env::current_dir()
                .ok()
                .map(|p| p.display().to_string())
        });
        let cols = req
            .get("cols")
            .and_then(Value::as_i64)
            .unwrap_or(80)
            .clamp(1, 500) as u16;
        let rows = req
            .get("rows")
            .and_then(Value::as_i64)
            .unwrap_or(24)
            .clamp(1, 200) as u16;
        // Per launch, not per name or PID. A detached hook may outlive even
        // the daemon that launched it. Never persist or list this identifier.
        let mut nonce = [0u8; 16];
        if let Err(e) = fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut nonce)) {
            self.reply(fd, proto::err(id, &format!("session identity: {e}")));
            return;
        }
        let origin = format!("{:032x}", u128::from_ne_bytes(nonce));
        let sock = self.sock.display().to_string();
        let home = self.home.display().to_string();
        let env = vec![
            ("NAMVAN".into(), "1".into()),
            ("NAMVAN_SESSION".into(), name.clone()),
            ("NAMVAN_SESSION_ID".into(), origin.clone()),
            ("NAMVAN_PARENT".into(), parent.clone().unwrap_or_default()),
            ("NAMVAN_SOCK".into(), sock),
            ("NAMVAN_HOME".into(), home),
        ];
        let spawned = match pty::spawn(pty::SpawnSpec {
            cmd: &cmd,
            cwd: cwd.as_deref(),
            env: &env,
            size: WinSize { rows, cols },
        }) {
            Ok(s) => s,
            Err(e) => {
                self.reply(fd, proto::err(id, &format!("spawn failed: {e}")));
                return;
            }
        };
        // Classify once, then discard argv. A resumed record stays intact until
        // the replacement process has successfully entered its executable.
        let direct_agent = detect::kind_from_cmd(&cmd);
        let saved = self.sessions.get(&name);
        let session = Session {
            name: name.clone(),
            origin,
            pid: spawned.pid,
            master: spawned.master,
            parent: parent
                .clone()
                .or_else(|| saved.and_then(|s| s.parent.clone())),
            program,
            private,
            direct_agent,
            codex_exec: direct_agent == Some(detect::AgentKind::CodexExec),
            screen_prompt: None,
            cwd: cwd_store,
            run: RunState::Running,
            status: Status::Working,
            status_source: "start",
            agent: direct_agent.map(detect::AgentKind::as_str),
            agent_session: saved.and_then(|s| s.agent_session.clone()),
            private_conversation: None,
            restored: false,
            unread: false,
            exit_code: None,
            scrollback: Ring::new(scrollback_bytes()),
            term: Term::new(cols, rows, scrollback_lines(), scrollback_line_bytes()),
            mailbox: VecDeque::new(),
            mailbox_bytes: 0,
            pty_in: VecDeque::new(),
            pending_input: VecDeque::new(),
            cancelled_input: 0,
            attach_fd: None,
            followers: Vec::new(),
            watchers: Vec::new(),
            waiters: Vec::new(),
            status_waiters: Vec::new(),
            kill_at: None,
            cols,
            rows,
            started: Instant::now(),
            status_changed: Instant::now(),
            last_output: Instant::now(),
            last_user_input: None,
            last_hook: None,
            pi_dialog_job: None,
            last_submit: None,
        };
        let info = session_json(&session);
        self.sessions.insert(name.clone(), session);
        if !private {
            self.persist_now();
        }
        let mut ev = proto::event("session_started");
        ev.set("name", json::s(&name));
        if let Some(p) = parent {
            ev.set("parent", json::s(&p));
        }
        self.broadcast_event(&ev);
        let mut resp = proto::ok(id);
        resp.set("session", info);
        self.reply(fd, resp);
    }

    fn alloc_name(&mut self) -> String {
        loop {
            let name = format!("s{}", self.next_auto);
            self.next_auto = self.next_auto.checked_add(1).unwrap_or(1);
            if !self.sessions.contains_key(&name) {
                return name;
            }
        }
    }

    fn op_list(&mut self, fd: RawFd, id: i64) {
        let mut sessions: Vec<_> = self.sessions.values().collect();
        sessions.sort_unstable_by_key(|s| &s.name);
        let arr = sessions.into_iter().map(session_json).collect();
        let mut resp = proto::ok(id);
        resp.set("sessions", Value::Array(arr));
        self.reply(fd, resp);
    }

    fn op_info(&mut self, fd: RawFd, id: i64, req: &Value) {
        let Some(name) = req.get("name").and_then(Value::as_str) else {
            self.reply(fd, proto::err(id, "name is required"));
            return;
        };
        match self.sessions.get(name) {
            Some(s) => {
                let mut resp = proto::ok(id);
                resp.set("session", session_json(s));
                self.reply(fd, resp);
            }
            None => self.reply(fd, proto::err(id, "session not found")),
        }
    }

    fn op_read(&mut self, fd: RawFd, id: i64, req: &Value) {
        let Some(name) = req.get("name").and_then(Value::as_str) else {
            self.reply(fd, proto::err(id, "name is required"));
            return;
        };
        let max = req
            .get("max_bytes")
            .and_then(Value::as_i64)
            .unwrap_or(SCROLLBACK_BYTES as i64)
            .clamp(1, scrollback_bytes() as i64) as usize;
        match self.sessions.get(name) {
            Some(s) => {
                let bytes = s.scrollback.tail(max);
                let mut resp = proto::ok(id);
                resp.set("data_b64", Value::String(b64::encode(bytes)));
                resp.set("bytes", json::n(bytes.len() as i64));
                resp.set("scrollback_bytes", json::n(s.scrollback.len() as i64));
                resp.set("scrollback_cap", json::n(s.scrollback.cap() as i64));
                self.reply(fd, resp);
            }
            None => self.reply(fd, proto::err(id, "session not found")),
        }
    }

    fn op_send(&mut self, fd: RawFd, id: i64, req: &Value) {
        let Some(name) = req.get("name").and_then(Value::as_str) else {
            self.reply(fd, proto::err(id, "name is required"));
            return;
        };
        let data = if let Some(b64s) = req.get("data_b64").and_then(Value::as_str) {
            match b64::decode(b64s) {
                Ok(d) => d,
                Err(e) => {
                    self.reply(fd, proto::err(id, &e));
                    return;
                }
            }
        } else if let Some(text) = req.get("data").and_then(Value::as_str) {
            text.as_bytes().to_vec()
        } else {
            self.reply(fd, proto::err(id, "data is required"));
            return;
        };
        if data.len() > MAX_BODY_BYTES {
            self.reply(fd, proto::err(id, "input too large"));
            return;
        }
        match self.sessions.get(name) {
            Some(s) if s.run == RunState::Running => {}
            Some(_) => {
                self.reply(fd, proto::err(id, "session has exited"));
                return;
            }
            None => {
                self.reply(fd, proto::err(id, "session not found"));
                return;
            }
        }
        if let Some(s) = self.sessions.get_mut(name) {
            s.last_user_input = Some(Instant::now());
        }
        let raw = req.get("raw").and_then(Value::as_bool).unwrap_or(false);
        let data = if raw {
            data
        } else {
            self.submit_bytes(name, data)
        };
        if !self.queue_pty_in(name, &data) {
            self.reply(fd, proto::err(id, "session input buffer full"));
            return;
        }
        self.note_submit(name, &data);
        self.reply(fd, proto::ok(id));
    }

    fn op_attach(&mut self, fd: RawFd, id: i64, req: &Value) {
        let Some(name) = req
            .get("name")
            .and_then(Value::as_str)
            .map(|s| s.to_string())
        else {
            self.reply(fd, proto::err(id, "name is required"));
            return;
        };
        let rows = req
            .get("rows")
            .and_then(Value::as_i64)
            .unwrap_or(24)
            .clamp(1, 200) as u16;
        let cols = req
            .get("cols")
            .and_then(Value::as_i64)
            .unwrap_or(80)
            .clamp(1, 500) as u16;
        match self.sessions.get(&name) {
            Some(s) if s.attach_fd.is_some() && s.attach_fd != Some(fd) => {
                self.reply(fd, proto::err(id, "session already attached"));
                return;
            }
            Some(_) => {}
            None => {
                self.reply(fd, proto::err(id, "session not found"));
                return;
            }
        }
        self.resize_session(&name, rows, cols);
        if let Some(s) = self.sessions.get_mut(&name) {
            s.attach_fd = Some(fd);
        }
        if let Some(c) = self.clients.get_mut(&fd) {
            c.attached = Some(name.clone());
        }
        let mut resp = proto::ok(id);
        if let Some(s) = self.sessions.get(&name) {
            resp.set("session", session_json(s));
        }
        self.reply(fd, resp);
        let replay = self
            .sessions
            .get(&name)
            .map(|s| s.scrollback.as_slice().to_vec())
            .unwrap_or_default();
        self.queue_pty_out(fd, &replay);
        if self
            .sessions
            .get(&name)
            .map(|s| s.run == RunState::Exited)
            .unwrap_or(false)
        {
            let mut ev = proto::event("session_exited");
            ev.set("name", json::s(&name));
            if let Some(code) = self.sessions.get(&name).and_then(|s| s.exit_code) {
                ev.set("exit_code", json::n(code as i64));
            }
            self.queue_json(fd, proto::KIND_EVENT, &ev);
        }
    }

    fn op_rename(&mut self, fd: RawFd, id: i64, req: &Value) {
        let Some(name) = req
            .get("name")
            .and_then(Value::as_str)
            .map(|s| s.to_string())
        else {
            self.reply(fd, proto::err(id, "name is required"));
            return;
        };
        let Some(new_name) = req
            .get("new_name")
            .and_then(Value::as_str)
            .map(|s| s.to_string())
        else {
            self.reply(fd, proto::err(id, "new_name is required"));
            return;
        };
        if !paths::valid_name(&new_name) {
            self.reply(fd, proto::err(id, "invalid session name"));
            return;
        }
        if name == new_name {
            self.reply(fd, proto::ok(id));
            return;
        }
        if !self.sessions.contains_key(&name) {
            self.reply(fd, proto::err(id, "session not found"));
            return;
        }
        if self.sessions.contains_key(&new_name) {
            self.reply(fd, proto::err(id, "session already exists"));
            return;
        }
        if let Some(mut session) = self.sessions.remove(&name) {
            session.name = new_name.clone();
            self.sessions.insert(new_name.clone(), session);
        }
        for session in self.sessions.values_mut() {
            if session.parent.as_deref() == Some(name.as_str()) {
                session.parent = Some(new_name.clone());
            }
        }
        for client in self.clients.values_mut() {
            if client.attached.as_deref() == Some(name.as_str()) {
                client.attached = Some(new_name.clone());
            }
            if client.following.as_deref() == Some(name.as_str()) {
                client.following = Some(new_name.clone());
            }
            if client.watching.as_deref() == Some(name.as_str()) {
                client.watching = Some(new_name.clone());
            }
        }
        if !self.layout.is_null() {
            layout::rename_layout(&mut self.layout, &name, &new_name);
        }
        let mut ev = proto::event("session_renamed");
        ev.set("name", json::s(&name));
        ev.set("new_name", json::s(&new_name));
        self.broadcast_event(&ev);
        self.state_dirty = true;
        self.persist_now();
        self.reply(fd, proto::ok(id));
    }

    fn op_layout_get(&mut self, fd: RawFd, id: i64) {
        let mut resp = proto::ok(id);
        resp.set("layout", self.layout.clone());
        self.reply(fd, resp);
    }

    fn op_layout_set(&mut self, fd: RawFd, id: i64, req: &Value) {
        let Some(layout) = req.get("layout") else {
            self.reply(fd, proto::err(id, "layout is required"));
            return;
        };
        if !layout.is_null() && layout::Layout::from_value(layout).is_none() {
            self.reply(fd, proto::err(id, "layout is invalid"));
            return;
        }
        if self.layout != *layout {
            self.layout = layout.clone();
            self.persist_now();
        }
        self.reply(fd, proto::ok(id));
    }

    fn op_close(&mut self, fd: RawFd, id: i64, req: &Value) {
        let Some(name) = req
            .get("name")
            .and_then(Value::as_str)
            .map(|s| s.to_string())
        else {
            self.reply(fd, proto::err(id, "name is required"));
            return;
        };
        match self.sessions.get(&name) {
            Some(s) if s.run == RunState::Exited => {}
            Some(_) => {
                self.reply(fd, proto::err(id, "stop the session before closing it"));
                return;
            }
            None => {
                self.reply(fd, proto::err(id, "session not found"));
                return;
            }
        }
        self.remove_session(&name);
        self.persist_removal(fd, id, proto::ok(id));
    }

    fn persist_removal(&mut self, fd: RawFd, id: i64, resp: Value) {
        self.persist_now();
        if let Some(error) = &self.save_error {
            self.reply(
                fd,
                proto::err(id, &format!("removed in memory; {error}; retrying")),
            );
        } else {
            self.reply(fd, resp);
        }
    }

    fn remove_session(&mut self, name: &str) {
        self.sessions.remove(name);
        // A name can be reused immediately. Detaching a child must not change
        // the privacy it inherited when it was launched.
        for child in self.sessions.values_mut() {
            if child.parent.as_deref() == Some(name) {
                child.parent = None;
            }
        }
        for client in self.clients.values_mut() {
            for target in [
                &mut client.attached,
                &mut client.following,
                &mut client.watching,
            ] {
                if target.as_deref() == Some(name) {
                    *target = None;
                }
            }
        }
        if !self.layout.is_null() {
            layout::prune_layout(&mut self.layout, name);
        }
    }

    fn op_prune(&mut self, fd: RawFd, id: i64) {
        // A conversation may become resumable after a restart. Only an explicit
        // close by name should discard it, even if it has no session id yet.
        let gone: Vec<_> = self
            .sessions
            .values()
            .filter(|s| s.run == RunState::Exited && s.agent.is_none() && s.agent_session.is_none())
            .map(|s| s.name.clone())
            .collect();
        for name in &gone {
            self.remove_session(name);
        }
        let mut resp = proto::ok(id);
        resp.set("removed", json::n(gone.len() as i64));
        if gone.is_empty() && self.save_error.is_none() {
            self.reply(fd, resp);
        } else {
            self.persist_removal(fd, id, resp);
        }
    }

    fn op_watch(&mut self, fd: RawFd, id: i64, req: &Value) {
        let Some(name) = req
            .get("name")
            .and_then(Value::as_str)
            .map(|s| s.to_string())
        else {
            self.reply(fd, proto::err(id, "name is required"));
            return;
        };
        if !self.sessions.contains_key(&name) {
            self.reply(fd, proto::err(id, "session not found"));
            return;
        }
        let rows = req
            .get("rows")
            .and_then(Value::as_i64)
            .unwrap_or(24)
            .clamp(1, 200) as u16;
        let cols = req
            .get("cols")
            .and_then(Value::as_i64)
            .unwrap_or(80)
            .clamp(1, 500) as u16;
        self.unwatch_client(fd);
        self.resize_session(&name, rows, cols);
        if let Some(s) = self.sessions.get_mut(&name) {
            if !s.watchers.contains(&fd) {
                s.watchers.push(fd);
            }
        }
        if let Some(c) = self.clients.get_mut(&fd) {
            c.watching = Some(name.clone());
        }
        let mut resp = proto::ok(id);
        if let Some(s) = self.sessions.get(&name) {
            resp.set("session", session_json(s));
        }
        self.reply(fd, resp);
        if let Some(s) = self.sessions.get(&name) {
            let frame = Frame {
                kind: proto::KIND_SCREEN,
                payload: term::encode_screen(&s.term.screen()),
            };
            self.queue_frame(fd, &frame);
        }
    }

    fn op_screen(&mut self, fd: RawFd, id: i64, req: &Value) {
        let Some(name) = req.get("name").and_then(Value::as_str) else {
            self.reply(fd, proto::err(id, "name is required"));
            return;
        };
        match self.sessions.get(name) {
            Some(s) => {
                let mut resp = proto::ok(id);
                resp.set("text", json::s(&s.term.plain_text()));
                resp.set("cols", json::n(s.term.cols() as i64));
                resp.set("rows", json::n(s.term.rows() as i64));
                let (col, row) = s.term.cursor();
                resp.set("cursor_col", json::n(col as i64));
                resp.set("cursor_row", json::n(row as i64));
                resp.set("alt", json::b(s.term.alt_screen()));
                resp.set("scrollback", json::n(s.term.scrollback_len() as i64));
                self.reply(fd, resp);
            }
            None => self.reply(fd, proto::err(id, "session not found")),
        }
    }

    fn op_history(&mut self, fd: RawFd, id: i64, req: &Value) {
        let Some(name) = req.get("name").and_then(Value::as_str) else {
            self.reply(fd, proto::err(id, "name is required"));
            return;
        };
        let offset = req
            .get("offset")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .max(0) as usize;
        let count = req
            .get("count")
            .and_then(Value::as_i64)
            .unwrap_or(40)
            .clamp(1, 500) as usize;
        let payload = match self.sessions.get(name) {
            Some(s) => {
                let lines = s.term.history_lines(offset, count);
                let mut resp = proto::ok(id);
                resp.set("text", json::s(&s.term.history_text(offset, count)));
                resp.set("lines", json::n(lines.len() as i64));
                resp.set("scrollback", json::n(s.term.scrollback_len() as i64));
                Some((resp, term::encode_lines(&lines, s.term.cols())))
            }
            None => None,
        };
        match payload {
            Some((resp, bytes)) => {
                self.reply(fd, resp);
                let frame = Frame {
                    kind: proto::KIND_SCREEN,
                    payload: bytes,
                };
                self.queue_frame(fd, &frame);
            }
            None => self.reply(fd, proto::err(id, "session not found")),
        }
    }

    fn op_follow(&mut self, fd: RawFd, id: i64, req: &Value) {
        let Some(name) = req
            .get("name")
            .and_then(Value::as_str)
            .map(|s| s.to_string())
        else {
            self.reply(fd, proto::err(id, "name is required"));
            return;
        };
        if !self.sessions.contains_key(&name) {
            self.reply(fd, proto::err(id, "session not found"));
            return;
        }
        if let Some(s) = self.sessions.get_mut(&name) {
            if !s.followers.contains(&fd) {
                s.followers.push(fd);
            }
        }
        if let Some(c) = self.clients.get_mut(&fd) {
            c.following = Some(name.clone());
        }
        self.reply(fd, proto::ok(id));
        if self
            .sessions
            .get(&name)
            .map(|s| s.run == RunState::Exited)
            .unwrap_or(false)
        {
            let mut ev = proto::event("session_exited");
            ev.set("name", json::s(&name));
            self.queue_json(fd, proto::KIND_EVENT, &ev);
        }
    }

    fn op_stop(&mut self, fd: RawFd, id: i64, req: &Value) {
        let Some(name) = req.get("name").and_then(Value::as_str) else {
            self.reply(fd, proto::err(id, "name is required"));
            return;
        };
        let force = req.get("force").and_then(Value::as_bool).unwrap_or(false);
        match self.sessions.get(name) {
            Some(s) if s.run == RunState::Exited => {
                self.reply(fd, proto::ok(id));
                return;
            }
            Some(_) => {}
            None => {
                self.reply(fd, proto::err(id, "session not found"));
                return;
            }
        }
        self.signal_session(name, force);
        self.reply(fd, proto::ok(id));
    }

    fn op_msg_send(&mut self, fd: RawFd, id: i64, req: &Value) {
        let from = req
            .get("from")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let to = req
            .get("to")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let body = req
            .get("body")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let deliver = req
            .get("deliver")
            .and_then(Value::as_str)
            .unwrap_or("mailbox")
            .to_string();
        if from.is_empty() || to.is_empty() {
            self.reply(fd, proto::err(id, "from and to are required"));
            return;
        }
        if body.len() > MAX_BODY_BYTES {
            self.reply(fd, proto::err(id, "message too large"));
            return;
        }
        if deliver != "mailbox" && deliver != "input" {
            self.reply(fd, proto::err(id, "deliver must be mailbox or input"));
            return;
        }
        if !self.sessions.contains_key(&to) {
            self.reply(fd, proto::err(id, "target session not found"));
            return;
        }
        if deliver == "input" {
            if self
                .sessions
                .get(&to)
                .map(|s| s.run != RunState::Running)
                .unwrap_or(true)
            {
                self.reply(fd, proto::err(id, "target session has exited"));
                return;
            }
            let mut bytes = body.as_bytes().to_vec();
            if !bytes.ends_with(b"\n") && !bytes.ends_with(b"\r") {
                bytes.push(b'\n');
            }
            let safe = req.get("safe").and_then(Value::as_bool).unwrap_or(false);
            if safe {
                self.check_shell_exec(&to);
                self.detect_for_input(&to);
                let Some(s) = self.sessions.get_mut(&to) else {
                    self.reply(fd, proto::err(id, "target session not found"));
                    return;
                };
                if s.pending_input.len() >= 8 {
                    self.reply(fd, proto::err(id, "safe input queue full"));
                    return;
                }
                if s.status == Status::Done {
                    self.reply(fd, proto::err(id, "input recipient has finished"));
                    return;
                }
                let Some(job) = pty::foreground_job(s.master) else {
                    self.reply(fd, proto::err(id, "cannot identify foreground job"));
                    return;
                };
                s.pending_input.push_back(PendingInput {
                    job,
                    bytes,
                    formatted: false,
                });
            } else {
                let bytes = self.submit_bytes(&to, bytes);
                if !self.queue_pty_in(&to, &bytes) {
                    self.reply(fd, proto::err(id, "target input buffer full"));
                    return;
                }
                self.note_submit(&to, &bytes);
            }
        } else if !self.enqueue_mail(&to, &from, "user", "mailbox", &body) {
            self.reply(fd, proto::err(id, "mailbox full"));
            return;
        }
        let mut ev = proto::event("message");
        ev.set("from", json::s(&from));
        ev.set("to", json::s(&to));
        ev.set("deliver", json::s(&deliver));
        self.broadcast_event(&ev);
        self.reply(fd, proto::ok(id));
    }

    fn op_msg_recv(&mut self, fd: RawFd, id: i64, req: &Value) {
        let Some(session) = req
            .get("session")
            .and_then(Value::as_str)
            .map(|s| s.to_string())
        else {
            self.reply(fd, proto::err(id, "session is required"));
            return;
        };
        let wait_ms = req
            .get("wait_ms")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .max(0) as u64;
        if !self.sessions.contains_key(&session) {
            self.reply(fd, proto::err(id, "session not found"));
            return;
        }
        if let Some(msg) = self.pop_mail(&session) {
            let mut resp = proto::ok(id);
            resp.set("message", message_json(&msg));
            self.reply(fd, resp);
            return;
        }
        let exited = self.sessions[&session].run == RunState::Exited;
        if wait_ms == 0 || exited {
            let mut resp = proto::ok(id);
            resp.set("message", Value::Null);
            if exited {
                resp.set("eof", json::b(true));
            }
            self.reply(fd, resp);
            return;
        }
        if let Some(s) = self.sessions.get_mut(&session) {
            s.waiters.push(Waiter {
                fd,
                req_id: id,
                deadline: Instant::now() + Duration::from_millis(wait_ms),
            });
        }
    }

    fn op_status(&mut self, fd: RawFd, id: i64, req: &Value) {
        let Some(session) = req.get("session").and_then(Value::as_str) else {
            self.reply(fd, proto::err(id, "session is required"));
            return;
        };
        let Some(mut state) = req
            .get("state")
            .and_then(Value::as_str)
            .and_then(Status::parse)
        else {
            self.reply(
                fd,
                proto::err(id, "state must be working, waiting, idle, or done"),
            );
            return;
        };
        let source = req
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or("manual");
        let source = match source {
            "hook" => "hook",
            "fallback" => "fallback",
            _ => "manual",
        };
        let conversation = req
            .get("agent_session")
            .and_then(Value::as_str)
            .filter(|id| persist::safe_session_id(id));
        // Keep only an equality tag for live private conversations. Neither
        // the tag nor the map's per-daemon hash seed goes into saved state.
        let tag = conversation.map(|id| self.sessions.hasher().hash_one(id));
        let Some(s) = self.sessions.get_mut(session) else {
            self.reply(fd, proto::err(id, "session not found"));
            return;
        };
        if source == "hook" {
            if s.run != RunState::Running {
                self.reply(fd, proto::ok(id));
                return;
            }
            let agent = match req.get("agent").and_then(Value::as_str) {
                Some("claude") => Some("claude"),
                Some("codex") => Some("codex"),
                Some("pi") => Some("pi"),
                _ => None,
            };
            // setsid() makes the spawned PID the PTY session leader. A shared
            // server can inherit even a valid origin from another terminal.
            if agent == Some("codex")
                && req.get("hook_sid").and_then(Value::as_i64) != Some(i64::from(s.pid))
            {
                self.reply(fd, proto::ok(id));
                return;
            }
            let initial = req.get("initial").and_then(Value::as_bool) == Some(true);
            if let Some(agent) = agent {
                self.state_dirty |= s.set_agent(Some(agent));
                let changed = if s.private {
                    tag != s.private_conversation
                } else {
                    conversation != s.agent_session.as_deref()
                };
                if initial || (conversation.is_some() && changed) {
                    s.cancel_input();
                    if s.private {
                        s.private_conversation = tag;
                    } else if changed || conversation.is_none() {
                        let reported = req.get("cwd").and_then(Value::as_str).filter(|cwd| {
                            agent == "codex" && Path::new(cwd).is_absolute() && !cwd.contains('\0')
                        });
                        s.agent_session = conversation.map(str::to_owned);
                        s.cwd = reported.map(str::to_owned).or_else(|| live_cwd(s.pid));
                        self.state_dirty = true;
                    }
                }
            }
            if agent == Some("codex") {
                // A lazy SessionStart after Enter must not release idle waiters.
                if initial && s.last_submit.is_some() {
                    state = Status::Working;
                } else if matches!(state, Status::Idle | Status::Done) {
                    s.last_submit = None;
                }
            }
        }
        self.apply_status(session, state, source);
        self.reply(fd, proto::ok(id));
    }

    fn op_seen(&mut self, fd: RawFd, id: i64, req: &Value) {
        let Some(name) = req.get("name").and_then(Value::as_str) else {
            self.reply(fd, proto::err(id, "name is required"));
            return;
        };
        match self.sessions.get_mut(name) {
            Some(s) => {
                s.unread = false;
                self.reply(fd, proto::ok(id));
            }
            None => self.reply(fd, proto::err(id, "session not found")),
        }
    }

    fn op_wait(&mut self, fd: RawFd, id: i64, req: &Value) {
        let Some(name) = req.get("name").and_then(Value::as_str) else {
            self.reply(fd, proto::err(id, "name is required"));
            return;
        };
        let want = if req.get("op").and_then(Value::as_str) == Some("wait_exit") {
            WaitFor::Exit
        } else if let Some(status) = req
            .get("status")
            .and_then(Value::as_str)
            .and_then(Status::parse)
        {
            WaitFor::Status(status)
        } else {
            self.reply(
                fd,
                proto::err(id, "status must be working, waiting, idle, or done"),
            );
            return;
        };
        let timeout_ms = req
            .get("timeout_ms")
            .and_then(Value::as_i64)
            .unwrap_or(30_000)
            .max(0) as u64;
        if want == WaitFor::Status(Status::Idle) && self.idle_settled(name) {
            self.check_shell_exec(name);
        }
        let Some(session) = self.sessions.get(name) else {
            self.reply(fd, proto::err(id, "session not found"));
            return;
        };
        if session.run == RunState::Exited {
            self.reply(fd, want.on_exit(id, session.exit_code));
            return;
        }
        if want == WaitFor::Status(session.status)
            && (session.status != Status::Idle || self.idle_settled(name))
        {
            let mut resp = proto::ok(id);
            resp.set("status", json::s(session.status.as_str()));
            self.reply(fd, resp);
            return;
        }
        if timeout_ms == 0 {
            let error = if want == WaitFor::Exit {
                "wait timed out"
            } else {
                "status not reached"
            };
            self.reply(fd, proto::err(id, error));
            return;
        }
        if let Some(s) = self.sessions.get_mut(name) {
            s.status_waiters.push(StatusWaiter {
                fd,
                req_id: id,
                want,
                deadline: Instant::now() + Duration::from_millis(timeout_ms),
            });
        }
    }

    fn apply_status(&mut self, name: &str, state: Status, source: &'static str) {
        let changed = {
            let Some(s) = self.sessions.get_mut(name) else {
                return;
            };
            if s.run == RunState::Exited && state != Status::Done {
                return;
            }
            let changed = s.status != state;
            if changed {
                if state == Status::Waiting
                    || (s.status == Status::Working && state == Status::Idle)
                {
                    s.unread = true;
                }
                s.status = state;
                s.status_changed = Instant::now();
            }
            if state == Status::Done {
                s.cancel_input();
            }
            s.status_source = source;
            s.pi_dialog_job = None;
            if source == "hook" && s.agent == Some("pi") && state == Status::Waiting {
                // A shell may survive a killed pi. Remember its foreground job
                // rather than treating a missed process-name match as an exit.
                let group = unsafe { libc::tcgetpgrp(s.master) };
                if group > 0 && group != s.pid {
                    s.pi_dialog_job = Some(group);
                }
            }
            if source == "hook" {
                s.last_hook = Some(Instant::now());
            }
            changed
        };
        if changed {
            let mut ev = proto::event("session_status");
            ev.set("name", json::s(name));
            ev.set("state", json::s(state.as_str()));
            self.broadcast_event(&ev);
            self.wake_status_waiters(name, state);
        }
    }

    fn wake_status_waiters(&mut self, name: &str, state: Status) {
        if state == Status::Idle && !self.idle_settled(name) {
            return;
        }
        let ready = {
            let Some(s) = self.sessions.get_mut(name) else {
                return;
            };
            let mut ready = Vec::new();
            let mut keep = Vec::new();
            for waiter in s.status_waiters.drain(..) {
                if waiter.want == WaitFor::Status(state) {
                    ready.push(waiter);
                } else {
                    keep.push(waiter);
                }
            }
            s.status_waiters = keep;
            ready
        };
        for waiter in ready {
            let mut resp = proto::ok(waiter.req_id);
            resp.set("status", json::s(state.as_str()));
            self.reply(waiter.fd, resp);
        }
    }

    fn refresh_agent_status(&mut self) {
        let now = Instant::now();
        if now.duration_since(self.last_scan) < Duration::from_millis(500) {
            return;
        }
        let previous = self.last_scan;
        self.last_scan = now;
        self.scan = detect::Scan::default();
        // Quiet shells can still start a child without producing any output.
        // Probe them together at the slower screen checkpoint cadence.
        let probe_idle = now.duration_since(self.last_idle_probe) >= Duration::from_secs(5);
        if probe_idle {
            self.last_idle_probe = now;
        }
        let mut updates = Vec::new();
        for s in self.sessions.values_mut() {
            if s.run != RunState::Running {
                continue;
            }
            // Pi's ui_prompt_start opens a dialog, not a timed activity hint.
            // Wait for the next report or process exit, not a screen keyword.
            if s.agent == Some("pi") && s.status_source == "hook" && s.status == Status::Waiting {
                if probe_idle && s.pi_dialog_job.is_some_and(pty::group_exited) {
                    s.cancel_input();
                    updates.push((s.name.clone(), Status::Idle));
                }
                continue;
            }
            if s.last_hook
                .is_some_and(|at| now.duration_since(at) < Duration::from_secs(20))
            {
                continue;
            }
            let idle_at = s.last_output + Duration::from_secs(6);
            let hook_expired = s.last_hook.take().is_some();
            let needs_probe = probe_idle
                || hook_expired
                || s.last_output > previous
                || s.last_user_input.is_some_and(|at| at > previous)
                || s.status_waiters.iter().any(|w| w.want != WaitFor::Exit)
                || !s.pending_input.is_empty()
                || (s.agent.is_some() && previous < idle_at && now >= idle_at);
            if s.direct_agent.is_none() && !needs_probe {
                continue;
            }
            let detected = s.direct_agent.or_else(|| self.scan.find(s.pid));
            s.set_codex_exec(detected == Some(detect::AgentKind::CodexExec));
            let Some(agent) = detected else {
                // A shell can outlive a Codex child without a SessionEnd hook.
                if s.agent == Some("codex") && s.status_source != "manual" {
                    if s.agent_session.is_none() {
                        self.state_dirty |= s.set_agent(None);
                    }
                    if matches!(s.status, Status::Working | Status::Waiting) {
                        updates.push((s.name.clone(), Status::Idle));
                    }
                }
                continue;
            };
            self.state_dirty |= s.set_agent(Some(agent.as_str()));
            // A quiet exec is still running, and its output is not an editor
            // prompt. Only the process returning to the shell releases it.
            if s.codex_exec {
                if s.status != Status::Working || s.status_source == "start" {
                    updates.push((s.name.clone(), Status::Working));
                }
                continue;
            }
            let needs_user = *s
                .screen_prompt
                .get_or_insert_with(|| detect::screen_needs_user(agent, &s.term.plain_text()));
            let recent = now < idle_at;
            if let Some(next) = Status::parse(detect::fallback_status(recent, needs_user)) {
                if next != s.status {
                    updates.push((s.name.clone(), next));
                }
            }
        }
        for (name, status) in updates {
            self.apply_status(&name, status, "fallback");
        }
    }

    fn flush_safe_input(&mut self) {
        let now = Instant::now();
        let names: Vec<String> = self
            .sessions
            .iter()
            .filter(|(_, s)| !s.pending_input.is_empty())
            .map(|(n, _)| n.clone())
            .collect();
        for name in names {
            let ready = {
                let Some(s) = self.sessions.get(&name) else {
                    continue;
                };
                let quiet = s
                    .last_user_input
                    .map(|at| now.duration_since(at) >= Duration::from_millis(SAFE_INPUT_QUIET_MS))
                    .unwrap_or(true);
                let agent_ready = !s.codex_exec
                    && (s.agent.is_none() || matches!(s.status, Status::Waiting | Status::Idle));
                quiet && agent_ready && s.run == RunState::Running && s.pty_in.is_empty()
            };
            if !ready {
                continue;
            }
            self.detect_for_input(&name);
            let Some(mut input) = self
                .sessions
                .get_mut(&name)
                .and_then(|s| s.pending_input.pop_front())
            else {
                continue;
            };
            if !input.formatted {
                input.bytes = self.submit_bytes(&name, input.bytes);
                input.formatted = true;
            }
            // Do not move delayed bytes into the unbound raw PTY buffer. Even
            // a short write or EAGAIN must recheck the recipient on retry.
            let s = self.sessions.get_mut(&name).unwrap();
            if pty::foreground_job(s.master).as_ref() != Some(&input.job) {
                s.cancelled_input += 1;
                s.unread = true;
                continue;
            }
            let n =
                unsafe { libc::write(s.master, input.bytes.as_ptr().cast(), input.bytes.len()) };
            if n == input.bytes.len() as isize {
                self.note_submit(&name, &input.bytes);
            } else if n > 0
                || (n < 0
                    && matches!(
                        sys::last_os_error().kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ))
            {
                input.bytes.drain(..n.max(0) as usize);
                s.pending_input.push_front(input);
            } else {
                s.cancelled_input += 1;
                s.unread = true;
            }
        }
    }

    fn enqueue_mail(
        &mut self,
        to: &str,
        from: &str,
        kind: &str,
        deliver: &str,
        body: &str,
    ) -> bool {
        let msg = Message {
            id: self.next_msg,
            from: from.to_string(),
            to: to.to_string(),
            kind: kind.to_string(),
            deliver: deliver.to_string(),
            body: body.to_string(),
        };
        self.next_msg += 1;
        let waiter = {
            let Some(s) = self.sessions.get_mut(to) else {
                return false;
            };
            if !s.waiters.is_empty() {
                Some(s.waiters.remove(0))
            } else {
                if s.mailbox.len() >= MAILBOX_MAX_MSGS
                    || s.mailbox_bytes + body.len() > MAILBOX_MAX_BYTES
                {
                    return false;
                }
                s.mailbox_bytes += body.len();
                s.mailbox.push_back(msg.clone());
                None
            }
        };
        if let Some(w) = waiter {
            let mut resp = proto::ok(w.req_id);
            resp.set("message", message_json(&msg));
            self.reply(w.fd, resp);
        }
        true
    }

    fn pop_mail(&mut self, session: &str) -> Option<Message> {
        let s = self.sessions.get_mut(session)?;
        let msg = s.mailbox.pop_front()?;
        s.mailbox_bytes = s.mailbox_bytes.saturating_sub(msg.body.len());
        Some(msg)
    }

    fn queue_pty_in(&mut self, name: &str, data: &[u8]) -> bool {
        let Some(s) = self.sessions.get_mut(name) else {
            return false;
        };
        if s.run != RunState::Running || s.master < 0 {
            return false;
        }
        if s.pty_in.len() + data.len() > PTY_IN_BYTES {
            return false;
        }
        s.pty_in.extend(data.iter().copied());
        self.flush_pty_in(name);
        true
    }

    fn flush_pty_in(&mut self, name: &str) {
        let Some(s) = self.sessions.get_mut(name) else {
            return;
        };
        if s.master < 0 {
            s.pty_in.clear();
            return;
        }
        while !s.pty_in.is_empty() {
            let (front, _) = s.pty_in.as_slices();
            let chunk = if front.is_empty() {
                let (_, back) = s.pty_in.as_slices();
                back
            } else {
                front
            };
            let n = unsafe {
                libc::write(s.master, chunk.as_ptr() as *const libc::c_void, chunk.len())
            };
            match n.cmp(&0) {
                std::cmp::Ordering::Greater => {
                    s.pty_in.drain(..n as usize);
                }
                std::cmp::Ordering::Less => {
                    let err = sys::last_os_error();
                    if err.kind() == io::ErrorKind::WouldBlock
                        || err.kind() == io::ErrorKind::Interrupted
                    {
                        break;
                    }
                    s.pty_in.clear();
                    break;
                }
                std::cmp::Ordering::Equal => break,
            }
        }
    }

    fn read_pty(&mut self, name: &str) {
        let mut buf = [0u8; IO_CHUNK];
        let mut budget: usize = 32 * 1024;
        loop {
            if budget == 0 {
                return;
            }
            let master = match self.sessions.get(name) {
                Some(s) if s.master >= 0 => s.master,
                _ => return,
            };
            let n = unsafe { libc::read(master, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
            match n.cmp(&0) {
                std::cmp::Ordering::Greater => {
                    budget = budget.saturating_sub(n as usize);
                    self.deliver_pty_out(name, &buf[..n as usize]);
                }
                std::cmp::Ordering::Equal => {
                    self.pty_eof(name);
                    return;
                }
                std::cmp::Ordering::Less => {
                    let err = sys::last_os_error();
                    if err.kind() == io::ErrorKind::WouldBlock
                        || err.kind() == io::ErrorKind::Interrupted
                    {
                        return;
                    }
                    // Linux PTY masters report EIO when the slave is closed.
                    self.pty_eof(name);
                    return;
                }
            }
        }
    }

    fn deliver_pty_out(&mut self, name: &str, data: &[u8]) {
        let (attach, followers, watchers, replies, left_alt) = {
            let Some(s) = self.sessions.get_mut(name) else {
                return;
            };
            s.last_output = Instant::now();
            s.scrollback.push(data);
            let was_alt = s.term.alt_screen();
            s.term.feed(data);
            s.screen_prompt = None;
            let replies = s.term.take_replies();
            (
                s.attach_fd,
                s.followers.clone(),
                s.watchers.clone(),
                replies,
                was_alt && !s.term.alt_screen(),
            )
        };
        if !replies.is_empty() {
            self.queue_pty_in(name, &replies);
        }
        if let Some(fd) = attach {
            self.queue_pty_out(fd, data);
        }
        for fd in followers {
            self.queue_pty_out(fd, data);
        }
        for fd in watchers {
            self.queue_pty_out(fd, data);
        }
        // A watch opened in the alternate screen never saw the primary
        // grid or its saved cursor. Send the restored grid after these bytes.
        if left_alt {
            self.send_screen_to_watchers(name);
        }
    }

    fn pty_eof(&mut self, name: &str) {
        if let Some(s) = self.sessions.get_mut(name) {
            if s.master >= 0 {
                sys::close_fd(s.master);
                s.master = -1;
            }
            s.pty_in.clear();
        }
        self.reap_children();
    }

    fn resize_session(&mut self, name: &str, rows: u16, cols: u16) {
        if let Some(s) = self.sessions.get_mut(name) {
            if (s.rows, s.cols) != (rows, cols) {
                self.state_dirty |= !s.private;
                s.screen_prompt = None;
            }
            s.rows = rows;
            s.cols = cols;
            s.term.resize(cols, rows);
            if s.master >= 0 {
                let _ = pty::set_winsize(s.master, WinSize { rows, cols });
            }
        }
    }

    fn signal_session(&mut self, name: &str, force: bool) {
        if let Some(s) = self.sessions.get_mut(name) {
            if s.run != RunState::Running {
                return;
            }
            let sig = if force { libc::SIGKILL } else { libc::SIGTERM };
            pty::kill_group(s.pid, sig);
            if !force {
                s.kill_at = Some(Instant::now() + Duration::from_millis(800));
            }
        }
    }

    fn enforce_kills(&mut self) {
        let now = Instant::now();
        let names: Vec<String> = self
            .sessions
            .iter()
            .filter(|(_, s)| {
                s.run == RunState::Running && s.kill_at.map(|t| now >= t).unwrap_or(false)
            })
            .map(|(n, _)| n.clone())
            .collect();
        for name in names {
            if let Some(s) = self.sessions.get_mut(&name) {
                pty::kill_group(s.pid, libc::SIGKILL);
                s.kill_at = None;
            }
        }
    }

    fn reap_children(&mut self) {
        loop {
            let mut status: libc::c_int = 0;
            let pid = unsafe { libc::waitpid(-1, &mut status, libc::WNOHANG) };
            if pid <= 0 {
                break;
            }
            let code = pty::exit_code_from_status(status);
            let name = self
                .sessions
                .iter()
                .find(|(_, s)| s.run == RunState::Running && s.pid == pid)
                .map(|(n, _)| n.clone());
            if let Some(name) = name {
                self.mark_exited(&name, code);
            }
        }
    }

    fn mark_exited(&mut self, name: &str, code: i32) {
        let (parent, attach, followers, waiters, status_waiters) = {
            let Some(s) = self.sessions.get_mut(name) else {
                return;
            };
            if s.run == RunState::Exited {
                return;
            }
            s.run = RunState::Exited;
            s.cancel_input();
            s.private_conversation = None;
            s.status = Status::Done;
            s.status_source = "exit";
            s.unread = true;
            s.status_changed = Instant::now();
            s.exit_code = Some(code);
            s.kill_at = None;
            if s.master >= 0 {
                // Drain remaining output before closing.
            }
            (
                s.parent.clone(),
                s.attach_fd,
                s.followers.clone(),
                std::mem::take(&mut s.waiters),
                std::mem::take(&mut s.status_waiters),
            )
        };
        // Best-effort drain.
        self.read_pty(name);
        if let Some(s) = self.sessions.get_mut(name) {
            if s.master >= 0 {
                sys::close_fd(s.master);
                s.master = -1;
            }
        }
        let mut ev = proto::event("session_exited");
        ev.set("name", json::s(name));
        ev.set("exit_code", json::n(code as i64));
        self.broadcast_event(&ev);
        if let Some(fd) = attach {
            self.queue_json(fd, proto::KIND_EVENT, &ev);
        }
        for fd in followers {
            self.queue_json(fd, proto::KIND_EVENT, &ev);
        }
        for w in waiters {
            let mut resp = proto::ok(w.req_id);
            resp.set("message", Value::Null);
            resp.set("eof", json::b(true));
            self.reply(w.fd, resp);
        }
        for w in status_waiters {
            self.reply(w.fd, w.want.on_exit(w.req_id, Some(code)));
        }
        self.state_dirty = true;
        self.persist_now();
        if let Some(parent) = parent {
            if self.sessions.contains_key(&parent) {
                let body = format!("child '{name}' exited with code {code}");
                let _ = self.enqueue_mail(&parent, name, "child_exit", "mailbox", &body);
            }
        }
    }

    fn expire_waiters(&mut self) {
        let now = Instant::now();
        let names: Vec<_> = self
            .sessions
            .values()
            .filter(|s| !s.waiters.is_empty() || !s.status_waiters.is_empty())
            .map(|s| s.name.clone())
            .collect();
        for name in names {
            let expired: Vec<Waiter> = {
                let Some(s) = self.sessions.get_mut(&name) else {
                    continue;
                };
                let mut keep = Vec::new();
                let mut expired = Vec::new();
                for w in s.waiters.drain(..) {
                    if now >= w.deadline {
                        expired.push(w);
                    } else {
                        keep.push(w);
                    }
                }
                s.waiters = keep;
                expired
            };
            for w in expired {
                let mut resp = proto::ok(w.req_id);
                resp.set("message", Value::Null);
                resp.set("timeout", json::b(true));
                self.reply(w.fd, resp);
            }
            let expired_status: Vec<StatusWaiter> = {
                let Some(s) = self.sessions.get_mut(&name) else {
                    continue;
                };
                let mut keep = Vec::new();
                let mut expired = Vec::new();
                for w in s.status_waiters.drain(..) {
                    if now >= w.deadline {
                        expired.push(w);
                    } else {
                        keep.push(w);
                    }
                }
                s.status_waiters = keep;
                expired
            };
            for w in expired_status {
                let error = if w.want == WaitFor::Exit {
                    "wait timed out"
                } else {
                    "status wait timed out"
                };
                self.reply(w.fd, proto::err(w.req_id, error));
            }
            self.wake_status_waiters(&name, Status::Idle);
        }
    }

    fn begin_shutdown(&mut self) {
        if self.shutdown {
            return;
        }
        self.shutdown = true;
        let ev = proto::event("daemon_stopping");
        self.broadcast_event(&ev);
        let names: Vec<String> = self.sessions.keys().cloned().collect();
        for name in names {
            self.signal_session(&name, false);
        }
    }

    fn send_screen_to_watchers(&mut self, name: &str) {
        let Some(session) = self.sessions.get(name) else {
            return;
        };
        if session.watchers.is_empty() {
            return;
        }
        let frame = Frame {
            kind: proto::KIND_SCREEN,
            payload: term::encode_screen(&session.term.screen()),
        };
        for fd in session.watchers.clone() {
            self.queue_frame(fd, &frame);
        }
    }

    fn unwatch_client(&mut self, fd: RawFd) {
        let name = self.clients.get(&fd).and_then(|c| c.watching.clone());
        if let Some(c) = self.clients.get_mut(&fd) {
            c.watching = None;
        }
        if let Some(name) = name {
            if let Some(s) = self.sessions.get_mut(&name) {
                s.watchers.retain(|w| *w != fd);
            }
        }
    }

    fn detach_client(&mut self, fd: RawFd) {
        let name = self.clients.get(&fd).and_then(|c| c.attached.clone());
        if let Some(c) = self.clients.get_mut(&fd) {
            c.attached = None;
        }
        if let Some(name) = name {
            if let Some(s) = self.sessions.get_mut(&name) {
                if s.attach_fd == Some(fd) {
                    s.attach_fd = None;
                }
            }
        }
    }

    fn mark_dead(&mut self, fd: RawFd) {
        if let Some(c) = self.clients.get_mut(&fd) {
            c.dead = true;
        }
    }

    fn drop_dead_clients(&mut self) {
        let dead: Vec<RawFd> = self
            .clients
            .iter()
            .filter(|(_, c)| c.dead)
            .map(|(fd, _)| *fd)
            .collect();
        for fd in dead {
            self.close_client(fd);
        }
    }

    fn close_client(&mut self, fd: RawFd) {
        self.detach_client(fd);
        self.unwatch_client(fd);
        if let Some(c) = self.clients.get(&fd) {
            if let Some(name) = c.following.clone() {
                if let Some(s) = self.sessions.get_mut(&name) {
                    s.followers.retain(|f| *f != fd);
                }
            }
        }
        for s in self.sessions.values_mut() {
            s.waiters.retain(|w| w.fd != fd);
            s.status_waiters.retain(|w| w.fd != fd);
            s.followers.retain(|f| *f != fd);
            s.watchers.retain(|w| *w != fd);
        }
        if let Some(c) = self.clients.remove(&fd) {
            let _ = c.stream.shutdown(std::net::Shutdown::Both);
        }
    }

    fn reply(&mut self, fd: RawFd, mut value: Value) {
        if let Some(error) = &self.save_error {
            value.set("state_warning", json::s(error));
        } else if self.recovered {
            value.set(
                "state_warning",
                json::s("recovered session metadata from recovery.json"),
            );
        }
        self.queue_json(fd, proto::KIND_RESP, &value);
    }

    fn queue_json(&mut self, fd: RawFd, kind: u8, value: &Value) {
        let frame = Frame::json(kind, value);
        self.queue_frame(fd, &frame);
    }

    fn queue_pty_out(&mut self, fd: RawFd, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        for chunk in data.chunks(IO_CHUNK) {
            let frame = Frame {
                kind: proto::KIND_PTY_OUT,
                payload: chunk.to_vec(),
            };
            self.queue_frame(fd, &frame);
            if self.clients.get(&fd).map(|c| c.dead).unwrap_or(true) {
                return;
            }
        }
    }

    fn queue_frame(&mut self, fd: RawFd, frame: &Frame) {
        let bytes = match proto::encode_frame(frame) {
            Ok(b) => b,
            Err(_) => {
                self.mark_dead(fd);
                return;
            }
        };
        let Some(client) = self.clients.get_mut(&fd) else {
            return;
        };
        let queued = client.outbuf.len().saturating_sub(client.out_off);
        if queued + bytes.len() > CLIENT_OUT_BYTES {
            client.dead = true;
            return;
        }
        if client.out_off > 0 {
            client.outbuf.drain(..client.out_off);
            client.out_off = 0;
        }
        // A new frame already owns its storage. Only copy when appending
        // behind bytes the socket hasn't accepted yet.
        if client.outbuf.is_empty() {
            client.outbuf = bytes;
        } else {
            client.outbuf.extend_from_slice(&bytes);
        }
        self.flush_client(fd);
    }

    fn flush_client(&mut self, fd: RawFd) {
        loop {
            let Some(client) = self.clients.get_mut(&fd) else {
                return;
            };
            if client.out_off >= client.outbuf.len() {
                client.outbuf = Vec::new();
                client.out_off = 0;
                return;
            }
            match client.stream.write(&client.outbuf[client.out_off..]) {
                Ok(0) => {
                    client.dead = true;
                    return;
                }
                Ok(n) => client.out_off += n,
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => return,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => {
                    client.dead = true;
                    return;
                }
            }
        }
    }

    fn broadcast_event(&mut self, ev: &Value) {
        let fds: Vec<RawFd> = self
            .clients
            .iter()
            .filter(|(_, c)| c.subscribed && c.handshake && !c.dead)
            .map(|(fd, _)| *fd)
            .collect();
        for fd in fds {
            self.queue_json(fd, proto::KIND_EVENT, ev);
        }
    }
}

fn message_json(m: &Message) -> Value {
    let mut v = Value::obj();
    v.set("id", json::n(m.id as i64));
    v.set("from", json::s(&m.from));
    v.set("to", json::s(&m.to));
    v.set("kind", json::s(&m.kind));
    v.set("deliver", json::s(&m.deliver));
    v.set("body", json::s(&m.body));
    v
}

impl Daemon {
    fn persist_if_due(&mut self) {
        let elapsed = self.last_persist.elapsed();
        let interval = if self.state_dirty { 2 } else { 5 };
        if elapsed < Duration::from_secs(interval) {
            return;
        }
        // Sample live directories on the timer, not in the initial save: between
        // fork and chdir the child still has the daemon's working directory.
        for s in self
            .sessions
            .values_mut()
            .filter(|s| s.run == RunState::Running)
        {
            if s.private {
                continue;
            }
            self.state_dirty |= self.save_screen && s.last_output > self.last_persist;
            // A saved conversation must not follow later shell directory changes.
            if s.agent.is_none() || s.agent_session.is_some() {
                continue;
            }
            if let Some(cwd) = live_cwd(s.pid) {
                if s.cwd.as_ref() != Some(&cwd) {
                    s.cwd = Some(cwd);
                    self.state_dirty = true;
                }
            }
        }
        if self.state_dirty {
            self.persist_now();
        } else {
            self.last_persist = Instant::now();
        }
    }

    fn persist_now(&mut self) {
        let mut root = json::Value::obj();
        root.set("version", json::n(2));
        let keep = |name: &str| self.sessions.get(name).is_some_and(|s| !s.private);
        root.set("layout", layout::saved_layout(&self.layout, keep));
        let mut visible: Vec<_> = self.sessions.values().filter(|s| !s.private).collect();
        if visible.is_empty()
            && matches!(persist::state_path(&self.home).try_exists(), Ok(false))
            && matches!(persist::recovery_path(&self.home).try_exists(), Ok(false))
        {
            self.last_persist = Instant::now();
            self.state_dirty = false;
            self.save_error = None;
            return;
        }
        visible.sort_unstable_by_key(|s| &s.name);
        let mut sessions = Vec::with_capacity(visible.len());
        let mut metadata = self.save_screen.then(|| Vec::with_capacity(visible.len()));
        for s in visible {
            let mut item = json::Value::obj();
            item.set("name", json::s(&s.name));
            item.set("program", json::s(&s.program));
            if let Some(parent) = s.parent.as_deref().filter(|p| keep(p)) {
                item.set("parent", json::s(parent));
            }
            if let Some(agent) = s.agent {
                item.set("agent", json::s(agent));
                if let Some(cwd) = &s.cwd {
                    item.set("cwd", json::s(cwd));
                }
                if let Some(id) = &s.agent_session {
                    item.set("agent_session", json::s(id));
                }
            }
            item.set("cols", json::n(s.cols as i64));
            item.set("rows", json::n(s.rows as i64));
            if let Some(copy) = &mut metadata {
                copy.push(item.clone());
                let screen = s.term.plain_text();
                let mut start = screen.len().saturating_sub(16 * 1024);
                while !screen.is_char_boundary(start) {
                    start += 1;
                }
                item.set("screen", json::s(&screen[start..]));
            }
            sessions.push(item);
        }
        root.set("sessions", json::Value::Array(sessions));
        // Retry a failed save on the next checkpoint, not on every poll event.
        let error = persist::save_state(&self.home, root, metadata)
            .err()
            .map(|e| format!("session state not saved in full: {e}"));
        if error != self.save_error {
            if let Some(warning) = &error {
                eprintln!("namvan: {warning}");
            }
            self.save_error = error;
        }
        self.state_dirty = self.save_error.is_some();
        self.last_persist = Instant::now();
    }

    fn restore_state(&mut self, root: &Value) {
        if let Some(layout) = root.get("layout") {
            if layout.is_null() || layout::Layout::from_value(layout).is_some() {
                self.layout = layout.clone();
            }
        }
        let Some(items) = root.get("sessions").and_then(json::Value::as_array) else {
            return;
        };
        for item in items {
            let Some(name) = item.get("name").and_then(json::Value::as_str) else {
                continue;
            };
            if !paths::valid_name(name) || self.sessions.contains_key(name) {
                continue;
            }
            let program = item
                .get("program")
                .or_else(|| item.get("cmd")?.as_array()?.first())
                .and_then(Value::as_str)
                .map(program_name)
                .unwrap_or_else(|| "sh".into());
            let cwd = item
                .get("cwd")
                .and_then(json::Value::as_str)
                .map(|s| s.to_string());
            let parent = item
                .get("parent")
                .and_then(json::Value::as_str)
                .map(|s| s.to_string());
            let agent = match item.get("agent").and_then(json::Value::as_str) {
                Some("claude") => Some("claude"),
                Some("codex") => Some("codex"),
                Some("pi") => Some("pi"),
                _ => None,
            };
            let agent_session = item
                .get("agent_session")
                .and_then(json::Value::as_str)
                .filter(|id| persist::safe_session_id(id))
                .map(|s| s.to_string());
            let cols = item
                .get("cols")
                .and_then(json::Value::as_i64)
                .unwrap_or(80)
                .clamp(1, 500) as u16;
            let rows = item
                .get("rows")
                .and_then(json::Value::as_i64)
                .unwrap_or(24)
                .clamp(1, 200) as u16;
            let mut term = Term::new(cols, rows, scrollback_lines(), scrollback_line_bytes());
            if let Some(screen) = item
                .get("screen")
                .and_then(json::Value::as_str)
                .filter(|_| self.save_screen && !self.recovered)
            {
                // plain_text ends every row with a newline. Feeding that last
                // newline would scroll the first line off a full screen.
                let text = screen.trim_end_matches('\n').replace('\n', "\r\n");
                term.feed(text.as_bytes());
                let _ = term.take_replies();
            }
            let session = Session {
                name: name.to_string(),
                origin: String::new(),
                pid: 0,
                master: -1,
                parent,
                program,
                private: false,
                direct_agent: None,
                codex_exec: false,
                screen_prompt: None,
                cwd,
                run: RunState::Exited,
                status: Status::Done,
                status_source: "restore",
                agent,
                agent_session,
                private_conversation: None,
                restored: true,
                unread: false,
                exit_code: None,
                scrollback: Ring::new(scrollback_bytes()),
                term,
                mailbox: VecDeque::new(),
                mailbox_bytes: 0,
                pty_in: VecDeque::new(),
                pending_input: VecDeque::new(),
                cancelled_input: 0,
                attach_fd: None,
                followers: Vec::new(),
                watchers: Vec::new(),
                waiters: Vec::new(),
                status_waiters: Vec::new(),
                kill_at: None,
                cols,
                rows,
                started: Instant::now(),
                status_changed: Instant::now(),
                last_output: Instant::now(),
                last_user_input: None,
                last_hook: None,
                pi_dialog_job: None,
                last_submit: None,
            };
            if let Some(n) = name
                .strip_prefix('s')
                .and_then(|n| n.parse::<u64>().ok())
                .and_then(|n| n.checked_add(1))
            {
                self.next_auto = self.next_auto.max(n);
            }
            self.sessions.insert(name.to_string(), session);
        }
    }

    fn op_resume(&mut self, fd: RawFd, id: i64, req: &Value) {
        if self.shutdown {
            self.reply(fd, proto::err(id, "daemon is shutting down"));
            return;
        }
        let Some(name) = req
            .get("name")
            .and_then(Value::as_str)
            .map(|s| s.to_string())
        else {
            self.reply(fd, proto::err(id, "name is required"));
            return;
        };
        let (agent, agent_session, cwd, cols, rows) = match self.sessions.get(&name) {
            Some(s) if s.run == RunState::Exited && s.restored => (
                s.agent,
                s.agent_session.clone(),
                s.cwd.clone(),
                s.cols,
                s.rows,
            ),
            Some(s) if s.run == RunState::Running => {
                self.reply(fd, proto::err(id, "session is already running"));
                return;
            }
            Some(_) => {
                self.reply(
                    fd,
                    proto::err(id, "only a restored agent conversation can be resumed"),
                );
                return;
            }
            None => {
                self.reply(fd, proto::err(id, "session not found"));
                return;
            }
        };
        let cmd = match (agent, agent_session.as_deref()) {
            (Some("claude"), Some(sid)) if persist::safe_session_id(sid) => {
                vec!["claude".into(), "--resume".into(), sid.to_string()]
            }
            (Some("claude"), None) => vec!["claude".into(), "--resume".into()],
            (Some("codex"), Some(sid)) if persist::safe_session_id(sid) => {
                vec![
                    "codex".into(),
                    "resume".into(),
                    "--no-daemon".into(),
                    sid.to_string(),
                ]
            }
            (Some("codex"), None) => vec!["codex".into(), "resume".into(), "--no-daemon".into()],
            (Some("pi"), Some(sid)) if persist::safe_session_id(sid) => {
                vec!["pi".into(), "--session".into(), sid.to_string()]
            }
            (Some("pi"), None) => vec!["pi".into(), "--resume".into()],
            _ => {
                self.reply(
                    fd,
                    proto::err(
                        id,
                        "this session is not a saved Claude Code, Codex, or pi conversation",
                    ),
                );
                return;
            }
        };
        // Never replay the original argv or drop the saved record on failure.
        let mut start = json::Value::obj();
        start.set("name", json::s(&name));
        start.set(
            "cmd",
            json::Value::Array(cmd.iter().map(|c| json::s(c)).collect()),
        );
        if let Some(cwd) = cwd {
            start.set("cwd", json::s(&cwd));
        }
        start.set("cols", json::n(cols as i64));
        start.set("rows", json::n(rows as i64));
        self.op_start(fd, id, &start, true);
    }
}

fn program_name(arg: &str) -> String {
    Path::new(arg)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("program")
        .to_string()
}

fn session_json(s: &Session) -> Value {
    let mut v = Value::obj();
    v.set("name", json::s(&s.name));
    v.set("pid", json::n(s.pid as i64));
    v.set(
        "state",
        json::s(match s.run {
            RunState::Running => "running",
            RunState::Exited => "exited",
        }),
    );
    v.set("status", json::s(s.status.as_str()));
    match s.exit_code {
        Some(c) => v.set("exit_code", json::n(c as i64)),
        None => v.set("exit_code", Value::Null),
    }
    match &s.parent {
        Some(p) => v.set("parent", json::s(p)),
        None => v.set("parent", Value::Null),
    }
    v.set("private", json::b(s.private));
    v.set(
        "cmd",
        Value::Array(vec![json::s(if s.private {
            "[private]"
        } else {
            &s.program
        })]),
    );
    v.set("cols", json::n(s.cols as i64));
    v.set("rows", json::n(s.rows as i64));
    v.set("has_agent_session", json::b(s.agent_session.is_some()));
    v.set("cancelled_input", json::n(s.cancelled_input as i64));
    v.set("restored", json::b(s.restored));
    v.set("mailbox", json::n(s.mailbox.len() as i64));
    v.set("unread", json::b(s.unread));
    v.set("status_source", json::s(s.status_source));
    match s.agent {
        Some(agent) => v.set("agent", json::s(agent)),
        None => v.set("agent", Value::Null),
    }
    v.set("age_secs", json::n(s.started.elapsed().as_secs() as i64));
    v.set(
        "status_secs",
        json::n(s.status_changed.elapsed().as_secs() as i64),
    );
    v
}

impl Daemon {
    fn note_submit(&mut self, name: &str, data: &[u8]) {
        if !data.ends_with(b"\n") && !data.ends_with(b"\r") {
            return;
        }
        if let Some(s) = self.sessions.get_mut(name) {
            if s.agent.is_some() {
                s.last_submit = Some(Instant::now());
            }
        }
    }

    /// True when idle is not merely the status left over from before a prompt
    /// was just submitted. Agent hooks report `working` shortly after Enter.
    fn idle_settled(&self, name: &str) -> bool {
        let Some(s) = self.sessions.get(name) else {
            return false;
        };
        if s.status != Status::Idle || !s.pending_input.is_empty() {
            return false;
        }
        !matches!(
            s.last_submit,
            Some(at) if s.status_changed < at
                && at.elapsed() < Duration::from_millis(SUBMIT_IDLE_GRACE_MS)
        )
    }

    /// A shell can start a new exec between sweeps while it still looks ready.
    /// Check before granting an immediate idle wait or accepting safe input.
    fn check_shell_exec(&mut self, name: &str) {
        let Some(s) = self.sessions.get_mut(name) else {
            return;
        };
        if s.run != RunState::Running
            || s.direct_agent.is_some()
            || s.codex_exec
            || s.last_hook.is_some()
            || (s.agent.is_some() && s.status == Status::Working)
        {
            return;
        }
        self.scan = detect::Scan::default();
        if self.scan.find(s.pid) == Some(detect::AgentKind::CodexExec) {
            self.state_dirty |= s.set_agent(Some("codex"));
            s.set_codex_exec(true);
            self.apply_status(name, Status::Working, "fallback");
        }
    }

    fn detect_for_input(&mut self, name: &str) {
        if let Some(s) = self.sessions.get_mut(name) {
            if s.agent.is_none() {
                let agent = self.scan.find(s.pid).map(detect::AgentKind::as_str);
                self.state_dirty |= s.set_agent(agent);
            }
        }
    }

    /// Format a programmatic submission for the active terminal. Raw UI and
    /// attach input do not pass through this path.
    fn submit_bytes(&mut self, name: &str, mut data: Vec<u8>) -> Vec<u8> {
        if !matches!(data.last(), Some(b'\n' | b'\r')) {
            return data;
        }
        self.detect_for_input(name);
        let Some(s) = self.sessions.get(name) else {
            return data;
        };
        if s.agent == Some("codex")
            && !s.codex_exec
            && s.term.bracketed_paste()
            && (s.direct_agent.is_some() || self.scan.find(s.pid) == Some(detect::AgentKind::Codex))
        {
            return crate::agents::codex::submit(data);
        }
        if s.agent == Some("pi") && data.last() == Some(&b'\n') {
            let last = data.len() - 1;
            data[last] = b'\r';
        }
        data
    }
}

fn live_cwd(pid: i32) -> Option<String> {
    if pid <= 0 {
        return None;
    }
    #[cfg(target_os = "linux")]
    {
        fs::read_link(format!("/proc/{pid}/cwd"))
            .ok()
            .map(|path| path.display().to_string())
    }
    #[cfg(target_os = "macos")]
    {
        let mut info: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of_val(&info) as libc::c_int;
        let read = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDVNODEPATHINFO,
                0,
                std::ptr::addr_of_mut!(info).cast(),
                size,
            )
        };
        if read != size {
            return None;
        }
        // libc represents the fixed C char buffer as a nested array. Bound
        // the terminator search to that field even for an incomplete path.
        let path = &info.pvi_cdir.vip_path;
        let bytes = unsafe {
            std::slice::from_raw_parts(path.as_ptr().cast(), std::mem::size_of_val(path))
        };
        let cwd = std::ffi::CStr::from_bytes_until_nul(bytes)
            .ok()?
            .to_str()
            .ok()?;
        cwd.starts_with('/').then(|| cwd.to_owned())
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        None
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.sock);
        let _ = fs::remove_file(paths::pid_path(&self.home));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_read_drains_in_order_without_pinning_the_reply_buffer() {
        let home = std::env::temp_dir().join(format!("namvan-read-{}", std::process::id()));
        fs::create_dir(&home).unwrap();
        let mut daemon = Daemon::bind(&home).unwrap();
        daemon.restore_state(&json::parse(r#"{"sessions":[{"name":"job"}]}"#).unwrap());
        let session = daemon.sessions.get_mut("job").unwrap();
        let len = session.scrollback.cap().min(SCROLLBACK_BYTES);
        let data: Vec<u8> = (0..len).map(|i| i as u8).collect();
        session.scrollback.push(&data);

        let mut peer = UnixStream::connect(&daemon.sock).unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        daemon.accept_clients();
        let fd = *daemon.clients.keys().next().unwrap();
        let handshake = proto::read_handshake_line(&mut peer).unwrap();
        assert_eq!(handshake, proto::HANDSHAKE);
        let req = json::parse(r#"{"name":"job"}"#).unwrap();
        daemon.op_read(fd, 1, &req);
        // Queue a second frame before the peer starts draining the first.
        daemon.reply(fd, proto::ok(2));
        let mut input = Vec::new();
        let mut chunk = [0; IO_CHUNK];
        for id in [1, 2] {
            let frame = loop {
                if let Some(frame) = proto::pop_frame(&mut input).unwrap() {
                    break frame;
                }
                daemon.flush_client(fd);
                let n = peer.read(&mut chunk).unwrap();
                assert_ne!(n, 0);
                input.extend_from_slice(&chunk[..n]);
            };
            let resp = frame.parse_json().unwrap();
            assert_eq!(resp.get("id"), Some(&json::n(id)));
            if id == 1 {
                assert_eq!(crate::client::decode_data(&resp).unwrap(), data);
            }
        }
        let capacity = daemon.clients[&fd].outbuf.capacity();
        daemon.cleanup();
        fs::remove_dir(home).unwrap();
        assert_eq!(capacity, 0);
    }

    #[test]
    fn disconnect_forgets_waits_before_the_client_fd_can_be_reused() {
        let home = std::env::temp_dir().join(format!("namvan-wait-{}", std::process::id()));
        fs::create_dir(&home).unwrap();
        let mut daemon = Daemon::bind(&home).unwrap();
        daemon.restore_state(&json::parse(r#"{"sessions":[{"name":"job"}]}"#).unwrap());
        daemon.sessions.get_mut("job").unwrap().run = RunState::Running;
        let req = json::parse(r#"{"op":"wait_status","name":"job","status":"idle"}"#).unwrap();
        daemon.handle_request(7, req.clone());
        daemon.handle_request(8, req);
        daemon.close_client(7);
        let waiters = &daemon.sessions["job"].status_waiters;
        assert_eq!(waiters.len(), 1);
        assert_eq!(waiters[0].fd, 8);
        daemon.cleanup();
        fs::remove_dir(home).unwrap();
    }

    #[test]
    fn idle_wait_checks_for_a_new_shell_exec_between_sweeps() {
        use std::process::{Command, Stdio};

        let home = std::env::temp_dir().join(format!("namvan-exec-{}", std::process::id()));
        fs::create_dir(&home).unwrap();
        let mut daemon = Daemon::bind(&home).unwrap();
        daemon.restore_state(&json::parse(r#"{"sessions":[{"name":"shell"}]}"#).unwrap());
        // Populate the shared scan before the new job exists.
        let _ = daemon.scan.find(0);
        let script = home.join("codex");
        fs::write(&script, "read -r line\n").unwrap();
        let mut job = Command::new("sh")
            .arg(script)
            .arg("exec")
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let s = daemon.sessions.get_mut("shell").unwrap();
        s.pid = job.id() as i32;
        s.run = RunState::Running;
        s.status = Status::Idle;
        let req = json::parse(r#"{"op":"wait_status","name":"shell","status":"idle"}"#).unwrap();
        daemon.handle_request(7, req);
        job.wait().unwrap();
        let s = &daemon.sessions["shell"];
        assert_eq!(s.status, Status::Working);
        assert_eq!(s.status_waiters.len(), 1);
        daemon.cleanup();
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn fallback_agent_switch_discards_the_previous_conversation() {
        let home = std::env::temp_dir().join(format!("namvan-switch-{}", std::process::id()));
        fs::create_dir(&home).unwrap();
        let mut daemon = Daemon::bind(&home).unwrap();
        let saved = r#"{"sessions":[{"name":"shell","agent":"pi",
                       "agent_session":"previous","cwd":"old-directory"}]}"#;
        daemon.restore_state(&json::parse(saved).unwrap());
        let s = daemon.sessions.get_mut("shell").unwrap();
        s.run = RunState::Running;
        s.direct_agent = Some(detect::AgentKind::Codex);
        daemon.last_scan = Instant::now() - Duration::from_secs(1);
        daemon.refresh_agent_status();
        let s = &daemon.sessions["shell"];
        assert_eq!(s.agent, Some("codex"));
        assert!(s.agent_session.is_none() && s.cwd.is_none());
        assert!(daemon.state_dirty);
        daemon.cleanup();
        fs::remove_dir(home).unwrap();
    }

    #[test]
    fn pi_dialog_outlives_hook_timeout_but_other_reports_expire() {
        let home = std::env::temp_dir().join(format!("namvan-dialog-{}", std::process::id()));
        fs::create_dir(&home).unwrap();
        let mut daemon = Daemon::bind(&home).unwrap();
        daemon.restore_state(
            &json::parse(r#"{"sessions":[{"name":"dialog","agent":"pi"}]}"#).unwrap(),
        );
        let s = daemon.sessions.get_mut("dialog").unwrap();
        s.run = RunState::Running;
        s.direct_agent = Some(detect::AgentKind::Pi);
        s.last_output = Instant::now() - Duration::from_secs(30);
        for (report, expected) in [
            (Status::Waiting, Status::Waiting),
            (Status::Working, Status::Idle),
        ] {
            daemon.apply_status("dialog", report, "hook");
            // Age the report without making the test sleep for twenty seconds.
            let old = Instant::now() - Duration::from_secs(25);
            daemon.sessions.get_mut("dialog").unwrap().last_hook = Some(old);
            daemon.last_scan = old;
            daemon.last_idle_probe = old;
            daemon.refresh_agent_status();
            assert_eq!(daemon.sessions["dialog"].status, expected);
        }
        daemon.cleanup();
        fs::remove_dir(home).unwrap();
    }
}
