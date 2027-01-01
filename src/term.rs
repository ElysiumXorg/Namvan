// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Per-session terminal screen state: cells, alternate screen, and scrollback.
//!
//! The daemon feeds PTY bytes through this model so a later UI attach can
//! restore the visible screen without replaying the raw byte history.

use std::collections::VecDeque;

const ATTR_BOLD: u8 = 1 << 0;
const ATTR_DIM: u8 = 1 << 1;
const ATTR_ITALIC: u8 = 1 << 2;
const ATTR_UNDERLINE: u8 = 1 << 3;
const ATTR_REVERSE: u8 = 1 << 4;
const ATTR_INVISIBLE: u8 = 1 << 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Color {
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    pub width: u8,
    pub fg: Color,
    pub bg: Color,
    pub attrs: u8,
}

impl Cell {
    fn blank(pen: Pen) -> Self {
        Self {
            ch: ' ',
            width: 1,
            fg: pen.fg,
            bg: pen.bg,
            attrs: pen.attrs,
        }
    }

    fn is_blank(self) -> bool {
        self.ch == ' ' && self.width == 1
    }
}

#[derive(Clone, Copy, Debug)]
struct Pen {
    fg: Color,
    bg: Color,
    attrs: u8,
}

impl Pen {
    fn new() -> Self {
        Self {
            fg: Color::Default,
            bg: Color::Default,
            attrs: 0,
        }
    }
}

#[derive(Clone, Debug)]
struct Grid {
    cols: usize,
    rows: usize,
    cells: Vec<Cell>,
}

impl Grid {
    fn new(cols: usize, rows: usize, pen: Pen) -> Self {
        Self {
            cols,
            rows,
            cells: vec![Cell::blank(pen); cols * rows],
        }
    }

    fn idx(&self, row: usize, col: usize) -> usize {
        row * self.cols + col
    }

    fn get(&self, row: usize, col: usize) -> Cell {
        self.cells[self.idx(row, col)]
    }

    fn set(&mut self, row: usize, col: usize, cell: Cell) {
        let i = self.idx(row, col);
        self.cells[i] = cell;
    }

    fn clear(&mut self, pen: Pen) {
        self.cells.fill(Cell::blank(pen));
    }

    fn resize(&mut self, cols: usize, rows: usize, pen: Pen, cursor_row: usize) -> Vec<Vec<Cell>> {
        let mut spilled = Vec::new();
        let mut next = Grid::new(cols, rows, pen);
        let copy_cols = self.cols.min(cols);
        // Keep the top of the screen when the cursor still fits. Drop from the
        // top only when the cursor would otherwise fall off the bottom.
        let drop_top = if self.rows > rows && cursor_row < rows {
            0
        } else {
            self.rows.saturating_sub(rows)
        };
        let copy_rows = self.rows.saturating_sub(drop_top).min(rows);
        for r in 0..drop_top {
            spilled.push(self.row_cells(r));
        }
        for r in 0..copy_rows {
            for c in 0..copy_cols {
                next.set(r, c, self.get(r + drop_top, c));
            }
        }
        *self = next;
        spilled
    }

    fn row_cells(&self, row: usize) -> Vec<Cell> {
        let start = row * self.cols;
        self.cells[start..start + self.cols].to_vec()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Ground,
    Esc,
    Csi,
    Osc,
    Charset,
    Utf8,
}

#[derive(Clone, Debug)]
pub struct Term {
    cols: usize,
    rows: usize,
    primary: Grid,
    alt: Grid,
    alt_on: bool,
    row: usize,
    col: usize,
    saved_row: usize,
    saved_col: usize,
    pen: Pen,
    scroll_top: usize,
    scroll_bot: usize,
    wrap: bool,
    wrap_pending: bool,
    cursor_visible: bool,
    app_cursor: bool,
    mouse_mode: u16,
    bracketed_paste: bool,
    origin: bool,
    state: State,
    csi: Vec<u8>,
    osc: Vec<u8>,
    utf8: [u8; 4],
    utf8_len: usize,
    utf8_need: usize,
    charset_graphics: bool,
    scrollback: VecDeque<Vec<Cell>>,
    scrollback_bytes: usize,
    scrollback_lines: usize,
    scrollback_bytes_cap: usize,
    replies: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct Screen {
    pub cols: u16,
    pub rows: u16,
    pub cursor_col: u16,
    pub cursor_row: u16,
    pub cursor_visible: bool,
    pub alt: bool,
    pub app_cursor: bool,
    pub bracketed_paste: bool,
    pub mouse_mode: u16,
    pub cells: Vec<Cell>,
    pub scrollback_len: u32,
}

impl Screen {
    pub fn row(&self, row: u16) -> &[Cell] {
        let width = self.cols as usize;
        let start = row as usize * width;
        self.cells.get(start..start + width).unwrap_or_default()
    }
}

impl Term {
    pub fn new(cols: u16, rows: u16, scrollback_lines: usize, scrollback_bytes_cap: usize) -> Self {
        let cols = cols.max(1) as usize;
        let rows = rows.max(1) as usize;
        let pen = Pen::new();
        Self {
            cols,
            rows,
            primary: Grid::new(cols, rows, pen),
            alt: Grid::new(cols, rows, pen),
            alt_on: false,
            row: 0,
            col: 0,
            saved_row: 0,
            saved_col: 0,
            pen,
            scroll_top: 0,
            scroll_bot: rows - 1,
            wrap: true,
            wrap_pending: false,
            cursor_visible: true,
            app_cursor: false,
            mouse_mode: 0,
            bracketed_paste: false,
            origin: false,
            state: State::Ground,
            csi: Vec::new(),
            osc: Vec::new(),
            utf8: [0; 4],
            utf8_len: 0,
            utf8_need: 0,
            charset_graphics: false,
            scrollback: VecDeque::new(),
            scrollback_bytes: 0,
            scrollback_lines: scrollback_lines.max(1),
            scrollback_bytes_cap: scrollback_bytes_cap.max(4096),
            replies: Vec::new(),
        }
    }

    pub fn cols(&self) -> u16 {
        self.cols as u16
    }

    pub fn rows(&self) -> u16 {
        self.rows as u16
    }

    pub fn cursor(&self) -> (u16, u16) {
        (self.col as u16, self.row as u16)
    }

    pub fn alt_screen(&self) -> bool {
        self.alt_on
    }

    pub fn bracketed_paste(&self) -> bool {
        self.bracketed_paste
    }

    pub fn scrollback_len(&self) -> usize {
        self.scrollback.len()
    }

    pub fn take_replies(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.replies)
    }

    pub fn load_screen(&mut self, screen: &Screen) {
        if screen.cols as usize != self.cols || screen.rows as usize != self.rows {
            self.resize(screen.cols, screen.rows);
        }
        // Select the snapshot's screen before copying cells into it.
        self.alt_on = screen.alt;
        let grid = self.grid_mut();
        for (i, cell) in screen.cells.iter().enumerate() {
            if i < grid.cells.len() {
                grid.cells[i] = *cell;
            }
        }
        self.col = (screen.cursor_col as usize).min(self.cols - 1);
        self.row = (screen.cursor_row as usize).min(self.rows - 1);
        self.wrap_pending = false;
        self.cursor_visible = screen.cursor_visible;
        self.app_cursor = screen.app_cursor;
        self.bracketed_paste = screen.bracketed_paste;
        self.mouse_mode = screen.mouse_mode;
    }

    pub fn feed(&mut self, data: &[u8]) {
        for &b in data {
            self.feed_byte(b);
        }
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        let cols = cols.max(1) as usize;
        let rows = rows.max(1) as usize;
        if cols == self.cols && rows == self.rows {
            return;
        }
        // Prefer dropping blank rows under the cursor before scrolling content away.
        if rows < self.rows {
            self.shrink_rows(rows);
        }
        let spilled = self.primary.resize(cols, rows, self.pen, self.row);
        if !self.alt_on {
            for line in spilled {
                self.push_scrollback(line);
            }
        }
        self.alt.resize(cols, rows, self.pen, self.row);
        self.cols = cols;
        self.rows = rows;
        self.scroll_top = 0;
        self.scroll_bot = rows - 1;
        if self.row >= rows {
            self.row = rows - 1;
        }
        if self.col >= cols {
            self.col = cols - 1;
        }
        self.wrap_pending = false;
    }

    fn shrink_rows(&mut self, rows: usize) {
        while self.primary.rows > rows {
            let last = self.primary.rows - 1;
            let blank = (0..self.primary.cols).all(|c| self.primary.get(last, c).is_blank());
            if !blank || self.row >= last {
                break;
            }
            self.primary.rows -= 1;
            self.primary
                .cells
                .truncate(self.primary.rows * self.primary.cols);
        }
        self.rows = self.primary.rows;
    }

    pub fn screen(&self) -> Screen {
        let grid = self.grid();
        Screen {
            cols: self.cols as u16,
            rows: self.rows as u16,
            cursor_col: self.col as u16,
            cursor_row: self.row as u16,
            cursor_visible: self.cursor_visible,
            alt: self.alt_on,
            app_cursor: self.app_cursor,
            bracketed_paste: self.bracketed_paste,
            mouse_mode: self.mouse_mode,
            cells: grid.cells.clone(),
            scrollback_len: self.scrollback.len() as u32,
        }
    }

    pub fn plain_text(&self) -> String {
        let grid = self.grid();
        let mut out = String::new();
        for r in 0..self.rows {
            let mut line = String::new();
            for c in 0..self.cols {
                let cell = grid.get(r, c);
                if cell.width == 0 {
                    continue;
                }
                line.push(cell.ch);
            }
            out.push_str(line.trim_end());
            out.push('\n');
        }
        out
    }

    pub fn history_lines(&self, offset: usize, count: usize) -> Vec<Vec<Cell>> {
        if count == 0 || self.scrollback.is_empty() {
            return Vec::new();
        }
        let end = self.scrollback.len().saturating_sub(offset);
        let start = end.saturating_sub(count);
        self.scrollback
            .iter()
            .skip(start)
            .take(end - start)
            .cloned()
            .collect()
    }

    pub fn history_text(&self, offset: usize, count: usize) -> String {
        let mut out = String::new();
        for line in self.history_lines(offset, count) {
            let mut s = String::new();
            for cell in line {
                if cell.width == 0 {
                    continue;
                }
                s.push(cell.ch);
            }
            out.push_str(s.trim_end());
            out.push('\n');
        }
        out
    }

    fn grid(&self) -> &Grid {
        if self.alt_on {
            &self.alt
        } else {
            &self.primary
        }
    }

    fn grid_mut(&mut self) -> &mut Grid {
        if self.alt_on {
            &mut self.alt
        } else {
            &mut self.primary
        }
    }

    fn feed_byte(&mut self, b: u8) {
        match self.state {
            State::Utf8 => self.feed_utf8(b),
            State::Esc => self.feed_esc(b),
            State::Csi => self.feed_csi(b),
            State::Osc => self.feed_osc(b),
            State::Charset => {
                self.charset_graphics = b == b'0';
                self.state = State::Ground;
            }
            State::Ground => self.feed_ground(b),
        }
    }

    fn feed_ground(&mut self, b: u8) {
        match b {
            0x00 | 0x07 | 0x7f => {}
            0x08 => {
                self.wrap_pending = false;
                if self.col > 0 {
                    self.col -= 1;
                }
            }
            0x09 => {
                let next = ((self.col / 8) + 1) * 8;
                self.col = next.min(self.cols - 1);
            }
            0x0a..=0x0c => {
                self.wrap_pending = false;
                self.line_feed();
            }
            0x0d => {
                self.wrap_pending = false;
                self.col = 0;
            }
            0x1b => self.state = State::Esc,
            0x0e | 0x0f => {}
            0x20..=0x7e => {
                let ch = if self.charset_graphics {
                    graphics_char(b)
                } else {
                    b as char
                };
                self.put_char(ch);
            }
            0x80..=0xff => self.start_utf8(b),
            _ => {}
        }
    }

    fn start_utf8(&mut self, b: u8) {
        let need = if b & 0xe0 == 0xc0 {
            2
        } else if b & 0xf0 == 0xe0 {
            3
        } else if b & 0xf8 == 0xf0 {
            4
        } else {
            self.put_char('\u{fffd}');
            return;
        };
        self.utf8[0] = b;
        self.utf8_len = 1;
        self.utf8_need = need;
        self.state = State::Utf8;
    }

    fn feed_utf8(&mut self, b: u8) {
        if b & 0xc0 != 0x80 {
            self.state = State::Ground;
            self.put_char('\u{fffd}');
            self.feed_byte(b);
            return;
        }
        self.utf8[self.utf8_len] = b;
        self.utf8_len += 1;
        if self.utf8_len == self.utf8_need {
            let ch = std::str::from_utf8(&self.utf8[..self.utf8_len])
                .ok()
                .and_then(|s| s.chars().next())
                .unwrap_or('\u{fffd}');
            self.state = State::Ground;
            self.put_char(ch);
        }
    }

    fn feed_esc(&mut self, b: u8) {
        self.state = State::Ground;
        match b {
            b'[' => {
                self.csi.clear();
                self.state = State::Csi;
            }
            b']' => {
                self.osc.clear();
                self.state = State::Osc;
            }
            b'(' | b')' => self.state = State::Charset,
            b'7' => self.save_cursor(),
            b'8' => self.restore_cursor(),
            b'D' => self.line_feed(),
            b'E' => {
                self.col = 0;
                self.line_feed();
            }
            b'M' => self.reverse_index(),
            b'c' => self.reset(),
            _ => {}
        }
    }

    fn feed_csi(&mut self, b: u8) {
        if (0x40..=0x7e).contains(&b) {
            self.state = State::Ground;
            let body = String::from_utf8_lossy(&self.csi).into_owned();
            self.dispatch_csi(&body, b);
            self.csi.clear();
            return;
        }
        if self.csi.len() < 64 {
            self.csi.push(b);
        } else {
            self.state = State::Ground;
            self.csi.clear();
        }
    }

    fn feed_osc(&mut self, b: u8) {
        if b == 0x07 {
            self.state = State::Ground;
            self.osc.clear();
            return;
        }
        if b == 0x1b {
            self.state = State::Esc;
            self.osc.clear();
            return;
        }
        if self.osc.len() < 1024 {
            self.osc.push(b);
        }
    }

    fn dispatch_csi(&mut self, body: &str, cmd: u8) {
        if matches!(
            cmd,
            b'A' | b'B' | b'C' | b'D' | b'G' | b'd' | b'H' | b'f' | b'J' | b'K' | b'r'
        ) {
            self.wrap_pending = false;
        }
        let private = body.starts_with('?');
        let raw = if private { &body[1..] } else { body };
        let params = parse_params(raw);
        let p = |i: usize, default: usize| -> usize {
            params
                .get(i)
                .copied()
                .filter(|v| *v != 0)
                .unwrap_or(default)
        };
        match cmd {
            b'A' => self.row = self.row.saturating_sub(p(0, 1)),
            b'B' => self.row = (self.row + p(0, 1)).min(self.rows - 1),
            b'C' => self.col = (self.col + p(0, 1)).min(self.cols - 1),
            b'D' => self.col = self.col.saturating_sub(p(0, 1)),
            b'G' => self.col = p(0, 1).saturating_sub(1).min(self.cols - 1),
            b'd' => self.row = p(0, 1).saturating_sub(1).min(self.rows - 1),
            b'H' | b'f' => {
                let row = p(0, 1).saturating_sub(1);
                let col = p(1, 1).saturating_sub(1);
                self.row = if self.origin {
                    (self.scroll_top + row).min(self.scroll_bot)
                } else {
                    row.min(self.rows - 1)
                };
                self.col = col.min(self.cols - 1);
            }
            b'J' => self.erase_display(params.first().copied().unwrap_or(0)),
            b'K' => self.erase_line(params.first().copied().unwrap_or(0)),
            b'm' => self.apply_sgr(&params),
            b'r' => {
                let top = p(0, 1).saturating_sub(1);
                let bot = params
                    .get(1)
                    .copied()
                    .filter(|v| *v != 0)
                    .unwrap_or(self.rows)
                    .saturating_sub(1)
                    .min(self.rows - 1);
                if top < bot {
                    self.scroll_top = top;
                    self.scroll_bot = bot;
                    self.row = if self.origin { self.scroll_top } else { 0 };
                    self.col = 0;
                }
            }
            b'h' => self.set_mode(private, &params, true),
            b'l' => self.set_mode(private, &params, false),
            b'@' => self.insert_chars(p(0, 1)),
            b'P' => self.delete_chars(p(0, 1)),
            b'X' => self.erase_chars(p(0, 1)),
            b'L' => self.insert_lines(p(0, 1)),
            b'M' => self.delete_lines(p(0, 1)),
            b'S' => self.scroll_up(p(0, 1)),
            b'T' => self.scroll_down(p(0, 1)),
            b'n' => self.device_status(params.first().copied().unwrap_or(0)),
            b'c' => self.replies.extend_from_slice(b"\x1b[?1;2c"),
            b's' => self.save_cursor(),
            b'u' => {
                // CSI u restores the cursor. CSI ? u is the kitty keyboard
                // query Claude Code sends; treating that as a restore jumps
                // the cursor back and overwrites earlier text.
                if body.starts_with('?') {
                    self.replies.extend_from_slice(b"\x1b[?0u");
                } else if !body.starts_with('>') && !body.starts_with('=') && !body.starts_with('<')
                {
                    self.restore_cursor();
                }
            }
            _ => {}
        }
    }

    fn set_mode(&mut self, private: bool, params: &[usize], enable: bool) {
        if !private {
            return;
        }
        for &mode in params {
            match mode {
                1 => self.app_cursor = enable,
                6 => self.origin = enable,
                7 => self.wrap = enable,
                25 => self.cursor_visible = enable,
                47 | 1047 => self.set_alt(enable, false),
                1049 => self.set_alt(enable, true),
                1000 | 1002 | 1003 => {
                    self.mouse_mode = if enable { mode as u16 } else { 0 };
                }
                2004 => self.bracketed_paste = enable,
                _ => {}
            }
        }
    }

    fn set_alt(&mut self, enable: bool, clear: bool) {
        if enable == self.alt_on {
            if enable && clear {
                self.alt.clear(self.pen);
            }
            return;
        }
        if enable {
            self.save_cursor();
            self.alt_on = true;
            if clear {
                self.alt.clear(Pen::new());
            }
            self.row = 0;
            self.col = 0;
        } else {
            self.alt_on = false;
            self.restore_cursor();
        }
        self.scroll_top = 0;
        self.scroll_bot = self.rows - 1;
    }

    fn apply_sgr(&mut self, params: &[usize]) {
        if params.is_empty() {
            self.pen = Pen::new();
            return;
        }
        let mut i = 0;
        while i < params.len() {
            match params[i] {
                0 => self.pen = Pen::new(),
                1 => self.pen.attrs |= ATTR_BOLD,
                2 => self.pen.attrs |= ATTR_DIM,
                3 => self.pen.attrs |= ATTR_ITALIC,
                4 => self.pen.attrs |= ATTR_UNDERLINE,
                7 => self.pen.attrs |= ATTR_REVERSE,
                8 => self.pen.attrs |= ATTR_INVISIBLE,
                22 => self.pen.attrs &= !(ATTR_BOLD | ATTR_DIM),
                23 => self.pen.attrs &= !ATTR_ITALIC,
                24 => self.pen.attrs &= !ATTR_UNDERLINE,
                27 => self.pen.attrs &= !ATTR_REVERSE,
                28 => self.pen.attrs &= !ATTR_INVISIBLE,
                30..=37 => self.pen.fg = Color::Indexed((params[i] - 30) as u8),
                39 => self.pen.fg = Color::Default,
                40..=47 => self.pen.bg = Color::Indexed((params[i] - 40) as u8),
                49 => self.pen.bg = Color::Default,
                90..=97 => self.pen.fg = Color::Indexed((params[i] - 90 + 8) as u8),
                100..=107 => self.pen.bg = Color::Indexed((params[i] - 100 + 8) as u8),
                38 | 48 => {
                    let fg = params[i] == 38;
                    if params.get(i + 1) == Some(&5) {
                        if let Some(&n) = params.get(i + 2) {
                            let color = Color::Indexed(n.min(255) as u8);
                            if fg {
                                self.pen.fg = color;
                            } else {
                                self.pen.bg = color;
                            }
                            i += 2;
                        }
                    } else if params.get(i + 1) == Some(&2) {
                        if let (Some(&r), Some(&g), Some(&b)) =
                            (params.get(i + 2), params.get(i + 3), params.get(i + 4))
                        {
                            let color =
                                Color::Rgb(r.min(255) as u8, g.min(255) as u8, b.min(255) as u8);
                            if fg {
                                self.pen.fg = color;
                            } else {
                                self.pen.bg = color;
                            }
                            i += 4;
                        }
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }

    fn put_char(&mut self, ch: char) {
        let width = char_width(ch);
        if width == 0 {
            return;
        }
        if self.wrap_pending && self.wrap {
            self.wrap_pending = false;
            self.col = 0;
            self.line_feed();
        }
        if self.col + width > self.cols {
            if self.wrap {
                self.col = 0;
                self.line_feed();
            } else {
                self.col = self.cols.saturating_sub(width);
            }
        }
        let row = self.row;
        let col = self.col;
        let cell = Cell {
            ch,
            width: width as u8,
            fg: self.pen.fg,
            bg: self.pen.bg,
            attrs: self.pen.attrs,
        };
        {
            let grid = self.grid_mut();
            grid.set(row, col, cell);
            if width == 2 && col + 1 < grid.cols {
                grid.set(
                    row,
                    col + 1,
                    Cell {
                        ch: ' ',
                        width: 0,
                        fg: cell.fg,
                        bg: cell.bg,
                        attrs: cell.attrs,
                    },
                );
            }
        }
        self.col += width;
        if self.col >= self.cols {
            self.col = self.cols - 1;
            self.wrap_pending = self.wrap;
        }
    }

    fn line_feed(&mut self) {
        if self.row == self.scroll_bot {
            self.scroll_up(1);
        } else if self.row + 1 < self.rows {
            self.row += 1;
        }
    }

    fn reverse_index(&mut self) {
        if self.row == self.scroll_top {
            self.scroll_down(1);
        } else if self.row > 0 {
            self.row -= 1;
        }
    }

    fn scroll_up(&mut self, n: usize) {
        let n = n.clamp(1, self.scroll_bot + 1 - self.scroll_top);
        if !self.alt_on && self.scroll_top == 0 {
            for r in 0..n {
                self.push_scrollback(self.primary.row_cells(r));
            }
        }
        let start = self.scroll_top * self.cols;
        let end = (self.scroll_bot + 1) * self.cols;
        let shift = n * self.cols;
        let blank = Cell::blank(self.pen);
        let cells = &mut self.grid_mut().cells;
        cells.copy_within(start + shift..end, start);
        cells[end - shift..end].fill(blank);
    }

    fn scroll_down(&mut self, n: usize) {
        let n = n.clamp(1, self.scroll_bot + 1 - self.scroll_top);
        let start = self.scroll_top * self.cols;
        let end = (self.scroll_bot + 1) * self.cols;
        let shift = n * self.cols;
        let blank = Cell::blank(self.pen);
        let cells = &mut self.grid_mut().cells;
        cells.copy_within(start..end - shift, start + shift);
        cells[start..start + shift].fill(blank);
    }

    fn erase_display(&mut self, mode: usize) {
        let row = self.row;
        let col = self.col;
        let rows = self.rows;
        let cols = self.cols;
        let pen = self.pen;
        match mode {
            1 => {
                for r in 0..row {
                    self.clear_row(r, 0, cols);
                }
                self.clear_row(row, 0, col + 1);
            }
            2 | 3 => {
                self.grid_mut().clear(pen);
            }
            _ => {
                self.clear_row(row, col, cols);
                for r in row + 1..rows {
                    self.clear_row(r, 0, cols);
                }
            }
        }
    }

    fn erase_line(&mut self, mode: usize) {
        let row = self.row;
        let col = self.col;
        let cols = self.cols;
        match mode {
            1 => self.clear_row(row, 0, col + 1),
            2 => self.clear_row(row, 0, cols),
            _ => self.clear_row(row, col, cols),
        }
    }

    fn clear_row(&mut self, row: usize, start: usize, end: usize) {
        let pen = self.pen;
        let cols = self.cols;
        let grid = self.grid_mut();
        for c in start..end.min(cols) {
            grid.set(row, c, Cell::blank(pen));
        }
    }

    fn insert_chars(&mut self, n: usize) {
        let row = self.row;
        let col = self.col;
        let cols = self.cols;
        let pen = self.pen;
        let grid = self.grid_mut();
        for c in (col..cols).rev() {
            if c >= col + n {
                let cell = grid.get(row, c - n);
                grid.set(row, c, cell);
            } else {
                grid.set(row, c, Cell::blank(pen));
            }
        }
    }

    fn delete_chars(&mut self, n: usize) {
        let row = self.row;
        let col = self.col;
        let cols = self.cols;
        let pen = self.pen;
        let grid = self.grid_mut();
        for c in col..cols {
            if c + n < cols {
                let cell = grid.get(row, c + n);
                grid.set(row, c, cell);
            } else {
                grid.set(row, c, Cell::blank(pen));
            }
        }
    }

    fn erase_chars(&mut self, n: usize) {
        let end = (self.col + n).min(self.cols);
        self.clear_row(self.row, self.col, end);
    }

    fn insert_lines(&mut self, n: usize) {
        if self.row < self.scroll_top || self.row > self.scroll_bot {
            return;
        }
        let saved_top = self.scroll_top;
        self.scroll_top = self.row;
        self.scroll_down(n);
        self.scroll_top = saved_top;
    }

    fn delete_lines(&mut self, n: usize) {
        if self.row < self.scroll_top || self.row > self.scroll_bot {
            return;
        }
        let saved_top = self.scroll_top;
        self.scroll_top = self.row;
        self.scroll_up(n);
        self.scroll_top = saved_top;
    }

    fn device_status(&mut self, mode: usize) {
        match mode {
            5 => self.replies.extend_from_slice(b"\x1b[0n"),
            6 => {
                let reply = format!("\x1b[{};{}R", self.row + 1, self.col + 1);
                self.replies.extend_from_slice(reply.as_bytes());
            }
            _ => {}
        }
    }

    fn save_cursor(&mut self) {
        self.saved_row = self.row;
        self.saved_col = self.col;
        self.wrap_pending = false;
    }

    fn restore_cursor(&mut self) {
        self.row = self.saved_row.min(self.rows - 1);
        self.col = self.saved_col.min(self.cols - 1);
    }

    fn reset(&mut self) {
        let lines = self.scrollback_lines;
        let bytes = self.scrollback_bytes_cap;
        let cols = self.cols as u16;
        let rows = self.rows as u16;
        *self = Term::new(cols, rows, lines, bytes);
    }

    fn push_scrollback(&mut self, line: Vec<Cell>) {
        // Resizes leave lines of different widths. Charge each just once,
        // rather than walking the entire history for every line of output.
        self.scrollback_bytes += std::mem::size_of_val(line.as_slice());
        self.scrollback.push_back(line);
        while self.scrollback.len() > self.scrollback_lines
            || (self.scrollback_bytes > self.scrollback_bytes_cap && self.scrollback.len() > 1)
        {
            let old = self.scrollback.pop_front().unwrap();
            self.scrollback_bytes -= std::mem::size_of_val(old.as_slice());
        }
    }
}

fn parse_params(raw: &str) -> Vec<usize> {
    if raw.is_empty() {
        return Vec::new();
    }
    raw.split(';')
        .map(|part| {
            let digits: String = part.chars().filter(|c| c.is_ascii_digit()).collect();
            digits.parse().unwrap_or(0)
        })
        .collect()
}

fn graphics_char(b: u8) -> char {
    match b {
        b'j' => '┘',
        b'k' => '┐',
        b'l' => '┌',
        b'm' => '└',
        b'n' => '┼',
        b'q' => '─',
        b't' => '├',
        b'u' => '┤',
        b'v' => '┴',
        b'w' => '┬',
        b'x' => '│',
        _ => b as char,
    }
}

pub fn char_width(ch: char) -> usize {
    let c = ch as u32;
    if c == 0 || c < 32 || (0x7f..0xa0).contains(&c) {
        return 0;
    }
    if (0x300..=0x36f).contains(&c)
        || (0x1ab0..=0x1aff).contains(&c)
        || (0x1dc0..=0x1dff).contains(&c)
        || (0x20d0..=0x20ff).contains(&c)
        || (0xfe20..=0xfe2f).contains(&c)
    {
        return 0;
    }
    if (0x1100..=0x115f).contains(&c)
        || c == 0x2329
        || c == 0x232a
        || (0x2e80..=0xa4cf).contains(&c) && c != 0x303f
        || (0xac00..=0xd7a3).contains(&c)
        || (0xf900..=0xfaff).contains(&c)
        || (0xfe10..=0xfe19).contains(&c)
        || (0xfe30..=0xfe6f).contains(&c)
        || (0xff00..=0xff60).contains(&c)
        || (0xffe0..=0xffe6).contains(&c)
        || (0x1f300..=0x1faff).contains(&c)
        || (0x20000..=0x3fffd).contains(&c)
    {
        return 2;
    }
    1
}

pub fn encode_screen(screen: &Screen) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&screen.cols.to_be_bytes());
    out.extend_from_slice(&screen.rows.to_be_bytes());
    out.extend_from_slice(&screen.cursor_col.to_be_bytes());
    out.extend_from_slice(&screen.cursor_row.to_be_bytes());
    let mut flags = 0u8;
    if screen.cursor_visible {
        flags |= 1;
    }
    if screen.alt {
        flags |= 2;
    }
    if screen.app_cursor {
        flags |= 4;
    }
    if screen.bracketed_paste {
        flags |= 8;
    }
    out.push(flags);
    out.extend_from_slice(&screen.scrollback_len.to_be_bytes());
    out.extend_from_slice(&(screen.cells.len() as u32).to_be_bytes());
    for cell in &screen.cells {
        encode_cell(&mut out, *cell);
    }
    // Trailing mouse mode. Older clients ignore bytes after the cells.
    out.extend_from_slice(&screen.mouse_mode.to_be_bytes());
    out
}

pub fn decode_screen(data: &[u8]) -> Result<Screen, String> {
    if data.len() < 17 {
        return Err("short screen snapshot".into());
    }
    let cols = u16::from_be_bytes([data[0], data[1]]);
    let rows = u16::from_be_bytes([data[2], data[3]]);
    let cursor_col = u16::from_be_bytes([data[4], data[5]]);
    let cursor_row = u16::from_be_bytes([data[6], data[7]]);
    let flags = data[8];
    let scrollback_len = u32::from_be_bytes([data[9], data[10], data[11], data[12]]);
    let count = u32::from_be_bytes([data[13], data[14], data[15], data[16]]) as usize;
    let mut i = 17;
    let mut cells = Vec::with_capacity(count);
    for _ in 0..count {
        let (cell, next) = decode_cell(data, i)?;
        cells.push(cell);
        i = next;
    }
    let mouse_mode = if data.len() >= i + 2 {
        u16::from_be_bytes([data[i], data[i + 1]])
    } else {
        0
    };
    Ok(Screen {
        cols,
        rows,
        cursor_col,
        cursor_row,
        cursor_visible: flags & 1 != 0,
        alt: flags & 2 != 0,
        app_cursor: flags & 4 != 0,
        bracketed_paste: flags & 8 != 0,
        mouse_mode,
        cells,
        scrollback_len,
    })
}

fn encode_cell(out: &mut Vec<u8>, cell: Cell) {
    out.extend_from_slice(&(cell.ch as u32).to_be_bytes());
    out.push(cell.width);
    out.push(cell.attrs);
    encode_color(out, cell.fg);
    encode_color(out, cell.bg);
}

fn decode_cell(data: &[u8], mut i: usize) -> Result<(Cell, usize), String> {
    if i + 6 > data.len() {
        return Err("short cell".into());
    }
    let ch = char::from_u32(u32::from_be_bytes([
        data[i],
        data[i + 1],
        data[i + 2],
        data[i + 3],
    ]))
    .unwrap_or('\u{fffd}');
    let width = data[i + 4];
    let attrs = data[i + 5];
    i += 6;
    let (fg, next) = decode_color(data, i)?;
    let (bg, next) = decode_color(data, next)?;
    Ok((
        Cell {
            ch,
            width,
            fg,
            bg,
            attrs,
        },
        next,
    ))
}

fn encode_color(out: &mut Vec<u8>, color: Color) {
    match color {
        Color::Default => out.push(0),
        Color::Indexed(n) => {
            out.push(1);
            out.push(n);
        }
        Color::Rgb(r, g, b) => {
            out.push(2);
            out.push(r);
            out.push(g);
            out.push(b);
        }
    }
}

fn decode_color(data: &[u8], i: usize) -> Result<(Color, usize), String> {
    let kind = *data.get(i).ok_or_else(|| "short color".to_string())?;
    match kind {
        0 => Ok((Color::Default, i + 1)),
        1 => {
            let n = *data.get(i + 1).ok_or_else(|| "short color".to_string())?;
            Ok((Color::Indexed(n), i + 2))
        }
        2 => {
            if i + 3 >= data.len() {
                return Err("short color".into());
            }
            Ok((Color::Rgb(data[i + 1], data[i + 2], data[i + 3]), i + 4))
        }
        _ => Err("bad color".into()),
    }
}

pub fn encode_lines(lines: &[Vec<Cell>], cols: u16) -> Vec<u8> {
    let rows = lines.len() as u16;
    let mut cells = Vec::new();
    for line in lines {
        for c in 0..cols as usize {
            cells.push(line.get(c).copied().unwrap_or(Cell {
                ch: ' ',
                width: 1,
                fg: Color::Default,
                bg: Color::Default,
                attrs: 0,
            }));
        }
    }
    encode_screen(&Screen {
        cols,
        rows,
        cursor_col: 0,
        cursor_row: 0,
        cursor_visible: false,
        alt: false,
        app_cursor: false,
        bracketed_paste: false,
        mouse_mode: 0,
        cells,
        scrollback_len: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_text_and_color() {
        let mut t = Term::new(20, 4, 100, 64 * 1024);
        t.feed(b"\x1b[31mRED\x1b[0m");
        let s = t.screen();
        assert_eq!(s.cells[0].ch, 'R');
        assert_eq!(s.cells[0].fg, Color::Indexed(1));
        assert_eq!(s.cells[2].ch, 'D');
        assert!(t.plain_text().contains("RED"));
    }

    #[test]
    fn kitty_keyboard_query_does_not_restore_the_cursor() {
        let mut t = Term::new(40, 4, 20, 4096);
        t.feed(b"\x1b7Welcome\r\n\x1b[?u\x1b[2GLet's");
        let text = t.plain_text();
        assert!(text.contains("Welcome"), "{text}");
        assert!(text.contains("Let's"), "{text}");
        assert!(!text.contains("WLet's"), "{text}");
        let reply = t.take_replies();
        assert!(reply.windows(4).any(|w| w == b"\x1b[?0"), "{reply:?}");
    }

    #[test]
    fn cursor_and_alt_screen() {
        let mut t = Term::new(10, 4, 100, 64 * 1024);
        t.feed(b"hello");
        t.feed(b"\x1b[?1049h\x1b[2J\x1b[HALT");
        assert!(t.alt_screen());
        assert!(t.plain_text().contains("ALT"));
        t.feed(b"\x1b[?1049l");
        assert!(!t.alt_screen());
        assert!(t.plain_text().contains("hello"));
        assert_eq!(t.cursor(), (5, 0));
    }

    #[test]
    fn wide_char_takes_two_cells() {
        let mut t = Term::new(10, 2, 10, 4096);
        t.feed("漢".as_bytes());
        let s = t.screen();
        assert_eq!(s.cells[0].ch, '漢');
        assert_eq!(s.cells[0].width, 2);
        assert_eq!(s.cells[1].width, 0);
        assert_eq!(t.cursor(), (2, 0));
    }

    #[test]
    fn scrollback_keeps_lines() {
        let mut t = Term::new(8, 2, 10, 64 * 1024);
        t.feed(b"one\r\ntwo\r\nthree\r\n");
        assert!(t.scrollback_len() >= 1);
        let hist = t.history_text(0, 10);
        assert!(hist.contains("one"), "{hist}");
    }

    #[test]
    fn scrolling_respects_margins_and_only_saves_displaced_primary_rows() {
        let mut t = Term::new(6, 5, 20, 4096);
        t.feed(b"A\r\nB\r\nC\r\nD\r\nE\x1b[2;4r\x1b[2S");
        assert_eq!(t.plain_text(), "A\nD\n\n\nE\n");
        t.feed(b"\x1b[2T");
        assert_eq!(t.plain_text(), "A\n\n\nD\nE\n");
        assert_eq!(t.scrollback_len(), 0);
        t.feed(b"\x1b[?1049halt\x1b[2S\x1b[?1049l\x1b[99S");
        assert_eq!(t.history_text(0, 20), "A\n\n\nD\nE\n");
        assert_eq!(t.plain_text(), "\n\n\n\n\n");
    }

    #[test]
    fn history_budget_accounts_for_the_width_of_each_saved_line() {
        let mut t = Term::new(80, 1, 4, 4096);
        t.feed(b"A\r\nB\r\nC\r\n");
        assert_eq!(t.history_text(0, 9), "A\nB\nC\n");
        t.resize(160, 1);
        t.feed(b"D\r\n");
        assert_eq!(t.history_text(0, 9), "C\nD\n");
        t.resize(16, 1);
        t.feed(b"E\r\nF\r\nG\r\n");
        assert_eq!(t.history_text(0, 9), "D\nE\nF\nG\n");
    }

    #[test]
    fn snapshot_round_trip() {
        let mut t = Term::new(12, 3, 10, 4096);
        t.feed(b"\x1b[32mgo\x1b[0m");
        let encoded = encode_screen(&t.screen());
        let decoded = decode_screen(&encoded).unwrap();
        assert_eq!(decoded.cells[0].ch, 'g');
        assert_eq!(decoded.cells[0].fg, Color::Indexed(2));
    }

    #[test]
    fn shrink_keeps_top_output() {
        let mut t = Term::new(20, 6, 20, 4096);
        t.feed(b"HELLO");
        t.resize(20, 4);
        assert!(t.plain_text().contains("HELLO"), "{}", t.plain_text());
    }

    #[test]
    fn shrink_keeps_alternate_screen_top() {
        let mut t = Term::new(20, 6, 20, 4096);
        t.feed(b"\x1b[?1049h\x1b[HALT-SCREEN");
        t.resize(16, 4);
        assert!(t.alt_screen());
        assert!(t.plain_text().contains("ALT-SCREEN"), "{}", t.plain_text());
    }

    #[test]
    fn load_screen_restores_alternate_screen() {
        let mut src = Term::new(12, 3, 10, 4096);
        src.feed(b"\x1b[?1049h\x1b[HALT");
        let snap = src.screen();
        let mut dst = Term::new(12, 3, 10, 4096);
        dst.load_screen(&snap);
        assert!(dst.alt_screen());
        assert!(dst.plain_text().contains("ALT"), "{}", dst.plain_text());
    }

    #[test]
    fn wraps_after_last_column() {
        let mut t = Term::new(4, 3, 10, 4096);
        t.feed(b"abcdZ");
        let text = t.plain_text();
        assert!(text.starts_with("abcd\nZ"), "{text}");
        assert_eq!(t.cursor(), (1, 1));
    }

    #[test]
    fn answers_cursor_report() {
        let mut t = Term::new(10, 3, 10, 4096);
        t.feed(b"ab\x1b[6n");
        assert_eq!(t.take_replies(), b"\x1b[1;3R");
    }
}
