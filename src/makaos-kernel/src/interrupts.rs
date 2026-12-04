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

// Assembly entry for the timer interrupt.
//
// Each stub saves the caller-saved registers, calls the Rust body, restores
// them and leaves with `iretq`, which is what an interrupt gate requires.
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

    /* Page fault: the CPU pushes the error code before entering the gate, so
     * the stack already holds a value a plain `extern "C" fn` would mistake
     * for the return address. Read it, read cr2, and report both. */
    .global page_fault_entry
    page_fault_entry:
        mov rdi, cr2
        mov rsi, [rsp]
        mov rdx, [rsp + 8]           /* rip */
        mov rcx, [rsp + 16]          /* cs */
        mov r8,  [rsp + 24]          /* rflags */
        mov r9,  [rsp + 32]          /* rsp */
        call page_fault_body
        ud2

    /* General protection fault: same error-code problem, but there is no cr2
     * to read -- that is the whole point of #GP. A #GP raised inside the shell
     * for the same reason a #PF would be is not diagnosable from a generic
     * "invalid instruction ran" line, so report the pushed error code and the
     * stack as the CPU left it: [rsp] is the error code, [rsp+8] the return
     * RIP (or the interrupted RIP when the fault came from an interrupt gate),
     * and the four values after that complete whichever frame it is. */
    .global gp_fault_entry
    gp_fault_entry:
        mov rdi, [rsp]              /* error code */
        mov rsi, [rsp + 8]          /* rip */
        mov rdx, [rsp + 16]         /* cs */
        mov rcx, [rsp + 24]         /* rflags */
        mov r8,  [rsp + 32]         /* rsp */
        mov r9,  [rsp + 40]         /* ss */
        call gp_fault_body
        ud2

    /* Every other exception gets the same treatment: unpack the frame the CPU
     * pushed, then call one Rust body. The old code installed plain Rust
     * functions for these vectors, which is fine only for vectors that push
     * no error code. For #DF, #TS, #NP, #SS, #AC, #MC and #CP the CPU had
     * pushed a code, so the `ret` at the end of a plain function popped that
     * code as its return address and jumped into garbage -- an instant triple
     * fault with no blue screen at all. */
    .macro FAULT_NO_CODE name, vec
    .global \name
    \name:
        xor esi, esi                 /* no error code */
        mov rdx, [rsp]               /* rip */
        mov rcx, [rsp + 8]           /* cs */
        mov r8,  [rsp + 16]          /* rflags */
        mov r9,  [rsp + 24]          /* rsp */
        mov rdi, \vec
        call fault_frame_body
        ud2
    .endm

    .macro FAULT_WITH_CODE name, vec
    .global \name
    \name:
        mov rsi, [rsp]               /* error code */
        mov rdx, [rsp + 8]           /* rip */
        mov rcx, [rsp + 16]          /* cs */
        mov r8,  [rsp + 24]          /* rflags */
        mov r9,  [rsp + 32]          /* rsp */
        mov rdi, \vec
        call fault_frame_body
        ud2
    .endm

    FAULT_NO_CODE f0, 0
    FAULT_NO_CODE f1, 1
    FAULT_NO_CODE f2, 2
    FAULT_NO_CODE f3, 3
    FAULT_NO_CODE f4, 4
    FAULT_NO_CODE f5, 5
    FAULT_NO_CODE f6, 6
    FAULT_NO_CODE f7, 7
    FAULT_NO_CODE f9, 9
    FAULT_NO_CODE f16, 16
    FAULT_NO_CODE f19, 19
    FAULT_NO_CODE f20, 20
    FAULT_WITH_CODE f8, 8
    FAULT_WITH_CODE f10, 10
    FAULT_WITH_CODE f11, 11
    FAULT_WITH_CODE f12, 12
    FAULT_WITH_CODE f17, 17
    FAULT_WITH_CODE f18, 18
    FAULT_WITH_CODE f21, 21
    "#
);

/// One body for all simple fault stubs above.
#[no_mangle]
pub extern "C" fn fault_frame_body(
    vector: u64, code: u64, rip: u64, cs: u64, flags: u64, rsp: u64,
) -> ! {
    let mut s = crate::text::String::from_str("CPU exception vector ");
    s.push_u64(vector);
    s.push_str(" code=0x");
    s.push_hex(code, 16);
    crate::serial::log(s.as_str());

    let mut t = crate::text::String::from_str("  rip=0x");
    t.push_hex(rip, 16);
    t.push_str(" cs=0x");
    t.push_hex(cs, 4);
    t.push_str(" rflags=0x");
    t.push_hex(flags, 16);
    t.push_str(" rsp=0x");
    t.push_hex(rsp, 16);
    crate::serial::log(t.as_str());

    crate::panic::fatal_fault(
        vector, code, rip, cs, flags, rsp, 0,
        crate::panic::advice(vector),
    )
}

extern "C" {
    fn irq0_entry();
    fn irq1_entry();
    fn page_fault_entry();
    fn gp_fault_entry();
    fn f0(); fn f1(); fn f2(); fn f3(); fn f4(); fn f5(); fn f6(); fn f7();
    fn f8(); fn f9(); fn f10(); fn f11(); fn f12(); fn f16(); fn f17();
    fn f18(); fn f19(); fn f20(); fn f21();
}

/// Report a general protection fault with the frame the CPU left behind.
///
/// A #GP carries an error code, which is 0 for almost every software cause
/// (privileged instruction, non-canonical address, segment limit) and a
/// non-zero selector when the fault was raised while loading a segment. The
/// instruction pointer is the useful part: it says exactly which instruction
/// the CPU refused, which is what turns "a privileged or invalid instruction
/// ran" into something actionable.
#[no_mangle]
pub extern "C" fn gp_fault_body(code: u64, rip: u64, cs: u64, flags: u64, rsp: u64, ss: u64) -> ! {
    let mut s = crate::text::String::from_str("general protection fault at rip=0x");
    s.push_hex(rip, 16);
    s.push_str(" code=0x");
    s.push_hex(code, 4);
    crate::serial::log(s.as_str());

    let mut t = crate::text::String::from_str("  cs=0x");
    t.push_hex(cs, 4);
    t.push_str(" rflags=0x");
    t.push_hex(flags, 16);
    t.push_str(" rsp=0x");
    t.push_hex(rsp, 12);
    t.push_str(" ss=0x");
    t.push_hex(ss, 4);
    crate::serial::log(t.as_str());

    crate::panic::fatal_fault(
        13, code, rip, cs, flags, rsp, 0, crate::panic::advice(13),
    )
}

/// Report a page fault with the faulting address and the CPU's error code.
///
/// Without this, a page fault printed only "memory was accessed that is not
/// mapped", which says nothing about *which* access. `cr2` holds the offending
/// address and the error code says whether the access was a read or a write,
/// whether it happened in kernel or user mode, and whether it was a protection
/// violation rather than an absent page -- the difference between "the loader
/// used the wrong address space" and "the loader forgot to map something".
#[no_mangle]
pub extern "C" fn page_fault_body(
    fault_addr: u64, error_code: u64, rip: u64, cs: u64, flags: u64, rsp: u64,
) -> ! {
    let mut s = crate::text::String::from_str("page fault at 0x");
    s.push_hex(fault_addr, 16);
    s.push_str(" code=0x");
    s.push_hex(error_code, 4);
    crate::serial::log(s.as_str());

    // Bit 0 is the access type: 1 = the page was present and the access was
    // refused (a protection violation), 0 = there was no mapping at all. The
    // two call for completely different fixes, and getting the polarity
    // backwards sends you looking for a missing `map()` when the real problem
    // is a write to a read-only page.
    if error_code & 1 != 0 {
        crate::serial::log("  protection violation (page was present)");
    } else {
        crate::serial::log("  page not present");
    }
    // Bit 1 is W/R: 1 = write, 0 = read. Bit 2 is U/S, so using bit 2 for
    // the access type reports every kernel write as a read.
    crate::serial::log(if error_code & 2 != 0 { "  write" } else { "  read" });
    crate::serial::log(if error_code & 4 != 0 { "  user mode" } else { "  kernel mode" });
    if error_code & 8 != 0 {
        crate::serial::log("  (while delivering an interrupt)");
    }
    if error_code & 16 != 0 {
        crate::serial::log("  (instruction fetch - the mapping is not executable)");
    }
    if error_code & 32 != 0 {
        crate::serial::log("  (shadow stack)");
    }
    crate::panic::fatal_fault(
        14, error_code, rip, cs, flags, rsp, fault_addr, crate::panic::advice(14),
    )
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

/// All exception vectors with a captured frame, installed from the stubs
/// generated in `global_asm!` above.
fn install_faults() {
    unsafe {
        IDT.entries[0].set(f0 as unsafe extern "C" fn());
        IDT.entries[1].set(f1 as unsafe extern "C" fn());
        IDT.entries[2].set(f2 as unsafe extern "C" fn());
        IDT.entries[3].set(f3 as unsafe extern "C" fn());
        IDT.entries[4].set(f4 as unsafe extern "C" fn());
        IDT.entries[5].set(f5 as unsafe extern "C" fn());
        IDT.entries[6].set(f6 as unsafe extern "C" fn());
        IDT.entries[7].set(f7 as unsafe extern "C" fn());
        IDT.entries[8].set(f8 as unsafe extern "C" fn());
        IDT.entries[9].set(f9 as unsafe extern "C" fn());
        IDT.entries[10].set(f10 as unsafe extern "C" fn());
        IDT.entries[11].set(f11 as unsafe extern "C" fn());
        IDT.entries[12].set(f12 as unsafe extern "C" fn());
        IDT.entries[16].set(f16 as unsafe extern "C" fn());
        IDT.entries[17].set(f17 as unsafe extern "C" fn());
        IDT.entries[18].set(f18 as unsafe extern "C" fn());
        IDT.entries[19].set(f19 as unsafe extern "C" fn());
        IDT.entries[20].set(f20 as unsafe extern "C" fn());
        IDT.entries[21].set(f21 as unsafe extern "C" fn());
    }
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
        // #PF and #GP both push an error code before entering the gate, so a
        // bare `extern "C" fn` would take that error code for its return
        // address and blame the wrong instruction. Each gets a stub that
        // unpacks the frame first -- see `page_fault_entry` and
        // `gp_fault_entry`.
        IDT.entries[13].set(gp_fault_entry as unsafe extern "C" fn());
        IDT.entries[14].set(page_fault_entry as unsafe extern "C" fn());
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
