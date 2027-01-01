// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Full-screen client: tabs, split panes, sidebar, and overlays.

use crate::client::{self, Conn};
use crate::json::Value;
use crate::layout::{Layout, Node, SplitDir, Tab, MAX_PANES, MAX_TABS};
use crate::persist::Config;
use crate::proto::{self, Frame};
use crate::pty::{self, WinSize};
use crate::sys;
use crate::term::{self, Cell, Color, Screen};
use std::collections::VecDeque;
use std::io::{self, Write};
use std::os::unix::io::AsRawFd;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

static WINCH: AtomicBool = AtomicBool::new(false);

extern "C" fn on_winch(_: libc::c_int) {
    WINCH.store(true, Ordering::SeqCst);
}

const PREFIX: u8 = 0x02;
const INPUT_WAIT: Duration = Duration::from_millis(40);
const SIDEBAR_DEFAULT: u16 = 30;

#[derive(Clone, PartialEq, Eq)]
struct SessionItem {
    name: String,
    private: bool,
    status: String,
    state: String,
    parent: Option<String>,
    unread: bool,
    agent: Option<String>,
    restored: bool,
}

#[derive(Clone, Copy)]
struct Theme {
    bg: (u8, u8, u8),
    surface: (u8, u8, u8),
    selected: (u8, u8, u8),
    text: (u8, u8, u8),
    muted: (u8, u8, u8),
    accent: (u8, u8, u8),
    accent_text: (u8, u8, u8),
    working: (u8, u8, u8),
    waiting: (u8, u8, u8),
    idle: (u8, u8, u8),
    done: (u8, u8, u8),
    border: (u8, u8, u8),
    overlay: (u8, u8, u8),
    title_idle: (u8, u8, u8),
}

fn theme_night() -> Theme {
    Theme {
        bg: (16, 18, 24),
        surface: (24, 27, 36),
        selected: (42, 48, 68),
        text: (228, 226, 234),
        muted: (132, 136, 154),
        accent: (168, 156, 214),
        accent_text: (22, 20, 32),
        working: (126, 196, 184),
        waiting: (226, 176, 112),
        idle: (148, 154, 172),
        done: (146, 186, 150),
        border: (58, 62, 80),
        overlay: (28, 31, 42),
        title_idle: (186, 188, 204),
    }
}

fn theme_day() -> Theme {
    Theme {
        bg: (246, 243, 236),
        surface: (236, 231, 222),
        selected: (220, 214, 232),
        text: (40, 38, 46),
        muted: (78, 74, 84),
        accent: (72, 54, 128),
        accent_text: (250, 248, 244),
        working: (12, 78, 72),
        waiting: (112, 58, 8),
        idle: (78, 74, 84),
        done: (22, 78, 48),
        border: (120, 110, 98),
        overlay: (252, 249, 243),
        title_idle: (62, 58, 68),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Live,
    Prefix,
    Help,
    Palette,
    Prompt,
    Scroll,
    ConfirmStop,
    ConfirmResume,
    Settings,
}

struct Prompt {
    label: String,
    value: String,
    kind: PromptKind,
    replace: bool,
}

#[derive(Clone, Copy)]
enum PromptKind {
    NewName,
    NewCmd,
    Rename,
}

#[derive(Clone, Copy)]
struct Rect {
    x: u16,
    y: u16,
    w: u16,
    h: u16,
}

struct Pane {
    session: String,
    watch: Option<Conn>,
    // A screen alone can't resume a partial escape, UTF-8 character or style.
    term: Option<term::Term>,
    screen: Option<Screen>,
    previous: Option<Screen>,
    history: Option<Screen>,
    rect: Rect,
}

#[derive(Clone)]
enum SideRow {
    Header(&'static str),
    Session(usize),
    Gap,
    New,
}

pub fn run(home: &Path) -> io::Result<i32> {
    if unsafe { libc::isatty(io::stdin().as_raw_fd()) } != 1
        || unsafe { libc::isatty(io::stdout().as_raw_fd()) } != 1
    {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "the UI needs a terminal",
        ));
    }
    client::ensure_daemon(home)?;
    let mut ui = Ui::start(home)?;
    let result = ui.event_loop();
    ui.shutdown();
    result
}

struct Ui {
    home: std::path::PathBuf,
    control: Conn,
    sessions: Vec<SessionItem>,
    selected: usize,
    panes: Vec<Pane>,
    layout: Layout,
    scroll_offset: usize,
    mode: Mode,
    prompt: Option<Prompt>,
    pending_name: String,
    pending_private: bool,
    palette: String,
    palette_idx: usize,
    message: String,
    rows: u16,
    cols: u16,
    raw: RawMode,
    last_list: Instant,
    // Age labels follow the list order but only affect the sidebar.
    ages: Vec<String>,
    ages_dirty: bool,
    dirty: bool,
    pending_in: Vec<u8>,
    pending_at: Instant,
    theme: Theme,
    theme_name: &'static str,
    sidebar_width: u16,
    sidebar_collapsed: bool,
    dragging_sidebar: bool,
    dragging_split: bool,
    menu: Option<(u16, u16)>,
    menu_idx: usize,
    state_warning: Option<String>,
    resume_queue: VecDeque<(String, String)>,
    icons_nerd: bool,
    confirm_stop: bool,
    settings_idx: usize,
    help_scroll: usize,
    shell: String,
    resume_mode: String,
    paste: Option<Vec<u8>>,
}

impl Ui {
    fn start(home: &Path) -> io::Result<Self> {
        let stdin = io::stdin().as_raw_fd();
        let raw = RawMode::enter(stdin)?;
        let mut out = io::stdout();
        out.write_all(b"\x1b[?1049h\x1b[?25l\x1b[?1000h\x1b[?1002h\x1b[?1006h\x1b[?2004h\x1b[2J")?;
        out.flush()?;
        unsafe {
            libc::signal(libc::SIGWINCH, on_winch as *const () as libc::sighandler_t);
        }
        let size = pty::get_winsize(stdin).unwrap_or(WinSize { rows: 24, cols: 80 });
        let control = Conn::connect(home)?;
        control.set_timeout(Some(Duration::from_secs(2)))?;
        let mut ui = Self {
            home: home.to_path_buf(),
            control,
            sessions: Vec::new(),
            selected: 0,
            panes: Vec::new(),
            layout: Layout {
                active: 0,
                sidebar: SIDEBAR_DEFAULT,
                collapsed: size.cols < 80,
                tabs: Vec::new(),
            },
            scroll_offset: 0,
            mode: Mode::Live,
            prompt: None,
            pending_name: String::new(),
            pending_private: false,
            palette: String::new(),
            palette_idx: 0,
            message: String::new(),
            rows: size.rows,
            cols: size.cols,
            raw,
            last_list: Instant::now(),
            ages: Vec::new(),
            ages_dirty: false,
            dirty: true,
            pending_in: Vec::new(),
            pending_at: Instant::now(),
            theme: theme_night(),
            theme_name: "night",
            sidebar_width: SIDEBAR_DEFAULT,
            sidebar_collapsed: size.cols < 80,
            dragging_sidebar: false,
            dragging_split: false,
            menu: None,
            menu_idx: 0,
            state_warning: None,
            resume_queue: VecDeque::new(),
            icons_nerd: false,
            confirm_stop: true,
            settings_idx: 0,
            help_scroll: 0,
            shell: String::new(),
            resume_mode: "ask".into(),
            paste: None,
        };
        ui.load_prefs();
        // Choose the saved layout before refresh opens any watches. Otherwise
        // the first session gets a transient watch and a second resize.
        ui.load_layout()?;
        ui.refresh_sessions()?;
        ui.offer_resume();
        ui.last_list = Instant::now();
        Ok(ui)
    }

    fn shutdown(&mut self) {
        let _ = self.save_layout();
        let mut out = io::stdout();
        let _ = out.write_all(
            b"\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?2004l\x1b[?25h\x1b[?1049l",
        );
        let _ = out.flush();
        self.raw.restore();
    }

    fn event_loop(&mut self) -> io::Result<i32> {
        let stdin = io::stdin().as_raw_fd();
        let mut pending_list = None;
        loop {
            if WINCH.swap(false, Ordering::SeqCst) {
                self.on_resize()?;
            }
            // Keep at most one background list in flight. A synchronous UI
            // command on this connection consumes any older list reply while
            // waiting for its own ID, so it supersedes the pending refresh.
            if self.last_list.elapsed() > Duration::from_millis(500)
                && pending_list != Some(self.control.last_request_id())
            {
                pending_list = Some(self.control.send_request(proto::req(0, "list"))?);
                self.last_list = Instant::now();
            }
            if self.dirty || self.ages_dirty || self.panes.iter().any(|p| p.previous.is_some()) {
                // Dialogs may overlap both the sidebar and terminal rows.
                if self.dirty
                    || self.mode != Mode::Live
                    || self.menu.is_some()
                    || self.prompt.is_some()
                {
                    self.draw()?;
                } else {
                    let mut out = b"\x1b[?25l".to_vec();
                    if self.ages_dirty {
                        self.draw_sidebar(&mut out, self.rows.max(8));
                    }
                    for pane in &self.panes {
                        if pane.previous.is_some() {
                            self.paint_screen(
                                &mut out,
                                pane.rect,
                                pane.screen.as_ref(),
                                pane.previous.as_ref(),
                            );
                        }
                    }
                    out.extend_from_slice(b"\x1b[0m");
                    self.draw_cursor(&mut out);
                    let mut stdout = io::stdout();
                    stdout.write_all(&out)?;
                    stdout.flush()?;
                }
                self.dirty = false;
                self.ages_dirty = false;
                for pane in &mut self.panes {
                    pane.previous = None;
                }
            }

            let mut fds = vec![
                libc::pollfd {
                    fd: stdin,
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: self.control.fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
            ];
            for pane in &self.panes {
                fds.push(libc::pollfd {
                    fd: pane.watch.as_ref().map(|c| c.fd()).unwrap_or(-1),
                    events: libc::POLLIN,
                    revents: 0,
                });
            }
            let pending_for = (!self.pending_in.is_empty()).then(|| self.pending_at.elapsed());
            let timeout = input_poll_ms(pending_for);
            let rc = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout) };
            if rc < 0 {
                let err = sys::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(err);
            }
            // A closed control socket stays readable even with no panes.
            if fds[1].revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "daemon disconnected",
                ));
            }
            if fds[1].revents & libc::POLLIN != 0 {
                read_available_conn(&mut self.control)?;
                while let Some(frame) =
                    proto::pop_frame(&mut self.control.inbuf).map_err(io::Error::other)?
                {
                    if frame.kind != proto::KIND_RESP {
                        continue;
                    }
                    let resp = frame.parse_json().map_err(io::Error::other)?;
                    if pending_list.is_some()
                        && resp.get("id").and_then(Value::as_i64) == pending_list
                    {
                        pending_list = None;
                        self.apply_sessions(&resp)?;
                    }
                }
            }
            if fds[0].revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
                return Ok(0);
            }
            // An expired Escape is a key of its own, even if a second key
            // became readable while we were drawing or handling the list.
            if !self.pending_in.is_empty() && self.pending_at.elapsed() >= INPUT_WAIT {
                let pending = std::mem::take(&mut self.pending_in);
                if self.dispatch_bytes(&pending, true)? {
                    return Ok(0);
                }
            }
            if fds[0].revents & libc::POLLIN != 0 {
                let mut buf = [0u8; 256];
                let n =
                    unsafe { libc::read(stdin, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
                if n < 0 {
                    let err = sys::last_os_error();
                    if err.kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    return Err(err);
                }
                if n == 0 || self.handle_input(&buf[..n as usize])? {
                    return Ok(0);
                }
            }
            if self.message == "detach" {
                let _ = self.save_layout();
                return Ok(0);
            }
            for i in 0..self.panes.len() {
                let slot = i + 2;
                if slot < fds.len()
                    && fds[slot].fd >= 0
                    && fds[slot].revents & (libc::POLLIN | libc::POLLHUP) != 0
                {
                    self.read_pane(i)?;
                }
            }
        }
    }

    fn handle_input(&mut self, data: &[u8]) -> io::Result<bool> {
        self.pending_in.extend_from_slice(data);
        self.pending_at = Instant::now();
        let pending = std::mem::take(&mut self.pending_in);
        self.dispatch_bytes(&pending, false)
    }

    fn dispatch_bytes(&mut self, data: &[u8], flush: bool) -> io::Result<bool> {
        let mut i = 0;
        while i < data.len() {
            if self.paste.is_some() || data[i..].starts_with(b"\x1b[200~") {
                let before = self.pending_in.len();
                if !self.collect_paste(&data[i..], flush)? {
                    return Ok(false);
                }
                if self.pending_in.len() > before {
                    let tail = self.pending_in.split_off(before);
                    if self.dispatch_bytes(&tail, flush)? {
                        return Ok(true);
                    }
                }
                return Ok(false);
            }
            match take_token(&data[i..], flush) {
                Token::NeedMore => {
                    self.pending_in.extend_from_slice(&data[i..]);
                    self.pending_at = Instant::now();
                    return Ok(false);
                }
                Token::Ready(len) => {
                    if self.dispatch_token(&data[i..i + len])? {
                        return Ok(true);
                    }
                    i += len;
                }
            }
        }
        Ok(false)
    }

    fn dispatch_token(&mut self, data: &[u8]) -> io::Result<bool> {
        if data.starts_with(b"\x1b[<") {
            self.handle_mouse(data)?;
            return Ok(false);
        }
        if self.menu.is_some() {
            self.handle_menu_key(data)?;
            return Ok(false);
        }
        match self.mode {
            Mode::Live => self.handle_live(data),
            Mode::Prefix => {
                self.handle_prefix(data)?;
                Ok(false)
            }
            Mode::Help => {
                if data == b"\x1b[B" || data == b"j" {
                    self.help_scroll = self.help_scroll.saturating_add(1);
                } else if data == b"\x1b[A" || data == b"k" {
                    self.help_scroll = self.help_scroll.saturating_sub(1);
                } else {
                    self.mode = Mode::Live;
                    self.help_scroll = 0;
                }
                self.dirty = true;
                Ok(false)
            }
            Mode::Palette => {
                self.handle_palette(data)?;
                Ok(false)
            }
            Mode::Prompt => {
                self.handle_prompt(data)?;
                Ok(false)
            }
            Mode::Scroll => {
                self.handle_scroll(data)?;
                Ok(false)
            }
            Mode::ConfirmStop => {
                if data == b"y" || data == b"Y" {
                    self.stop_selected()?;
                }
                self.mode = Mode::Live;
                self.dirty = true;
                Ok(false)
            }
            Mode::ConfirmResume => {
                match data {
                    b"y" | b"Y" => self.resume_next()?,
                    b"n" | b"N" => {
                        self.resume_queue.pop_front();
                    }
                    b"\x1b" => self.resume_queue.clear(),
                    _ => return Ok(false),
                }
                if self.resume_queue.is_empty() {
                    self.mode = Mode::Live;
                }
                self.dirty = true;
                Ok(false)
            }
            Mode::Settings => {
                self.handle_settings(data)?;
                Ok(false)
            }
        }
    }

    fn handle_live(&mut self, data: &[u8]) -> io::Result<bool> {
        if data == [PREFIX] {
            self.mode = Mode::Prefix;
            self.dirty = true;
            return Ok(false);
        }
        let focus = self.focus_index();
        if let Some(pane) = self.panes.get_mut(focus) {
            if let Some(watch) = pane.watch.as_mut() {
                let payload = translate_keys(
                    data,
                    pane.screen.as_ref().map(|s| s.app_cursor).unwrap_or(false),
                );
                watch.send_frame(&Frame {
                    kind: proto::KIND_PTY_IN,
                    payload,
                })?;
            }
        }
        Ok(false)
    }

    fn handle_prefix(&mut self, data: &[u8]) -> io::Result<()> {
        self.mode = Mode::Live;
        self.message.clear();
        if data == [PREFIX] {
            let focus = self.focus_index();
            if let Some(pane) = self.panes.get_mut(focus) {
                if let Some(watch) = pane.watch.as_mut() {
                    watch.send_frame(&Frame {
                        kind: proto::KIND_PTY_IN,
                        payload: vec![PREFIX],
                    })?;
                }
            }
            self.dirty = true;
            return Ok(());
        }
        match data {
            b"n" => self.begin_new_session(false),
            b"p" => self.begin_new_session(true),
            b"j" | b"\x1b[B" => self.move_sel(1)?,
            b"k" | b"\x1b[A" => self.move_sel(-1)?,
            b"r" => self.begin_prompt(PromptKind::Rename, "rename to", ""),
            b"x" => self.ask_stop(),
            b"[" => self.enter_scroll()?,
            b"d" | b"q" => self.message = "detach".into(),
            b"?" => self.mode = Mode::Help,
            b"a" => self.jump_attention()?,
            b"b" => {
                self.sidebar_collapsed = !self.sidebar_collapsed;
                self.layout.collapsed = self.sidebar_collapsed;
                self.on_resize()?;
                self.save_layout()?;
            }
            b"t" => self.toggle_theme(),
            b"<" | b"," => self.nudge_sidebar(-2),
            b">" | b"." => self.nudge_sidebar(2),
            b"c" => self.new_tab()?,
            b"%" => self.split_focused(SplitDir::Row)?,
            b"\"" => self.split_focused(SplitDir::Col)?,
            b"o" | b"\t" => self.focus_next()?,
            b"w" => self.close_pane()?,
            b"X" => self.close_exited()?,
            b"{" => self.nudge_split(-5)?,
            b"}" => self.nudge_split(5)?,
            b":" => {
                self.mode = Mode::Palette;
                self.palette.clear();
                self.palette_idx = 0;
            }
            _ => {}
        }
        self.dirty = true;
        Ok(())
    }

    fn handle_palette(&mut self, data: &[u8]) -> io::Result<()> {
        match data {
            b"\x1b" => self.mode = Mode::Live,
            b"\r" | b"\n" => {
                let cmds = palette_commands();
                let filtered = filter_palette(&cmds, &self.palette);
                if let Some(cmd) = filtered.get(self.palette_idx) {
                    let key = cmd.0;
                    self.mode = Mode::Live;
                    if key == b',' {
                        self.mode = Mode::Settings;
                    } else {
                        self.handle_prefix(&[key])?;
                        if key == b'd' {
                            self.message = "detach".into();
                        }
                    }
                    return Ok(());
                }
                self.mode = Mode::Live;
            }
            b"\x7f" | b"\x08" => {
                self.palette.pop();
                self.palette_idx = 0;
            }
            [c] if c.is_ascii_graphic() || *c == b' ' => {
                self.palette.push(*c as char);
                self.palette_idx = 0;
            }
            b"\x1b[A" => self.palette_idx = self.palette_idx.saturating_sub(1),
            b"\x1b[B" => self.palette_idx = self.palette_idx.saturating_add(1),
            _ => {}
        }
        self.dirty = true;
        Ok(())
    }

    fn handle_prompt(&mut self, data: &[u8]) -> io::Result<()> {
        let Some(prompt) = self.prompt.as_mut() else {
            self.mode = Mode::Live;
            return Ok(());
        };
        match data {
            b"\x1b" => {
                self.prompt = None;
                self.mode = Mode::Live;
            }
            b"\r" | b"\n" => {
                let kind = prompt.kind;
                let value = prompt.value.clone();
                self.prompt = None;
                self.finish_prompt(kind, value)?;
            }
            b"\x7f" | b"\x08" => {
                prompt.replace = false;
                prompt.value.pop();
            }
            _ => {
                if let Ok(text) = std::str::from_utf8(data) {
                    if prompt.replace {
                        prompt.value.clear();
                        prompt.replace = false;
                    }
                    for ch in text.chars() {
                        if !ch.is_control() {
                            prompt.value.push(ch);
                        }
                    }
                }
            }
        }
        self.dirty = true;
        Ok(())
    }

    fn handle_scroll(&mut self, data: &[u8]) -> io::Result<()> {
        match data {
            b"\x1b" | b"q" | [PREFIX] => {
                self.mode = Mode::Live;
                let focus = self.focus_index();
                if let Some(pane) = self.panes.get_mut(focus) {
                    pane.history = None;
                }
            }
            b"j" | b"\x1b[B" => {
                self.scroll_offset = self.scroll_offset.saturating_sub(1);
                self.load_history()?;
            }
            b"k" | b"\x1b[A" => {
                self.scroll_offset = self.scroll_offset.saturating_add(1);
                self.load_history()?;
            }
            b" " | b"\x1b[6~" => {
                self.scroll_offset = self
                    .scroll_offset
                    .saturating_sub(self.focused_inner().3 as usize);
                self.load_history()?;
            }
            b"\x1b[5~" => {
                self.scroll_offset = self
                    .scroll_offset
                    .saturating_add(self.focused_inner().3 as usize);
                self.load_history()?;
            }
            _ => {}
        }
        self.dirty = true;
        Ok(())
    }

    fn handle_settings(&mut self, data: &[u8]) -> io::Result<()> {
        match data {
            b"\x1b" | b"\r" | b"\n" => self.mode = Mode::Live,
            b"\x1b[A" | b"k" => self.settings_idx = self.settings_idx.saturating_sub(1),
            b"\x1b[B" | b"j" => self.settings_idx = (self.settings_idx + 1).min(2),
            b" " => match self.settings_idx {
                0 => self.toggle_theme(),
                1 => {
                    self.icons_nerd = !self.icons_nerd;
                    self.save_prefs();
                }
                _ => {
                    self.confirm_stop = !self.confirm_stop;
                    self.save_prefs();
                }
            },
            _ => {}
        }
        self.dirty = true;
        Ok(())
    }

    fn handle_mouse(&mut self, data: &[u8]) -> io::Result<()> {
        let text = String::from_utf8_lossy(data);
        let released = text.ends_with('m');
        let body = text
            .trim_start_matches("\x1b[<")
            .trim_end_matches(['M', 'm']);
        let parts: Vec<i32> = body.split(';').filter_map(|p| p.parse().ok()).collect();
        if parts.len() != 3 {
            return Ok(());
        }
        let (btn, x, y) = (parts[0], parts[1], parts[2]);
        if released {
            let dragging = self.dragging_sidebar || self.dragging_split;
            self.dragging_sidebar = false;
            self.dragging_split = false;
            if !dragging {
                self.forward_mouse(btn, x, y, true)?;
            }
            return Ok(());
        }
        if self.dragging_sidebar || (btn == 32 && self.on_sidebar_edge(x)) {
            self.dragging_sidebar = true;
            let width = x.clamp(18, 42) as u16;
            if width != self.sidebar_width {
                self.sidebar_width = width;
                self.sidebar_collapsed = false;
                self.layout.sidebar = width;
                self.layout.collapsed = false;
                self.on_resize()?;
                self.save_layout()?;
                self.save_prefs();
            }
            return Ok(());
        }
        if self.dragging_split || btn == 32 {
            if let Some(dir) = self.split_hit(x, y) {
                self.dragging_split = true;
                self.drag_split(dir, x, y)?;
                return Ok(());
            }
        }
        if (btn == 64 || btn == 65) && self.forward_mouse(btn, x, y, false)? {
            return Ok(());
        }
        if btn == 64 {
            self.mode = Mode::Scroll;
            self.scroll_offset = self.scroll_offset.saturating_add(3);
            self.load_history()?;
            self.dirty = true;
            return Ok(());
        }
        if btn == 65 {
            if self.mode == Mode::Scroll {
                self.scroll_offset = self.scroll_offset.saturating_sub(3);
                if self.scroll_offset == 0 {
                    self.mode = Mode::Live;
                    let focus = self.focus_index();
                    if let Some(pane) = self.panes.get_mut(focus) {
                        pane.history = None;
                    }
                } else {
                    self.load_history()?;
                }
                self.dirty = true;
            }
            return Ok(());
        }
        if self.menu.is_some() {
            if btn == 0 {
                self.activate_menu(y)?;
            }
            self.menu = None;
            self.dirty = true;
            return Ok(());
        }
        if y == 1 && btn == 0 {
            self.click_tabs(x)?;
            return Ok(());
        }
        if (btn == 0 || btn == 2) && self.in_sidebar(x) {
            self.click_sidebar(y, btn == 2)?;
            return Ok(());
        }
        if btn == 0 || btn == 2 {
            if let Some(idx) = self.pane_at(x, y) {
                self.set_focus(idx)?;
                if btn == 2 {
                    self.menu = Some((x as u16, y as u16));
                    self.menu_idx = 0;
                } else if self.forward_mouse(btn, x, y, false)? {
                    return Ok(());
                }
                self.dirty = true;
            }
        } else if self.forward_mouse(btn, x, y, false)? {
            return Ok(());
        }
        Ok(())
    }

    fn forward_mouse(&mut self, btn: i32, x: i32, y: i32, released: bool) -> io::Result<bool> {
        if self.mode != Mode::Live && self.mode != Mode::Scroll {
            return Ok(false);
        }
        let Some(idx) = self.pane_at(x, y) else {
            return Ok(false);
        };
        let mode = self.panes[idx]
            .screen
            .as_ref()
            .map(|s| s.mouse_mode)
            .unwrap_or(0);
        if mode == 0 {
            return Ok(false);
        }
        if idx != self.focus_index() {
            self.set_focus(idx)?;
        }
        let rect = self.panes[idx].rect;
        let (ix, iy, rows, cols) = inner_of(rect);
        let local_x = x - ix as i32 + 1;
        let local_y = y - iy as i32 + 1;
        if local_x < 1 || local_y < 1 || local_x > cols as i32 || local_y > rows as i32 {
            return Ok(false);
        }
        let end = if released { 'm' } else { 'M' };
        let seq = format!("\x1b[<{btn};{local_x};{local_y}{end}");
        if let Some(watch) = self.panes[idx].watch.as_mut() {
            watch.send_frame(&Frame {
                kind: proto::KIND_PTY_IN,
                payload: seq.into_bytes(),
            })?;
        }
        Ok(true)
    }

    fn collect_paste(&mut self, data: &[u8], flush: bool) -> io::Result<bool> {
        let mut buf = self.paste.take().unwrap_or_default();
        let mut rest = data;
        if buf.is_empty() {
            if let Some(stripped) = rest.strip_prefix(b"\x1b[200~") {
                rest = stripped;
            }
        }
        buf.extend_from_slice(rest);
        if let Some(at) = find_bytes(&buf, b"\x1b[201~") {
            let body = buf[..at].to_vec();
            let tail = buf[at + 6..].to_vec();
            self.deliver_paste(&body)?;
            if !tail.is_empty() {
                self.pending_in.extend_from_slice(&tail);
                self.pending_at = Instant::now();
            }
            return Ok(true);
        }
        if flush && buf.len() > 64 * 1024 {
            self.deliver_paste(&buf)?;
            return Ok(true);
        }
        self.paste = Some(buf);
        Ok(false)
    }

    fn deliver_paste(&mut self, body: &[u8]) -> io::Result<()> {
        let focus = self.focus_index();
        let bracketed = self
            .panes
            .get(focus)
            .and_then(|p| p.screen.as_ref())
            .map(|s| s.bracketed_paste)
            .unwrap_or(false);
        let mut payload = Vec::new();
        if bracketed {
            payload.extend_from_slice(b"\x1b[200~");
            payload.extend_from_slice(body);
            payload.extend_from_slice(b"\x1b[201~");
        } else {
            payload.extend_from_slice(body);
        }
        if let Some(pane) = self.panes.get_mut(focus) {
            if let Some(watch) = pane.watch.as_mut() {
                watch.send_frame(&Frame {
                    kind: proto::KIND_PTY_IN,
                    payload,
                })?;
            }
        }
        Ok(())
    }

    fn click_tabs(&mut self, x: i32) -> io::Result<()> {
        let (spans, plus) = self.tab_spans();
        for (i, (start, end)) in spans.iter().enumerate() {
            if x >= *start as i32 && x < *end as i32 {
                self.layout.active = i;
                self.mode = Mode::Live;
                self.sync_panes()?;
                self.save_layout()?;
                self.dirty = true;
                return Ok(());
            }
        }
        if x >= plus as i32 && x < plus as i32 + 3 {
            self.new_tab()?;
        }
        Ok(())
    }

    fn click_sidebar(&mut self, y: i32, menu: bool) -> io::Result<()> {
        let rows = self.sidebar_rows();
        let top = 3;
        let idx = y - top;
        if idx < 0 {
            return Ok(());
        }
        match rows.get(idx as usize) {
            Some(SideRow::Session(session)) => {
                self.selected = *session;
                self.show_selected()?;
                if menu {
                    self.menu = Some((4, y as u16));
                    self.menu_idx = 0;
                }
                self.dirty = true;
            }
            Some(SideRow::New) => self.begin_new_session(false),
            _ => {}
        }
        Ok(())
    }

    fn handle_menu_key(&mut self, data: &[u8]) -> io::Result<()> {
        let count = self.menu_items().len();
        match data {
            b"\x1b" => self.menu = None,
            b"\x1b[A" | b"k" => self.menu_idx = self.menu_idx.saturating_sub(1),
            b"\x1b[B" | b"j" => {
                if count > 0 {
                    self.menu_idx = (self.menu_idx + 1).min(count - 1);
                }
            }
            b"\r" | b"\n" => {
                self.run_menu_item(self.menu_idx)?;
                self.menu = None;
            }
            _ => self.menu = None,
        }
        self.dirty = true;
        Ok(())
    }

    fn activate_menu(&mut self, y: i32) -> io::Result<()> {
        let Some((mx, my)) = self.menu else {
            return Ok(());
        };
        let (_, top) = self.menu_origin(mx, my);
        let row = y - top as i32 - 2;
        if row < 0 {
            return Ok(());
        }
        self.run_menu_item(row as usize)
    }

    fn run_menu_item(&mut self, row: usize) -> io::Result<()> {
        let items = self.menu_items();
        match items.get(row).map(|s| s.as_str()) {
            Some("rename") => self.begin_prompt(PromptKind::Rename, "rename to", ""),
            Some("stop") => self.ask_stop(),
            Some("close") => self.close_exited()?,
            Some("next attention") => self.jump_attention()?,
            Some("split right") => self.split_focused(SplitDir::Row)?,
            Some("split down") => self.split_focused(SplitDir::Col)?,
            Some("close pane") => self.close_pane()?,
            _ => {}
        }
        Ok(())
    }

    fn menu_items(&self) -> Vec<String> {
        let mut items = vec![
            "rename".into(),
            "stop".into(),
            "next attention".into(),
            "split right".into(),
            "split down".into(),
            "close pane".into(),
        ];
        if self
            .sessions
            .get(self.selected)
            .map(|s| s.state == "exited")
            .unwrap_or(false)
        {
            items.insert(2, "close".into());
        }
        items
    }

    fn ask_stop(&mut self) {
        if self.confirm_stop {
            self.mode = Mode::ConfirmStop;
        } else {
            let _ = self.stop_selected();
        }
    }

    fn begin_new_session(&mut self, private: bool) {
        self.pending_private = private;
        let name = self.suggest_name();
        let label = if private {
            "new private session name"
        } else {
            "new session name"
        };
        self.begin_prompt(PromptKind::NewName, label, &name);
        if let Some(prompt) = self.prompt.as_mut() {
            prompt.replace = true;
        }
    }

    fn suggest_name(&self) -> String {
        for i in 1..100 {
            let name = format!("session-{i}");
            if !self.sessions.iter().any(|s| s.name == name) {
                return name;
            }
        }
        "session".into()
    }

    fn begin_prompt(&mut self, kind: PromptKind, label: &str, value: &str) {
        self.mode = Mode::Prompt;
        self.prompt = Some(Prompt {
            label: label.into(),
            value: value.into(),
            kind,
            replace: false,
        });
    }

    fn finish_prompt(&mut self, kind: PromptKind, value: String) -> io::Result<()> {
        match kind {
            PromptKind::NewName => {
                self.pending_name = if value.trim().is_empty() {
                    self.suggest_name()
                } else {
                    value
                };
                self.begin_prompt(PromptKind::NewCmd, "command (empty for shell)", "");
            }
            PromptKind::NewCmd => {
                self.create_session(&value)?;
                self.mode = Mode::Live;
            }
            PromptKind::Rename => {
                self.rename_selected(&value)?;
                self.mode = Mode::Live;
            }
        }
        Ok(())
    }

    fn start_shell(&mut self) -> io::Result<Option<String>> {
        let name = self.suggest_name();
        let shell = if self.shell.is_empty() {
            std::env::var("SHELL").unwrap_or_else(|_| "sh".into())
        } else {
            self.shell.clone()
        };
        let mut req = proto::req(0, "start");
        req.set("name", crate::json::s(&name));
        req.set("cmd", Value::Array(vec![crate::json::s(&shell)]));
        if let Ok(cwd) = std::env::current_dir() {
            req.set("cwd", crate::json::s(&cwd.display().to_string()));
        }
        let (_, _, rows, cols) = self.focused_inner();
        req.set("rows", crate::json::n(rows as i64));
        req.set("cols", crate::json::n(cols as i64));
        let resp = self.control.request(req)?;
        if let Err(e) = client::expect_ok(&resp) {
            self.message = e;
            return Ok(None);
        }
        self.refresh_sessions()?;
        Ok(Some(name))
    }

    fn create_session(&mut self, cmd: &str) -> io::Result<()> {
        let shell = if self.shell.is_empty() {
            std::env::var("SHELL").unwrap_or_else(|_| "sh".into())
        } else {
            self.shell.clone()
        };
        let command = cmd.trim();
        let parts: Vec<Value> = if command.is_empty() {
            vec![crate::json::s(&shell)]
        } else if command.chars().any(char::is_whitespace) {
            vec![
                crate::json::s("sh"),
                crate::json::s("-c"),
                crate::json::s(command),
            ]
        } else {
            vec![crate::json::s(command)]
        };
        let mut req = proto::req(0, "start");
        if !self.pending_name.trim().is_empty() {
            req.set("name", crate::json::s(self.pending_name.trim()));
        }
        req.set("cmd", Value::Array(parts));
        req.set("private", crate::json::b(self.pending_private));
        if let Ok(cwd) = std::env::current_dir() {
            req.set("cwd", crate::json::s(&cwd.display().to_string()));
        }
        let (_, _, rows, cols) = self.focused_inner();
        req.set("rows", crate::json::n(rows as i64));
        req.set("cols", crate::json::n(cols as i64));
        let resp = self.control.request(req)?;
        if let Err(e) = client::expect_ok(&resp) {
            self.message = e;
        } else if let Some(name) = resp
            .get("session")
            .and_then(|s| s.get("name"))
            .and_then(Value::as_str)
        {
            self.refresh_sessions()?;
            if let Some(idx) = self.sessions.iter().position(|s| s.name == name) {
                self.selected = idx;
            }
            self.assign_focused(name)?;
        }
        self.pending_name.clear();
        Ok(())
    }

    fn rename_selected(&mut self, new_name: &str) -> io::Result<()> {
        let Some(session) = self.sessions.get(self.selected) else {
            return Ok(());
        };
        let old = session.name.clone();
        let mut req = proto::req(0, "rename");
        req.set("name", crate::json::s(&old));
        req.set("new_name", crate::json::s(new_name.trim()));
        let resp = self.control.request(req)?;
        if let Err(e) = client::expect_ok(&resp) {
            self.message = e;
        } else {
            for tab in &mut self.layout.tabs {
                tab.root.rename(&old, new_name.trim());
            }
            self.refresh_sessions()?;
            self.sync_panes()?;
            self.save_layout()?;
        }
        Ok(())
    }

    fn stop_selected(&mut self) -> io::Result<()> {
        let Some(session) = self.sessions.get(self.selected) else {
            return Ok(());
        };
        let mut req = proto::req(0, "stop");
        req.set("name", crate::json::s(&session.name));
        let resp = self.control.request(req)?;
        if let Err(e) = client::expect_ok(&resp) {
            self.message = e;
        }
        self.refresh_sessions()?;
        Ok(())
    }

    fn close_exited(&mut self) -> io::Result<()> {
        let Some(session) = self.sessions.get(self.selected) else {
            return Ok(());
        };
        if session.state != "exited" {
            self.message = "stop the session before closing it".into();
            return Ok(());
        }
        let name = session.name.clone();
        let mut req = proto::req(0, "close");
        req.set("name", crate::json::s(&name));
        let resp = self.control.request(req)?;
        if let Err(e) = client::expect_ok(&resp) {
            self.message = e;
            return Ok(());
        }
        self.refresh_sessions()?;
        self.ensure_layout();
        self.sync_panes()?;
        self.save_layout()?;
        Ok(())
    }

    fn move_sel(&mut self, delta: isize) -> io::Result<()> {
        let order = self.visible_order();
        if order.is_empty() {
            return Ok(());
        }
        let pos = order.iter().position(|&i| i == self.selected).unwrap_or(0) as isize;
        let next = (pos + delta).rem_euclid(order.len() as isize) as usize;
        self.selected = order[next];
        self.show_selected()
    }

    fn show_selected(&mut self) -> io::Result<()> {
        let Some(name) = self.sessions.get(self.selected).map(|s| s.name.clone()) else {
            return Ok(());
        };
        if let Some(idx) = self.panes.iter().position(|p| p.session == name) {
            self.set_focus(idx)?;
            return Ok(());
        }
        self.assign_focused(&name)
    }

    fn assign_focused(&mut self, name: &str) -> io::Result<()> {
        self.ensure_layout();
        if self.layout.tabs.is_empty() {
            return Ok(());
        }
        let focus = self.layout.tabs[self.layout.active].focus;
        let leaves = self.layout.tabs[self.layout.active].root.leaves();
        if let Some(existing) = leaves.iter().position(|session| session == name) {
            return self.set_focus(existing);
        }
        if let Some(old) = leaves.get(focus) {
            self.layout.tabs[self.layout.active].root.rename(old, name);
        }
        if self.layout.tabs[self.layout.active].root.leaves().len() == 1 {
            self.layout.tabs[self.layout.active].title = name.to_string();
        }
        self.sync_panes()?;
        self.save_layout()?;
        Ok(())
    }

    fn jump_attention(&mut self) -> io::Result<()> {
        let order = self.visible_order();
        if order.is_empty() {
            return Ok(());
        }
        let start = order.iter().position(|&i| i == self.selected).unwrap_or(0);
        for step in 1..=order.len() {
            let idx = order[(start + step) % order.len()];
            let s = &self.sessions[idx];
            if s.status == "waiting" || s.unread {
                self.selected = idx;
                return self.show_selected();
            }
        }
        self.message = "no session needs attention".into();
        self.dirty = true;
        Ok(())
    }

    fn new_tab(&mut self) -> io::Result<()> {
        if self.layout.tabs.len() >= MAX_TABS {
            self.message = "tab limit reached".into();
            return Ok(());
        }
        let name = self
            .sessions
            .get(self.selected)
            .map(|s| s.name.clone())
            .or_else(|| self.sessions.first().map(|s| s.name.clone()))
            .unwrap_or_default();
        if name.is_empty() {
            self.begin_new_session(false);
            return Ok(());
        }
        self.layout.tabs.push(Tab {
            title: name.clone(),
            focus: 0,
            root: Node::Leaf { session: name },
        });
        self.layout.active = self.layout.tabs.len() - 1;
        self.sync_panes()?;
        self.save_layout()?;
        Ok(())
    }

    fn split_focused(&mut self, dir: SplitDir) -> io::Result<()> {
        self.ensure_layout();
        if self.layout.tabs.is_empty() {
            self.begin_new_session(false);
            return Ok(());
        }
        let tab = &self.layout.tabs[self.layout.active];
        if tab.root.leaves().len() >= MAX_PANES {
            self.message = "pane limit reached".into();
            return Ok(());
        }
        let focus = tab.focus;
        let other = self
            .sessions
            .iter()
            .map(|s| s.name.clone())
            .find(|name| !tab.root.leaves().iter().any(|s| s == name));
        let other = match other {
            Some(name) => name,
            None => match self.start_shell()? {
                Some(name) => name,
                None => return Ok(()),
            },
        };
        split_leaf(
            &mut self.layout.tabs[self.layout.active].root,
            focus,
            dir,
            &other,
        );
        self.layout.tabs[self.layout.active].focus = focus + 1;
        self.sync_panes()?;
        self.save_layout()?;
        Ok(())
    }

    fn focus_next(&mut self) -> io::Result<()> {
        if self.layout.tabs.is_empty() {
            return Ok(());
        }
        let n = self.layout.tabs[self.layout.active].root.leaves().len();
        if n == 0 {
            return Ok(());
        }
        let next = (self.layout.tabs[self.layout.active].focus + 1) % n;
        self.set_focus(next)
    }

    fn set_focus(&mut self, idx: usize) -> io::Result<()> {
        if self.layout.tabs.is_empty() {
            return Ok(());
        }
        self.layout.tabs[self.layout.active].focus = idx;
        if let Some(pane) = self.panes.get(idx) {
            if let Some(sel) = self.sessions.iter().position(|s| s.name == pane.session) {
                self.selected = sel;
            }
            if self.layout.tabs[self.layout.active].root.leaves().len() == 1 {
                self.layout.tabs[self.layout.active].title = pane.session.clone();
            }
        }
        self.mark_seen();
        self.save_layout()?;
        self.dirty = true;
        Ok(())
    }

    fn close_pane(&mut self) -> io::Result<()> {
        if self.layout.tabs.is_empty() {
            return Ok(());
        }
        let leaves = self.layout.tabs[self.layout.active].root.leaves();
        if leaves.len() <= 1 {
            if self.layout.tabs.len() > 1 {
                self.layout.tabs.remove(self.layout.active);
                if self.layout.active >= self.layout.tabs.len() {
                    self.layout.active = self.layout.tabs.len() - 1;
                }
            }
        } else {
            let focus = self.layout.tabs[self.layout.active].focus;
            if let Some(name) = leaves.get(focus).cloned() {
                let _ = self.layout.tabs[self.layout.active].root.prune(&name);
            }
            let n = self.layout.tabs[self.layout.active].root.leaves().len();
            if self.layout.tabs[self.layout.active].focus >= n {
                self.layout.tabs[self.layout.active].focus = n.saturating_sub(1);
            }
        }
        self.ensure_layout();
        self.sync_panes()?;
        self.save_layout()?;
        Ok(())
    }

    fn nudge_split(&mut self, delta: i16) -> io::Result<()> {
        if self.layout.tabs.is_empty() {
            return Ok(());
        }
        let focus = self.layout.tabs[self.layout.active].focus;
        nudge_ratio(&mut self.layout.tabs[self.layout.active].root, focus, delta);
        self.place_panes();
        self.resize_panes()?;
        self.save_layout()?;
        self.dirty = true;
        Ok(())
    }

    fn nudge_sidebar(&mut self, delta: i16) {
        let next = (self.sidebar_width as i16 + delta).clamp(18, 42) as u16;
        self.sidebar_width = next;
        self.sidebar_collapsed = false;
        self.layout.sidebar = next;
        self.layout.collapsed = false;
        let _ = self.on_resize();
        let _ = self.save_layout();
        self.dirty = true;
    }

    fn toggle_theme(&mut self) {
        if self.theme_name == "night" {
            self.theme = theme_day();
            self.theme_name = "day";
        } else {
            self.theme = theme_night();
            self.theme_name = "night";
        }
        self.save_prefs();
        self.dirty = true;
    }

    fn load_prefs(&mut self) {
        let cfg = Config::load(&self.home);
        if cfg.theme == "day" {
            self.theme = theme_day();
            self.theme_name = "day";
        }
        self.icons_nerd = cfg.icons == "nerd";
        self.confirm_stop = cfg.confirm_stop;
        self.sidebar_width = cfg.sidebar;
        self.layout.sidebar = cfg.sidebar;
        self.shell = cfg.shell;
        self.resume_mode = cfg.resume;
    }

    fn save_prefs(&mut self) {
        let cfg = Config {
            theme: self.theme_name.to_string(),
            icons: if self.icons_nerd { "nerd" } else { "unicode" }.into(),
            confirm_stop: self.confirm_stop,
            sidebar: self.sidebar_width,
            shell: self.shell.clone(),
            resume: self.resume_mode.clone(),
            save_screen: Config::load(&self.home).save_screen,
        };
        if let Err(e) = cfg.save(&self.home) {
            self.message = format!("settings not saved: {e}");
        }
    }

    fn offer_resume(&mut self) {
        if self.resume_mode == "no" {
            return;
        }
        for s in &self.sessions {
            if let Some(agent) = &s.agent {
                if s.restored && s.state == "exited" {
                    self.resume_queue.push_back((s.name.clone(), agent.clone()));
                }
            }
        }
        if !self.resume_queue.is_empty() {
            self.mode = Mode::ConfirmResume;
        }
    }

    fn resume_next(&mut self) -> io::Result<()> {
        let Some((name, _)) = self.resume_queue.pop_front() else {
            return Ok(());
        };
        let mut req = proto::req(0, "resume");
        req.set("name", crate::json::s(&name));
        let resp = self.control.request(req)?;
        if let Err(e) = client::expect_ok(&resp) {
            self.message = format!("{name}: {e}");
            return Ok(());
        }
        // The old watch belonged to the exited placeholder, not the new PTY.
        self.panes.retain(|pane| pane.session != name);
        self.refresh_sessions()
    }

    fn load_layout(&mut self) -> io::Result<()> {
        let resp = self.control.request(proto::req(0, "layout_get"))?;
        if let Some(value) = resp.get("layout") {
            if let Some(layout) = Layout::from_value(value) {
                self.layout = layout;
                self.sidebar_width = self.layout.sidebar;
                self.sidebar_collapsed = self.layout.collapsed || self.cols < 80;
            }
        }
        Ok(())
    }

    fn save_layout(&mut self) -> io::Result<()> {
        self.layout.sidebar = self.sidebar_width;
        self.layout.collapsed = self.sidebar_collapsed;
        let mut req = proto::req(0, "layout_set");
        req.set("layout", self.layout.to_value());
        let _ = self.control.request(req)?;
        Ok(())
    }

    fn ensure_layout(&mut self) {
        let alive: Vec<String> = self.sessions.iter().map(|s| s.name.clone()).collect();
        self.layout.tabs.retain_mut(|tab| {
            loop {
                let gone = tab
                    .root
                    .leaves()
                    .into_iter()
                    .find(|name| !alive.iter().any(|session| session == name));
                let Some(name) = gone else {
                    break;
                };
                if !tab.root.prune(&name) {
                    return false;
                }
            }
            let count = tab.root.leaves().len();
            if count == 0 {
                return false;
            }
            if tab.focus >= count {
                tab.focus = count - 1;
            }
            true
        });
        if self.layout.tabs.is_empty() {
            if let Some(session) = self.sessions.first() {
                self.layout = Layout::single(&session.name);
                self.layout.sidebar = self.sidebar_width;
                self.layout.collapsed = self.sidebar_collapsed;
            }
        }
        if !self.layout.tabs.is_empty() && self.layout.active >= self.layout.tabs.len() {
            self.layout.active = self.layout.tabs.len() - 1;
        }
    }

    fn refresh_sessions(&mut self) -> io::Result<()> {
        let resp = self.control.request(proto::req(0, "list"))?;
        self.apply_sessions(&resp)
    }

    fn apply_sessions(&mut self, resp: &Value) -> io::Result<()> {
        client::expect_ok(resp).map_err(io::Error::other)?;
        let mut sessions = Vec::new();
        let mut ages = Vec::new();
        if let Some(items) = resp.get("sessions").and_then(Value::as_array) {
            for item in items {
                let secs = item
                    .get("status_secs")
                    .and_then(Value::as_i64)
                    .unwrap_or(0)
                    .max(0);
                ages.push(format_age(secs as u64));
                sessions.push(SessionItem {
                    private: item
                        .get("private")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    name: item
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("?")
                        .to_string(),
                    status: item
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    state: item
                        .get("state")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    parent: item
                        .get("parent")
                        .and_then(Value::as_str)
                        .map(|s| s.to_string()),
                    unread: item.get("unread").and_then(Value::as_bool).unwrap_or(false),
                    agent: item
                        .get("agent")
                        .and_then(Value::as_str)
                        .map(|s| s.to_string()),
                    restored: item
                        .get("restored")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                });
            }
        }
        let warning = resp
            .get("state_warning")
            .and_then(Value::as_str)
            .map(str::to_owned);
        self.ages_dirty |= self.sidebar_cols() > 0 && self.ages != ages;
        self.ages = ages;
        self.dirty |= sessions != self.sessions || warning != self.state_warning;
        self.state_warning = warning;
        let current = self.sessions.get(self.selected).map(|s| s.name.clone());
        self.sessions = sessions;
        if let Some(name) = current {
            if let Some(idx) = self.sessions.iter().position(|s| s.name == name) {
                self.selected = idx;
            } else if self.selected >= self.sessions.len() {
                self.selected = self.sessions.len().saturating_sub(1);
            }
        }
        self.ensure_layout();
        let wanted = self
            .layout
            .tabs
            .get(self.layout.active)
            .map(|tab| tab.root.leaves())
            .unwrap_or_default();
        let shown: Vec<String> = self.panes.iter().map(|pane| pane.session.clone()).collect();
        if wanted != shown {
            self.sync_panes()?;
        }
        Ok(())
    }

    fn sync_panes(&mut self) -> io::Result<()> {
        self.ensure_layout();
        self.place_panes();
        let wanted: Vec<String> = self
            .layout
            .tabs
            .get(self.layout.active)
            .map(|t| t.root.leaves())
            .unwrap_or_default();
        self.panes
            .retain(|pane| wanted.iter().any(|s| s == &pane.session));
        for name in &wanted {
            if !self.panes.iter().any(|p| p.session == *name) {
                self.panes.push(Pane {
                    session: name.clone(),
                    watch: None,
                    term: None,
                    screen: None,
                    previous: None,
                    history: None,
                    rect: Rect {
                        x: 1,
                        y: 2,
                        w: 10,
                        h: 4,
                    },
                });
            }
        }
        self.panes.sort_by_key(|pane| {
            wanted
                .iter()
                .position(|s| s == &pane.session)
                .unwrap_or(usize::MAX)
        });
        self.place_panes();
        for i in 0..self.panes.len() {
            self.watch_pane(i)?;
        }
        if let Some(pane) = self.panes.get(self.focus_index()) {
            if let Some(idx) = self.sessions.iter().position(|s| s.name == pane.session) {
                self.selected = idx;
            }
        }
        self.mark_seen();
        self.dirty = true;
        Ok(())
    }

    fn watch_pane(&mut self, idx: usize) -> io::Result<()> {
        let Some(pane) = self.panes.get(idx) else {
            return Ok(());
        };
        let name = pane.session.clone();
        let (_, _, rows, cols) = inner_of(pane.rect);
        if pane.watch.is_some() {
            if let Some(watch) = self.panes.get_mut(idx).and_then(|pane| pane.watch.as_mut()) {
                watch.send_frame(&Frame {
                    kind: proto::KIND_RESIZE,
                    payload: proto::resize_payload(rows, cols),
                })?;
            }
            return Ok(());
        }
        let mut conn = Conn::connect(&self.home)?;
        conn.set_timeout(None)?;
        let mut req = proto::req(0, "watch");
        req.set("name", crate::json::s(&name));
        req.set("rows", crate::json::n(rows as i64));
        req.set("cols", crate::json::n(cols as i64));
        let resp = conn.request(req)?;
        if client::expect_ok(&resp).is_err() {
            return Ok(());
        }
        if let Some(pane) = self.panes.get_mut(idx) {
            pane.watch = Some(conn);
        }
        self.read_pane(idx)?;
        Ok(())
    }

    fn read_pane(&mut self, idx: usize) -> io::Result<()> {
        let Some(pane) = self.panes.get_mut(idx) else {
            return Ok(());
        };
        let Some(conn) = pane.watch.as_mut() else {
            return Ok(());
        };
        read_available_conn(conn)?;
        let mut updated = false;
        while let Some(frame) = proto::pop_frame(&mut conn.inbuf).map_err(io::Error::other)? {
            match frame.kind {
                proto::KIND_SCREEN => {
                    let screen = term::decode_screen(&frame.payload).map_err(io::Error::other)?;
                    let term = pane
                        .term
                        .get_or_insert_with(|| term::Term::new(screen.cols, screen.rows, 10, 4096));
                    term.load_screen(&screen);
                    updated = true;
                }
                proto::KIND_PTY_OUT => {
                    if let Some(term) = &mut pane.term {
                        term.feed(&frame.payload);
                        // Only the daemon answers terminal queries.
                        let _ = term.take_replies();
                        updated = true;
                    }
                }
                _ => {}
            }
        }
        if let Some(term) = pane.term.as_ref().filter(|_| updated) {
            // Snapshot once per batch. Compare against the last paint, not
            // against another update received in the same poll cycle.
            let old = pane.screen.replace(term.screen());
            if pane.previous.is_none() {
                pane.previous = old;
            }
            self.dirty |= pane.previous.is_none();
        }
        Ok(())
    }

    fn enter_scroll(&mut self) -> io::Result<()> {
        self.mode = Mode::Scroll;
        self.scroll_offset = 0;
        self.load_history()?;
        Ok(())
    }

    fn load_history(&mut self) -> io::Result<()> {
        let focus = self.focus_index();
        let Some(pane) = self.panes.get(focus) else {
            return Ok(());
        };
        let name = pane.session.clone();
        let count = self.focused_inner().2;
        let mut req = proto::req(0, "history");
        req.set("name", crate::json::s(&name));
        req.set("offset", crate::json::n(self.scroll_offset as i64));
        req.set("count", crate::json::n(count as i64));
        let (resp, screen) = self.control.request_then_screen(req)?;
        if client::expect_ok(&resp).is_err() {
            return Ok(());
        }
        if let Some(pane) = self.panes.get_mut(focus) {
            pane.history = screen;
        }
        Ok(())
    }

    fn on_resize(&mut self) -> io::Result<()> {
        let stdin = io::stdin().as_raw_fd();
        if let Ok(size) = pty::get_winsize(stdin) {
            self.rows = size.rows;
            self.cols = size.cols;
            if self.cols < 64 {
                self.sidebar_collapsed = true;
            }
            self.place_panes();
            self.resize_panes()?;
            self.dirty = true;
        }
        Ok(())
    }

    fn resize_panes(&mut self) -> io::Result<()> {
        for pane in &mut self.panes {
            let (_, _, rows, cols) = inner_of(pane.rect);
            if let Some(watch) = pane.watch.as_mut() {
                watch.send_frame(&Frame {
                    kind: proto::KIND_RESIZE,
                    payload: proto::resize_payload(rows, cols),
                })?;
            }
        }
        Ok(())
    }

    fn mark_seen(&mut self) {
        let Some(session) = self.sessions.get(self.selected) else {
            return;
        };
        let mut req = proto::req(0, "seen");
        req.set("name", crate::json::s(&session.name));
        let _ = self.control.request(req);
    }

    fn focus_index(&self) -> usize {
        self.layout
            .tabs
            .get(self.layout.active)
            .map(|t| t.focus)
            .unwrap_or(0)
    }

    fn sidebar_cols(&self) -> u16 {
        if self.sidebar_collapsed || self.cols < 64 {
            0
        } else {
            self.sidebar_width.min(self.cols.saturating_sub(24)).max(18)
        }
    }

    fn place_panes(&mut self) {
        let side = self.sidebar_cols();
        let x = if side > 0 { side + 1 } else { 1 };
        let y = 2;
        let w = self.cols.saturating_sub(x).saturating_add(1).max(8);
        let h = self.rows.saturating_sub(2).max(4);
        let area = Rect { x, y, w, h };
        let mut rects = Vec::new();
        if let Some(tab) = self.layout.tabs.get(self.layout.active) {
            layout_rects(&tab.root, area, &mut rects);
        }
        for (i, pane) in self.panes.iter_mut().enumerate() {
            if let Some(rect) = rects.get(i) {
                pane.rect = *rect;
            }
        }
    }

    fn focused_inner(&self) -> (u16, u16, u16, u16) {
        self.panes
            .get(self.focus_index())
            .map(|p| inner_of(p.rect))
            .unwrap_or((2, 3, 8, 20))
    }

    fn in_sidebar(&self, x: i32) -> bool {
        let width = self.sidebar_cols() as i32;
        width > 0 && x <= width
    }

    fn on_sidebar_edge(&self, x: i32) -> bool {
        let width = self.sidebar_cols() as i32;
        width > 0 && (x - width).abs() <= 1
    }

    fn pane_at(&self, x: i32, y: i32) -> Option<usize> {
        self.panes.iter().position(|pane| {
            x >= pane.rect.x as i32
                && x < (pane.rect.x + pane.rect.w) as i32
                && y >= pane.rect.y as i32
                && y < (pane.rect.y + pane.rect.h) as i32
        })
    }

    fn split_hit(&self, x: i32, y: i32) -> Option<SplitDir> {
        if self.panes.len() < 2 {
            return None;
        }
        for pane in &self.panes {
            let right = (pane.rect.x + pane.rect.w) as i32;
            let bottom = (pane.rect.y + pane.rect.h) as i32;
            if (x - right).abs() <= 1
                && y >= pane.rect.y as i32
                && y < bottom
                && right < self.cols as i32
            {
                return Some(SplitDir::Row);
            }
            if (y - bottom).abs() <= 1
                && x >= pane.rect.x as i32
                && x < right
                && bottom < self.rows as i32
            {
                return Some(SplitDir::Col);
            }
        }
        None
    }

    fn drag_split(&mut self, dir: SplitDir, x: i32, y: i32) -> io::Result<()> {
        let side = self.sidebar_cols();
        let area_x = if side > 0 { side + 1 } else { 1 } as i32;
        let area_w = self.cols as i32 - area_x + 1;
        let area_h = self.rows as i32 - 2;
        let ratio = match dir {
            SplitDir::Row => (((x - area_x) * 100) / area_w.max(1)).clamp(20, 80) as u16,
            SplitDir::Col => (((y - 2) * 100) / area_h.max(1)).clamp(20, 80) as u16,
        };
        if let Some(tab) = self.layout.tabs.get_mut(self.layout.active) {
            set_ratio(&mut tab.root, dir, ratio);
        }
        self.place_panes();
        self.resize_panes()?;
        self.dirty = true;
        Ok(())
    }

    fn visible_order(&self) -> Vec<usize> {
        let mut out = Vec::new();
        for row in self.sidebar_rows() {
            if let SideRow::Session(idx) = row {
                if !out.contains(&idx) {
                    out.push(idx);
                }
            }
        }
        out
    }

    fn sidebar_rows(&self) -> Vec<SideRow> {
        let mut rows = Vec::new();
        let attention: Vec<usize> = self
            .sessions
            .iter()
            .enumerate()
            .filter(|(_, s)| s.state != "exited" && (s.status == "waiting" || s.unread))
            .map(|(i, _)| i)
            .collect();
        if !attention.is_empty() {
            rows.push(SideRow::Header("attention"));
            for idx in attention {
                rows.push(SideRow::Session(idx));
                rows.push(SideRow::Session(idx));
                rows.push(SideRow::Gap);
            }
        }
        for idx in self.ordered_indices() {
            let s = &self.sessions[idx];
            if s.state == "exited" || s.status == "waiting" || s.unread {
                continue;
            }
            rows.push(SideRow::Session(idx));
            rows.push(SideRow::Session(idx));
            rows.push(SideRow::Gap);
        }
        let exited: Vec<usize> = self
            .ordered_indices()
            .into_iter()
            .filter(|&i| self.sessions[i].state == "exited")
            .collect();
        if !exited.is_empty() {
            rows.push(SideRow::Header("exited"));
            for idx in exited {
                rows.push(SideRow::Session(idx));
                rows.push(SideRow::Session(idx));
                rows.push(SideRow::Gap);
            }
        }
        rows.push(SideRow::New);
        rows
    }

    fn ordered_indices(&self) -> Vec<usize> {
        let mut roots: Vec<usize> = self
            .sessions
            .iter()
            .enumerate()
            .filter(|(_, s)| s.parent.is_none())
            .map(|(i, _)| i)
            .collect();
        let mut out = Vec::new();
        for root in roots.drain(..) {
            out.push(root);
            let name = self.sessions[root].name.clone();
            for (i, s) in self.sessions.iter().enumerate() {
                if s.parent.as_deref() == Some(name.as_str()) {
                    out.push(i);
                }
            }
        }
        for (i, s) in self.sessions.iter().enumerate() {
            if !out.contains(&i) {
                let _ = s;
                out.push(i);
            }
        }
        out
    }

    fn status_word<'a>(&self, s: &'a SessionItem) -> &'a str {
        if s.state == "exited" {
            "done"
        } else {
            s.status.as_str()
        }
    }

    fn status_color(&self, s: &SessionItem) -> (u8, u8, u8) {
        if s.state == "exited" || s.status == "done" {
            self.theme.done
        } else if s.status == "waiting" {
            self.theme.waiting
        } else if s.status == "working" {
            self.theme.working
        } else {
            self.theme.idle
        }
    }

    fn icon(&self, s: &SessionItem) -> &'static str {
        let waiting = s.status == "waiting";
        let done = s.state == "exited" || s.status == "done";
        let working = s.status == "working";
        if self.icons_nerd {
            if done {
                "\u{f00c}"
            } else if waiting {
                "!"
            } else if working {
                "\u{f111}"
            } else {
                "\u{f10c}"
            }
        } else if done {
            "+"
        } else if waiting {
            "!"
        } else if working {
            "•"
        } else {
            "·"
        }
    }

    fn draw(&mut self) -> io::Result<()> {
        let mut out = Vec::new();
        out.extend_from_slice(b"\x1b[?25l\x1b[H");
        let rows = self.rows.max(8);
        let cols = self.cols.max(40);
        self.paint_background(&mut out, rows, cols);
        self.draw_tabs(&mut out, cols);
        self.draw_sidebar(&mut out, rows);
        self.draw_panes(&mut out, rows, cols);
        self.draw_footer(&mut out, rows, cols);
        if self.mode == Mode::Help {
            self.draw_help(&mut out, rows, cols);
        }
        if self.mode == Mode::Palette {
            self.draw_palette(&mut out, rows, cols);
        }
        if self.mode == Mode::ConfirmStop {
            self.draw_confirm(&mut out, rows, cols);
        }
        if self.mode == Mode::ConfirmResume {
            self.draw_resume(&mut out, rows, cols);
        }
        if self.mode == Mode::Settings {
            self.draw_settings(&mut out, rows, cols);
        }
        if self.prompt.is_some() {
            self.draw_prompt(&mut out, rows, cols);
        }
        if let Some((x, y)) = self.menu {
            self.draw_menu(&mut out, rows, cols, x, y);
        }
        self.draw_cursor(&mut out);
        let mut stdout = io::stdout();
        stdout.write_all(&out)?;
        stdout.flush()
    }

    fn paint_background(&self, out: &mut Vec<u8>, rows: u16, cols: u16) {
        push_bg(out, self.theme.bg);
        push_fg(out, self.theme.text);
        for y in 1..=rows {
            let seq = format!("\x1b[{y};1H");
            out.extend_from_slice(seq.as_bytes());
            for _ in 0..cols {
                out.push(b' ');
            }
        }
    }

    fn draw_tabs(&self, out: &mut Vec<u8>, cols: u16) {
        write_styled(
            out,
            1,
            1,
            cols,
            "",
            self.theme.text,
            self.theme.surface,
            false,
        );
        write_styled(
            out,
            1,
            2,
            6,
            "namvan",
            self.theme.accent,
            self.theme.surface,
            true,
        );
        let (spans, plus) = self.tab_spans();
        for (i, (start, end)) in spans.iter().enumerate() {
            let active = i == self.layout.active;
            let title = self
                .layout
                .tabs
                .get(i)
                .map(|tab| tab.title.as_str())
                .unwrap_or("tab");
            let label = format!(" {title} ");
            write_styled(
                out,
                1,
                *start,
                end.saturating_sub(*start),
                &label,
                if active {
                    self.theme.accent_text
                } else {
                    self.theme.muted
                },
                if active {
                    self.theme.accent
                } else {
                    self.theme.surface
                },
                active,
            );
        }
        write_styled(
            out,
            1,
            plus,
            3,
            " + ",
            self.theme.accent,
            self.theme.surface,
            true,
        );
        let attention = self
            .sessions
            .iter()
            .filter(|s| s.state != "exited" && (s.status == "waiting" || s.unread))
            .count();
        if attention > 0 && cols > 24 {
            let label = format!("{attention} waiting");
            let width = label.chars().count() as u16;
            write_styled(
                out,
                1,
                cols.saturating_sub(width + 1),
                width,
                &label,
                self.theme.waiting,
                self.theme.surface,
                true,
            );
        } else if self.sidebar_cols() == 0 {
            if let Some(session) = self.sessions.get(self.selected) {
                let label = clip(&session.name, 16);
                let width = label.chars().count() as u16;
                write_styled(
                    out,
                    1,
                    cols.saturating_sub(width + 1),
                    width,
                    &label,
                    self.theme.text,
                    self.theme.surface,
                    false,
                );
            }
        }
    }

    fn tab_spans(&self) -> (Vec<(u16, u16)>, u16) {
        let mut col = 9u16;
        let mut spans = Vec::new();
        for tab in &self.layout.tabs {
            let width = (tab.title.chars().count() as u16 + 2).min(18);
            spans.push((col, col + width));
            col = col.saturating_add(width + 1);
        }
        (spans, col)
    }

    fn draw_sidebar(&self, out: &mut Vec<u8>, rows: u16) {
        let width = self.sidebar_cols();
        if width < 8 || rows < 6 {
            return;
        }
        let rect = Rect {
            x: 1,
            y: 2,
            w: width,
            h: rows.saturating_sub(2),
        };
        self.draw_frame(
            out,
            rect,
            "sessions",
            self.theme.border,
            self.theme.muted,
            self.theme.surface,
        );
        let inner_w = width.saturating_sub(2);
        let items = self.sidebar_rows();
        let mut line = 0u16;
        let mut prev_session = None;
        let max_line = rect.h.saturating_sub(2);
        for item in items {
            if line >= max_line {
                break;
            }
            let y = rect.y + 1 + line;
            match item {
                SideRow::Header(label) => {
                    prev_session = None;
                    write_styled(
                        out,
                        y,
                        rect.x + 1,
                        inner_w,
                        &format!(" {label}"),
                        self.theme.muted,
                        self.theme.surface,
                        false,
                    );
                    line += 1;
                }
                SideRow::Gap => {
                    write_styled(
                        out,
                        y,
                        rect.x + 1,
                        inner_w,
                        "",
                        self.theme.text,
                        self.theme.surface,
                        false,
                    );
                    line += 1;
                }
                SideRow::New => {
                    write_styled(
                        out,
                        y,
                        rect.x + 1,
                        inner_w,
                        " + new",
                        self.theme.accent,
                        self.theme.surface,
                        false,
                    );
                    line += 1;
                }
                SideRow::Session(idx) => {
                    let Some(session) = self.sessions.get(idx) else {
                        continue;
                    };
                    let selected = idx == self.selected;
                    let bg = if selected {
                        self.theme.selected
                    } else {
                        self.theme.surface
                    };
                    let first = prev_session != Some(idx);
                    prev_session = Some(idx);
                    if first {
                        let indent = if session.parent.is_some() {
                            "   └ "
                        } else {
                            " "
                        };
                        let icon = self.icon(session);
                        let unread = if session.unread { " •" } else { "" };
                        let name = clip(
                            &session.name,
                            inner_w.saturating_sub(indent.chars().count() as u16 + 6) as usize,
                        );
                        write_styled(out, y, rect.x + 1, inner_w, "", self.theme.text, bg, false);
                        write_styled(
                            out,
                            y,
                            rect.x + 1,
                            inner_w,
                            &format!("{indent}{icon} {name}{unread}"),
                            self.theme.text,
                            bg,
                            selected,
                        );
                        write_styled(
                            out,
                            y,
                            rect.x + 1 + indent.chars().count() as u16,
                            1,
                            icon,
                            self.status_color(session),
                            bg,
                            false,
                        );
                    } else {
                        let agent = session.agent.as_deref().unwrap_or("shell");
                        let status = self.status_word(session);
                        let age = &self.ages[idx];
                        let left = format!("    {status} · {agent}");
                        write_styled(
                            out,
                            y,
                            rect.x + 1,
                            inner_w,
                            &left,
                            self.theme.muted,
                            bg,
                            false,
                        );
                        let age_w = age.chars().count() as u16;
                        if inner_w > age_w + 2 {
                            write_styled(
                                out,
                                y,
                                rect.x + inner_w - age_w,
                                age_w,
                                age,
                                self.theme.muted,
                                bg,
                                false,
                            );
                        }
                        write_styled(
                            out,
                            y,
                            rect.x + 5,
                            status.chars().count() as u16,
                            status,
                            self.status_color(session),
                            bg,
                            false,
                        );
                    }
                    line += 1;
                }
            }
        }
        while line < max_line {
            let y = rect.y + 1 + line;
            write_styled(
                out,
                y,
                rect.x + 1,
                inner_w,
                "",
                self.theme.text,
                self.theme.surface,
                false,
            );
            line += 1;
        }
    }

    fn draw_panes(&self, out: &mut Vec<u8>, rows: u16, cols: u16) {
        if self.panes.is_empty() {
            let side = self.sidebar_cols();
            let x = if side > 0 { side + 2 } else { 2 };
            let lines = [
                "namvan",
                "No sessions yet.",
                "Ctrl-B n starts a session.",
                "Ctrl-B ? shows the keys.",
            ];
            for (i, line) in lines.iter().enumerate() {
                write_styled(
                    out,
                    rows / 2 + i as u16,
                    x,
                    cols.saturating_sub(x + 1),
                    line,
                    if i == 0 {
                        self.theme.accent
                    } else {
                        self.theme.muted
                    },
                    self.theme.bg,
                    i == 0,
                );
            }
            return;
        }
        let focus = self.focus_index();
        for (i, pane) in self.panes.iter().enumerate() {
            let session = self.sessions.iter().find(|s| s.name == pane.session);
            let title = match session {
                Some(s) if s.private => format!("private · {} · {}", s.name, self.status_word(s)),
                Some(session) => {
                    let status = self.status_word(session);
                    if let Some(parent) = &session.parent {
                        format!("{} · {} · {}", session.name, status, parent)
                    } else {
                        format!("{} · {}", session.name, status)
                    }
                }
                None => pane.session.clone(),
            };
            let (border, title_fg) = if i == focus {
                (self.theme.accent, self.theme.accent)
            } else {
                (self.theme.border, self.theme.title_idle)
            };
            self.draw_frame(out, pane.rect, &title, border, title_fg, self.theme.bg);
            let screen = if self.mode == Mode::Scroll && i == focus {
                pane.history.as_ref().or(pane.screen.as_ref())
            } else {
                pane.screen.as_ref()
            };
            self.paint_screen(out, pane.rect, screen, None);
        }
    }

    fn paint_screen(
        &self,
        out: &mut Vec<u8>,
        rect: Rect,
        screen: Option<&Screen>,
        previous: Option<&Screen>,
    ) {
        let (x, y, rows, cols) = inner_of(rect);
        for r in 0..rows {
            let cells = screen.map(|s| s.row(r)).unwrap_or_default();
            if previous.is_some_and(|old| old.row(r) == cells) {
                continue;
            }
            let seq = format!("\x1b[{};{}H", y + r, x);
            out.extend_from_slice(seq.as_bytes());
            push_row(out, cells, cols, &self.theme);
        }
    }

    fn draw_frame(
        &self,
        out: &mut Vec<u8>,
        rect: Rect,
        title: &str,
        border: (u8, u8, u8),
        title_fg: (u8, u8, u8),
        bg: (u8, u8, u8),
    ) {
        if rect.w < 4 || rect.h < 3 {
            return;
        }
        let inner = rect.w.saturating_sub(2) as usize;
        let shown = clip(title, inner.saturating_sub(2));
        write_styled(out, rect.y, rect.x, 1, "┌", border, bg, false);
        if shown.is_empty() {
            let line = "─".repeat(inner);
            write_styled(
                out,
                rect.y,
                rect.x + 1,
                inner as u16,
                &line,
                border,
                bg,
                false,
            );
        } else {
            write_styled(out, rect.y, rect.x + 1, 1, " ", border, bg, false);
            write_styled(
                out,
                rect.y,
                rect.x + 2,
                shown.chars().count() as u16,
                &shown,
                title_fg,
                bg,
                false,
            );
            let used = shown.chars().count() + 2;
            let rest = inner.saturating_sub(used);
            let mut tail = String::from(" ");
            tail.push_str(&"─".repeat(rest));
            write_styled(
                out,
                rect.y,
                rect.x + 2 + shown.chars().count() as u16,
                (rest + 1) as u16,
                &tail,
                border,
                bg,
                false,
            );
        }
        write_styled(out, rect.y, rect.x + rect.w - 1, 1, "┐", border, bg, false);
        for row in 1..rect.h.saturating_sub(1) {
            write_styled(out, rect.y + row, rect.x, 1, "│", border, bg, false);
            write_styled(
                out,
                rect.y + row,
                rect.x + rect.w - 1,
                1,
                "│",
                border,
                bg,
                false,
            );
        }
        let bottom = format!("└{}┘", "─".repeat(inner));
        write_styled(
            out,
            rect.y + rect.h - 1,
            rect.x,
            rect.w,
            &bottom,
            border,
            bg,
            false,
        );
    }

    fn draw_footer(&self, out: &mut Vec<u8>, rows: u16, cols: u16) {
        write_styled(
            out,
            rows,
            1,
            cols,
            "",
            self.theme.muted,
            self.theme.surface,
            false,
        );
        let mode = match self.mode {
            Mode::Live => "live",
            Mode::Prefix => "Ctrl-B",
            Mode::Help => "help",
            Mode::Palette => "palette",
            Mode::Prompt => "prompt",
            Mode::Scroll => "SCROLL",
            Mode::ConfirmStop => "confirm",
            Mode::ConfirmResume => "resume",
            Mode::Settings => "settings",
        };
        write_styled(
            out,
            rows,
            2,
            10,
            mode,
            self.theme.accent,
            self.theme.surface,
            true,
        );
        let middle = if !self.message.is_empty() && self.message != "detach" {
            self.message.clone()
        } else if let Some(warning) = &self.state_warning {
            warning.clone()
        } else if self.mode == Mode::Prefix {
            "n new   j/k switch   c tab   % |   \" -   o pane   w close   ? help   d detach".into()
        } else if self.mode == Mode::Scroll {
            "k/j or wheel    Esc back to live".into()
        } else {
            self.sessions
                .get(self.selected)
                .map(|s| s.name.clone())
                .unwrap_or_default()
        };
        write_styled(
            out,
            rows,
            13,
            cols.saturating_sub(36),
            &middle,
            self.theme.muted,
            self.theme.surface,
            false,
        );
        if cols > 36 {
            write_styled(
                out,
                rows,
                cols.saturating_sub(25),
                24,
                "Ctrl-B commands   ? help",
                self.theme.muted,
                self.theme.surface,
                false,
            );
        }
    }

    fn draw_cursor(&self, out: &mut Vec<u8>) {
        if self.mode != Mode::Live || self.menu.is_some() || self.prompt.is_some() {
            return;
        }
        let Some(pane) = self.panes.get(self.focus_index()) else {
            return;
        };
        let Some(screen) = pane.screen.as_ref() else {
            return;
        };
        if !screen.cursor_visible {
            return;
        }
        let (x, y, rows, cols) = inner_of(pane.rect);
        let cy = y + screen.cursor_row.min(rows.saturating_sub(1));
        let cx = x + screen.cursor_col.min(cols.saturating_sub(1));
        let seq = format!("\x1b[{cy};{cx}H\x1b[?25h");
        out.extend_from_slice(seq.as_bytes());
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_dialog(
        &self,
        out: &mut Vec<u8>,
        top: u16,
        left: u16,
        width: u16,
        title: &str,
        lines: &[DialogLine],
        footer: &str,
    ) {
        let height = lines.len() as u16 + 4;
        let rect = Rect {
            x: left,
            y: top,
            w: width,
            h: height,
        };
        self.draw_frame(
            out,
            rect,
            title,
            self.theme.accent,
            self.theme.accent,
            self.theme.overlay,
        );
        for row in 1..height.saturating_sub(1) {
            write_styled(
                out,
                top + row,
                left + 1,
                width.saturating_sub(2),
                "",
                self.theme.text,
                self.theme.overlay,
                false,
            );
        }
        for (i, line) in lines.iter().enumerate() {
            let bg = if line.selected {
                self.theme.selected
            } else {
                self.theme.overlay
            };
            write_styled(
                out,
                top + 2 + i as u16,
                left + 2,
                width.saturating_sub(4),
                &line.text,
                if line.selected {
                    self.theme.text
                } else {
                    line.color.unwrap_or(self.theme.text)
                },
                bg,
                line.selected,
            );
        }
        write_styled(
            out,
            top + height - 2,
            left + 2,
            width.saturating_sub(4),
            footer,
            self.theme.muted,
            self.theme.overlay,
            false,
        );
    }

    fn draw_help(&self, out: &mut Vec<u8>, rows: u16, cols: u16) {
        let all = help_lines();
        let visible = (rows.saturating_sub(8) as usize).clamp(6, 16);
        let start = self.help_scroll.min(all.len().saturating_sub(1));
        let lines: Vec<DialogLine> = all
            .iter()
            .skip(start)
            .take(visible)
            .map(|(text, heading)| DialogLine {
                text: (*text).into(),
                selected: false,
                color: if *heading {
                    Some(self.theme.accent)
                } else {
                    None
                },
            })
            .collect();
        let width = 56.min(cols.saturating_sub(4));
        let height = lines.len() as u16 + 4;
        let top = rows.saturating_sub(height) / 2;
        let left = cols.saturating_sub(width) / 2;
        self.draw_dialog(
            out,
            top.max(2),
            left.max(2),
            width,
            "help",
            &lines,
            "j/k scroll    any other key closes",
        );
    }

    fn draw_palette(&self, out: &mut Vec<u8>, rows: u16, cols: u16) {
        let cmds = palette_commands();
        let filtered = filter_palette(&cmds, &self.palette);
        let query = if self.palette.is_empty() {
            "search commands".to_string()
        } else {
            self.palette.clone()
        };
        let mut lines = vec![DialogLine {
            text: query,
            selected: false,
            color: Some(if self.palette.is_empty() {
                self.theme.muted
            } else {
                self.theme.text
            }),
        }];
        let room = rows.saturating_sub(8) as usize;
        for (i, cmd) in filtered.iter().take(room.max(1)).enumerate() {
            let shortcut = shortcut_label(cmd.0);
            let text = format!("{:<28} {shortcut}", cmd.1);
            lines.push(DialogLine {
                text,
                selected: i == self.palette_idx.min(filtered.len().saturating_sub(1)),
                color: None,
            });
        }
        let width = 48.min(cols.saturating_sub(4));
        let height = lines.len() as u16 + 4;
        let top = rows.saturating_sub(height) / 2;
        let left = cols.saturating_sub(width) / 2;
        self.draw_dialog(
            out,
            top.max(2),
            left.max(2),
            width,
            "commands",
            &lines,
            "Enter runs    Esc closes",
        );
    }

    fn draw_resume(&self, out: &mut Vec<u8>, rows: u16, cols: u16) {
        let Some((name, agent)) = self.resume_queue.front() else {
            return;
        };
        let lines = [
            DialogLine {
                text: format!("Resume {agent} session?"),
                selected: false,
                color: None,
            },
            DialogLine {
                text: name.clone(),
                selected: true,
                color: None,
            },
            DialogLine {
                text: format!(
                    "{} remaining. Skipped sessions stay saved.",
                    self.resume_queue.len()
                ),
                selected: false,
                color: Some(self.theme.muted),
            },
        ];
        let width = (name.len() as u16 + 4)
            .max(52)
            .min(cols.saturating_sub(4))
            .max(24);
        let left = cols.saturating_sub(width) / 2 + 1;
        let top = rows.saturating_sub(lines.len() as u16 + 4) / 2 + 1;
        self.draw_dialog(
            out,
            top,
            left,
            width,
            "resume",
            &lines,
            "y resume    n skip    Esc skip rest",
        );
    }

    fn draw_confirm(&self, out: &mut Vec<u8>, rows: u16, cols: u16) {
        let name = self
            .sessions
            .get(self.selected)
            .map(|s| s.name.as_str())
            .unwrap_or("session");
        let children = self
            .sessions
            .iter()
            .filter(|s| s.parent.as_deref() == Some(name))
            .count();
        let child_line = if children == 0 {
            "No child sessions.".to_string()
        } else {
            format!("{children} child session(s) stay listed until stopped.")
        };
        let lines = [
            DialogLine {
                text: "stop this session?".into(),
                selected: false,
                color: None,
            },
            DialogLine {
                text: format!("{name} will be asked to exit."),
                selected: false,
                color: None,
            },
            DialogLine {
                text: child_line,
                selected: false,
                color: Some(self.theme.muted),
            },
            DialogLine {
                text: "n  keep running".into(),
                selected: true,
                color: None,
            },
            DialogLine {
                text: "y  stop".into(),
                selected: false,
                color: None,
            },
        ];
        let width = 52.min(cols.saturating_sub(4));
        let left = cols.saturating_sub(width) / 2;
        let top = rows.saturating_sub(9) / 2;
        self.draw_dialog(
            out,
            top.max(2),
            left.max(2),
            width,
            "stop",
            &lines,
            "Esc cancels",
        );
    }

    fn draw_prompt(&self, out: &mut Vec<u8>, rows: u16, cols: u16) {
        let Some(prompt) = &self.prompt else {
            return;
        };
        let hint = match prompt.kind {
            PromptKind::NewName => "Suggested name is selected. Type to replace it.",
            PromptKind::NewCmd => "Leave empty to start the default shell.",
            PromptKind::Rename => "Enter confirms the new name.",
        };
        let value = if prompt.value.is_empty() {
            " ".to_string()
        } else {
            prompt.value.clone()
        };
        let lines = [
            DialogLine {
                text: prompt.label.clone(),
                selected: false,
                color: None,
            },
            DialogLine {
                text: value,
                selected: prompt.replace,
                color: None,
            },
            DialogLine {
                text: hint.into(),
                selected: false,
                color: Some(self.theme.muted),
            },
        ];
        let width = 52.min(cols.saturating_sub(4));
        let left = cols.saturating_sub(width) / 2;
        let top = rows.saturating_sub(7) / 2;
        self.draw_dialog(
            out,
            top.max(2),
            left.max(2),
            width,
            "session",
            &lines,
            "Enter confirms    Esc cancels",
        );
    }

    fn draw_settings(&self, out: &mut Vec<u8>, rows: u16, cols: u16) {
        let items = [
            format!("theme          {}", self.theme_name),
            format!(
                "icons          {}",
                if self.icons_nerd { "nerd" } else { "unicode" }
            ),
            format!(
                "confirm stop   {}",
                if self.confirm_stop { "yes" } else { "no" }
            ),
        ];
        let lines: Vec<DialogLine> = items
            .iter()
            .enumerate()
            .map(|(i, text)| DialogLine {
                text: text.clone(),
                selected: i == self.settings_idx,
                color: None,
            })
            .collect();
        let width = 40.min(cols.saturating_sub(4));
        let left = cols.saturating_sub(width) / 2;
        let top = rows.saturating_sub(8) / 2;
        self.draw_dialog(
            out,
            top.max(2),
            left.max(2),
            width,
            "settings",
            &lines,
            "Space changes    Esc closes",
        );
    }

    fn menu_origin(&self, x: u16, y: u16) -> (u16, u16) {
        let width = 22u16;
        let height = self.menu_items().len() as u16 + 3;
        let left = if x + width + 1 < self.cols {
            x
        } else {
            self.cols.saturating_sub(width + 1)
        }
        .max(1);
        let top = if y + height < self.rows {
            y
        } else {
            self.rows.saturating_sub(height + 1)
        }
        .max(1);
        (left, top)
    }

    fn draw_menu(&self, out: &mut Vec<u8>, rows: u16, cols: u16, x: u16, y: u16) {
        let items = self.menu_items();
        let width = 22u16;
        let (left, top) = self.menu_origin(x, y);
        let _ = (rows, cols);
        let lines: Vec<DialogLine> = items
            .iter()
            .enumerate()
            .map(|(i, item)| DialogLine {
                text: item.clone(),
                selected: i == self.menu_idx,
                color: None,
            })
            .collect();
        self.draw_dialog(out, top, left, width, "pane", &lines, "Esc closes");
    }
}

struct DialogLine {
    text: String,
    selected: bool,
    color: Option<(u8, u8, u8)>,
}

fn help_lines() -> Vec<(&'static str, bool)> {
    let mut lines = vec![
        ("Sessions", true),
        ("Ctrl-B n        new session", false),
        ("Ctrl-B p        new private session", false),
        ("Ctrl-B r        rename", false),
        ("Ctrl-B x        stop", false),
        ("Ctrl-B X        close an exited session", false),
        ("Navigation", true),
        ("Ctrl-B j/k      next or previous session", false),
        ("Ctrl-B a        next session that needs attention", false),
        ("Ctrl-B o        focus the next pane", false),
        ("Panes", true),
        ("Ctrl-B c        new tab", false),
        ("Ctrl-B %        split side by side", false),
        ("Ctrl-B \"        split stacked", false),
        ("Ctrl-B w        close pane or tab", false),
        ("Ctrl-B {/}      resize the split", false),
        ("View", true),
        ("Ctrl-B [        scroll history", false),
        ("Ctrl-B b        collapse the sidebar", false),
        ("Ctrl-B t        switch theme", false),
        ("App", true),
        ("Ctrl-B :        command palette", false),
        ("Ctrl-B d        detach", false),
        (concat!("About Namvan ", env!("CARGO_PKG_VERSION")), true),
    ];
    lines.extend(crate::LEGAL_NOTICES.lines().map(|line| (line, false)));
    lines.push(("License and notices: namvan about", false));
    lines
}

fn shortcut_label(key: u8) -> &'static str {
    match key {
        b'n' => "Ctrl-B n",
        b'p' => "Ctrl-B p",
        b'j' => "Ctrl-B j",
        b'k' => "Ctrl-B k",
        b'r' => "Ctrl-B r",
        b'x' => "Ctrl-B x",
        b'X' => "Ctrl-B X",
        b'[' => "Ctrl-B [",
        b'a' => "Ctrl-B a",
        b'b' => "Ctrl-B b",
        b't' => "Ctrl-B t",
        b'c' => "Ctrl-B c",
        b'%' => "Ctrl-B %",
        b'"' => "Ctrl-B \"",
        b'o' => "Ctrl-B o",
        b'w' => "Ctrl-B w",
        b',' => "Ctrl-B ,",
        b'?' => "Ctrl-B ?",
        b'd' => "Ctrl-B d",
        _ => "",
    }
}

fn inner_of(rect: Rect) -> (u16, u16, u16, u16) {
    let cols = rect.w.saturating_sub(4).max(1);
    let rows = rect.h.saturating_sub(2).max(1);
    (rect.x + 2, rect.y + 1, rows, cols)
}

fn layout_rects(node: &Node, area: Rect, out: &mut Vec<Rect>) {
    match node {
        Node::Leaf { .. } => out.push(area),
        Node::Split { dir, ratio, a, b } => match dir {
            SplitDir::Row => {
                let gap = if area.w > 24 { 1 } else { 0 };
                let usable = area.w.saturating_sub(gap).max(2);
                let mut left_w = ((usable as u32 * *ratio as u32) / 100) as u16;
                left_w = left_w.clamp(8.min(usable / 2), usable.saturating_sub(8).max(1));
                let right_w = usable.saturating_sub(left_w).max(1);
                layout_rects(
                    a,
                    Rect {
                        x: area.x,
                        y: area.y,
                        w: left_w,
                        h: area.h,
                    },
                    out,
                );
                layout_rects(
                    b,
                    Rect {
                        x: area.x + left_w + gap,
                        y: area.y,
                        w: right_w,
                        h: area.h,
                    },
                    out,
                );
            }
            SplitDir::Col => {
                let gap = if area.h > 10 { 1 } else { 0 };
                let usable = area.h.saturating_sub(gap).max(2);
                let mut top_h = ((usable as u32 * *ratio as u32) / 100) as u16;
                top_h = top_h.clamp(4.min(usable / 2), usable.saturating_sub(4).max(1));
                let bot_h = usable.saturating_sub(top_h).max(1);
                layout_rects(
                    a,
                    Rect {
                        x: area.x,
                        y: area.y,
                        w: area.w,
                        h: top_h,
                    },
                    out,
                );
                layout_rects(
                    b,
                    Rect {
                        x: area.x,
                        y: area.y + top_h + gap,
                        w: area.w,
                        h: bot_h,
                    },
                    out,
                );
            }
        },
    }
}

fn split_leaf(node: &mut Node, focus: usize, dir: SplitDir, session: &str) {
    let mut seen = 0usize;
    split_leaf_at(node, focus, dir, session, &mut seen);
}

fn split_leaf_at(node: &mut Node, focus: usize, dir: SplitDir, session: &str, seen: &mut usize) {
    match node {
        Node::Leaf { session: current } => {
            if *seen == focus {
                let old = current.clone();
                *node = Node::Split {
                    dir,
                    ratio: 50,
                    a: Box::new(Node::Leaf { session: old }),
                    b: Box::new(Node::Leaf {
                        session: session.to_string(),
                    }),
                };
            }
            *seen += 1;
        }
        Node::Split { a, b, .. } => {
            split_leaf_at(a, focus, dir, session, seen);
            split_leaf_at(b, focus, dir, session, seen);
        }
    }
}

fn nudge_ratio(node: &mut Node, focus: usize, delta: i16) {
    let mut seen = 0usize;
    let _ = nudge_ratio_at(node, focus, delta, &mut seen);
}

fn nudge_ratio_at(node: &mut Node, focus: usize, delta: i16, seen: &mut usize) -> bool {
    match node {
        Node::Leaf { .. } => {
            let hit = *seen == focus;
            *seen += 1;
            hit
        }
        Node::Split { ratio, a, b, .. } => {
            let in_a = nudge_ratio_at(a, focus, delta, seen);
            let in_b = if in_a {
                false
            } else {
                nudge_ratio_at(b, focus, delta, seen)
            };
            if in_a || in_b {
                let next = (*ratio as i16 + delta).clamp(20, 80) as u16;
                *ratio = next;
                true
            } else {
                false
            }
        }
    }
}

fn set_ratio(node: &mut Node, dir: SplitDir, ratio: u16) {
    if let Node::Split {
        dir: split_dir,
        ratio: current,
        a,
        b,
    } = node
    {
        if *split_dir == dir {
            *current = ratio;
            return;
        }
        set_ratio(a, dir, ratio);
        set_ratio(b, dir, ratio);
    }
}

fn clip(text: &str, width: usize) -> String {
    text.chars().take(width).collect()
}

fn format_age(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else {
        format!("{}h", secs / 3600)
    }
}

#[allow(clippy::too_many_arguments)]
fn write_styled(
    out: &mut Vec<u8>,
    row: u16,
    col: u16,
    width: u16,
    text: &str,
    fg: (u8, u8, u8),
    bg: (u8, u8, u8),
    bold: bool,
) {
    if width == 0 || row == 0 || col == 0 {
        return;
    }
    let seq = format!("\x1b[{row};{col}H");
    out.extend_from_slice(seq.as_bytes());
    out.extend_from_slice(b"\x1b[0m");
    if bold {
        out.extend_from_slice(b"\x1b[1m");
    }
    push_fg(out, fg);
    push_bg(out, bg);
    let mut shown = String::new();
    for ch in text.chars() {
        if shown.chars().count() >= width as usize {
            break;
        }
        shown.push(ch);
    }
    while shown.chars().count() < width as usize {
        shown.push(' ');
    }
    out.extend_from_slice(shown.as_bytes());
    out.extend_from_slice(b"\x1b[0m");
}

fn push_fg(out: &mut Vec<u8>, color: (u8, u8, u8)) {
    let seq = format!("\x1b[38;2;{};{};{}m", color.0, color.1, color.2);
    out.extend_from_slice(seq.as_bytes());
}

fn push_bg(out: &mut Vec<u8>, color: (u8, u8, u8)) {
    let seq = format!("\x1b[48;2;{};{};{}m", color.0, color.1, color.2);
    out.extend_from_slice(seq.as_bytes());
}

fn push_row(out: &mut Vec<u8>, cells: &[Cell], cols: u16, theme: &Theme) {
    let blank = Cell {
        ch: ' ',
        width: 1,
        fg: Color::Default,
        bg: Color::Default,
        attrs: 0,
    };
    // A full set of color escapes per cell can fill the PTY before the UI
    // gets back to polling for input. Attributes persist across adjacent cells.
    let mut style = None;
    for col in 0..cols as usize {
        let cell = cells.get(col).unwrap_or(&blank);
        if cell.width == 0 {
            continue;
        }
        let next = (cell.fg, cell.bg, cell.attrs);
        if style != Some(next) {
            push_cell_style(out, cell, theme);
            style = Some(next);
        }
        let ch = if cell.attrs & 32 != 0 { ' ' } else { cell.ch };
        out.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes());
    }
}

fn push_cell_style(out: &mut Vec<u8>, cell: &Cell, theme: &Theme) {
    out.extend_from_slice(b"\x1b[0m");
    if cell.attrs & 1 != 0 {
        out.extend_from_slice(b"\x1b[1m");
    }
    if cell.attrs & 4 != 0 {
        out.extend_from_slice(b"\x1b[3m");
    }
    if cell.attrs & 8 != 0 {
        out.extend_from_slice(b"\x1b[4m");
    }
    if cell.attrs & 16 != 0 {
        out.extend_from_slice(b"\x1b[7m");
    }
    match cell.fg {
        Color::Default => push_fg(out, theme.text),
        other => push_color(out, other, true),
    }
    match cell.bg {
        Color::Default => push_bg(out, theme.bg),
        other => push_color(out, other, false),
    }
}

fn push_color(out: &mut Vec<u8>, color: Color, fg: bool) {
    let seq = match color {
        Color::Default => return,
        Color::Indexed(n) => {
            if n < 8 {
                format!("\x1b[{}m", if fg { 30 + n } else { 40 + n })
            } else if n < 16 {
                format!("\x1b[{}m", if fg { 90 + (n - 8) } else { 100 + (n - 8) })
            } else {
                format!("\x1b[{};5;{}m", if fg { 38 } else { 48 }, n)
            }
        }
        Color::Rgb(r, g, b) => format!("\x1b[{};2;{};{};{}m", if fg { 38 } else { 48 }, r, g, b),
    };
    out.extend_from_slice(seq.as_bytes());
}

fn translate_keys(data: &[u8], app_cursor: bool) -> Vec<u8> {
    if !app_cursor {
        return data.to_vec();
    }
    match data {
        b"\x1b[A" => b"\x1bOA".to_vec(),
        b"\x1b[B" => b"\x1bOB".to_vec(),
        b"\x1b[C" => b"\x1bOC".to_vec(),
        b"\x1b[D" => b"\x1bOD".to_vec(),
        _ => data.to_vec(),
    }
}

fn palette_commands() -> Vec<(u8, &'static str)> {
    vec![
        (b'n', "new session"),
        (b'p', "new private session"),
        (b'j', "next session"),
        (b'k', "previous session"),
        (b'r', "rename session"),
        (b'x', "stop session"),
        (b'X', "close exited session"),
        (b'[', "scroll history"),
        (b'a', "next attention"),
        (b'c', "new tab"),
        (b'%', "split side by side"),
        (b'"', "split stacked"),
        (b'o', "focus next pane"),
        (b'w', "close pane"),
        (b'b', "toggle sidebar"),
        (b't', "switch theme"),
        (b',', "settings"),
        (b'?', "help"),
        (b'd', "detach"),
    ]
}

fn filter_palette<'a>(cmds: &'a [(u8, &'static str)], query: &str) -> Vec<&'a (u8, &'static str)> {
    let q = query.to_ascii_lowercase();
    cmds.iter()
        .filter(|(_, label)| q.is_empty() || label.contains(&q))
        .collect()
}

struct RawMode {
    fd: i32,
    orig: libc::termios,
}

impl RawMode {
    fn enter(fd: i32) -> io::Result<Self> {
        unsafe {
            let mut orig: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(fd, &mut orig) < 0 {
                return Err(sys::last_os_error());
            }
            let mut raw = orig;
            libc::cfmakeraw(&mut raw);
            if libc::tcsetattr(fd, libc::TCSANOW, &raw) < 0 {
                return Err(sys::last_os_error());
            }
            Ok(Self { fd, orig })
        }
    }

    fn restore(&mut self) {
        unsafe {
            libc::tcsetattr(self.fd, libc::TCSANOW, &self.orig);
        }
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        self.restore();
    }
}

fn read_available_conn(conn: &mut Conn) -> io::Result<()> {
    conn.set_nonblocking(true)?;
    let mut tmp = [0u8; 8192];
    loop {
        match conn.read_some(&mut tmp) {
            Ok(0) => {
                conn.set_nonblocking(false)?;
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "daemon disconnected",
                ));
            }
            Ok(n) => conn.inbuf.extend_from_slice(&tmp[..n]),
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => {
                let _ = conn.set_nonblocking(false);
                return Err(err);
            }
        }
    }
    conn.set_nonblocking(false)?;
    Ok(())
}

fn input_poll_ms(pending_for: Option<Duration>) -> i32 {
    // Round the remaining wait up to poll's millisecond resolution.
    pending_for.map_or(250, |age| {
        INPUT_WAIT.as_millis().saturating_sub(age.as_millis()) as i32
    })
}

enum Token {
    Ready(usize),
    NeedMore,
}

fn take_token(data: &[u8], flush: bool) -> Token {
    if data.is_empty() {
        return Token::NeedMore;
    }
    if data[0] != 0x1b {
        if data[0] < 0x80 {
            return Token::Ready(1);
        }
        let need = utf8_len(data[0]);
        if data.len() >= need || flush {
            return Token::Ready(data.len().min(need.max(1)));
        }
        return Token::NeedMore;
    }
    if data.len() == 1 {
        return if flush {
            Token::Ready(1)
        } else {
            Token::NeedMore
        };
    }
    match data[1] {
        b'[' => {
            for (i, b) in data.iter().enumerate().skip(2) {
                if (0x40..=0x7e).contains(b) {
                    return Token::Ready(i + 1);
                }
            }
            if flush {
                Token::Ready(data.len())
            } else {
                Token::NeedMore
            }
        }
        b']' => {
            for (i, b) in data.iter().enumerate().skip(2) {
                if *b == 0x07 {
                    return Token::Ready(i + 1);
                }
                if *b == 0x1b && data.get(i + 1) == Some(&b'\\') {
                    return Token::Ready(i + 2);
                }
            }
            if flush {
                Token::Ready(data.len())
            } else {
                Token::NeedMore
            }
        }
        b'O' => {
            if data.len() >= 3 {
                Token::Ready(3)
            } else if flush {
                Token::Ready(data.len())
            } else {
                Token::NeedMore
            }
        }
        _ => Token::Ready(2),
    }
}

fn find_bytes(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn utf8_len(b: u8) -> usize {
    if b & 0xe0 == 0xc0 {
        2
    } else if b & 0xf0 == 0xe0 {
        3
    } else if b & 0xf8 == 0xf0 {
        4
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_deadline_shortens_only_polls_with_partial_input() {
        assert!(matches!(take_token(b"\x1b", false), Token::NeedMore));
        assert_eq!(input_poll_ms(None), 250);
        assert_eq!(input_poll_ms(Some(Duration::ZERO)), 40);
        assert_eq!(input_poll_ms(Some(Duration::from_micros(39_500))), 1);
        assert_eq!(input_poll_ms(Some(Duration::from_millis(42))), 0);
        assert!(matches!(take_token(b"\x1b", true), Token::Ready(1)));
        assert!(matches!(take_token(b"\x1b[A", false), Token::Ready(3)));
    }

    #[test]
    fn row_reuses_styles_and_resets_them_for_padding() {
        let red = Cell {
            ch: 'r',
            width: 1,
            fg: Color::Indexed(1),
            bg: Color::Default,
            attrs: 0,
        };
        let cells = [
            red,
            red,
            Cell {
                ch: '漢',
                width: 2,
                ..red
            },
            Cell { width: 0, ..red },
            Cell { attrs: 1, ..red },
        ];
        let mut out = Vec::new();
        push_row(&mut out, &cells, 7, &theme_night());
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("rr漢\x1b[0m\x1b[1m"));
        assert_eq!(text.matches("\x1b[31m").count(), 2);
        assert_eq!(text.matches("\x1b[0m").count(), 3);
        assert!(text.ends_with("  "));
    }
}
