//! Ultra-early debug output on port 0xE9.
//!
//! QEMU (and Bochs) map port 0xE9 to the "debug console": every byte written
//! there appears on the host with `-debugcon file:...`. Unlike COM1 this needs
//! no UART configuration, no baud rate, and no locking, so it works as the
//! very first thing a kernel does.
//!
//! MAKAOS uses it to trace boot progress when the display is not up yet or a
//! command's serial port is unusable. On real hardware the port simply
//! ignores writes, so this is always safe.

use crate::port::outb;

const DEBUG_PORT: u16 = 0xE9;

/// Write one byte to the debug console.
#[inline]
pub fn putb(b: u8) {
    unsafe { outb(DEBUG_PORT, b) };
}

/// Write a string to the debug console.
pub fn puts(s: &str) {
    for b in s.bytes() {
        putb(b);
    }
}

/// Write a string followed by a newline.
pub fn line(s: &str) {
    puts(s);
    putb(b'\n');
}

/// Write a decimal number.
pub fn put_u64(mut v: u64) {
    if v == 0 {
        putb(b'0');
        return;
    }
    let mut buf = [0u8; 20];
    let mut i = buf.len();
    while v > 0 {
        i -= 1;
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
    }
    for &b in &buf[i..] {
        putb(b);
    }
}

/// Write a value as hex with a 0x prefix.
pub fn put_hex(v: u64) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    puts("0x");
    if v == 0 {
        putb(b'0');
        return;
    }
    let mut started = false;
    for shift in (0..16).rev() {
        let nibble = ((v >> (shift * 4)) & 0xF) as usize;
        if nibble != 0 {
            started = true;
        }
        if started {
            putb(HEX[nibble]);
        }
    }
}
