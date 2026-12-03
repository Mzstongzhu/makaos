//! A demonstration program for MAKAOS.
//!
//! It is an ordinary `ET_EXEC` ELF linked at 0x400000, built with
//! `x86_64-unknown-none` so no C library or dynamic loader is involved. The
//! kernel copies it to the address it was linked for and calls `_start` with a
//! pointer to the service table.
//!
//! Build (see build.ps1 in this directory):
//!
//!     rustc --target x86_64-unknown-none -O -C panic=abort \
//!           -C relocation-model=static -C link-arg=-Tlink.ld \
//!           -C link-arg=--build-id=none -C link-arg=-no-pie \
//!           -o hello.elf main.rs

#![no_std]
#![no_main]

use core::panic::PanicInfo;

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    loop {}
}

/// The service table the kernel passes in `rdi`.
#[repr(C)]
pub struct Api {
    pub print: extern "C" fn(*const u8),
    pub write: extern "C" fn(*const u8),
    pub ticks: extern "C" fn() -> u64,
    pub sleep_ms: extern "C" fn(u64),
    pub memory_bytes: extern "C" fn() -> u64,
    pub clear: extern "C" fn(),
    pub putc: extern "C" fn(u8),
    pub getc: extern "C" fn() -> u64,
    /// Leave the program and return to the shell. Never returns.
    pub exit: extern "C" fn(),
}

/// A small formatting buffer so a line goes out in one call.
struct Line {
    buf: [u8; 256],
    len: usize,
}

impl Line {
    fn new() -> Line {
        Line { buf: [0u8; 256], len: 0 }
    }

    fn str(&mut self, s: &[u8]) {
        for &b in s {
            if self.len + 1 < self.buf.len() {
                self.buf[self.len] = b;
                self.len += 1;
            }
        }
    }

    fn num(&mut self, mut v: u64) {
        let mut tmp = [0u8; 20];
        let mut i = 20;
        if v == 0 {
            self.str(b"0");
            return;
        }
        while v > 0 && i > 0 {
            i -= 1;
            tmp[i] = b'0' + (v % 10) as u8;
            v /= 10;
        }
        self.str(&tmp[i..]);
    }

    /// Finish the line with a newline and send it as one string.
    fn send(&mut self, api: &Api) {
        self.buf[self.len] = b'\n';
        self.len += 1;
        self.buf[self.len] = 0;
        (api.print)(self.buf.as_ptr());
        self.len = 0;
    }
}

#[no_mangle]
pub extern "C" fn _start(api: *const Api) -> ! {
    let api = unsafe { &*api };

    let mut l = Line::new();
    l.str(b"hello from a program running on MAKAOS");
    l.send(api);

    l.str(b"usable memory : ");
    l.num((api.memory_bytes)() / (1024 * 1024));
    l.str(b" MB");
    l.send(api);

    let t0 = (api.ticks)();
    l.str(b"timer ticks   : ");
    l.num(t0);
    l.send(api);

    (api.sleep_ms)(150);

    let t1 = (api.ticks)();
    l.str(b"after 150 ms  : ");
    l.num(t1);
    l.str(b"  (");
    l.num(t1.wrapping_sub(t0));
    l.str(b" ticks later)");
    l.send(api);

    l.str(b"program finished.");
    l.send(api);

    // Hand control back to the shell. Without this the kernel would still be
    // waiting inside the call, and the prompt would never come back.
    (api.exit)();
    unreachable!();
}
