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
fn exception_advice(vector: u64) -> &'static str {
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
fn panic(_info: &core::panic::PanicInfo) -> ! {
    crate::fatal::fatal(
        "KERNEL PANIC",
        "An internal error occurred. See the serial log for details.",
    )
}

/// Called from the IDT fault stubs.
pub fn cpu_fault(vector: u64) -> ! {
    crate::fatal::fatal(exception_name(vector), exception_advice(vector))
}
