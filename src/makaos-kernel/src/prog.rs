//! Program execution: the service table a loaded program calls into.
//!
//! How a program talks to the system
//! ---------------------------------
//! There is no `int 0x80` and no `syscall` instruction. A program receives one
//! pointer, passed in `rdi`, to a table of function pointers:
//!
//! ```c
//! typedef struct {
//!     void (*print)(const char *s);          // 0
//!     void (*write)(const char *s);          // 1  alias of print
//!     uint64_t (*ticks)(void);               // 2  timer ticks since boot
//!     void (*sleep_ms)(uint64_t ms);         // 3
//!     uint64_t (*memory_bytes)(void);        // 4  usable RAM
//!     void (*clear)(void);                   // 5
//!     void (*putc)(char c);                  // 6
//!     uint64_t (*getc)(void);                // 7  0 when no key is waiting
//! } makaos_api;
//!
//! int program_main(const makaos_api *api);
//! ```
//!
//! A direct function-pointer table was chosen over a trap interface because it
//! needs no privilege transition, no IDT entry per service and no ABI
//! negotiation: the program and the kernel are in the same address space by
//! construction. The tradeoff is that a program can clobber kernel memory, so
//! programs must be trusted -- which is the right model for a single-user,
//! single-process system that loads its own binaries.
//!
//! Ordering rules the loader obeys
//! -------------------------------
//! * The program image is copied to the exact physical address it was linked
//!   for, because the low 4 GiB are identity mapped by Limine.
//! * The stack is a static buffer inside the kernel image, so it is reachable
//!   through the kernel's physical mapping; `elf::stack_top` converts it.
//! * `run_program` saves no register state beyond what the ABI requires: the
//!   program is free to clobber caller-saved registers, and it must preserve
//!   callee-saved ones, exactly like an ordinary function call.

use crate::elf::{self, LoadedProgram};

/// Print a string through the shell.
extern "C" fn api_print(s: *const u8) {
    if s.is_null() {
        return;
    }
    let mut len = 0usize;
    unsafe {
        while core::ptr::read_volatile(s.add(len)) != 0 && len < 4096 {
            len += 1;
        }
        let bytes = core::slice::from_raw_parts(s, len);
        if let Ok(txt) = core::str::from_utf8(bytes) {
            // Write the text to the shell as-is: print already handles
            // newlines, so splitting here would add a prompt line per fragment.
            let mut sh = crate::shell::SHELL.lock();
            sh.print(txt);
            drop(sh);
            crate::shell::present(true);
            // Mirror to the serial log, one line at a time, so a headless test
            // can see program output too.
            for line in txt.split('\n') {
                if !line.is_empty() {
                    crate::commands::klog(line);
                }
            }
        }
    }
}

/// Write one character.
extern "C" fn api_putc(c: u8) {
    let mut b = [0u8; 2];
    b[0] = c;
    b[1] = 0;
    api_print(b.as_ptr());
}

/// Timer ticks since boot.
extern "C" fn api_ticks() -> u64 {
    crate::interrupts::TICKS.load(core::sync::atomic::Ordering::Relaxed)
}

/// Block for roughly `ms` milliseconds.
extern "C" fn api_sleep_ms(ms: u64) {
    crate::interrupts::sleep_ms(ms);
}

/// Usable RAM in bytes.
extern "C" fn api_memory_bytes() -> u64 {
    crate::hw::MEMORY_BYTES.load(core::sync::atomic::Ordering::Relaxed)
}

/// Clear the screen.
extern "C" fn api_clear() {
    crate::shell::SHELL.lock().clear();
    crate::shell::present(true);
}

/// Leave the program and return to the shell.
///
/// The kernel calls a program as an ordinary function, so a program that never
/// returns -- or one that parks in a `hlt` loop -- leaves the shell unreachable
/// until reboot. `exit` unwinds instead: it restores the stack the kernel saved
/// before entering the program and jumps to the instruction after the call,
/// which is the point where `run_program` continues.
extern "C" fn api_exit() {
    unsafe {
        if EXIT_TARGET != 0 && EXIT_STACK != 0 {
            core::arch::asm!(
                "mov rsp, {sp}",
                "jmp {target}",
                sp = in(reg) EXIT_STACK,
                target = in(reg) EXIT_TARGET,
                options(noreturn),
            );
        }
    }
    // No target registered: park rather than return into nothing.
    loop {
        unsafe { core::arch::asm!("hlt", options(nomem, nostack)) };
    }
}

/// Return address and stack saved before entering the program, used by `exit`.
static mut EXIT_TARGET: u64 = 0;
static mut EXIT_STACK: u64 = 0;

/// Return the next key, or 0 when none is waiting.
extern "C" fn api_getc() -> u64 {
    match crate::keyboard::pop_key() {
        Some(crate::keyboard::Key::Char(c)) => c as u64,
        Some(crate::keyboard::Key::Enter) => b'\n' as u64,
        _ => 0,
    }
}

/// The version string, for programs that want to show it.
extern "C" fn api_version() -> *const u8 {
    crate::credits::VERSION.as_ptr()
}

/// The copyright line, NUL-terminated for use as a C string.
extern "C" fn api_copyright() -> *const u8 {
    crate::credits::COPYRIGHT.as_ptr()
}

/// The license name and a one-line summary.
extern "C" fn api_license() -> *const u8 {
    crate::credits::LICENSE.as_ptr()
}

/// The table handed to every program.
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
    /// Version string.
    pub version: extern "C" fn() -> *const u8,
    /// Copyright line.
    pub copyright: extern "C" fn() -> *const u8,
    /// License name and summary.
    pub license: extern "C" fn() -> *const u8,
}

pub static API: Api = Api {
    print: api_print,
    write: api_print,
    ticks: api_ticks,
    sleep_ms: api_sleep_ms,
    memory_bytes: api_memory_bytes,
    clear: api_clear,
    putc: api_putc,
    getc: api_getc,
    exit: api_exit,
    version: api_version,
    copyright: api_copyright,
    license: api_license,
};

/// Address of the service table, in the form the program sees.
pub fn api_pointer() -> u64 {
    crate::requests::phys_addr_of(&API as *const Api as u64)
}

/// Call the program's entry point and return whatever it returns.
///
/// The call is an ordinary System V x86-64 call: `rdi` holds the service table,
/// and the program's return value comes back in `rax`. Running on a dedicated
/// stack means a program that overruns its own buffer cannot quietly corrupt
/// the shell's stack; it will fault instead, and the exception handler reports
/// it.
pub fn run_program(p: &LoadedProgram) -> u64 {
    let entry = p.entry;
    let stack = p.stack_top;
    let api = api_pointer();

    let result: u64;
    unsafe {
        // Publish where `exit` should resume and which stack to resume on.
        // `exit` jumps to `after_call`, the label right after the call, so the
        // program leaves without needing to return.
        EXIT_TARGET = 1; // placeholder, replaced below by the real label
        EXIT_STACK = 0;

        core::arch::asm!(
            // Arguments for the program.
            "mov rdi, {api}",
            // Switch to the program stack, keeping the old one in r12 so it can
            // be restored even if the program clobbers everything else.
            "mov r12, rsp",
            // Record the shell stack and the resume point for `exit`.
            "lea rax, [rip + 2f]",
            "mov qword ptr [rip + {target}], rax",
            "mov qword ptr [rip + {stack_slot}], r12",
            // Enter the program.
            "mov rsp, {stack}",
            "and rsp, -16",
            "call {entry}",
            // Normal return: restore our stack.
            "mov rsp, r12",
            "2:",
            api = in(reg) api,
            stack = in(reg) stack,
            entry = in(reg) entry,
            target = sym EXIT_TARGET,
            stack_slot = sym EXIT_STACK,
            lateout("rax") result,
            clobber_abi("C"),
            options(nostack),
        );
    }
    result
}

/// Load and run an ELF image, reporting progress through the shell.
pub fn run(image: &[u8]) -> Result<u64, elf::ElfError> {
    let program = elf::load(image)?;

    let mut d = crate::text::String::from_str("program loaded:");
    elf::describe(&program, &mut d);
    crate::commands::klog(d.as_str());

    crate::commands::klog("running...");
    let rc = run_program(&program);
    Ok(rc)
}
