//! Display driver with two backends.
//!
//! * **BIOS boot**: the legacy VGA text buffer at 0xB8000, 80x25 cells.
//! * **UEFI boot**: a linear framebuffer (GOP), painted by `fb.rs` using an
//!   embedded 8x16 bitmap font.
//!
//! The shell always works on an 80x25 grid of `Cell`s in RAM; `flush()`
//! copies that grid to whichever backend the firmware gave us. Keeping the
//! grid as the single source of truth means the shell code never needs to
//! know which kind of machine it is running on.

use core::cell::UnsafeCell;
use core::fmt;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicBool, Ordering};

pub const WIDTH: usize = 80;
pub const HEIGHT: usize = 25;

const VGA_BASE: usize = 0xB8000;

/// One character cell.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Cell {
    pub ch: u8,
    pub attr: u8,
}

impl Cell {
    pub const BLANK: Cell = Cell { ch: b' ', attr: attr(Color::LightGray, Color::Black) };
}

/// VGA colours, 0-15.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Color(pub u8);

#[allow(non_upper_case_globals)]
impl Color {
    pub const Black: Color = Color(0);
    pub const Blue: Color = Color(1);
    pub const Green: Color = Color(2);
    pub const Cyan: Color = Color(3);
    pub const Red: Color = Color(4);
    pub const Magenta: Color = Color(5);
    pub const Brown: Color = Color(6);
    pub const LightGray: Color = Color(7);
    pub const DarkGray: Color = Color(8);
    pub const LightBlue: Color = Color(9);
    pub const LightGreen: Color = Color(10);
    pub const LightCyan: Color = Color(11);
    pub const LightRed: Color = Color(12);
    pub const LightMagenta: Color = Color(13);
    pub const Yellow: Color = Color(14);
    pub const White: Color = Color(15);
}

/// Build a VGA attribute byte from foreground and background colours.
pub const fn attr(fg: Color, bg: Color) -> u8 {
    (bg.0 << 4) | (fg.0 & 0x0F)
}

// --- a very small spin lock --------------------------------------------

/// A lock that spins instead of sleeping. Fine for a single-core text OS.
pub struct SpinLock<T> {
    locked: AtomicBool,
    data: UnsafeCell<T>,
}

unsafe impl<T: Send> Sync for SpinLock<T> {}

impl<T> SpinLock<T> {
    pub const fn new(data: T) -> SpinLock<T> {
        SpinLock { locked: AtomicBool::new(false), data: UnsafeCell::new(data) }
    }

    pub fn lock(&self) -> SpinGuard<'_, T> {
        while self
            .locked
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
        SpinGuard { lock: self }
    }

    /// Read the value without touching the lock flag.
    ///
    /// Only for fatal paths that may have been entered while this lock was
    /// held: spinning here would deadlock and hide the original fault.
    pub unsafe fn raw(&self) -> &T {
        &*self.data.get()
    }
}

pub struct SpinGuard<'a, T> {
    lock: &'a SpinLock<T>,
}

impl<T> Deref for SpinGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        unsafe { &*self.lock.data.get() }
    }
}

impl<T> DerefMut for SpinGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        unsafe { &mut *self.lock.data.get() }
    }
}

impl<T> Drop for SpinGuard<'_, T> {
    fn drop(&mut self) {
        self.lock.locked.store(false, Ordering::Release);
    }
}

// --- the screen ---------------------------------------------------------

pub struct Screen {
    pub cells: [[Cell; WIDTH]; HEIGHT],
    pub row: usize,
    pub col: usize,
    pub hide_cursor: bool,
}

pub static SCREEN: SpinLock<Screen> = SpinLock::new(Screen {
    cells: [[Cell::BLANK; WIDTH]; HEIGHT],
    row: 0,
    col: 0,
    hide_cursor: false,
});

impl Screen {
    /// Send the RAM grid to the active display backend.
    pub fn flush(&self) {
        if crate::fb::using_framebuffer() {
            // UEFI: paint pixels; there is no hardware text cursor.
            crate::fb::blit(&self.cells);
            self.draw_soft_cursor();
        } else {
            // BIOS: the classic text buffer at 0xB8000.
            let base = VGA_BASE as *mut u16;
            for y in 0..HEIGHT {
                for x in 0..WIDTH {
                    let c = self.cells[y][x];
                    unsafe {
                        core::ptr::write_volatile(base.add(y * WIDTH + x), ((c.attr as u16) << 8) | c.ch as u16)
                    };
                }
            }
            self.update_cursor();
        }
    }

    /// On a framebuffer there is no hardware cursor, so invert the cell at the
    /// cursor position to show where typing happens.
    fn draw_soft_cursor(&self) {
        if self.hide_cursor {
            return;
        }
        if self.row >= HEIGHT || self.col >= WIDTH {
            return;
        }
        let mut grid = self.cells;
        let c = grid[self.row][self.col];
        // Swap foreground and background so the cell stands out.
        grid[self.row][self.col] = Cell {
            ch: if c.ch == b' ' { b'_' } else { c.ch },
            attr: ((c.attr & 0x0F) << 4) | ((c.attr >> 4) & 0x0F),
        };
        crate::fb::blit(&grid);
    }

    fn update_cursor(&self) {
        let pos = if self.hide_cursor { (HEIGHT * WIDTH) as u16 } else { (self.row * WIDTH + self.col) as u16 };
        unsafe {
            crate::port::outb(0x3D4, 0x0F);
            crate::port::outb(0x3D5, (pos & 0xFF) as u8);
            crate::port::outb(0x3D4, 0x0E);
            crate::port::outb(0x3D5, ((pos >> 8) & 0xFF) as u8);
        }
    }

    pub fn clear(&mut self, fg: Color, bg: Color) {
        let blank = Cell { ch: b' ', attr: attr(fg, bg) };
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                self.cells[y][x] = blank;
            }
        }
        self.row = 0;
        self.col = 0;
    }

    pub fn set_grid(&mut self, grid: &[[Cell; WIDTH]; HEIGHT]) {
        self.cells = *grid;
    }

    /// Move the cursor to (row, col), clamped to the screen.
    pub fn set_cursor(&mut self, row: usize, col: usize) {
        self.row = row.min(HEIGHT - 1);
        self.col = col.min(WIDTH - 1);
    }
}

impl fmt::Write for Screen {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for b in s.bytes() {
            if b == b'\n' {
                self.col = 0;
                self.row = (self.row + 1) % HEIGHT;
            } else if self.col < WIDTH {
                self.cells[self.row][self.col].ch = b;
                self.col += 1;
            }
        }
        Ok(())
    }
}

/// Prepare the display.
///
/// Called once at boot, after `boot::probe()` has filled in the display
/// information Limine reported. If a UEFI framebuffer is present it is used;
/// otherwise the code falls back to the VGA text buffer.
pub fn init() {
    let fb = crate::fb::init();
    if !fb {
        crate::serial::log("display: VGA text mode (80x25)");
    }
    let mut scr = SCREEN.lock();
    scr.clear(Color::LightGray, Color::Black);
    scr.flush();
}

/// Write a magenta test pattern and read it back, logging the result.
///
/// On UEFI the framebuffer address Limine reports must be directly writable.
/// If the read-back does not match, the kernel is painting into memory that is
/// not (or is no longer) the scanout buffer, which shows up as a black screen
/// even though every other subsystem reports success.
pub fn verify_framebuffer() {
    if !crate::fb::using_framebuffer_const() {
        return;
    }
    let (base, bpp, pitch, _w) = {
        let d = crate::hw::DISPLAY.lock();
        (d.address as *mut u8, d.bpp, d.pitch as usize, d.width)
    };
    if base.is_null() || pitch == 0 {
        crate::serial::log("fbverify: no framebuffer");
        return;
    }
    unsafe {
        let mut mismatches = 0u32;
        let mut checked = 0u32;
        for y in 0..8usize {
            for x in 0..8usize {
                let off = y * pitch + x * (bpp as usize / 8);
                let p = base.add(off);
                match bpp {
                    32 => core::ptr::write_volatile(p as *mut u32, 0x00FF_00FF),
                    24 => {
                        *p = 0xFF;
                        *p.add(1) = 0x00;
                        *p.add(2) = 0xFF;
                    }
                    _ => {}
                }
                checked += 1;
                let got = match bpp {
                    32 => core::ptr::read_volatile(p as *const u32),
                    24 => (*p as u32) | ((*p.add(1) as u32) << 8) | ((*p.add(2) as u32) << 16),
                    _ => 0,
                };
                if bpp >= 24 && got != 0x00FF_00FF {
                    mismatches += 1;
                }
            }
        }
        let mut b = crate::text::String::from_str("fbverify: bpp=");
        b.push_u32(bpp);
        b.push_str(" pitch=");
        b.push_u32(pitch as u32);
        b.push_str(" addr=0x");
        b.push_hex(base as u64, 16);
        b.push_str(" checked=");
        b.push_u32(checked);
        b.push_str(" mismatched=");
        b.push_u32(mismatches);
        crate::serial::log(b.as_str());
    }
}

/// Where the text is being drawn, for `sysinfo`.
pub const fn backend_name() -> &'static str {
    if crate::fb::using_framebuffer_const() {
        "framebuffer (UEFI)"
    } else {
        "VGA text mode (BIOS)"
    }
}

/// Print at the current cursor (used during very early boot).
pub fn print(args: core::fmt::Arguments) {
    use core::fmt::Write;
    let mut scr = SCREEN.lock();
    let _ = scr.write_fmt(args);
    scr.flush();
}

#[macro_export]
macro_rules! kprint {
    ($($arg:tt)*) => { $crate::vga::print(format_args!($($arg)*)) };
}

#[macro_export]
macro_rules! kprintln {
    () => { $crate::kprint!("\n") };
    ($($arg:tt)*) => {{
        $crate::vga::print(format_args!($($arg)*));
        $crate::vga::print(format_args!("\n"));
    }};
}

#[macro_export]
macro_rules! kcolor {
    ($c:expr, $($arg:tt)*) => { $crate::vga::print(format_args!($($arg)*)) };
}
