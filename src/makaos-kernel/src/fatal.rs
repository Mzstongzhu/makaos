//! Early-boot and fatal-error plumbing.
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

use crate::port::{hlt, outb};

/// Colour attribute for the red error banner (light red on black).
const ERR_ATTR: u8 = 0x4C;
/// Colour attribute for the yellow hint lines.
const HINT_ATTR: u8 = 0x0E;

const VGA_BASE: usize = 0xB8000;

/// Write a string straight into the VGA text buffer. Used by the fatal-error
/// path, which must not take any lock or allocate.
unsafe fn vga_text_row(row: usize, text: &str, attr: u8) {
    let base = VGA_BASE as *mut u16;
    let mut col = 0usize;
    for b in text.bytes() {
        if col >= 80 {
            break;
        }
        core::ptr::write_volatile(base.add(row * 80 + col), ((attr as u16) << 8) | b as u16);
        col += 1;
    }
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
/// exception handlers. It writes the text buffer directly because the shell
/// state may be inconsistent.
pub fn fatal(title: &str, detail: &str) -> ! {
    // Serial first: if the screen is a framebuffer we cannot draw yet, the
    // serial log is the only channel that works.
    crate::serial::log("FATAL");
    crate::serial::log(title);
    crate::serial::log(detail);

    unsafe {
        for row in 21..25 {
            let base = VGA_BASE as *mut u16;
            for col in 0..80 {
                core::ptr::write_volatile(base.add(row * 80 + col), 0x0C20);
            }
        }
        vga_text_row(21, " ", ERR_ATTR);
        vga_text_row(21, title, ERR_ATTR);
        vga_text_row(22, detail, ERR_ATTR);
        vga_text_row(23, "Machine halted. You can power it off.", HINT_ATTR);
        vga_text_row(24, "If this happens right at boot, check the serial log (COM1).", HINT_ATTR);
    }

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
