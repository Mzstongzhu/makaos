//! Framebuffer text rendering.
//!
//! When MAKAOS boots on a UEFI machine, Limine hands us a linear framebuffer
//! (GOP) instead of a VGA text buffer. This module paints the same 80x25
//! character grid into that framebuffer using the 8x16 bitmap font, so the
//! shell looks the same on old BIOS machines and on modern laptops.
//!
//! The 80x25 grid is drawn as a virtual 640x400 console centred on screen,
//! magnified by the factor `video.rs` picked from the detected resolution so
//! the text stays readable on high-DPI panels.

use crate::font;
use crate::hw;
use crate::vga::{Color, Cell, HEIGHT, WIDTH};

/// Virtual console size in pixels (80 x 8 by 25 x 16).
const CONSOLE_W: u32 = (WIDTH as u32) * 8;
const CONSOLE_H: u32 = (HEIGHT as u32) * 16;

/// True when a framebuffer is in use (UEFI boot). Set once at startup.
static mut USING_FRAMEBUFFER: bool = false;
static CLEARED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

pub fn using_framebuffer() -> bool {
    unsafe { USING_FRAMEBUFFER }
}

/// Forget the "screen already cleared" flag so the next blit repaints every
/// pixel. Called when the text scale changes: a smaller grid would otherwise
/// leave the old, bigger glyphs visible around the edges.
pub fn invalidate() {
    CLEARED.store(false, core::sync::atomic::Ordering::Relaxed);
}

/// Const-friendly wrapper for ackend_name.
pub const fn using_framebuffer_const() -> bool {
    unsafe { USING_FRAMEBUFFER }
}

/// Switch to framebuffer rendering if Limine gave us one.
///
/// Returns true if the framebuffer path is active.
pub fn init() -> bool {
    let d = hw::DISPLAY.lock();
    if !d.present || d.address == 0 || d.bpp < 24 {
        return false;
    }
    unsafe {
        USING_FRAMEBUFFER = true;
    }
    drop(d);
    true
}

/// Map a VGA colour (0-15) to 32-bit RGB, matching the classic palette.
fn rgb(color: Color) -> u32 {
    const PALETTE: [u32; 16] = [
        0x00_00_00, // black
        0x00_00_AA, // blue
        0x00_AA_00, // green
        0x00_AA_AA, // cyan
        0xAA_00_00, // red
        0xAA_00_AA, // magenta
        0xAA_55_00, // brown
        0xAA_AA_AA, // light grey
        0x55_55_55, // dark grey
        0x55_55_FF, // light blue
        0x55_FF_55, // light green
        0x55_FF_FF, // light cyan
        0xFF_55_55, // light red
        0xFF_55_FF, // light magenta
        0xFF_FF_55, // yellow
        0xFF_FF_FF, // white
    ];
    PALETTE[(color.0 & 0x0F) as usize]
}

/// Write one pixel, honouring the framebuffer's bytes-per-pixel.
#[inline]
unsafe fn put_pixel(base: *mut u8, pitch: usize, bpp: u32, x: u32, y: u32, value: u32) {
    let offset = y as usize * pitch + x as usize * (bpp as usize / 8);
    let ptr = base.add(offset);
    match bpp {
        32 => {
            let p = ptr as *mut u32;
            core::ptr::write_volatile(p, value);
        }
        24 => {
            *ptr = (value & 0xFF) as u8;
            *ptr.add(1) = ((value >> 8) & 0xFF) as u8;
            *ptr.add(2) = ((value >> 16) & 0xFF) as u8;
        }
        _ => {}
    }
}

/// Repaint the whole 80x25 grid into the framebuffer.
///
/// The virtual console is centred, and the area around it is filled with the
/// background colour so large screens still look intentional.
pub fn blit(grid: &[[Cell; WIDTH]; HEIGHT]) {
    if !using_framebuffer() {
        return;
    }
    let d = hw::DISPLAY.lock();
    let base = d.address as *mut u8;
    let pitch = d.pitch as usize;
    let bpp = d.bpp;
    let width = d.width;
    let height = d.height;
    drop(d);

    if base.is_null() || pitch == 0 {
        return;
    }

    // Only the first blit has to clear the whole screen: afterwards the
    // glyph drawing repaints every console cell anyway, and clearing a
    // 1280x800 surface pixel by pixel is slow enough to be visible.
    // The display driver picks a magnification that makes the text readable
    // on high-resolution panels; 1x on a small screen, up to 3x on 4K.
    let scale = crate::video::scale().max(1) as u32;
    let grid_w = CONSOLE_W * scale;
    let grid_h = CONSOLE_H * scale;
    let origin_x = width.saturating_sub(grid_w) / 2;
    let origin_y = height.saturating_sub(grid_h) / 2;

    if !CLEARED.swap(true, core::sync::atomic::Ordering::Relaxed) {
        let bg = rgb(Color::Black);
        unsafe {
            for y in 0..height {
                for x in 0..width {
                    put_pixel(base, pitch, bpp, x, y, bg);
                }
            }
        }
    }

    unsafe {
        for row in 0..HEIGHT {
            for col in 0..WIDTH {
                let cell = grid[row][col];
                let fg = rgb(Color(cell.attr & 0x0F));
                let cell_bg = rgb(Color((cell.attr >> 4) & 0x0F));
                let px = origin_x + col as u32 * 8 * scale;
                let py = origin_y + row as u32 * 16 * scale;
                if px + 8 * scale > width || py + 16 * scale > height {
                    continue;
                }
                draw_glyph_scaled(base, pitch, bpp, cell.ch, px, py, fg, cell_bg, scale);
            }
        }
    }
}

// --- fatal-error screen -------------------------------------------------

const BLUE_SCREEN: u32 = 0x00_00_00_AA;
const BLUE_TEXT: u32 = 0x00_FF_FF_FF;
const BLUE_DETAIL: u32 = 0x00_DD_DD_DD;

/// Draw one glyph enlarged by an integer factor.
unsafe fn draw_glyph_scaled(
    base: *mut u8, pitch: usize, bpp: u32, ch: u8,
    px: u32, py: u32, fg: u32, bg: u32, scale: u32,
) {
    let bitmap = font::glyph(ch);
    for row in 0..16u32 {
        let bits = bitmap[row as usize];
        for col in 0..8u32 {
            let value = if (bits >> (7 - col)) & 1 == 1 { fg } else { bg };
            for dy in 0..scale {
                for dx in 0..scale {
                    put_pixel(base, pitch, bpp, px + col * scale + dx, py + row * scale + dy, value);
                }
            }
        }
    }
}

/// Paint a blue error screen without taking any lock.
///
/// The normal `blit` path locks `DISPLAY` and `SCREEN`. An exception can fire
/// while either lock is held, so the fatal path reads the framebuffer
/// description directly and writes pixels itself. On BIOS machines it uses
/// the text buffer instead; on UEFI it never touches 0xB8000, which may not be
/// mapped and could turn a reportable fault into a triple fault.
pub fn fatal_screen(lines: &[&str]) {
    let d = crate::hw::display_raw();
    if d.present && d.address != 0 && d.bpp >= 24 && d.pitch != 0 {
        let base = d.address as *mut u8;
        let pitch = d.pitch as usize;
        let bpp = d.bpp;
        // Use the same magnification as the normal console, but shrink it if
        // this screen cannot fit the whole blue-screen grid at that size.
        let mut scale = crate::video::scale().max(1) as u32;
        while scale > 1
            && (d.width < WIDTH as u32 * 8 * scale || d.height < HEIGHT as u32 * 16 * scale)
        {
            scale -= 1;
        }
        let grid_w = WIDTH as u32 * 8 * scale;
        let grid_h = HEIGHT as u32 * 16 * scale;
        let origin_x = d.width.saturating_sub(grid_w) / 2;
        let origin_y = d.height.saturating_sub(grid_h) / 2;

        unsafe {
            for y in 0..d.height {
                for x in 0..d.width {
                    put_pixel(base, pitch, bpp, x, y, BLUE_SCREEN);
                }
            }
            for (row, line) in lines.iter().take(HEIGHT).enumerate() {
                for (col, ch) in line.bytes().enumerate() {
                    if col >= WIDTH {
                        break;
                    }
                    let px = origin_x + col as u32 * 8 * scale;
                    let py = origin_y + row as u32 * 16 * scale;
                    if px >= d.width || py >= d.height {
                        continue;
                    }
                    let fg = if row == 0 { BLUE_TEXT } else { BLUE_DETAIL };
                    draw_glyph_scaled(base, pitch, bpp, ch, px, py, fg, BLUE_SCREEN, scale);
                }
            }
        }
        return;
    }

    if using_framebuffer() {
        return;
    }
    unsafe {
        let base = 0xB8000 as *mut u16;
        // 0x1F20 = white on blue, blank cell.
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                core::ptr::write_volatile(base.add(y * WIDTH + x), 0x1F20);
            }
        }
        for (row, line) in lines.iter().take(HEIGHT).enumerate() {
            for (col, ch) in line.bytes().enumerate() {
                if col >= WIDTH {
                    break;
                }
                core::ptr::write_volatile(base.add(row * WIDTH + col), 0x1F00 | ch as u16);
            }
        }
    }
}
