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
//!     void (*exit)(void);                    // 8  leave with code 0
//!     const char *(*version)(void);          // 9
//!     const char *(*copyright)(void);        // 10
//!     const char *(*license)(void);          // 11
//! } makaos_api;
//!
//! int program_main(const makaos_api *api);
//! ```
//!
//! A program can leave two ways: return an `int` from `program_main`, or call
//! `api->exit()` for a code of 0. Both paths hand the result back through
//! `run_program_frame`; the return path records the value in `rax`, while the
//! `exit` path publishes 0 before unwinding -- see `api_exit` for why that
//! value is explicit rather than left in a register.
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
use core::arch::global_asm;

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
            // `Shell::print` mirrors every line to the serial log itself, so a
            // headless test sees program output without a second copy here.
            let mut sh = crate::shell::SHELL.lock();
            sh.print(txt);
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
/// A program is called like an ordinary function, so one that never returns --
/// or that parks in a `hlt` loop at the end -- would leave the shell
/// unreachable until reboot. `exit` unwinds instead: it jumps to
/// `prog_exit_bridge`, which restores the kernel stack recorded before the
/// program was entered and returns through `run_program_frame`.
///
/// Why a jump into assembly, and not a return
/// -----------------------------------------
/// Three attempts at doing this from Rust all failed, each in an instructive
/// way:
///
/// 1. *Jumping to a label inside `run_program`'s inline assembly.* The compiler
///    is free to insert alignment padding between the `lea` that computes the
///    label's address and the label itself, and it did -- the resume point
///    landed 8 bytes early, right on the store that publishes the result.
///
/// 2. *Restoring `rsp` here and jumping to a plain function.* Restoring the
///    stack inside `api_exit` is where this breaks: `api_exit` was itself
///    entered by a `call`, so the moment `rsp` points at the kernel stack, the
///    program's own return address sitting on the program stack no longer
///    matches the frame, and the eventual `ret` reads whatever the program left
///    in that memory.
///
/// 3. *Letting the kernel's assembly `call` the resume function.* The resume
///    point was then right, but the `call` still pushed its return address onto
///    whichever stack was current at the time.
///
/// All three surfaced the same symptom, and it is the reason the #GP handler
/// now prints `rip`: the guest reported
///
///     rip=0x0720077307720700    (" rs p")
///     rip=0x206D6172676F7270    ("prom ")
///
/// -- the tail of a line the program had just printed, taken for an instruction
/// pointer. The bridge below does the whole transition in one contiguous piece
/// of assembly, where the stack pointer and the resume address are set together
/// and nothing can be reordered between them.
///
/// The exit code is always 0: `exit` takes no arguments. A program that wants to
/// report a value should return it from `program_main`, whose `rax` the
/// normal-return path records.
extern "C" fn api_exit() {
    unsafe {
        if KERNEL_SP == 0 {
            // No program is running: park rather than jump into nothing.
            loop {
                core::arch::asm!("hlt", options(nomem, nostack));
            }
        }
        // `options(noreturn)` plus the jump: the compiler must not emit an
        // epilogue after this block, because there is nothing left to return to.
        core::arch::asm!(
            "jmp {bridge}",
            bridge = in(reg) prog_exit_bridge as *const () as u64,
            options(noreturn),
        );
    }
}

/// The exit code, published before control returns to the kernel.
///
/// Both leaving paths write it: a normal `ret` from the program and the bridge
/// `api_exit` jumps to. It lives in kernel memory rather than in a register
/// because the program is free to clobber every caller-saved register on its
/// way out, and a program that returns a value must still be able to report it.
///
/// `link_section = ".data"` is load-bearing, not decoration. The kernel's
/// `.bss` is dominated by the 64 MiB filesystem arena, so an ordinary static at
/// the far end of `.bss` lands outside the range Limine maps for the image and
/// faults on the first access -- which is exactly what happened to this value
/// while it sat in `.bss`: the exit code read back fine, and the next load of
/// it page-faulted. `.data` is file-backed and mapped along with the text.
#[used]
#[no_mangle]
#[link_section = ".data"]
static mut RESULT: u64 = 0;

/// The kernel `rsp` the program was entered with.
///
/// `run_program_frame` records it before switching stacks, and both leaving
/// paths restore it. A register cannot carry it: the example programs are built
/// `-O` and do not honour callee-saved registers on an entry point declared
/// `-> !`, so the value has to live somewhere the program cannot reach.
#[used]
#[no_mangle]
#[link_section = ".data"]
static mut KERNEL_SP: u64 = 0;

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
    /// Leave the program and return to the shell with code 0. Never returns.
    ///
    /// `exit` takes no arguments. A program that needs to report a value must
    /// return it from `program_main`; the unwinder deliberately publishes 0 on
    /// this path instead of trusting a register the program may have clobbered.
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

// Bridge used by `api_exit`, and the body of `run_program`.
//
// Both paths through a program are here, in one contiguous piece of assembly,
// rather than split between Rust and inline asm. Three earlier versions mixed
// the two and all three failed the same way: the program's `ret` or the
// kernel's resume address ended up read from the *program's* stack, so the
// CPU jumped through whatever bytes the program had last pushed. The evidence
// was unmistakable once the #GP handler started printing `rip` -- the values
// were not addresses at all:
//
//     rip=0x0720077307720700   ->  " rs p"
//     rip=0x206D6172676F7270   ->  "prom "
//
// Both are the tail of a line the program had just printed, taken for an
// instruction pointer because the resume path trusted a stack slot that the
// stack switch had invalidated. Keeping the whole transition in assembly makes
// the frame layout explicit and independent of whatever the compiler decides
// to push around a call.
global_asm!(
    r#"
    .section .text

    /* uint64_t run_program_frame(uint64_t entry, uint64_t stack, uint64_t api)
     *
     * Enter the program and return its result in rax. The single `ret` at
     * `.Lleave` is the only way out, whichever path got there.
     *
     * Arguments arrive in rdi/rsi/rdx per the SysV ABI, but `rdi` has to hold
     * the service table by the time the program starts, so `entry` is moved to
     * a scratch register first. */
    .global run_program_frame
    .type run_program_frame, @function
run_program_frame:
        /* Preserve every callee-saved register. The program is entered as if by
         * an ordinary call, so the ABI says it must leave these alone -- but the
         * example programs are built `-O` from a `-> !` entry point and do not.
         * Skipping this broke `prog::run` itself: the compiler had the `Result`
         * discriminant and the load address in rbx/r12/r14/r15, the program
         * overwrote them, and a run that had plainly succeeded came back with
         * a garbage discriminant -- reported as "malformed ELF header".
         *
         * Six pushes, then the stack is recorded. `KERNEL_SP` therefore points
         * at the *return address*, which is what the final `ret` needs. */
        push rbx
        push rbp
        push r12
        push r13
        push r14
        push r15

        /* Remember our own frame. `rsp` points at our return address, and it is
         * the value that must be in `rsp` immediately before the final `ret`. */
        mov qword ptr [rip + KERNEL_SP], rsp
        mov qword ptr [rip + RESULT], 0

        /* Shuffle the arguments before the stack switch, while they are still
         * reachable in registers. */
        mov rcx, rdi                    /* entry: first argument */
        mov rdi, rdx                    /* api: third argument */

        /* Enter the program on its own 16-byte aligned stack. The return
         * address is written by hand rather than by a `call`: after the `mov
         * rsp` below, a `call` would push onto the *program's* stack and the
         * resume point would be lost. */
        mov rsp, rsi                    /* stack: second argument */
        and rsp, -16
        sub rsp, 8                      /* alignment at an ABI call boundary */
        lea rax, [rip + .Lprogram_returned]
        mov qword ptr [rsp], rax
        jmp rcx

    .Lprogram_returned:
        /* Normal return: the program's value is in rax. */
        mov qword ptr [rip + RESULT], rax
        jmp .Lleave

    /* api_exit jumps here with the program's stack still current, so nothing
     * below may touch the stack until it has been switched back. */
    .global prog_exit_bridge
    .type prog_exit_bridge, @function
prog_exit_bridge:
        /* `exit` takes no argument, so there is no code to publish; writing
         * zero is what stops whatever `rax` happens to hold from being taken
         * for the program's result. A stray value read back as 1656 once and
         * then decided the `Result` discriminant in `run`, turning a clean run
         * into "malformed ELF header". */
        mov qword ptr [rip + RESULT], 0

    .Lleave:
        /* One exit for both paths. Restore the kernel stack from the slot, not
         * from a register the program may have clobbered, and hand the result
         * back in rax as the SysV ABI requires. */
        mov rsp, qword ptr [rip + KERNEL_SP]
        mov rax, qword ptr [rip + RESULT]

        /* Undo the prologue's pushes, in reverse. */
        pop r15
        pop r14
        pop r13
        pop r12
        pop rbp
        pop rbx
        ret

    .size run_program_frame, . - run_program_frame
    .size prog_exit_bridge, . - prog_exit_bridge
    "#
);

extern "C" {
    /// Enter a program. Implemented in the assembly above.
    fn run_program_frame(entry: u64, stack: u64, api: u64) -> u64;
    /// Where `api_exit` hands control back. Never returns to its caller.
    fn prog_exit_bridge();
}

/// Call the program's entry point and return its exit code.
///
/// The setup is in `run_program_frame`, not here: the stack switch and the
/// return address have to be arranged in assembly, in one place, so that the
/// resume point is an address inside that function and the frame the program
/// is handed cannot be invalidated by anything the compiler does around a call
/// site. Everything this function does is hand over three numbers.
pub fn run_program(p: &LoadedProgram) -> u64 {
    unsafe { run_program_frame(p.entry, p.stack_top, api_pointer()) }
}

/// Load and run an ELF image, reporting progress through the shell.
pub fn run(image: &[u8]) -> Result<u64, elf::ElfError> {
    // Every fallible step happens before the program is entered, so a `?` here
    // cannot strand a half-run program. Keeping the load, the description and
    // the call as three separate statements is deliberate: the description is
    // how a user finds out *what* got loaded, and it has to reach the log
    // before the program's own output starts scrolling past.
    let program = elf::load(image)?;

    let mut d = crate::text::String::from_str("program loaded:");
    elf::describe(&program, &mut d);
    crate::commands::klog(d.as_str());

    crate::commands::klog("running...");
    let rc = run_program(&program);
    Ok(rc)
}
