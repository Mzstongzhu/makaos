//! `kbdlog` - show the last scancodes the keyboard sent.
//!
//! Hardware scancodes vary: some laptops send different codes, and a keyboard
//! controller that is not in the expected mode can drop or mangle the E0
//! prefix. Rather than guess, this command records what actually arrived so the
//! user can press the key in question and then read back what the machine saw.
//!
//! It exists because a report of "the arrow keys do nothing" cannot be acted on
//! without knowing whether the keys never arrived, arrived with an unexpected
//! code, or arrived correctly and were mishandled later.

use crate::commands::klog;
use crate::text::String;

/// How many scancodes to remember.
const LOG_SIZE: usize = 32;

static mut LOG: [u8; LOG_SIZE] = [0u8; LOG_SIZE];
static mut LOG_EXT: [bool; LOG_SIZE] = [false; LOG_SIZE];
static mut LOG_DECODED: [u8; LOG_SIZE] = [0u8; LOG_SIZE];
static mut LOG_LEN: usize = 0;
static mut LOG_POS: usize = 0;

/// Record one received scancode and what it turned into.
///
/// `decoded` is the queue byte the driver produced, or 0 when the code was
/// consumed without producing a key (a release, a modifier, an unmapped code).
pub fn record(sc: u8, extended: bool, decoded: u8) {
    unsafe {
        let i = LOG_POS;
        LOG[i] = sc;
        LOG_EXT[i] = extended;
        LOG_DECODED[i] = decoded;
        LOG_POS = (i + 1) % LOG_SIZE;
        if LOG_LEN < LOG_SIZE {
            LOG_LEN += 1;
        }
    }
}

fn byte_name(b: u8) -> &'static str {
    match b {
        0x80 => "ENTER",
        0x81 => "BACKSPACE",
        0x82 => "TAB",
        0x83 => "ESC",
        0x84 => "UP",
        0x85 => "DOWN",
        0x86 => "PAGEUP",
        0x87 => "PAGEDOWN",
        0x88 => "F1",
        0x89 => "F2",
        0x8A => "F3",
        0x8B => "F5",
        0x8C => "F10",
        0x8D => "CTRL-L",
        0x8E => "CTRL-S",
        0xA0..=0xBF => "HOTKEY",
        0 => "-",
        _ => "",
    }
}

/// Printable name for a decoded queue byte.
fn decoded_name(d: u8) -> &'static str {
    if d == 0 {
        "-"
    } else {
        let name = byte_name(d);
        if !name.is_empty() && name != "-" {
            name
        } else if (0x20..0x7F).contains(&d) {
            ""
        } else {
            "(consumed)"
        }
    }
}

/// `kbdlog` - print the recent scancode history.
///
/// With the optional argument `clear`, discard the recorded history.
pub fn kbdlog(arg: &str) {
    if arg.trim().eq_ignore_ascii_case("clear") {
        kbdlog_clear();
        klog("keyboard history cleared");
        return;
    }
    klog(if crate::keyboard::caps_on() { "Caps Lock: on" } else { "Caps Lock: off" });
    unsafe {
        if LOG_LEN == 0 {
            klog("no keys recorded yet - press a key, then run kbdlog again");
            return;
        }
        klog("  ext  scancode  produced");
        // Oldest first.
        let start = if LOG_LEN < LOG_SIZE { 0 } else { LOG_POS };
        for n in 0..LOG_LEN {
            let i = (start + n) % LOG_SIZE;
            let mut line = String::from_str("   ");
            line.push_str(if LOG_EXT[i] { "E0 " } else { "   " });
            line.push_str("   0x");
            line.push_hex(LOG[i] as u64, 2);
            line.push_str("     ");
            let d = LOG_DECODED[i];
            let name = decoded_name(d);
            if !name.is_empty() {
                line.push_str(name);
            } else if (0x20..0x7F).contains(&d) {
                line.push(b'\'');
                line.push(d);
                line.push(b'\'');
            }
            klog(line.as_str());
        }
        klog("");
        klog("If UP shows 0x48 with E0 and produced UP, the key arrived and was");
        klog("decoded; the problem is later, in what the key does.");
    }
}

/// Clear the history.
pub fn kbdlog_clear() {
    unsafe {
        LOG_LEN = 0;
        LOG_POS = 0;
        for i in 0..LOG_SIZE {
            LOG[i] = 0;
            LOG_EXT[i] = false;
            LOG_DECODED[i] = 0;
        }
    }
}
