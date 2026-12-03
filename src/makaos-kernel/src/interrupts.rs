//! IRQ plumbing: IDT, 8259 PIC, PIT timer, and the keyboard/timer hooks.

use crate::keyboard;
use crate::port::{inb, io_wait, outb};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Timer ticks (100 Hz).
pub static TICKS: AtomicU64 = AtomicU64::new(0);
/// Set once the first keyboard interrupt has been handled (proves input works).
pub static KEYBOARD_ALIVE: AtomicBool = AtomicBool::new(false);

const PIC1_CMD: u16 = 0x20;
const PIC1_DATA: u16 = 0x21;
const PIC2_CMD: u16 = 0xA0;
const PIC2_DATA: u16 = 0xA1;

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct IdtEntry {
    offset_low: u16,
    selector: u16,
    ist: u8,
    type_attr: u8,
    offset_mid: u16,
    offset_high: u32,
    reserved: u32,
}

impl IdtEntry {
    const fn empty() -> IdtEntry {
        IdtEntry { offset_low: 0, selector: 0, ist: 0, type_attr: 0x8E, offset_mid: 0, offset_high: 0, reserved: 0 }
    }

    fn set(&mut self, handler: unsafe extern "C" fn()) {
        let a = handler as usize as u64;
        self.offset_low = (a & 0xFFFF) as u16;
        self.offset_mid = ((a >> 16) & 0xFFFF) as u16;
        self.offset_high = ((a >> 32) & 0xFFFF_FFFF) as u32;
        // The selector must be the one Limine actually loaded, not a guess.
        // A wrong value makes the first interrupt fault while the CPU is
        // pushing the frame, which is an unrecoverable triple fault: the
        // machine simply dies the instant `sti` runs.
        self.selector = current_cs();
        self.ist = 0;
        self.type_attr = 0x8E; // present, DPL 0, 64-bit interrupt gate
        self.reserved = 0;
    }
}

/// Read the code segment register.
fn current_cs() -> u16 {
    let cs: u16;
    unsafe {
        core::arch::asm!("mov {0:x}, cs", out(reg) cs, options(nomem, nostack, preserves_flags));
    }
    cs
}

#[repr(C, align(16))]
struct Idt {
    entries: [IdtEntry; 256],
}

static mut IDT: Idt = Idt { entries: [IdtEntry::empty(); 256] };

#[repr(C, packed)]
struct IdtPointer {
    limit: u16,
    base: u64,
}

fn remap_pic() {
    unsafe {
        outb(PIC1_CMD, 0x11);
        outb(PIC2_CMD, 0x11);
        io_wait();
        outb(PIC1_DATA, 0x20); // IRQ0 -> vector 0x20
        outb(PIC2_DATA, 0x28); // IRQ8 -> vector 0x28
        io_wait();
        outb(PIC1_DATA, 0x04);
        outb(PIC2_DATA, 0x02);
        io_wait();
        outb(PIC1_DATA, 0x01);
        outb(PIC2_DATA, 0x01);
        io_wait();
        // Unmask IRQ0 (timer) and IRQ1 (keyboard) only.
        //
        // 0xFC = 1111_1100: bits 0 and 1 are zero, which *unmasks* those two
        // lines. A value of 0xFF masks everything, including the keyboard, and
        // the shell then looks alive but ignores every key press.
        outb(PIC1_DATA, 0xFC);  // unmask IRQ0 (timer) and IRQ1 (keyboard)
        outb(PIC2_DATA, 0xFF);
    }
}

fn init_timer() {
    let divisor: u32 = 1_193_182 / 100; // ~100 Hz
    unsafe {
        outb(0x43, 0x36);
        outb(0x40, (divisor & 0xFF) as u8);
        outb(0x40, ((divisor >> 8) & 0xFF) as u8);
    }
}

/// Timer tick body. Reached through the assembly stub below, so it must not be
/// installed in the IDT directly: a plain `extern "C" fn` returns with `ret`,
/// while an interrupt frame requires `iretq`. Handing the IDT a bare function
/// pointer works for the first tick and then destroys the stack, which shows up
/// as the machine dying a few seconds after interrupts are enabled.
#[no_mangle]
pub extern "C" fn irq0_body() {
    TICKS.fetch_add(1, Ordering::Relaxed);
    irq_ack(0);
}

/// Keyboard body, reached through its own assembly stub.
#[no_mangle]
pub extern "C" fn irq1_body() {
    KEYBOARD_ALIVE.store(true, Ordering::Relaxed);
    keyboard::irq1_handler();
    irq_ack(1);
}

/// Assembly entry for the timer interrupt.
///
/// The stub saves the caller-saved state, calls the body, restores it and
/// leaves with `iretq`, which is what an interrupt gate requires.
core::arch::global_asm!(
    r#"
    .section .text
    .global irq0_entry
    irq0_entry:
        push rax
        push rcx
        push rdx
        push rsi
        push rdi
        push r8
        push r9
        push r10
        push r11
        call irq0_body
        pop r11
        pop r10
        pop r9
        pop r8
        pop rdi
        pop rsi
        pop rdx
        pop rcx
        pop rax
        iretq

    .global irq1_entry
    irq1_entry:
        push rax
        push rcx
        push rdx
        push rsi
        push rdi
        push r8
        push r9
        push r10
        push r11
        call irq1_body
        pop r11
        pop r10
        pop r9
        pop r8
        pop rdi
        pop rsi
        pop rdx
        pop rcx
        pop rax
        iretq
    "#
);

extern "C" {
    fn irq0_entry();
    fn irq1_entry();
}

/// Signal end-of-interrupt to the PIC(s).
pub fn irq_ack(irq: u8) {
    unsafe {
        if irq >= 8 {
            outb(PIC2_CMD, 0x20);
        }
        outb(PIC1_CMD, 0x20);
    }
}

macro_rules! faults {
    ($($name:ident => $vec:expr),* $(,)?) => {
        $(
            extern "C" fn $name() { crate::panic::cpu_fault($vec) }
        )*
        fn install_faults() {
            unsafe {
                $( IDT.entries[$vec].set($name as unsafe extern "C" fn()); )*
            }
        }
    };
}

faults! {
    f0 => 0, f1 => 1, f2 => 2, f3 => 3, f4 => 4, f5 => 5, f6 => 6, f7 => 7,
    f8 => 8, f10 => 10, f11 => 11, f12 => 12, f13 => 13, f14 => 14,
    f16 => 16, f17 => 17, f18 => 18, f19 => 19, f20 => 20, f21 => 21,
}

/// Install the IDT with the CPU exception handlers.
///
/// This runs *before* anything else at boot. If the framebuffer probe or the
/// memory-map walk faults, we want a readable report instead of a silent
/// triple fault (which hypervisors report as "the guest has disabled the
/// CPU"). Interrupts stay disabled here on purpose: the assembly stub already
/// did `cli`, and we only enable them once the PIC has been remapped.
pub fn install_exception_handlers() {
    unsafe {
        install_faults();
        let ptr = IdtPointer {
            limit: (core::mem::size_of::<Idt>() - 1) as u16,
            base: core::ptr::addr_of!(IDT) as u64,
        };
        core::arch::asm!("lidt [{}]", in(reg) &ptr, options(readonly, nostack, preserves_flags));
    }
    crate::serial::log("interrupts: exception handlers installed");
}

/// Bring up the timer and keyboard, then enable interrupts.
///
/// Must be called after `install_exception_handlers()`: remapping the PIC
/// while the default handlers are in place would let an unexpected IRQ turn
/// into a spurious fault.
pub fn init() {
    remap_pic();
    init_timer();
    unsafe {
        IDT.entries[0x20].set(irq0_entry);
        IDT.entries[0x21].set(irq1_entry);
    }
    // Drain any bytes left over from firmware keyboard tests.
    keyboard::drain();
    // Interrupts are enabled by the caller once the shell is ready to idle.
    {
        let mut m = crate::text::String::from_str("interrupts: CS=0x");
        m.push_hex(current_cs() as u64, 4);
        m.push_str(" PIC remapped, timer at 100 Hz");
        crate::serial::log(m.as_str());
    }
}

/// Enable interrupts. Called once, right before the shell starts.
pub fn enable() {
    crate::port::sti();
    crate::serial::log("interrupts: enabled");
}

/// Halt until the next interrupt or a key arrives. Returns immediately if a
/// key is already queued so input feels snappy.
pub fn sleep_until_key() {
    if keyboard::has_key() {
        return;
    }
    // Hand the CPU to any other runnable thread first. Without this the shell
    // would sit in hlt and a background thread would never be scheduled,
    // because scheduling here is cooperative.
    crate::thread::yield_now();
    if keyboard::has_key() {
        return;
    }
    // Still nothing to do: wait for the next interrupt. The timer wakes us at
    // 100 Hz, which is fast enough that key latency stays imperceptible.
    crate::port::hlt();
}

/// Sleep roughly `ms` milliseconds.
pub fn sleep_ms(ms: u64) {
    let start = TICKS.load(Ordering::Relaxed);
    let end = start + (ms / 10) + 1;
    while TICKS.load(Ordering::Relaxed) < end {
        if keyboard::has_key() {
            return;
        }
        crate::port::hlt();
    }
}

/// Report whether COM1 exists (used by `sysinfo`).
pub fn serial_present() -> bool {
    unsafe { inb(0x3FD) != 0xFF }
}
