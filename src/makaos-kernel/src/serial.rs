//! COM1 serial output.
//!
//! A boot log that can be captured in emulators (`-serial file:...`) and a
//! last-resort debug channel on real hardware (a USB-TTL adapter on COM1).
//!
//! Deliberately lock-free: this function is called from the fatal-error path,
//! where taking a lock could deadlock if the crash happened while the lock
//! was held. Only one core ever writes here, so a plain polled writer is safe.

use crate::port::{inb, outb};

const COM1: u16 = 0x3F8;

/// How many recent log lines the blue screen can show.
pub const HISTORY: usize = 12;
/// Width of one stored line. Longer lines are truncated, not wrapped.
pub const HISTORY_WIDTH: usize = 76;

static mut HISTORY_BUF: [[u8; HISTORY_WIDTH]; HISTORY] = [[0; HISTORY_WIDTH]; HISTORY];
static mut HISTORY_LEN: [usize; HISTORY] = [0; HISTORY];
static mut HISTORY_COUNT: usize = 0;
static mut HISTORY_POS: usize = 0;

/// Remember a log line for the fatal-error screen. Lock-free: the serial
/// writer is single-core and may be called from an interrupt handler.
unsafe fn remember(s: &str) {
    let i = HISTORY_POS;
    let mut n = 0;
    for b in s.bytes() {
        if n >= HISTORY_WIDTH {
            break;
        }
        HISTORY_BUF[i][n] = b;
        n += 1;
    }
    HISTORY_LEN[i] = n;
    HISTORY_POS = (i + 1) % HISTORY;
    if HISTORY_COUNT < HISTORY {
        HISTORY_COUNT += 1;
    }
}

/// Copy the most recent lines, oldest first, into caller-owned storage.
pub fn recent(out: &mut [[u8; HISTORY_WIDTH]; HISTORY], lens: &mut [usize; HISTORY]) -> usize {
    unsafe {
        let n = HISTORY_COUNT;
        let start = if n < HISTORY { 0 } else { HISTORY_POS };
        for k in 0..n {
            let i = (start + k) % HISTORY;
            out[k] = HISTORY_BUF[i];
            lens[k] = HISTORY_LEN[i];
        }
        n
    }
}

pub fn init() {
    unsafe {
        outb(COM1 + 1, 0x00); // disable UART interrupts
        outb(COM1 + 3, 0x80); // enable DLAB
        outb(COM1 + 0, 0x03); // divisor 3 -> 38400 baud
        outb(COM1 + 1, 0x00);
        outb(COM1 + 3, 0x03); // 8N1
        outb(COM1 + 2, 0xC7); // FIFO on
        outb(COM1 + 4, 0x03); // DTR + RTS
    }
}

/// True when a UART answers at the COM1 port.
pub fn present() -> bool {
    unsafe { inb(COM1 + 5) != 0xFF }
}

/// Write a string to COM1 with no locking at all.
pub fn write_str_raw(s: &str) {
    for b in s.bytes() {
        // Bounded wait: a missing UART must never hang the machine.
        let mut spins = 0u32;
        while spins < 100_000 {
            if unsafe { inb(COM1 + 5) } & 0x20 != 0 {
                break;
            }
            spins += 1;
        }
        unsafe { outb(COM1, b) };
    }
}

/// Log one line, prefixed for easy grepping.
pub fn log(s: &str) {
    write_str_raw("[makaos] ");
    write_str_raw(s);
    write_str_raw("\r\n");
    unsafe { remember(s) };
}
