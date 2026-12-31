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

struct StatusWaiter {
    fd: RawFd,
    req_id: i64,
    want: Status,
    deadline: Instant,
}

struct Session {
    name: String,
    pid: libc::pid_t,
    master: RawFd,
    parent: Option<String>,
    cmd: Vec<String>,
    cwd: Option<String>,
    run: RunState,
    status: Status,
    status_source: &'static str,
    agent: Option<&'static str>,
    agent_session: Option<String>,
    restored: bool,
    unread: bool,
    exit_code: Option<i32>,
    scrollback: Ring,
    term: Term,
    mailbox: VecDeque<Message>,
    mailbox_bytes: usize,
    pty_in: VecDeque<u8>,
    pending_input: VecDeque<Vec<u8>>,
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
    last_submit: Option<Instant>,
    last_scan: Instant,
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
    last_persist: Instant,
}

pub fn run_foreground(home: &Path) -> io::Result<()> {
    sys::ignore_sigpipe();
    paths::ensure_home(home)?;
    let mut daemon = Daemon::bind(home)?;
    daemon.restore_state();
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
            last_persist: Instant::now(),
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
                if w.want == Status::Idle {
                    if let Some(at) = session.last_submit {
                        let ready_at = at + Duration::from_millis(SUBMIT_IDLE_GRACE_MS);
                        timeout = timeout.min(ready_at.saturating_duration_since(now));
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
                    self.queue_pty_in(&name, &frame.payload);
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

    fn handle_request(&mut self, fd: RawFd, req: Value) {
        let id = req.get("id").and_then(Value::as_i64).unwrap_or(0);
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
            "start" => self.op_start(fd, id, &req),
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
            "wait_status" => self.op_wait_status(fd, id, &req),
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

    fn op_start(&mut self, fd: RawFd, id: i64, req: &Value) {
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
        let cmd = match req.get("cmd").and_then(Value::as_array) {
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
        if self.sessions.contains_key(&name) {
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
        let sock = self.sock.display().to_string();
        let home = self.home.display().to_string();
        let env = vec![
            ("NAMVAN".into(), "1".into()),
            ("NAMVAN_SESSION".into(), name.clone()),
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
        let session = Session {
            name: name.clone(),
            pid: spawned.pid,
            master: spawned.master,
            parent: parent.clone(),
            cmd,
            cwd: cwd_store,
            run: RunState::Running,
            status: Status::Working,
            status_source: "start",
            agent: None,
            agent_session: None,
            restored: false,
            unread: false,
            exit_code: None,
            scrollback: Ring::new(scrollback_bytes()),
            term: Term::new(cols, rows, scrollback_lines(), scrollback_line_bytes()),
            mailbox: VecDeque::new(),
            mailbox_bytes: 0,
            pty_in: VecDeque::new(),
            pending_input: VecDeque::new(),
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
            last_submit: None,
            last_scan: Instant::now() - Duration::from_secs(2),
        };
        let info = session_json(&session);
        self.sessions.insert(name.clone(), session);
        self.state_dirty = true;
        self.persist_now();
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
            self.next_auto += 1;
            if !self.sessions.contains_key(&name) {
                return name;
            }
        }
    }

    fn op_list(&mut self, fd: RawFd, id: i64) {
        let mut names: Vec<_> = self.sessions.keys().cloned().collect();
        names.sort();
        let mut arr = Vec::new();
        for name in names {
            arr.push(session_json(&self.sessions[&name]));
        }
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
                resp.set("data_b64", json::s(&b64::encode(bytes)));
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
        let data = self.submit_bytes(name, data);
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
        self.persist_now();
        self.reply(fd, proto::ok(id));
    }

    fn remove_session(&mut self, name: &str) {
        self.sessions.remove(name);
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
        if !gone.is_empty() {
            for name in &gone {
                self.remove_session(name);
            }
            self.persist_now();
        }
        let mut resp = proto::ok(id);
        resp.set("removed", json::n(gone.len() as i64));
        self.reply(fd, resp);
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
            bytes = self.submit_bytes(&to, bytes);
            let safe = req.get("safe").and_then(Value::as_bool).unwrap_or(false);
            if safe {
                let Some(s) = self.sessions.get_mut(&to) else {
                    self.reply(fd, proto::err(id, "target session not found"));
                    return;
                };
                if s.pending_input.len() >= 8 {
                    self.reply(fd, proto::err(id, "safe input queue full"));
                    return;
                }
                s.pending_input.push_back(bytes);
            } else if !self.queue_pty_in(&to, &bytes) {
                self.reply(fd, proto::err(id, "target input buffer full"));
                return;
            } else {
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
        if wait_ms == 0 {
            let mut resp = proto::ok(id);
            resp.set("message", Value::Null);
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
        let Some(state) = req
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
        if !self.sessions.contains_key(session) {
            self.reply(fd, proto::err(id, "session not found"));
            return;
        }
        let source = req
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or("manual");
        let source = match source {
            "hook" => "hook",
            "fallback" => "fallback",
            _ => "manual",
        };
        if source == "hook" {
            if let Some(agent) = req.get("agent").and_then(Value::as_str) {
                let agent = match agent {
                    "claude" => Some("claude"),
                    "codex" => Some("codex"),
                    "pi" => Some("pi"),
                    _ => None,
                };
                if let (Some(agent), Some(s)) = (agent, self.sessions.get_mut(session)) {
                    self.state_dirty |= s.agent != Some(agent);
                    s.agent = Some(agent);
                }
            }
            if let Some(id) = req.get("agent_session").and_then(Value::as_str) {
                if persist::safe_session_id(id) {
                    if let Some(s) = self.sessions.get_mut(session) {
                        if s.agent_session.as_deref() != Some(id) {
                            s.agent_session = Some(id.to_string());
                            self.state_dirty = true;
                        }
                    }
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

    fn op_wait_status(&mut self, fd: RawFd, id: i64, req: &Value) {
        let Some(name) = req
            .get("name")
            .and_then(Value::as_str)
            .map(|s| s.to_string())
        else {
            self.reply(fd, proto::err(id, "name is required"));
            return;
        };
        let Some(want) = req
            .get("status")
            .and_then(Value::as_str)
            .and_then(Status::parse)
        else {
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
        let Some(session) = self.sessions.get(&name) else {
            self.reply(fd, proto::err(id, "session not found"));
            return;
        };
        if session.status == want && (want != Status::Idle || self.idle_settled(&name)) {
            let mut resp = proto::ok(id);
            resp.set("status", json::s(want.as_str()));
            self.reply(fd, resp);
            return;
        }
        if timeout_ms == 0 {
            self.reply(fd, proto::err(id, "status not reached"));
            return;
        }
        if let Some(s) = self.sessions.get_mut(&name) {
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
            s.status_source = source;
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
        let ready = {
            let Some(s) = self.sessions.get_mut(name) else {
                return;
            };
            let mut ready = Vec::new();
            let mut keep = Vec::new();
            for waiter in s.status_waiters.drain(..) {
                if waiter.want == state {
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
        let names: Vec<String> = self.sessions.keys().cloned().collect();
        for name in names {
            let snapshot = {
                let Some(s) = self.sessions.get(&name) else {
                    continue;
                };
                if s.run != RunState::Running {
                    continue;
                }
                if now.duration_since(s.last_scan) < Duration::from_millis(500) {
                    continue;
                }
                (
                    s.pid,
                    s.cmd.clone(),
                    s.last_hook,
                    s.last_output,
                    s.term.plain_text(),
                    s.status,
                )
            };
            if let Some(s) = self.sessions.get_mut(&name) {
                s.last_scan = now;
            }
            let (pid, cmd, last_hook, last_output, screen, current) = snapshot;
            let agent = detect::detect_agent(pid, &cmd);
            if let Some(s) = self.sessions.get_mut(&name) {
                if let Some(agent) = agent {
                    self.state_dirty |= s.agent != Some(agent.as_str());
                    s.agent = Some(agent.as_str());
                }
            }
            let Some(_agent) = agent else {
                continue;
            };
            if last_hook
                .map(|at| now.duration_since(at) < Duration::from_secs(20))
                .unwrap_or(false)
            {
                continue;
            }
            let recent = now.duration_since(last_output) < Duration::from_secs(6);
            let next = detect::fallback_status(recent, &screen);
            if let Some(status) = Status::parse(next) {
                if status != current {
                    self.apply_status(&name, status, "fallback");
                }
            }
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
                let agent_ready = s.agent.is_none()
                    || matches!(s.status, Status::Waiting | Status::Idle | Status::Done);
                quiet && agent_ready && s.run == RunState::Running
            };
            if !ready {
                continue;
            }
            let bytes = self
                .sessions
                .get_mut(&name)
                .and_then(|s| s.pending_input.pop_front());
            if let Some(bytes) = bytes {
                let bytes = self.submit_bytes(&name, bytes);
                if self.queue_pty_in(&name, &bytes) {
                    self.note_submit(&name, &bytes);
                }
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
                    let data = buf[..n as usize].to_vec();
                    if let Some(s) = self.sessions.get_mut(name) {
                        s.last_output = Instant::now();
                    }
                    self.deliver_pty_out(name, &data);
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
        let (attach, followers, watchers, replies) = {
            let Some(s) = self.sessions.get_mut(name) else {
                return;
            };
            s.scrollback.push(data);
            s.term.feed(data);
            let replies = s.term.take_replies();
            (
                s.attach_fd,
                s.followers.clone(),
                s.watchers.clone(),
                replies,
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
            self.state_dirty |= (s.rows, s.cols) != (rows, cols);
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
                .find(|(_, s)| s.pid == pid)
                .map(|(n, _)| n.clone());
            if let Some(name) = name {
                self.mark_exited(&name, code);
            }
        }
    }

    fn mark_exited(&mut self, name: &str, code: i32) {
        let (parent, attach, followers, waiters) = {
            let Some(s) = self.sessions.get_mut(name) else {
                return;
            };
            if s.run == RunState::Exited {
                return;
            }
            s.run = RunState::Exited;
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
        self.wake_status_waiters(name, Status::Done);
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
        let names: Vec<String> = self.sessions.keys().cloned().collect();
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
                self.reply(w.fd, proto::err(w.req_id, "status wait timed out"));
            }
            self.wake_settled_idle(&name);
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
        let watchers = session.watchers.clone();
        let payload = term::encode_screen(&session.term.screen());
        for fd in watchers {
            let frame = Frame {
                kind: proto::KIND_SCREEN,
                payload: payload.clone(),
            };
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
            s.followers.retain(|f| *f != fd);
            s.watchers.retain(|w| *w != fd);
        }
        if let Some(c) = self.clients.remove(&fd) {
            let _ = c.stream.shutdown(std::net::Shutdown::Both);
        }
    }

    fn reply(&mut self, fd: RawFd, value: Value) {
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
        client.outbuf.extend_from_slice(&bytes);
        self.flush_client(fd);
    }

    fn flush_client(&mut self, fd: RawFd) {
        loop {
            let Some(client) = self.clients.get_mut(&fd) else {
                return;
            };
            if client.out_off >= client.outbuf.len() {
                client.outbuf.clear();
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
        if self.state_dirty && elapsed >= Duration::from_secs(2) {
            self.persist_now();
        } else if elapsed >= Duration::from_secs(5) {
            // PTY output and a silent chdir can both change the saved snapshot.
            // Leave idle screens alone instead of serializing them on every tick.
            let changed = self.sessions.values().any(|s| {
                s.run == RunState::Running
                    && (s.last_output > self.last_persist
                        || live_cwd(s.pid).is_some_and(|cwd| s.cwd.as_ref() != Some(&cwd)))
            });
            if changed {
                self.persist_now();
            } else {
                self.last_persist = Instant::now();
            }
        }
    }

    fn persist_now(&mut self) {
        let mut root = json::Value::obj();
        root.set("version", json::n(1));
        root.set("layout", self.layout.clone());
        let mut sessions = Vec::new();
        let mut names: Vec<String> = self.sessions.keys().cloned().collect();
        names.sort();
        for name in names {
            let Some(s) = self.sessions.get_mut(&name) else {
                continue;
            };
            let mut item = json::Value::obj();
            item.set("name", json::s(&s.name));
            item.set(
                "cmd",
                json::Value::Array(s.cmd.iter().map(|c| json::s(c)).collect()),
            );
            if s.run == RunState::Running {
                if let Some(cwd) = live_cwd(s.pid) {
                    s.cwd = Some(cwd);
                }
            }
            match &s.cwd {
                Some(cwd) => item.set("cwd", json::s(cwd)),
                None => item.set("cwd", json::Value::Null),
            }
            match &s.parent {
                Some(parent) => item.set("parent", json::s(parent)),
                None => item.set("parent", json::Value::Null),
            }
            match s.agent {
                Some(agent) => item.set("agent", json::s(agent)),
                None => item.set("agent", json::Value::Null),
            }
            match &s.agent_session {
                Some(id) => item.set("agent_session", json::s(id)),
                None => item.set("agent_session", json::Value::Null),
            }
            item.set("cols", json::n(s.cols as i64));
            item.set("rows", json::n(s.rows as i64));
            let mut screen = s.term.plain_text();
            if screen.len() > 16 * 1024 {
                let mut start = screen.len() - 16 * 1024;
                while start < screen.len() && !screen.is_char_boundary(start) {
                    start += 1;
                }
                screen = screen[start..].to_string();
            }
            item.set("screen", json::s(&screen));
            sessions.push(item);
        }
        root.set("sessions", json::Value::Array(sessions));
        // Retry a failed save on the next checkpoint, not on every poll event.
        self.state_dirty = persist::save_state(&self.home, &root).is_err();
        self.last_persist = Instant::now();
    }

    fn restore_state(&mut self) {
        let Some(root) = persist::load_state(&self.home) else {
            return;
        };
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
            let mut cmd = Vec::new();
            if let Some(parts) = item.get("cmd").and_then(json::Value::as_array) {
                for part in parts {
                    if let Some(text) = part.as_str() {
                        cmd.push(text.to_string());
                    }
                }
            }
            if cmd.is_empty() {
                cmd.push("sh".into());
            }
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
            if let Some(screen) = item.get("screen").and_then(json::Value::as_str) {
                // plain_text ends every row with a newline. Feeding that last
                // newline would scroll the first line off a full screen.
                let text = screen.trim_end_matches('\n').replace('\n', "\r\n");
                term.feed(text.as_bytes());
                let _ = term.take_replies();
            }
            let session = Session {
                name: name.to_string(),
                pid: 0,
                master: -1,
                parent,
                cmd,
                cwd,
                run: RunState::Exited,
                status: Status::Done,
                status_source: "restore",
                agent,
                agent_session,
                restored: true,
                unread: false,
                exit_code: None,
                scrollback: Ring::new(scrollback_bytes()),
                term,
                mailbox: VecDeque::new(),
                mailbox_bytes: 0,
                pty_in: VecDeque::new(),
                pending_input: VecDeque::new(),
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
                last_submit: None,
                last_scan: Instant::now(),
            };
            if let Some(n) = name.strip_prefix('s').and_then(|n| n.parse::<u64>().ok()) {
                self.next_auto = self.next_auto.max(n + 1);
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
                vec!["codex".into(), "resume".into(), sid.to_string()]
            }
            (Some("codex"), None) => vec!["codex".into(), "resume".into()],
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
        // Drop the placeholder, then start the constructed resume command.
        // The original argv is not reused, so saved flags are not replayed.
        self.sessions.remove(&name);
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
        self.op_start(fd, id, &start);
        if !self.sessions.contains_key(&name) {
            // Spawn failed. Put a restored placeholder back by reloading state
            // only if the start reply already went out as an error. Recreate
            // the exited record so the layout still names this session.
            self.restore_one(&name, &cmd, agent, agent_session);
        }
    }

    fn restore_one(
        &mut self,
        name: &str,
        cmd: &[String],
        agent: Option<&'static str>,
        agent_session: Option<String>,
    ) {
        if self.sessions.contains_key(name) {
            return;
        }
        let cols = 80;
        let rows = 24;
        self.sessions.insert(
            name.to_string(),
            Session {
                name: name.to_string(),
                pid: 0,
                master: -1,
                parent: None,
                cmd: cmd.to_vec(),
                cwd: None,
                run: RunState::Exited,
                status: Status::Done,
                status_source: "restore",
                agent,
                agent_session,
                restored: true,
                unread: false,
                exit_code: None,
                scrollback: Ring::new(scrollback_bytes()),
                term: Term::new(cols, rows, scrollback_lines(), scrollback_line_bytes()),
                mailbox: VecDeque::new(),
                mailbox_bytes: 0,
                pty_in: VecDeque::new(),
                pending_input: VecDeque::new(),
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
                last_submit: None,
                last_scan: Instant::now(),
            },
        );
    }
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
    v.set(
        "cmd",
        Value::Array(s.cmd.iter().map(|c| json::s(c)).collect()),
    );
    v.set("cols", json::n(s.cols as i64));
    v.set("rows", json::n(s.rows as i64));
    match &s.cwd {
        Some(cwd) => v.set("cwd", json::s(cwd)),
        None => v.set("cwd", Value::Null),
    }
    match &s.agent_session {
        Some(id) => v.set("agent_session", json::s(id)),
        None => v.set("agent_session", Value::Null),
    }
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
        let is_agent = self
            .sessions
            .get(name)
            .map(|s| s.agent.is_some() || detect::detect_agent(s.pid, &s.cmd).is_some())
            .unwrap_or(false);
        if !is_agent {
            return;
        }
        if let Some(s) = self.sessions.get_mut(name) {
            s.last_submit = Some(Instant::now());
        }
    }

    /// True when idle is not merely the status left over from before a prompt
    /// was just submitted. Agent hooks report `working` shortly after Enter.
    fn idle_settled(&self, name: &str) -> bool {
        let Some(s) = self.sessions.get(name) else {
            return false;
        };
        if s.status != Status::Idle {
            return false;
        }
        !matches!(
            s.last_submit,
            Some(at) if s.status_changed < at
                && at.elapsed() < Duration::from_millis(SUBMIT_IDLE_GRACE_MS)
        )
    }

    fn wake_settled_idle(&mut self, name: &str) {
        if !self.idle_settled(name) {
            return;
        }
        self.wake_status_waiters(name, Status::Idle);
    }

    /// Pi submits on carriage return. A trailing newline is Ctrl-J there, which
    /// inserts a line instead of sending the prompt.
    fn submit_bytes(&self, name: &str, mut data: Vec<u8>) -> Vec<u8> {
        let is_pi = self
            .sessions
            .get(name)
            .map(|s| {
                s.agent == Some("pi")
                    || detect::detect_agent(s.pid, &s.cmd) == Some(detect::AgentKind::Pi)
            })
            .unwrap_or(false);
        if is_pi && data.last() == Some(&b'\n') {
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
    #[cfg(not(target_os = "linux"))]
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
