//! PC speaker driver: the only sound MAKAOS can make.
//!
//! Uses PIT channel 2 to generate a square wave and the speaker enable bit
//! on port 0x61. Some VMs have no speaker; the command says so.

use crate::interrupts::sleep_ms;
use crate::port::{inb, outb};

fn enable_speaker(on: bool) {
    let mut port = unsafe { inb(0x61) };
    if on {
        port |= 0x03;
    } else {
        port &= !0x03;
    }
    unsafe { outb(0x61, port) };
}

/// Play `freq` Hz for `ms` milliseconds.
pub fn beep(freq: u32, ms: u64) {
    if freq == 0 {
        return;
    }
    let divisor: u32 = 1_193_182 / freq;
    unsafe {
        // PIT channel 2, mode 3 (square wave), low byte then high byte.
        outb(0x43, 0xB6);
        outb(0x42, (divisor & 0xFF) as u8);
        outb(0x42, ((divisor >> 8) & 0xFF) as u8);
    }
    enable_speaker(true);
    sleep_ms(ms);
    enable_speaker(false);
}

/// A short three-note melody, so players can tell the command works.
pub fn test_tone() {
    beep(660, 180);
    beep(880, 180);
    beep(1320, 260);
}

/// Play the "puzzle solved" jingle.
pub fn solved_jingle() {
    beep(523, 120);
    beep(659, 120);
    beep(784, 120);
    beep(1047, 300);
}

/// Play the "wrong answer" buzz.
pub fn denied_buzz() {
    beep(140, 350);
}
