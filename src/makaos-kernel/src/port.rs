//! x86 port I/O and CPU helpers.

#[inline]
pub unsafe fn inb(port: u16) -> u8 {
    let v: u8;
    core::arch::asm!("in al, dx", in("dx") port, out("al") v, options(nomem, nostack, preserves_flags));
    v
}

#[inline]
pub unsafe fn outb(port: u16, value: u8) {
    core::arch::asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack, preserves_flags));
}

/// Read a 16-bit word from a port. Used by the ATA data register, which
/// transfers one sector 16 bits at a time.
#[inline]
pub unsafe fn inw(port: u16) -> u16 {
    let v: u16;
    core::arch::asm!("in ax, dx", in("dx") port, out("ax") v, options(nomem, nostack, preserves_flags));
    v
}

/// Write a 16-bit word to a port.
#[inline]
pub unsafe fn outw(port: u16, value: u16) {
    core::arch::asm!("out dx, ax", in("dx") port, in("ax") value, options(nomem, nostack, preserves_flags));
}

/// Read 32 bits, used to probe the PCI configuration window.
#[inline]
pub unsafe fn inl(port: u16) -> u32 {
    let v: u32;
    core::arch::asm!("in eax, dx", in("dx") port, out("eax") v, options(nomem, nostack, preserves_flags));
    v
}

/// Write 32 bits.
#[inline]
pub unsafe fn outl(port: u16, value: u32) {
    core::arch::asm!("out dx, eax", in("dx") port, in("eax") value, options(nomem, nostack, preserves_flags));
}

#[inline]
pub fn io_wait() {
    unsafe { outb(0x80, 0) };
}

#[inline]
pub fn cli() {
    unsafe { core::arch::asm!("cli", options(nomem, nostack)) };
}

#[inline]
pub fn sti() {
    unsafe { core::arch::asm!("sti", options(nomem, nostack)) };
}

#[inline]
pub fn hlt() {
    unsafe { core::arch::asm!("hlt", options(nomem, nostack)) };
}

/// Park the CPU with interrupts left ON.
///
/// `cli` + `hlt` is interpreted by VMware (and some other hypervisors) as the
/// guest having crashed, which pauses the VM with the confusing message
/// "the CPU has been disabled by the guest operating system". Idling must
/// therefore keep interrupts enabled.
pub fn halt_forever() -> ! {
    loop {
        hlt();
    }
}
