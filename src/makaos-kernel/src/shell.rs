//! The shell: screen layout, line editor and command dispatch.
//!
//! Layout on the 80x25 text screen:
//!
//! ```text
//!  row 0         title bar (cyan) with live clock
//!  row 1         output area
//!  row 2..=19    scrollable output
//!  row 20        prompt line
//!  row 21        separator
//!  row 22..=24   status bar (keys, theme, hints)
//! ```

use crate::commands::{self, Completion};
use crate::hotkey;

use crate::interrupts::{self, TICKS};
use crate::keyboard::{self, Key};
use crate::text::{self, MAX_LINE};
use crate::vga::{attr, Cell, Color, SCREEN, HEIGHT, WIDTH};
use core::sync::atomic::Ordering;

/// First output row.
pub const VIEW_TOP: usize = 2;
/// Number of visible output rows.
pub const VIEW_ROWS: usize = 17;
/// Row of the prompt.
pub const PROMPT_ROW: usize = 20;
/// Row of the separator line.
pub const SEP_ROW: usize = 21;

const MAX_OUTPUT: usize = 512;
const MAX_HISTORY: usize = 32;

/// One output line.
#[derive(Clone, Copy)]
pub struct Line {
    pub len: usize,
    pub buf: [u8; MAX_LINE],
    pub color: u8,
}

impl Line {
    pub const fn new() -> Line {
        Line { len: 0, buf: [0; MAX_LINE], color: Color::LightGray.0 }
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }
}

/// The whole screen contents, rebuilt from scratch on each redraw.
pub struct Grid {
    pub cells: [[Cell; WIDTH]; HEIGHT],
}

impl Grid {
    pub fn text(&mut self, row: usize, col: usize, s: &str, fg: Color, bg: Color) {
        for (i, b) in s.bytes().enumerate() {
            let x = col + i;
            if x >= WIDTH {
                break;
            }
            self.cells[row][x] = Cell { ch: b, attr: attr(fg, bg) };
        }
    }

    pub fn fill(&mut self, row: usize, ch: u8, fg: Color, bg: Color) {
        for x in 0..WIDTH {
            self.cells[row][x] = Cell { ch, attr: attr(fg, bg) };
        }
    }
}

pub struct Shell {
    lines: [Line; MAX_OUTPUT],
    head: usize,
    count: usize,
    scroll_back: usize,

    input: Line,
    history: [Line; MAX_HISTORY],
    history_count: usize,
    history_cursor: usize,

    pub prompt: Line,
    pub force_redraw: bool,

    /// Theme: (title bg, title fg, prompt fg, accent).
    pub theme: u8,
}

pub static SHELL: crate::spin_mutex::Mutex<Shell> = crate::spin_mutex::Mutex::new(Shell::new());

impl Shell {
    pub const fn new() -> Shell {
        Shell {
            lines: [Line::new(); MAX_OUTPUT],
            head: 0,
            count: 0,
            scroll_back: 0,
            input: Line::new(),
            history: [Line::new(); MAX_HISTORY],
            history_count: 0,
            history_cursor: 0,
            prompt: Line::new(),
            force_redraw: true,
            theme: 0,
        }
    }

    // --- output ---------------------------------------------------------

    /// Mirror one line to the serial port.
    ///
    /// On a headless test rig the serial log is the only way to see what the
    /// shell said, and on real hardware it is the only way to capture output
    /// without a screenshot. Every `print*` variant goes through here so the
    /// two channels cannot drift apart -- they did once: `ok`, `warn`, `err`
    /// and `accent` skipped the mirror, so `calc 12 30` produced a visible
    /// answer on screen and nothing at all in the log.
    fn mirror(&self, s: &str) {
        if !s.is_empty() {
            crate::serial::log(s);
        }
    }

    pub fn print(&mut self, s: &str) {
        self.mirror(s);
        self.print_colored(Color::LightGray, s);
    }

    pub fn print_colored(&mut self, color: Color, s: &str) {
        let idx = if self.count < MAX_OUTPUT {
            let i = (self.head + self.count) % MAX_OUTPUT;
            self.count += 1;
            i
        } else {
            let i = self.head;
            self.head = (self.head + 1) % MAX_OUTPUT;
            i
        };
        let line = &mut self.lines[idx];
        line.len = 0;
        line.color = color.0;
        for b in s.bytes() {
            if line.len < MAX_LINE {
                line.buf[line.len] = b;
                line.len += 1;
            }
        }
        self.scroll_back = 0;
    }

    pub fn ok(&mut self, s: &str) {
        self.mirror(s);
        self.print_colored(Color::LightGreen, s);
    }
    pub fn warn(&mut self, s: &str) {
        self.mirror(s);
        self.print_colored(Color::Yellow, s);
    }
    pub fn err(&mut self, s: &str) {
        self.mirror(s);
        self.print_colored(Color::LightRed, s);
    }
    pub fn hint(&mut self, s: &str) {
        self.mirror(s);
        self.print_colored(Color::DarkGray, s);
    }
    pub fn title(&mut self, s: &str) {
        self.mirror(s);
        self.print_colored(Color::LightCyan, s);
    }
    pub fn accent(&mut self, s: &str) {
        self.mirror(s);
        self.print_colored(Color::LightMagenta, s);
    }
    pub fn blank(&mut self) {
        self.print("");
    }

    pub fn clear(&mut self) {
        self.head = 0;
        self.count = 0;
        self.scroll_back = 0;
    }

    // --- input ----------------------------------------------------------

    pub fn set_prompt(&mut self, s: &str) {
        self.prompt.len = 0;
        for b in s.bytes() {
            if self.prompt.len < MAX_LINE {
                self.prompt.buf[self.prompt.len] = b;
                self.prompt.len += 1;
            }
        }
    }

    pub fn insert(&mut self, ch: u8) {
        if self.input.len + 1 < MAX_LINE {
            self.input.buf[self.input.len] = ch;
            self.input.len += 1;
            self.scroll_back = 0;
        }
    }

    pub fn backspace(&mut self) {
        if self.input.len > 0 {
            self.input.len -= 1;
        }
    }

    pub fn input_str(&self) -> &str {
        self.input.as_str()
    }

    pub fn take_input(&mut self) -> Line {
        let mut out = Line::new();
        out.len = self.input.len;
        out.color = self.input.color;
        out.buf[..self.input.len].copy_from_slice(&self.input.buf[..self.input.len]);
        self.input.len = 0;
        out
    }

    pub fn push_history(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        let idx = self.history_count % MAX_HISTORY;
        let line = &mut self.history[idx];
        line.len = 0;
        for b in s.bytes() {
            if line.len < MAX_LINE {
                line.buf[line.len] = b;
                line.len += 1;
            }
        }
        self.history_count += 1;
        self.history_cursor = self.history_count;
    }

    pub fn recall(&mut self, up: bool) {
        if self.history_count == 0 {
            return;
        }
        if up && self.history_cursor > 0 {
            self.history_cursor -= 1;
        } else if !up && self.history_cursor < self.history_count {
            self.history_cursor += 1;
        }
        self.input.len = 0;
        if self.history_cursor < self.history_count {
            let line = self.history[self.history_cursor % MAX_HISTORY];
            self.input.len = line.len;
            self.input.buf[..line.len].copy_from_slice(&line.buf[..line.len]);
        }
        self.scroll_back = 0;
    }

    pub fn scroll(&mut self, up: bool) {
        let max = self.count.saturating_sub(VIEW_ROWS);
        if up && self.scroll_back < max {
            self.scroll_back += 1;
        } else if !up && self.scroll_back > 0 {
            self.scroll_back -= 1;
        }
    }

    // --- drawing --------------------------------------------------------

    pub fn build_grid(&self, grid: &mut Grid) {
        // Blank everything with the default cell.
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                grid.cells[y][x] = Cell::BLANK;
            }
        }

        // Title bar
        let (bg, fg) = match self.theme {
            1 => (Color::LightGreen, Color::Black),
            2 => (Color::LightMagenta, Color::Black),
            3 => (Color::Yellow, Color::Black),
            _ => (Color::LightCyan, Color::Black),
        };
        grid.fill(0, b' ', fg, bg);
        grid.text(0, 1, " MAKAOS ", fg, bg);
        grid.text(0, 9, " a small, quiet text-only system ", fg, bg);

        let ticks = TICKS.load(Ordering::Relaxed);
        let secs = (ticks / 100) as u32;
        let mut clock = text::String::from_str(" ");
        clock.push_u32(secs / 60);
        clock.push(b':');
        if secs % 60 < 10 {
            clock.push(b'0');
        }
        clock.push_u32(secs % 60);
        clock.push_str(" ");
        grid.text(0, WIDTH.saturating_sub(clock.len()), clock.as_str(), fg, bg);
        if crate::keyboard::caps_on() {
            grid.text(
                0,
                WIDTH.saturating_sub(clock.len() + 7),
                " CAPS ",
                Color::Yellow,
                bg,
            );
        }

        grid.fill(1, b' ', Color::DarkGray, Color::DarkGray);

        // Output viewport
        let end = self.count - self.scroll_back;
        let start = end.saturating_sub(VIEW_ROWS);
        for (row, idx) in (start..end).enumerate() {
            let line = self.lines[(self.head + idx) % MAX_OUTPUT];
            grid.text(VIEW_TOP + row, 1, line.as_str(), Color(line.color), Color::Black);
        }
        if self.scroll_back > 0 {
            grid.text(VIEW_TOP, WIDTH - 27, "[ scrolled back: PgDn ]", Color::Yellow, Color::Black);
        }

        // Prompt
        let prompt_fg = match self.theme {
            1 => Color::LightGreen,
            2 => Color::LightMagenta,
            3 => Color::Yellow,
            _ => Color::LightGreen,
        };
        let mut col = 1;
        grid.text(PROMPT_ROW, col, self.prompt.as_str(), prompt_fg, Color::Black);
        col += self.prompt.len;
        grid.text(PROMPT_ROW, col, self.input.as_str(), Color::White, Color::Black);

        // Status bar
        grid.fill(SEP_ROW, b'-', Color::DarkGray, Color::Black);
        let status = match self.theme {
            1 => " F1 help | Tab complete | Up/Down history | type 'help' ",
            2 => " MAKAOS // type 'help' if you are lost ",
            3 => " type 'clues' to see how far you have come ",
            _ => " F1 help | Tab complete | Up/Down history | PgUp/PgDn scroll | Esc clear ",
        };
        grid.fill(SEP_ROW + 1, b' ', Color::DarkGray, Color::Black);
        grid.text(SEP_ROW + 1, 1, status, Color::DarkGray, Color::Black);
        for row in SEP_ROW + 2..HEIGHT {
            grid.fill(row, b' ', Color::DarkGray, Color::Black);
        }

        // Hardware cursor placement
        let mut scr = SCREEN.lock();
        scr.hide_cursor = false;
        let _ = &mut scr;
        let _ = col;
    }
}

/// Write the shell grid to the screen.
pub fn redraw(sh: &mut Shell) {
    let mut grid = Grid { cells: [[Cell::BLANK; WIDTH]; HEIGHT] };
    sh.build_grid(&mut grid);

    let mut scr = SCREEN.lock();
    scr.set_grid(&grid.cells);
    let cursor_col = 1 + sh.prompt.len + sh.input.len;
    scr.set_cursor(PROMPT_ROW, cursor_col);
    scr.flush();
    sh.force_redraw = false;
}

/// Redraw if a command or terminal key changed anything.
pub fn present(_changed: bool) {
    let mut sh = SHELL.lock();
    if _changed || sh.force_redraw {
        redraw(&mut sh);
    }
}

/// Run a command line.
pub fn run_command(command: &Line) {
    let text = command.as_str();
    let mut buf = [0u8; MAX_LINE];
    let mut n = 0;
    for &b in text.as_bytes() {
        if n < MAX_LINE {
            buf[n] = b;
            n += 1;
        }
    }
    let n = text::trim_bytes(&mut buf, n);
    if n == 0 {
        return;
    }
    let line = core::str::from_utf8(&buf[..n]).unwrap_or("");

    // Echo what the player typed, like a real terminal.
    {
        let mut sh = SHELL.lock();
        sh.print_colored(Color::LightGreen, "makaos>");
        let mut echo = text::String::from_str(" ");
        echo.push_str(line);
        sh.print_colored(Color::White, echo.as_str());
        sh.push_history(line);
    }

    commands::execute(line);
}

/// Interactive line input for commands that ask questions.
pub fn ask(prompt: &str) -> Line {
    {
        let mut sh = SHELL.lock();
        sh.set_prompt(prompt);
        sh.input.len = 0;
        sh.force_redraw = true;
    }
    // `present` takes the same lock. Calling it while `sh` is still alive
    // spins forever on a single core, which looks exactly like a dead shell.
    present(true);
    loop {
        match keyboard::pop_key() {
            None => interrupts::sleep_until_key(),
            Some(Key::Char(0x1B)) => {
                let mut sh = SHELL.lock();
                sh.set_prompt("makaos> ");
                sh.input.len = 0;
                sh.force_redraw = true;
                return Line::new();
            }
            Some(Key::Char(c)) => {
                SHELL.lock().insert(c);
                present(true);
            }
            Some(Key::Backspace) => {
                SHELL.lock().backspace();
                present(true);
            }
            Some(Key::Enter) => {
                let line = {
                    let mut sh = SHELL.lock();
                    let l = sh.take_input();
                    sh.set_prompt("makaos> ");
                    sh.force_redraw = true;
                    l
                };
                present(false);
                return line;
            }
            Some(_) => {}
        }
    }
}

/// The shell main loop. Never returns.
pub fn main_loop() -> ! {
    {
        let mut sh = SHELL.lock();
        sh.set_prompt("makaos> ");
        commands::boot_banner(&mut sh);
    }
    present(false);

    loop {
        match keyboard::pop_key() {
            None => interrupts::sleep_until_key(),
            Some(Key::Char(0x1B)) => {
                SHELL.lock().input.len = 0;
                present(true);
            }
            Some(Key::Char(c)) => {
                SHELL.lock().insert(c);
                present(true);
            }
            Some(Key::Backspace) => {
                SHELL.lock().backspace();
                present(true);
            }
            Some(Key::Enter) => {
                let line = SHELL.lock().take_input();
                present(true);
                run_command(&line);
                present(true);
            }
            Some(Key::PageUp) => {
                SHELL.lock().scroll(true);
                present(true);
            }
            Some(Key::PageDown) => {
                SHELL.lock().scroll(false);
                present(true);
            }
            Some(Key::Up) => {
                SHELL.lock().recall(true);
                present(true);
            }
            Some(Key::Down) => {
                SHELL.lock().recall(false);
                present(true);
            }
            // Left/Right/Home/End and Ctrl+S arrive from the keyboard but the
            // one-line prompt editor appends at the end, so they have nothing
            // to move yet. They are ignored rather than repainting, and the
            // editor that does use them (nano) reads keys itself.
            Some(Key::Left) | Some(Key::Right) | Some(Key::Home) | Some(Key::End)
            | Some(Key::CtrlS) => {}
            Some(Key::Tab) => {
                let prefix = {
                    let sh = SHELL.lock();
                    let mut b = [0u8; MAX_LINE];
                    let n = sh.input.len;
                    b[..n].copy_from_slice(&sh.input.buf[..n]);
                    let n = text::trim_bytes(&mut b, n);
                    text::String::from_str(core::str::from_utf8(&b[..n]).unwrap_or(""))
                };
                match commands::complete(prefix.as_str()) {
                    Completion::One(name) => {
                        let mut sh = SHELL.lock();
                        sh.input.len = 0;
                        for b in name.as_str().bytes() {
                            sh.insert(b);
                        }
                    }
                    Completion::Many => {
                        let mut sh = SHELL.lock();
                        let mut row = text::String::from_str("");
                        for name in commands::names() {
                            if prefix.is_empty() || name.starts_with(prefix.as_str()) {
                                if row.len() + name.len() + 1 > 76 {
                                    sh.print_colored(Color::Cyan, row.as_str());
                                    row.clear();
                                }
                                row.push_str(name);
                                row.push(b' ');
                            }
                        }
                        if !row.is_empty() {
                            sh.print_colored(Color::Cyan, row.as_str());
                        }
                    }
                    Completion::None => {}
                }
                present(true);
            }
            // Combinations carry the index of their entry in the hotkey table.
            Some(Key::Hotkey(index)) => {
                hotkey::run_at(index);
                present(true);
            }
            // Function keys use the same table, with no modifiers.
            Some(k @ (Key::F1 | Key::F2 | Key::F3 | Key::F5 | Key::F10)) => {
                hotkey::run_code(0, k.code());
                present(true);
            }
            Some(Key::CtrlL) => {
                commands::execute("clear");
                present(true);
            }
            Some(Key::Esc) => {
                SHELL.lock().input.len = 0;
                present(true);
            }
        }
    }
}




