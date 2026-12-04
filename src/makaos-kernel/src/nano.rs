//! `nano` - a full-screen text editor.
//!
//! Why a full-screen editor instead of "type lines until Ctrl+D"
//! --------------------------------------------------------------
//! The shell already has `write <file> <text>`, but that replaces the whole
//! file with one line and cannot fix a typo without retyping everything. A
//! real editor needs to show the whole buffer, move a cursor around it, and
//! insert or delete in the middle. That is what this module does.
//!
//! Design constraints
//! ------------------
//! * **No heap.** The buffer is a fixed array sized to the largest file the
//!   4 KiB `cat` path already handles comfortably. Overrunning it is reported,
//!   not silently truncated.
//! * **No scrolling state.** The view is derived from the cursor every frame:
//!   `top` is recomputed so the cursor row is always visible. Storing a scroll
//!   offset separately is how editors end up with a cursor that has scrolled
//!   off screen.
//! * **Lines, not one blob.** Arrow keys move by row, Enter splits a row, and
//!   Backspace at the start of a row joins it to the previous one. Storing the
//!   buffer as a flat byte array and translating offsets is possible but makes
//!   every one of those operations an index hunt; a row table makes each of
//!   them a handful of copies.
//!
//! Keyboard
//! --------
//!     arrows / Home / End   move the cursor
//!     PgUp / PgDn           move a screen at a time
//!     Enter                 split the line
//!     Backspace             delete left, joining lines at column 0
//!     Ctrl+S  or  F2        save
//!     Esc     or  F10       quit (asks first when there are unsaved changes)
//!
//! The screen is painted straight to `vga::SCREEN`, bypassing the shell's
//! grid: the shell owns rows 0..24 for its own layout, and drawing over them
//! through the shell would mean teaching it about a mode it does not have.

use crate::commands::klog;
use crate::fs_cmd;
use crate::interrupts;
use crate::keyboard::{self, Key};
use crate::mkfs;
use crate::vga::{attr, Cell, Color, HEIGHT, WIDTH, SCREEN};
/// Largest file the editor will open or save, in bytes.
///
/// The buffer is a single flat byte array, not an array of rows: an 8 KiB file
/// split into 128 rows would otherwise need 128 x 8 KiB = 1 MiB of storage, and
/// that much on the stack is what made the first version triple-fault on the
/// very first keystroke. Rows are located through an index instead.
const MAX_BYTES: usize = 8192;
/// Maximum number of rows. 8 KiB with one byte per line needs 8192 rows, but
/// that is a pathological file; this bound is what the UI can usefully page
/// through, and reaching it is reported rather than crashing.
const MAX_ROWS: usize = 512;

/// A row is a slice of `buf`, recorded as its first offset and length. Line
/// breaks live in the buffer as '\n' and are simply skipped when reading a
/// row, so splitting a line is a matter of moving one byte.
#[derive(Clone, Copy)]
struct Row {
    off: usize,
    len: usize,
}

impl Row {
    const EMPTY: Row = Row { off: 0, len: 0 };
}

struct Editor {
    /// The text, with '\n' between rows and nothing after the last row.
    buf: [u8; MAX_BYTES],
    /// Bytes used in `buf`.
    used: usize,
    /// Row table, parallel to the lines in `buf`.
    rows: [Row; MAX_ROWS],
    count: usize,

    /// Cursor row and column, both zero-based.
    row: usize,
    col: usize,
    /// First row shown on screen; recomputed by `scroll_to_cursor`.
    top: usize,

    /// File name as the user typed it.
    name: [u8; 64],
    name_len: usize,

    dirty: bool,
    /// Message shown in the status bar ("saved", an error, ...).
    status: [u8; 48],
    status_len: usize,
    /// True when the status is an error, so it paints in red.
    status_is_error: bool,
}

impl Editor {
    fn new() -> Editor {
        Editor {
            buf: [0u8; MAX_BYTES],
            used: 0,
            rows: [Row::EMPTY; MAX_ROWS],
            count: 1,
            row: 0,
            col: 0,
            top: 0,
            name: [0u8; 64],
            name_len: 0,
            dirty: false,
            status: [0u8; 48],
            status_len: 0,
            status_is_error: false,
        }
    }

    fn set_name(&mut self, name: &str) {
        self.name_len = 0;
        for &b in name.as_bytes() {
            if self.name_len < self.name.len() {
                self.name[self.name_len] = b;
                self.name_len += 1;
            }
        }
    }

    fn name_str(&self) -> &str {
        core::str::from_utf8(&self.name[..self.name_len]).unwrap_or("")
    }

    fn clear_status(&mut self) {
        self.status_len = 0;
        self.status_is_error = false;
    }

    fn set_status(&mut self, s: &str, is_error: bool) {
        self.status_len = 0;
        for &b in s.as_bytes() {
            if self.status_len < self.status.len() {
                self.status[self.status_len] = b;
                self.status_len += 1;
            }
        }
        self.status_is_error = is_error;
    }

    /// Byte offset of the cursor inside `buf`.
    fn cursor_offset(&self) -> usize {
        let r = self.rows[self.row];
        r.off + self.col
    }

    /// Recompute every row from the line breaks in `buf`.
    ///
    /// Runs after an edit that changes line structure. It is O(n) in the buffer
    /// and only happens on Enter/Backspace-join, not on ordinary typing, which
    /// keeps the per-keystroke cost flat.
    fn rebuild_rows(&mut self) {
        self.count = 0;
        let mut start = 0usize;
        let mut i = 0usize;
        while i <= self.used {
            if i == self.used || self.buf[i] == b'\n' {
                if self.count < MAX_ROWS {
                    self.rows[self.count] = Row { off: start, len: i - start };
                    self.count += 1;
                }
                start = i + 1;
            }
            i += 1;
        }
        if self.count == 0 {
            self.rows[0] = Row::EMPTY;
            self.count = 1;
        }
    }

    /// Load a file's bytes into the buffer. Returns false if it does not fit.
    fn load(&mut self, data: &[u8]) -> bool {
        if data.len() > MAX_BYTES {
            return false;
        }
        self.used = 0;
        for &b in data {
            match b {
                b'\r' => {}
                b'\t' => {
                    // Expand to the next multiple of four so the on-screen
                    // column matches the buffer column.
                    let col = self.col_now_for_insert();
                    let stop = (col / 4 + 1) * 4;
                    for _ in col..stop {
                        if self.used >= MAX_BYTES {
                            return false;
                        }
                        self.buf[self.used] = b' ';
                        self.used += 1;
                    }
                }
                _ => {
                    if self.used >= MAX_BYTES {
                        return false;
                    }
                    self.buf[self.used] = b;
                    self.used += 1;
                }
            }
        }
        self.rebuild_rows();
        self.row = 0;
        self.col = 0;
        self.top = 0;
        self.dirty = false;
        true
    }

    /// Column that a byte appended to the end of the buffer would land on,
    /// used only while loading, when `rows` is not built yet.
    fn col_now_for_insert(&self) -> usize {
        let mut n = 0usize;
        let mut i = self.used;
        while i > 0 {
            i -= 1;
            if self.buf[i] == b'\n' {
                break;
            }
            n += 1;
        }
        n
    }

    /// Flatten the buffer back out for saving.
    fn save_into(&self, out: &mut [u8]) -> Option<usize> {
        if self.used > out.len() {
            return None;
        }
        out[..self.used].copy_from_slice(&self.buf[..self.used]);
        Some(self.used)
    }

    fn insert_byte(&mut self, b: u8) -> bool {
        if self.used >= MAX_BYTES {
            return false;
        }
        let at = self.cursor_offset();
        // Move the tail right by one byte, then drop the character in.
        let mut i = self.used;
        while i > at {
            self.buf[i] = self.buf[i - 1];
            i -= 1;
        }
        self.buf[at] = b;
        self.used += 1;
        if b == b'\n' {
            self.rebuild_rows();
            self.row += 1;
            self.col = 0;
        } else {
            // Same row, one longer.
            self.rows[self.row].len += 1;
            // Rows after this one shifted by a byte.
            for r in (self.row + 1)..self.count {
                self.rows[r].off += 1;
            }
            self.col += 1;
        }
        self.dirty = true;
        true
    }

    /// Split the current row at the cursor.
    fn split_row(&mut self) -> bool {
        self.insert_byte(b'\n')
    }

    /// Join the current row onto the one above it.
    fn join_row(&mut self) -> bool {
        if self.row == 0 {
            return false;
        }
        let at = self.cursor_offset();
        // Replace the '\n' that ends the previous row with nothing: that both
        // removes the break and shifts everything after it left by one.
        if at == 0 || self.buf[at - 1] != b'\n' {
            return false;
        }
        let mut i = at - 1;
        while i + 1 < self.used {
            self.buf[i] = self.buf[i + 1];
            i += 1;
        }
        self.used -= 1;
        self.rebuild_rows();
        self.row -= 1;
        self.col = self.rows[self.row].len;
        self.dirty = true;
        true
    }

    fn backspace(&mut self) {
        if self.col > 0 {
            let at = self.cursor_offset();
            let mut i = at - 1;
            while i + 1 < self.used {
                self.buf[i] = self.buf[i + 1];
                i += 1;
            }
            self.used -= 1;
            self.rows[self.row].len -= 1;
            for r in (self.row + 1)..self.count {
                self.rows[r].off -= 1;
            }
            self.col -= 1;
            self.dirty = true;
        } else {
            self.join_row();
        }
    }

    fn delete_forward(&mut self) {
        if self.col < self.rows[self.row].len {
            let at = self.cursor_offset();
            let mut i = at;
            while i + 1 < self.used {
                self.buf[i] = self.buf[i + 1];
                i += 1;
            }
            self.used -= 1;
            self.rows[self.row].len -= 1;
            for r in (self.row + 1)..self.count {
                self.rows[r].off -= 1;
            }
            self.dirty = true;
        } else if self.row + 1 < self.count {
            // At end of line: joining is the same as deleting the newline.
            let saved_col = self.col;
            let at = self.cursor_offset();
            if at < self.used && self.buf[at] == b'\n' {
                let mut i = at;
                while i + 1 < self.used {
                    self.buf[i] = self.buf[i + 1];
                    i += 1;
                }
                self.used -= 1;
                self.rebuild_rows();
                self.col = saved_col;
                self.dirty = true;
            }
        }
    }

    fn len_of(&self, r: usize) -> usize {
        self.rows[r].len
    }

    fn move_up(&mut self) {
        if self.row > 0 {
            self.row -= 1;
            self.col = self.col.min(self.len_of(self.row));
        }
    }

    fn move_down(&mut self) {
        if self.row + 1 < self.count {
            self.row += 1;
            self.col = self.col.min(self.len_of(self.row));
        }
    }

    fn move_left(&mut self) {
        if self.col > 0 {
            self.col -= 1;
        } else if self.row > 0 {
            self.row -= 1;
            self.col = self.len_of(self.row);
        }
    }

    fn move_right(&mut self) {
        if self.col < self.len_of(self.row) {
            self.col += 1;
        } else if self.row + 1 < self.count {
            self.row += 1;
            self.col = 0;
        }
    }

    fn move_home(&mut self) {
        self.col = 0;
    }

    fn move_end(&mut self) {
        self.col = self.len_of(self.row);
    }

    /// Adjust `top` so the cursor row is inside the text viewport.
    fn scroll_to_cursor(&mut self) {
        let view_rows = HEIGHT - 2; // title + status
        if self.row < self.top {
            self.top = self.row;
        } else if self.row >= self.top + view_rows {
            self.top = self.row + 1 - view_rows;
        }
    }
}

// --- drawing --------------------------------------------------------------

/// Paint one full frame: title, text, status, then position the cursor.
fn draw(ed: &mut Editor) {
    let mut grid = [[Cell::BLANK; WIDTH]; HEIGHT];

    let title_fg = Color::Black;
    let title_bg = Color::LightCyan;
    let text_fg = Color::LightGray;
    let text_bg = Color::Blue;
    let status_fg = Color::Black;
    let status_bg = if ed.status_is_error { Color::LightRed } else { Color::LightGray };

    // Title bar: centre " MAKAOS nano " on the first row.
    for x in 0..WIDTH {
        grid[0][x] = Cell { ch: b' ', attr: attr(title_fg, title_bg) };
    }
    put(&mut grid, 0, 1, "MAKAOS nano", title_fg, title_bg);
    let name = ed.name_str();
    if !name.is_empty() {
        put(&mut grid, 0, 14, name, title_fg, title_bg);
    }
    let dirty_mark = if ed.dirty { "*" } else { "" };
    put(&mut grid, 0, 14 + name.len() + 1, dirty_mark, Color::Red, title_bg);

    // Text area.
    let view_rows = HEIGHT - 2;
    for y in 0..view_rows {
        let screen_row = y + 1;
        for x in 0..WIDTH {
            grid[screen_row][x] = Cell { ch: b' ', attr: attr(text_fg, text_bg) };
        }
        let r = ed.top + y;
        if r >= ed.count {
            continue;
        }
        let row = ed.rows[r];
        let slice = &ed.buf[row.off..row.off + row.len];
        for (i, &b) in slice.iter().enumerate() {
            if i >= WIDTH {
                break;
            }
            let ch = if b < 0x20 || b > 0x7E { b'.' } else { b };
            grid[screen_row][i] = Cell { ch, attr: attr(text_fg, text_bg) };
        }
    }

    // Status row.
    let last = HEIGHT - 1;
    for x in 0..WIDTH {
        grid[last][x] = Cell { ch: b' ', attr: attr(status_fg, status_bg) };
    }
    if ed.status_len > 0 {
        let s = core::str::from_utf8(&ed.status[..ed.status_len]).unwrap_or("");
        put(&mut grid, last, 1, s, status_fg, status_bg);
    } else {
        let mut line = [0u8; 40];
        let mut n = 0;
        for &b in b"Ctrl+S save   Esc quit   " {
            line[n] = b;
            n += 1;
        }
        // Show the cursor position, which is the one thing a user needs when
        // an error refers to a row.
        let mut tmp = crate::text::String::from_str("row ");
        tmp.push_u32((ed.row + 1) as u32);
        tmp.push_str(" col ");
        tmp.push_u32((ed.col + 1) as u32);
        let tail = tmp.as_str();
        for &b in tail.as_bytes() {
            if n < line.len() {
                line[n] = b;
                n += 1;
            }
        }
        let s = core::str::from_utf8(&line[..n]).unwrap_or("");
        put(&mut grid, last, 1, s, status_fg, status_bg);
    }

    let mut scr = SCREEN.lock();
    scr.set_grid(&grid);
    let cursor_row = 1 + (ed.row.saturating_sub(ed.top));
    scr.set_cursor(cursor_row.min(HEIGHT - 2), ed.col.min(WIDTH - 1));
    scr.flush();
}

fn put(grid: &mut [[Cell; WIDTH]; HEIGHT], row: usize, col: usize, s: &str, fg: Color, bg: Color) {
    for (i, b) in s.bytes().enumerate() {
        let x = col + i;
        if x >= WIDTH {
            break;
        }
        grid[row][x] = Cell { ch: b, attr: attr(fg, bg) };
    }
}

// --- saving ---------------------------------------------------------------

/// Split "notes.txt" into (parent directory, leaf name) and write it.
fn save(ed: &mut Editor) -> bool {
    let path = ed.name_str();
    if path.is_empty() {
        ed.set_status("no file name", true);
        return false;
    }
    let (parent_path, leaf) = match path.rfind('/') {
        Some(i) => (&path[..i], &path[i + 1..]),
        None => ("", path),
    };
    if leaf.is_empty() {
        ed.set_status("bad file name", true);
        return false;
    }
    let parent = if parent_path.is_empty() {
        fs_cmd::cwd()
    } else {
        match fs_cmd::resolve_path(parent_path) {
            Ok(v) => v,
            Err(e) => {
                ed.set_status(e.text(), true);
                return false;
            }
        }
    };

    let mut buf = [0u8; MAX_BYTES];
    let n = match ed.save_into(&mut buf) {
        Some(v) => v,
        None => {
            ed.set_status("file too large", true);
            return false;
        }
    };

    // create_file refuses a name that is already in use, so replace means
    // remove-then-create. The bytes are already in `buf`, so a failure between
    // the two steps loses the file -- which is why the removal only happens
    // after the data is safely captured.
    if let Some(existing) = mkfs::lookup(parent, leaf) {
        if mkfs::remove(existing).is_err() {
            ed.set_status("cannot replace file", true);
            return false;
        }
    }
    match mkfs::create_file(parent, leaf, &buf[..n]) {
        Ok(_) => {
            ed.dirty = false;
            let mut s = crate::text::String::from_str("saved ");
            s.push_u32(n as u32);
            s.push_str(" bytes");
            ed.set_status(s.as_str(), false);
            true
        }
        Err(e) => {
            ed.set_status(e.text(), true);
            false
        }
    }
}

// --- entry point ----------------------------------------------------------

/// The editor state lives here rather than on the stack.
///
/// `Editor` is about 12 KiB (8 KiB of text plus the row table). That is small
/// for a static but far too much to put on the kernel stack: the first version
/// built it as a local and the very first keystroke triple-faulted, because the
/// stack ran into the guard and the CPU reset before an exception handler could
/// print anything. Keeping it in `.data` sidesteps the stack entirely.
///
/// `#[link_section = ".data"]` is deliberate: `.bss` here is dominated by the
/// 64 MiB storage arena, and the bootloader's mapping has been observed not to
/// cover the whole of it.
#[used]
#[no_mangle]
#[link_section = ".data"]
static mut EDITOR: core::mem::MaybeUninit<Editor> = core::mem::MaybeUninit::uninit();

/// Serialises access to `EDITOR`. It is only ever touched from the shell's own
/// thread, but a raw `&mut` to a static needs the unsafe block either way.
struct EditorGuard;

impl EditorGuard {
    fn get() -> &'static mut Editor {
        unsafe { (*core::ptr::addr_of_mut!(EDITOR)).assume_init_mut() }
    }
}

/// `nano [file]` - open the editor, creating the file on first save.
pub fn run(arg: &str) {
    let name = crate::text::trim(arg);
    if !mkfs::mounted() {
        klog("filesystem not mounted - run 'format' to create one");
        return;
    }

    // Build the editor in place, then never move it again.
    unsafe {
        let p = core::ptr::addr_of_mut!(EDITOR) as *mut Editor;
        core::ptr::write(p, Editor::new());
    }
    let ed = EditorGuard::get();
    ed.set_name(name);

    if !name.is_empty() {
        match fs_cmd::resolve_path(name) {
            Ok(idx) => {
                let ino = match mkfs::list_get(idx) {
                    Ok(v) => v,
                    Err(e) => {
                        klog(e.text());
                        return;
                    }
                };
                if ino.kind == mkfs::KIND_DIR {
                    klog("nano: is a directory");
                    return;
                }
                let mut buf = [0u8; MAX_BYTES];
                match mkfs::read_file(idx, &mut buf) {
                    Ok(n) => {
                        if !ed.load(&buf[..n]) {
                            klog("nano: file too large to edit");
                            return;
                        }
                    }
                    Err(e) => {
                        klog(e.text());
                        return;
                    }
                }
            }
            Err(mkfs::FsError::NotFound) => {
                // New file: start empty. The name is only realised on save, so
                // quitting without saving leaves no trace on disk.
            }
            Err(e) => {
                klog(e.text());
                return;
            }
        }
    }

    // Anything typed before the editor opened belongs to the shell, not here.
    keyboard::drain();

    let mut quit_armed = false;
    ed.set_status("", false);

    loop {
        draw(ed);

        let key = loop {
            match keyboard::pop_key() {
                Some(k) => break k,
                None => interrupts::sleep_until_key(),
            }
        };

        // Any key other than a second Esc disarms the quit confirmation.
        let was_armed = quit_armed;
        if !matches!(key, Key::Esc) {
            quit_armed = false;
        }

        match key {
            Key::Char(b) => {
                if !ed.insert_byte(b) {
                    ed.set_status("buffer full", true);
                } else {
                    ed.clear_status();
                }
            }
            Key::Enter => {
                if !ed.split_row() {
                    ed.set_status("buffer full", true);
                }
            }
            Key::Backspace => ed.backspace(),
            Key::Tab => {
                let stop = (ed.col / 4 + 1) * 4;
                while ed.col < stop {
                    if !ed.insert_byte(b' ') {
                        break;
                    }
                }
            }
            Key::Up => ed.move_up(),
            Key::Down => ed.move_down(),
            Key::Left => ed.move_left(),
            Key::Right => ed.move_right(),
            Key::Home => ed.move_home(),
            Key::End => ed.move_end(),
            Key::PageUp => {
                for _ in 0..(HEIGHT - 2) {
                    ed.move_up();
                }
            }
            Key::PageDown => {
                for _ in 0..(HEIGHT - 2) {
                    ed.move_down();
                }
            }
            Key::CtrlS | Key::F2 => {
                save(ed);
            }
            Key::Esc | Key::F10 => {
                if ed.dirty {
                    if was_armed {
                        break;
                    }
                    quit_armed = true;
                    ed.set_status("unsaved changes - Esc again to quit", true);
                } else {
                    break;
                }
            }
            _ => {}
        }
        ed.scroll_to_cursor();
    }

    // Restore the shell screen and let it repaint itself.
    {
        let mut sh = crate::shell::SHELL.lock();
        sh.force_redraw = true;
    }
    crate::shell::present(true);

    if ed.dirty {
        klog("nano: changes discarded");
    } else if !name.is_empty() {
        let mut s = crate::text::String::from_str("nano: closed ");
        s.push_str(name);
        klog(s.as_str());
    }
}
