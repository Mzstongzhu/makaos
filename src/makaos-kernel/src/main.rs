//! MAKAOS kernel entry point.
//!
//! Boot order, chosen after debugging hangs on real hypervisors:
//!
//!   1. serial    - logging must work before anything can fail
//!   2. IDT       - exception handlers installed *first*, so any fault from
//!                  here on produces a readable report instead of a triple
//!                  fault (which VMware reports as "guest disabled the CPU")
//!   3. boot      - ask Limine what hardware we have
//!   4. display   - VGA text mode on BIOS, framebuffer painting on UEFI
//!   5. CPU brand - used by the banner and `sysinfo`
//!   6. PIC/PIT   - remap interrupts and start the timer
//!   7. enable    - turn interrupts on and hand over to the shell

#![no_std]
#![no_main]
// MAKAOS keeps a few small public helpers (colour constants, extra speaker
// jingles, `sti`) that are part of the OS API in spirit even when no command
// calls them yet. Silencing dead-code noise keeps the build readable.
#![allow(dead_code)]

mod ahci;
mod arch;
mod ata;
mod boot;
mod cmdtable;
mod credits;
mod commands;
mod debug;
mod disk;
mod elf;
mod diag;
mod fatal;
mod fb;
mod fat32;
mod font;
mod fs_cmd;
mod hotkey;
mod hw;
mod interrupts;
mod kbdlog;
mod keyboard;
mod limine;
mod mkfs;
mod nano;
mod panic;
mod port;
mod prog;
mod prog_cmd;
mod requests;
mod serial;
mod shell;
mod speaker;
mod spin_mutex;
mod storage;
mod suggest;
mod text;
mod thread;
mod thread_cmd;
mod tty;
mod vga;
mod video;
mod x_cmd;

/// Entry point called from `arch.rs`, in long mode with a stack.
#[no_mangle]
pub extern "C" fn rust_main() -> ! {
    // First instruction of Rust code: prove we got here at all.
    debug::line("MAKAOS-E9: rust_main entered");
    serial::init();
    serial::log("boot: kernel entered");
    debug::line("MAKAOS-E9: serial initialised");

    // Exception handlers first: from this point on, a fault is reportable.
    interrupts::install_exception_handlers();
    debug::line("MAKAOS-E9: exception handlers installed");

    // Ask the bootloader what the machine has. This must happen before the
    // display is chosen: UEFI machines have no VGA text buffer.
    boot::probe();
    debug::line("MAKAOS-E9: probe done");
    hw::detect_cpu_brand();

    vga::init();
    debug::line("MAKAOS-E9: display ready");
    serial::log(vga::backend_name());

    kprintln!("MAKAOS 1.0");
    kprintln!("starting...");

    // Remap the PIC and start the timer now that faults are handled.
    interrupts::init();
    debug::line("MAKAOS-E9: interrupts ready");

    // From here the machine idles with interrupts enabled, so it stays
    // responsive and no hypervisor mistakes it for a dead guest.
    interrupts::enable();

    // Verify the framebuffer is actually writable and reflects our colour.
    crate::vga::verify_framebuffer();

    // Bring up the disk and, if it already carries an MKFS volume, mount it.
    // A blank disk is left unmounted so `format` has to be explicit.
    disk::probe_disk();

    // Register the main thread and bring up the virtual terminals before the
    // shell runs, so the first prompt already belongs to TTY1.
    x_cmd::probe();
    thread::register_main();
    thread_cmd::init();

    serial::log("boot: handing over to the shell");
    debug::line("MAKAOS-E9: entering shell");
    shell::main_loop()
}

