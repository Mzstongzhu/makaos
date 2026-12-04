//! Panic and CPU exception reporting.
//!
//! Neither path may take a lock or allocate: they can be reached at any time,
//! including while a lock is held. Everything is reported through
//! `fatal::fatal`, which writes the VGA text buffer directly and logs to COM1.

/// CPU exception names, indexed by vector number.
fn exception_name(vector: u64) -> &'static str {
    match vector {
        0 => "Divide error (#DE)",
        1 => "Debug exception (#DB)",
        2 => "Non-maskable interrupt",
        3 => "Breakpoint (#BP)",
        4 => "Overflow (#OF)",
        5 => "Bound range exceeded (#BR)",
        6 => "Invalid opcode (#UD)",
        7 => "Device not available (#NM)",
        8 => "Double fault (#DF)",
        10 => "Invalid TSS (#TS)",
        11 => "Segment not present (#NP)",
        12 => "Stack-segment fault (#SS)",
        13 => "General protection fault (#GP)",
        14 => "Page fault (#PF)",
        16 => "x87 floating-point exception (#MF)",
        17 => "Alignment check (#AC)",
        18 => "Machine check (#MC)",
        19 => "SIMD floating-point exception (#XM)",
        20 => "Virtualisation exception (#VE)",
        21 => "Control protection (#CP)",
        _ => "Unknown CPU exception",
    }
}

/// Verbose description that tells the reader whether the CPU supports what
/// the kernel is trying to do.
pub fn advice(vector: u64) -> &'static str {
    match vector {
        6 => "The CPU rejected an instruction. It is missing a feature this kernel uses.",
        7 => "A device instruction failed. Usually a write to a non-existent port.",
        8 => "Double fault: the first fault could not be handled.",
        13 => "General protection fault: a privileged or invalid instruction ran.",
        14 => "Page fault: memory was accessed that is not mapped.",
        19 => "SIMD exception: floating point or SSE used without CPU support.",
        _ => "The machine stopped to protect itself. Report the code above.",
    }
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    use crate::text::String;

    // The old handler threw away PanicInfo, so a panic only said "internal
    // error". Keep the actual message and source location: they are usually
    // the only clue about which check failed.
    let mut msg = String::from_str("panic: ");
    let _ = core::fmt::write(&mut msg, format_args!("{}", info.message()));
    if let Some(loc) = info.location() {
        msg.push_str(" at ");
        msg.push_str(loc.file());
        msg.push(b':');
        msg.push_u32(loc.line());
    }
    crate::fatal::fatal("KERNEL PANIC", msg.as_str())
}

/// Called from the IDT fault stubs when no CPU frame was captured.
pub fn cpu_fault(vector: u64) -> ! {
    crate::fatal::fatal(exception_name(vector), advice(vector))
}

/// Called from the fault stubs that captured a CPU frame.
pub fn fatal_fault(
    vector: u64, code: u64, rip: u64, cs: u64, flags: u64, rsp: u64,
    extra: u64, detail: &str,
) -> ! {
    crate::fatal::fatal_with(
        exception_name(vector),
        detail,
        &crate::fatal::FaultInfo { vector, code, rip, cs, flags, rsp, extra },
    )
}
