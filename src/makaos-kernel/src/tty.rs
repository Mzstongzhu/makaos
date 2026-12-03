//! Virtual terminals: TTY1, TTY2, TTY3.
//!
//! Each terminal keeps its own 80x25 grid. Switching terminals swaps which grid
//! the display shows; the contents of the others are preserved untouched.
//!
//! Why grids rather than one shared screen
//! ---------------------------------------
//! A thread must be able to print on its own terminal without disturbing the
//! others. Keeping a full copy per terminal means switching is just a pointer
//! change and a repaint, and a background thread writing to its own grid costs
//! nothing while its terminal is not visible.
//!
//! The active terminal is what the keyboard feeds and what `vga` renders.
//! Switching is cooperative, so the switch happens between shell commands, not
//! in the middle of one.

use crate::vga::{Cell, Color, HEIGHT, WIDTH};
use core::sync::atomic::{AtomicU8, Ordering};

pub const COUNT: u8 = 3;

/// One terminal's saved contents plus its cursor.
#[derive(Clone, Copy)]
pub struct Tty {
    pub cells: [[Cell; WIDTH]; HEIGHT],
    pub row: usize,
    pub col: usize,
    pub attr: u8,
    /// Thread that owns this terminal, or 0xFF for none.
    pub owner: u8,
}

impl Tty {
    const fn new() -> Tty {
        Tty {
            cells: [[Cell::BLANK; WIDTH]; HEIGHT],
            row: 0,
            col: 0,
            attr: attr_default(),
            owner: 0xFF,
        }
    }
}

const fn attr_default() -> u8 {
    // Light grey on black, the same default the shell uses. Color is a tuple
    // struct over the VGA colour number, so .0 is the byte.
    (Color::Black.0 << 4) | (Color::LightGray.0 & 0x0F)
}

static mut TTYS: [Tty; COUNT as usize] = [Tty::new(); COUNT as usize];
static ACTIVE: AtomicU8 = AtomicU8::new(0);

/// Activate terminal `n` (0-based). Returns false when out of range.
pub fn switch_to(n: u8) -> bool {
    if n >= COUNT {
        return false;
    }
    ACTIVE.store(n, Ordering::Relaxed);
    // Bring the new grid to the display.
    let t = unsafe { &TTYS[n as usize] };
    let mut scr = crate::vga::SCREEN.lock();
    scr.cells = t.cells;
    drop(scr);
    crate::shell::present(true);
    true
}

/// The active terminal number, 0-based.
pub fn active() -> u8 {
    ACTIVE.load(Ordering::Relaxed)
}

/// Bind a thread to a terminal.
pub fn set_owner(tty: u8, thread: u8) {
    if tty < COUNT {
        unsafe { TTYS[tty as usize].owner = thread };
    }
}

/// Owner of a terminal, or 0xFF.
pub fn owner(tty: u8) -> u8 {
    if tty < COUNT {
        unsafe { TTYS[tty as usize].owner }
    } else {
        0xFF
    }
}

/// Save the display into the active terminal's grid.
///
/// Called before switching away, so whatever was on screen is remembered.
pub fn stash_active() {
    let n = active() as usize;
    let scr = crate::vga::SCREEN.lock();
    let cells = scr.cells;
    drop(scr);
    unsafe { TTYS[n].cells = cells };
}

/// The active terminal's grid, for printing without going through the shell.
pub fn print_line(line: &str) {
    let n = active() as usize;
    unsafe {
        let t = &mut TTYS[n];
        if t.row >= HEIGHT {
            // Scroll the grid up by one line.
            for y in 1..HEIGHT {
                t.cells[y - 1] = t.cells[y];
            }
            t.cells[HEIGHT - 1] = [blank(); WIDTH];
            t.row = HEIGHT - 1;
        }
        let y = t.row;
        t.col = 0;
        for &b in line.as_bytes() {
            if t.col >= WIDTH {
                break;
            }
            t.cells[y][t.col] = Cell { ch: b, attr: t.attr };
            t.col += 1;
        }
        t.row += 1;
    }
}

const fn blank() -> Cell {
    Cell::BLANK
}

/// Reflect a terminal's grid on the display.
pub fn refresh() {
    let n = active() as usize;
    let cells = unsafe { TTYS[n].cells };
    let mut scr = crate::vga::SCREEN.lock();
    scr.cells = cells;
    drop(scr);
    crate::shell::present(true);
}

/// A label like "TTY1" for the prompt.
pub fn label(n: u8) -> &'static str {
    match n {
        0 => "TTY1",
        1 => "TTY2",
        2 => "TTY3",
        _ => "TTY?",
    }
}
