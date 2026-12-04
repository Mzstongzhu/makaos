//! A small display driver.
//!
//! Limine already sets the graphics mode for us; this module does the part
//! the kernel actually needs:
//!
//!   * read the framebuffer description (size, pitch, pixel format),
//!   * parse the EDID block to learn the monitor's name, native resolution
//!     and preferred refresh rate,
//!   * remember the video modes Limine found,
//!   * pick an integer text scale so the 80x25 console is comfortable to read
//!     on a high-resolution screen instead of occupying a tiny 640x400 patch
//!     in the middle of it.
//!
//! Nothing here reprograms the GPU. That is deliberate: on real firmware the
//! mode Limine negotiated is the safe one, and a toy GPU driver that switches
//! modes is the fastest way to a black screen.

use crate::hw;
use crate::limine::{Framebuffer, VideoMode};
use crate::spin_mutex::Mutex;
use crate::text::{self, String};
use crate::vga::{HEIGHT, WIDTH};
use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

const MAX_MODES: usize = 12;
const MAX_SCALE: u8 = 3;

#[derive(Clone, Copy)]
pub struct Monitor {
    pub vendor: [u8; 3],
    pub name: [u8; 32],
    pub name_len: usize,
    pub product: u16,
    pub year: u32,
    pub version: u8,
    pub native_w: u32,
    pub native_h: u32,
    pub refresh: u32,
    pub edid_ok: bool,
}

#[derive(Clone, Copy)]
pub struct Mode {
    pub width: u32,
    pub height: u32,
    pub bpp: u32,
}

struct State {
    revision: u64,
    modes: [Mode; MAX_MODES],
    mode_count: usize,
    mode_total: u32,
    red: (u8, u8),
    green: (u8, u8),
    blue: (u8, u8),
    monitor: Monitor,
}

const NO_MODE: Mode = Mode { width: 0, height: 0, bpp: 0 };

static STATE: Mutex<State> = Mutex::new(State {
    revision: 0,
    modes: [NO_MODE; MAX_MODES],
    mode_count: 0,
    mode_total: 0,
    red: (0, 0),
    green: (0, 0),
    blue: (0, 0),
    monitor: Monitor {
        vendor: [0; 3],
        name: [0; 32],
        name_len: 0,
        product: 0,
        year: 0,
        version: 0,
        native_w: 0,
        native_h: 0,
        refresh: 0,
        edid_ok: false,
    },
});

/// Current text magnification, read by the framebuffer painter.
static SCALE: AtomicU8 = AtomicU8::new(1);
/// Magnification computed from the detected resolution.
static AUTO_SCALE: AtomicU8 = AtomicU8::new(1);
static IS_AUTO: AtomicBool = AtomicBool::new(true);

pub fn scale() -> u8 {
    SCALE.load(Ordering::Relaxed)
}

/// Largest integer magnification that keeps the whole 80x25 grid on screen.
fn fit_scale(width: u32, height: u32) -> u8 {
    let console_w = (WIDTH * 8) as u32;
    let console_h = (HEIGHT * 16) as u32;
    if width < console_w || height < console_h {
        return 1;
    }
    core::cmp::min(width / console_w, height / console_h).clamp(1, MAX_SCALE as u32) as u8
}

/// Called from `boot::probe()` with the framebuffer Limine handed us.
pub fn probe(fb: &Framebuffer, revision: u64) {
    let mut monitor = Monitor {
        vendor: [0; 3],
        name: [0; 32],
        name_len: 0,
        product: 0,
        year: 0,
        version: 0,
        native_w: 0,
        native_h: 0,
        refresh: 0,
        edid_ok: false,
    };

    // EDID is a 128-byte block (with optional extension blocks). Cap the
    // slice we read: the pointer comes from the bootloader, but a bogus size
    // must not make us walk off into unrelated memory.
    if fb.edid != 0 && fb.edid_size >= 128 {
        let len = core::cmp::min(fb.edid_size as usize, 512);
        let raw = unsafe { core::slice::from_raw_parts(fb.edid as *const u8, len) };
        monitor = parse_edid(raw);
    }

    {
        let mut b = String::from_str("display: EDID ptr=0x");
        b.push_hex(fb.edid, 16);
        b.push_str(" size=");
        b.push_u64(fb.edid_size);
        crate::serial::log(b.as_str());
    }

    {
        let mut b = String::from_str("display: mode table ptr=0x");
        b.push_hex(fb.modes, 16);
        b.push_str(" count=");
        b.push_u64(fb.mode_count);
        if fb.modes != 0 && fb.mode_count != 0 {
            // `modes` is an array of pointers, like `framebuffers` is.
            let first_ptr = unsafe { *(fb.modes as *const *const VideoMode) };
            let first = unsafe { core::ptr::read(first_ptr) };
            b.push_str(" first=");
            b.push_u64(first.width);
            b.push(b'x');
            b.push_u64(first.height);
            b.push(b'x');
            b.push_u32(first.bpp as u32);
        }
        crate::serial::log(b.as_str());
    }

    let mut modes = [NO_MODE; MAX_MODES];
    let mut count = 0usize;
    let total = fb.mode_count.min(MAX_MODES as u64 * 64) as u32;
    if fb.modes != 0 && fb.mode_count != 0 {
        let table = fb.modes as *const *const VideoMode;
        for i in 0..core::cmp::min(fb.mode_count as usize, MAX_MODES) {
            let entry = unsafe { *table.add(i) };
            if entry.is_null() {
                continue;
            }
            let m = unsafe { core::ptr::read(entry) };
            if m.width == 0 || m.height == 0 || m.width > 65535 || m.height > 65535 {
                continue;
            }
            modes[count] = Mode { width: m.width as u32, height: m.height as u32, bpp: m.bpp as u32 };
            count += 1;
        }
    }

    {
        let mut s = STATE.lock();
        s.revision = revision;
        s.modes = modes;
        s.mode_count = count;
        s.mode_total = total;
        s.red = (fb.red_mask_size, fb.red_mask_shift);
        s.green = (fb.green_mask_size, fb.green_mask_shift);
        s.blue = (fb.blue_mask_size, fb.blue_mask_shift);
        s.monitor = monitor;
    }

    let auto = fit_scale(fb.width as u32, fb.height as u32);
    AUTO_SCALE.store(auto, Ordering::Relaxed);
    if IS_AUTO.load(Ordering::Relaxed) {
        SCALE.store(auto, Ordering::Relaxed);
    }

    let mut b = String::from_str("display: monitor ");
    if monitor.edid_ok {
        let name = monitor_name(&monitor);
        b.push_str(if name.is_empty() { "unknown" } else { name });
        b.push_str(" native ");
        b.push_u32(monitor.native_w);
        b.push(b'x');
        b.push_u32(monitor.native_h);
        if monitor.refresh != 0 {
            b.push(b'@');
            b.push_u32(monitor.refresh);
            b.push_str("Hz");
        }
    } else {
        b.push_str("EDID unavailable");
    }
    b.push_str(", text scale ");
    b.push_u32(auto as u32);
    b.push(b'x');
    crate::serial::log(b.as_str());
}

fn u16le(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

/// Interpret one 18-byte EDID detailed timing descriptor.
fn timing(d: &[u8]) -> Option<(u32, u32, u32)> {
    if d.len() < 18 {
        return None;
    }
    let clock = u16le(d, 0) as u32; // units of 10 kHz
    if clock == 0 {
        return None;
    }
    let h_active = d[2] as u32 | (((d[4] >> 4) & 0x0F) as u32) << 8;
    let h_blank = d[3] as u32 | ((d[4] & 0x0F) as u32) << 8;
    let v_active = d[5] as u32 | (((d[7] >> 4) & 0x0F) as u32) << 8;
    let v_blank = d[6] as u32 | ((((d[7] >> 2) & 0x03) as u32) << 8);
    if h_active < 32 || v_active < 32 || h_blank == 0 || v_blank == 0 {
        return None;
    }
    let pixels = (h_active + h_blank) * (v_active + v_blank);
    if pixels == 0 {
        return None;
    }
    let hz = clock * 10_000 / pixels;
    if hz < 10 || hz > 500 {
        return None;
    }
    Some((h_active, v_active, hz))
}

fn parse_edid(raw: &[u8]) -> Monitor {
    let mut m = Monitor {
        vendor: [0; 3],
        name: [0; 32],
        name_len: 0,
        product: 0,
        year: 0,
        version: 0,
        native_w: 0,
        native_h: 0,
        refresh: 0,
        edid_ok: false,
    };
    if raw.len() < 128 || raw[..8].iter().any(|&b| b != 0xFF) {
        return m;
    }

    // Manufacturer ID: three 5-bit letters, packed big-endian.
    let id = ((raw[8] as u16) << 8) | raw[9] as u16;
    for (i, shift) in [10u16, 5, 0].iter().enumerate() {
        let v = (id >> shift) & 0x1F;
        m.vendor[i] = if (1..=26).contains(&v) { b'A' + v as u8 - 1 } else { b'?' };
    }
    m.product = u16le(raw, 10);
    if raw[17] != 0 {
        m.year = 1990 + raw[17] as u32;
    }
    m.version = raw[18];
    m.edid_ok = true;

    // Four 18-byte descriptors. The first timing descriptor is the monitor's
    // preferred mode; a display name uses the 0xFC tag instead.
    let mut found_timing = false;
    for (n, &off) in [54usize, 72, 90, 108].iter().enumerate() {
        if off + 18 > raw.len() {
            break;
        }
        let d = &raw[off..off + 18];
        if d[0] == 0 && d[1] == 0 && d[2] == 0 && d[3] == 0xFC && d[4] == 0 {
            let mut len = 0;
            for &ch in &d[5..18] {
                if ch == 0 || ch == b'\n' {
                    break;
                }
                if len < m.name.len() {
                    m.name[len] = ch;
                    len += 1;
                }
            }
            while len > 0 && m.name[len - 1] == b' ' {
                len -= 1;
            }
            m.name_len = len;
        } else if let Some((w, h, hz)) = timing(d) {
            if !found_timing || n == 0 {
                m.native_w = w;
                m.native_h = h;
                m.refresh = hz;
                found_timing = true;
            }
        }
    }
    m
}

pub fn monitor_name(m: &Monitor) -> &str {
    core::str::from_utf8(&m.name[..m.name_len]).unwrap_or("")
}

/// Change the text magnification. `None` restores the detected default.
pub fn set_scale(value: Option<u32>) -> u8 {
    let chosen = match value {
        None => {
            IS_AUTO.store(true, Ordering::Relaxed);
            AUTO_SCALE.load(Ordering::Relaxed)
        }
        Some(n) => {
            IS_AUTO.store(false, Ordering::Relaxed);
            n.clamp(1, MAX_SCALE as u32) as u8
        }
    };
    SCALE.store(chosen, Ordering::Relaxed);
    // The old pixels outside the smaller grid would otherwise stay on screen.
    crate::fb::invalidate();
    chosen
}

/// The `video` command.
pub fn cmd(args: &str) {
    let args = text::trim(args);
    if !args.is_empty() && !text::eq_ignore_case(args, "info") {
        let (word, value) = if let Some(rest) = args.strip_prefix("scale").or_else(|| args.strip_prefix("Scale")) {
            ("scale", text::trim(rest))
        } else {
            (args, "")
        };
        if text::eq_ignore_case(word, "scale") {
            let chosen = if value.is_empty() || text::eq_ignore_case(value, "auto") {
                set_scale(None)
            } else if let Some(n) = text::parse_u32_or_hex(value) {
                if n < 1 || n > MAX_SCALE as u32 {
                    let mut sh = crate::shell::SHELL.lock();
                    sh.warn("usage: video scale <1|2|3|auto>");
                    return;
                }
                set_scale(Some(n))
            } else {
                let mut sh = crate::shell::SHELL.lock();
                sh.warn("usage: video scale <1|2|3|auto>");
                return;
            };
            let mut sh = crate::shell::SHELL.lock();
            let mut s = String::from_str("Text scale set to ");
            s.push_u32(chosen as u32);
            s.push_str("x.");
            sh.ok(s.as_str());
            if chosen > AUTO_SCALE.load(Ordering::Relaxed) {
                sh.warn("This size does not fit the screen; some columns are hidden.");
                sh.hint("Type  video scale auto  to restore the detected size.");
            }
            drop(sh);
            crate::shell::present(true);
            return;
        }
        let mut sh = crate::shell::SHELL.lock();
        sh.warn("usage: video [scale <1|2|3|auto>]");
        return;
    }

    let mut sh = crate::shell::SHELL.lock();
    sh.title("Graphics adapter");
    sh.blank();

    let d = { let g = hw::DISPLAY.lock(); *g };
    if !d.present {
        sh.print("  Backend       VGA text mode (80x25, BIOS)");
        sh.hint("No linear framebuffer was reported by the bootloader.");
        sh.hint("Text scaling is only available on a framebuffer display.");
        return;
    }

    let s = STATE.lock();
    row(&mut sh, "Backend", "linear framebuffer (Limine/GOP)");

    let mut v = String::new();
    v.push_u32(d.width);
    v.push(b'x');
    v.push_u32(d.height);
    v.push_str("  (Limine rev ");
    v.push_u64(s.revision);
    v.push(b')');
    row(&mut sh, "Resolution", v.as_str());

    if s.monitor.edid_ok {
        let name = monitor_name(&s.monitor);
        let mut v = String::from_str(if name.is_empty() { "unnamed" } else { name });
        v.push_str("  [");
        v.push_str(core::str::from_utf8(&s.monitor.vendor).unwrap_or("???"));
        v.push(b' ');
        v.push_hex(s.monitor.product as u64, 4);
        v.push(b' ');
        v.push_u32(s.monitor.year);
        v.push(b']');
        row(&mut sh, "Monitor", v.as_str());

        let mut v = String::new();
        if s.monitor.native_w != 0 {
            v.push_u32(s.monitor.native_w);
            v.push(b'x');
            v.push_u32(s.monitor.native_h);
            if s.monitor.refresh != 0 {
                v.push_str(" @ ");
                v.push_u32(s.monitor.refresh);
                v.push_str(" Hz");
            }
        } else {
            v.push_str("not reported");
        }
        row(&mut sh, "Native", v.as_str());
    } else {
        row(&mut sh, "EDID", "not available (no identification data)");
    }

    let mut v = String::new();
    v.push_u32(d.bpp);
    v.push_str(" bpp  RGB ");
    v.push_u32(s.red.0 as u32);
    v.push(b':');
    v.push_u32(s.green.0 as u32);
    v.push(b':');
    v.push_u32(s.blue.0 as u32);
    v.push_str("  pitch ");
    v.push_u32(d.pitch);
    row(&mut sh, "Pixel format", v.as_str());

    let mut v = String::from_str("0x");
    v.push_hex(d.address, 16);
    row(&mut sh, "Framebuffer", v.as_str());

    let mut v = String::new();
    v.push_u32(s.mode_count as u32);
    if s.mode_total > s.mode_count as u32 {
        v.push(b'/');
        v.push_u32(s.mode_total);
    }
    v.push_str(" reported (first ones):");
    row(&mut sh, "Modes", v.as_str());
    for i in 0..s.mode_count {
        let m = s.modes[i];
        let mut v = String::new();
        v.push_u32(i as u32 + 1);
        v.push_str(": ");
        v.push_u32(m.width);
        v.push(b'x');
        v.push_u32(m.height);
        v.push(b'x');
        v.push_u32(m.bpp);
        if m.width == d.width && m.height == d.height {
            v.push_str("  <- current");
        }
        let mut label = String::from_str("  ");
        label.push_repeat(b' ', 12);
        label.push_str(v.as_str());
        sh.hint(label.as_str());
    }

    sh.blank();
    let mut v = String::new();
    v.push_u32(scale() as u32);
    v.push(b'x');
    v.push_str(if IS_AUTO.load(Ordering::Relaxed) { "  (auto, from resolution)" } else { "  (manual)" });
    row(&mut sh, "Text scale", v.as_str());
    let mut v = String::new();
    v.push_u32((WIDTH * 8 * scale() as usize) as u32);
    v.push(b'x');
    v.push_u32((HEIGHT * 16 * scale() as usize) as u32);
    v.push_str(" console, 80x25 characters");
    row(&mut sh, "Console", v.as_str());

    drop(s);
    sh.blank();
    sh.hint("Use  video scale 1 / 2 / 3  to change text size,  video scale auto  to reset.");
    sh.hint("Smaller text fits more on screen; larger text is easier on the eyes.");
}

fn row(sh: &mut crate::shell::Shell, label: &str, value: &str) {
    let mut s = String::from_str("  ");
    s.push_str(label);
    s.push_repeat(b' ', 14usize.saturating_sub(label.len()));
    s.push_str(value);
    sh.print(s.as_str());
}
