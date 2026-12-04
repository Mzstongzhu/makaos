//! Fatal-error reporting and the blue screen.
//!
//! Two lessons learned the hard way on real hypervisors:
//!
//! 1. **Install the exception handlers before doing anything risky.**
//!    MAKAOS used to enable interrupts only after probing the framebuffer and
//!    the memory map. If anything faulted there, the CPU triple-faulted with
//!    no handler, and VMware reported the useless message
//!    "The CPU has been disabled by the guest operating system".
//!
//! 2. **Never idle with interrupts disabled.**
//!    A `cli; hlt` loop is exactly what VMware treats as "the guest crashed";
//!    the host pauses the VM and prints that error. Our idle loop keeps
//!    interrupts enabled so a hung machine still responds to the timer and
//!    can report what went wrong.
//!
//! The report goes to COM1 first and to the actual display second. An earlier
//! version wrote only to the VGA text buffer at 0xB8000, which is invisible
//! on a UEFI/GOP boot and may even be unmapped: a fault while reporting a
//! fault turned into a triple fault, and the machine simply looked frozen.
//! `fb::fatal_screen` now draws a full blue screen on whichever backend the
//! firmware really gave us, without taking a lock.

use crate::port::{hlt, outb};
use crate::text::String;

/// The CPU state an exception handler managed to capture.
///
/// Simple fault stubs do not all push the same frame, so a field can be zero
/// when it was not available. The vector and RIP are the important ones.
pub struct FaultInfo {
    pub vector: u64,
    pub code: u64,
    pub rip: u64,
    pub cs: u64,
    pub flags: u64,
    pub rsp: u64,
    /// Faulting address for #PF, 0 otherwise.
    pub extra: u64,
}

impl FaultInfo {
    pub const fn none() -> FaultInfo {
        FaultInfo { vector: 0, code: 0, rip: 0, cs: 0, flags: 0, rsp: 0, extra: 0 }
    }
}

/// Number of rows available on the 80x25 error screen.
const ROWS: usize = 25;
const COLS: usize = 80;

/// Append one line to a fixed screen buffer. Truncate rather than wrap: a
/// wrapped error line is very hard to read on a blue screen.
fn push_line(storage: &mut [[u8; COLS]; ROWS], lens: &mut [usize; ROWS], rows: &mut usize, s: &str) {
    if *rows >= ROWS {
        return;
    }
    let r = *rows;
    let mut n = 0;
    for b in s.bytes() {
        if n >= COLS {
            break;
        }
        storage[r][n] = b;
        n += 1;
    }
    lens[r] = n;
    *rows += 1;
}

/// Dead loop that keeps interrupts enabled.
///
/// `hlt` with interrupts enabled parks the CPU until the next interrupt, so
/// the machine stays responsive and a hypervisor does not see a crashed
/// guest. Interrupts are deliberately *not* disabled here.
pub fn idle_forever() -> ! {
    loop {
        hlt();
    }
}

/// Report a fatal condition on screen and on the serial port, then idle.
///
/// This is the last-resort path used by the panic handler and the CPU
/// exception handlers. It writes the display directly because the shell
/// state and its locks may be inconsistent.
pub fn fatal(title: &str, detail: &str) -> ! {
    fatal_with(title, detail, &FaultInfo::none())
}

/// Report a fatal condition with the captured CPU state and recent log lines.
pub fn fatal_with(title: &str, detail: &str, info: &FaultInfo) -> ! {
    // Snapshot the log *before* adding our own lines: the useful evidence is
    // what happened immediately before the fault.
    let mut history = [[0u8; crate::serial::HISTORY_WIDTH]; crate::serial::HISTORY];
    let mut history_len = [0usize; crate::serial::HISTORY];
    let history_rows = crate::serial::recent(&mut history, &mut history_len);

    let mut storage = [[0u8; COLS]; ROWS];
    let mut lens = [0usize; ROWS];
    let mut rows = 0usize;

    push_line(&mut storage, &mut lens, &mut rows, "MAKAOS - KERNEL FAULT");
    push_line(&mut storage, &mut lens, &mut rows, title);
    push_line(&mut storage, &mut lens, &mut rows, detail);

    if info.vector != 0 {
        let mut s = String::from_str("Vector: 0x");
        s.push_hex(info.vector, 2);
        s.push_str(" (");
        s.push_u64(info.vector);
        s.push_str(")   Code: 0x");
        s.push_hex(info.code, 16);
        push_line(&mut storage, &mut lens, &mut rows, s.as_str());

        let mut s = String::from_str("RIP: 0x");
        s.push_hex(info.rip, 16);
        s.push_str("   CS: 0x");
        s.push_hex(info.cs, 4);
        push_line(&mut storage, &mut lens, &mut rows, s.as_str());

        let mut s = String::from_str("RFLAGS: 0x");
        s.push_hex(info.flags, 16);
        s.push_str("   RSP: 0x");
        s.push_hex(info.rsp, 16);
        push_line(&mut storage, &mut lens, &mut rows, s.as_str());

        if info.vector == 14 {
            let mut s = String::from_str("CR2 (faulting address): 0x");
            s.push_hex(info.extra, 16);
            push_line(&mut storage, &mut lens, &mut rows, s.as_str());
        }
    }

    push_line(&mut storage, &mut lens, &mut rows, "--- last serial log lines ---");
    for i in 0..history_rows {
        let line = core::str::from_utf8(&history[i][..history_len[i]]).unwrap_or("");
        push_line(&mut storage, &mut lens, &mut rows, line);
    }
    push_line(&mut storage, &mut lens, &mut rows, "Machine halted. Reset or power off.");

    let mut parts: [&str; ROWS] = [""; ROWS];
    for i in 0..rows {
        parts[i] = core::str::from_utf8(&storage[i][..lens[i]]).unwrap_or("");
    }
    crate::fb::fatal_screen(&parts[..rows]);

    // The screen may be unreadable in a headless test, so repeat the whole
    // report on COM1 as well.
    crate::serial::log("=== FATAL ERROR REPORT ===");
    crate::serial::log(title);
    crate::serial::log(detail);
    for i in 0..rows {
        crate::serial::log(parts[i]);
    }
    crate::serial::log("=== END OF REPORT ===");

    idle_forever()
}

/// Retire the virtual CPU gently.
///
/// Used by the `halt` command: tell the firmware we are done (ACPI-friendly
/// port 0x604 for QEMU, the classic keyboard-controller pulse) and then idle
/// with interrupts enabled instead of the old `cli; hlt` spin.
pub fn soft_power_off() -> ! {
    // QEMU / Bochs ACPI shutdown port.
    unsafe {
        outb(0x604, 0x0F);
        outb(0x604, 0x00);
        // Legacy: pulse the A20/reset line through the keyboard controller.
        outb(0x64, 0xFE);
    }
    // QEMU's ACPI shutdown can take a moment; give it a chance.
    crate::interrupts::sleep_ms(200);

    // Fall back to idling with interrupts on.
    idle_forever()
}
