//! Assembly entry point.
//!
//! Limine can enter the kernel two ways, and both are provided:
//!
//!   * `_start`    - the ELF entry point (normal `protocol: limine` boot).
//!   * `entry_req` - the Limine protocol request entry point (same ABI).
//!
//! Both install a private stack, enable SSE, and jump into Rust. The call is
//! a plain `call`, so the ABI is System V AMD64 like any other C function.

use core::arch::global_asm;

global_asm!(
    r#"
    .section .text.entry, "ax"

    // Shared prologue.
    .macro MAKAOS_ENTER
        mov rax, cr0
        and rax, -5                 // clear CR0.EM: allow SSE
        or  rax, 2                  // set CR0.MP
        mov cr0, rax
        mov rax, cr4
        or  rax, 3 << 9             // OSFXSR | OSXMMEXCPT
        mov cr4, rax
        lea rsp, [rip + __stack_top]
        xor rbp, rbp
    .endm

    .global _start
    .type _start, @function
_start:
    cli
    // Marker on the QEMU debug port 0xE9: proves the kernel entry ran.
    mov al, 0x31
    out 0xe9, al
    MAKAOS_ENTER
    call rust_main
    // rust_main never returns; if it ever did, park without masking
    // interrupts so a hypervisor does not see a "crashed" guest.
1:  hlt
    jmp 1b
    .size _start, . - _start

    .global entry_req
    .type entry_req, @function
entry_req:
    cli
    MAKAOS_ENTER
    call rust_main
2:  hlt
    jmp 2b
    .size entry_req, . - entry_req

    // Private kernel stack (nobits: not stored in the file).
    .section .bss, "aw", @nobits
    .align 16
__stack_bottom:
    .skip 131072                // 128 KiB
__stack_top:
"#
);
