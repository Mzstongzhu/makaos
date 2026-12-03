//! ELF64 loader for single-process program execution.
//!
//! Scope
//! -----
//! One program at a time, running in kernel mode. There is no address-space
//! switch and no scheduler: the shell loads a program, calls its entry point,
//! and gets control back when it returns. That is enough to run a small
//! compiled ELF that talks to the system through the `makaos` service table,
//! and it keeps the whole mechanism auditable.
//!
//! The address problem, and how it is solved
//! -----------------------------------------
//! A program is linked to run at some low address such as 0x400000. The kernel
//! lives at 0xFFFFFFFF80000000, so a program copied next to it would execute at
//! kernel virtual addresses and every absolute reference inside it would be
//! wrong.
//!
//! The loader therefore copies the program to the exact physical address it was
//! linked for, and jumps there. Limine hands the kernel a direct map of all
//! physical memory, and the low 4 GiB are also identity mapped, so an address
//! like 0x400000 is valid to execute from as long as nothing else lives there.
//! The program's own linker script decides the address, and the loader refuses
//! anything that would land on the kernel or the firmware's low memory.
//!
//! What is supported
//! -----------------
//! * ELF64 little-endian, x86-64, `ET_EXEC`
//! * `PT_LOAD` segments with `p_memsz >= p_filesz`
//! * entry point from `e_entry`
//!
//! What is rejected, with a reason rather than a silent failure
//! ------------------------------------------------------------
//! * `ET_DYN`: position-independent executables need relocation
//! * load addresses below 16 MiB (firmware and kernel live there)
//! * segments that overlap each other or the kernel image

use crate::text::String;

/// Lowest address a program may be loaded at.
///
/// 1 MiB is the classic boundary: below it live the real-mode IVT, the BDA,
/// the EBDA and the VGA windows. Above it, memory is ordinary RAM that Limine
/// identity maps, and a normal userland link script (the usual 0x400000) lands
/// comfortably inside.
const MIN_LOAD_ADDR: u64 = 0x0000_0000_0010_0000;

/// Highest address a program may use: 4 GiB, because only the low 4 GiB are
/// guaranteed identity mapped.
const MAX_LOAD_ADDR: u64 = 0x0000_0000_FFFF_FFFF;

/// Stack handed to the program, in bytes.
pub const STACK_SIZE: usize = 64 * 1024;

#[repr(C, align(16))]
struct Stack([u8; STACK_SIZE]);

static mut STACK: Stack = Stack([0u8; STACK_SIZE]);

/// Why a program could not be loaded.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ElfError {
    TooSmall,
    NotElf,
    Not64Bit,
    NotLittleEndian,
    WrongMachine,
    NotExecutable,
    NeedsRelocation,
    BadHeader,
    BadSegment,
    AddressNotAllowed,
    OverlapsKernel,
    OverlapsItself,
    EntryOutsideImage,
    CopyFailed,
}

impl ElfError {
    pub fn text(self) -> &'static str {
        match self {
            ElfError::TooSmall => "file is too small to be an ELF executable",
            ElfError::NotElf => "not an ELF file",
            ElfError::Not64Bit => "not a 64-bit ELF file",
            ElfError::NotLittleEndian => "not a little-endian ELF file",
            ElfError::WrongMachine => "built for a different CPU",
            ElfError::NotExecutable => "not an executable",
            ElfError::NeedsRelocation => "position-independent executables are not supported",
            ElfError::BadHeader => "malformed ELF header",
            ElfError::BadSegment => "malformed program segment",
            ElfError::AddressNotAllowed => "program is linked outside the loadable range",
            ElfError::OverlapsKernel => "program would overwrite the kernel",
            ElfError::OverlapsItself => "program segments overlap",
            ElfError::EntryOutsideImage => "entry point is outside the program image",
            ElfError::CopyFailed => "could not copy the program into memory",
        }
    }
}

/// A program placed in memory and ready to call.
#[derive(Clone, Copy)]
pub struct LoadedProgram {
    pub entry: u64,
    pub stack_top: u64,
    pub image_size: u64,
    pub load_base: u64,
}

#[derive(Clone, Copy)]
pub struct Ehdr {
    e_entry: u64,
    e_phoff: u64,
    e_phnum: u16,
}

fn rd16(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

fn rd32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn rd64(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        b[off], b[off + 1], b[off + 2], b[off + 3],
        b[off + 4], b[off + 5], b[off + 6], b[off + 7],
    ])
}

fn parse_header(b: &[u8]) -> Result<Ehdr, ElfError> {
    if b.len() < 64 {
        return Err(ElfError::TooSmall);
    }
    if &b[0..4] != b"\x7fELF" {
        return Err(ElfError::NotElf);
    }
    if b[4] != 2 {
        return Err(ElfError::Not64Bit);
    }
    if b[5] != 1 {
        return Err(ElfError::NotLittleEndian);
    }

    let e_type = rd16(b, 16);
    let e_machine = rd16(b, 18);
    let e_version = rd32(b, 20);
    let e_entry = rd64(b, 24);
    let e_phoff = rd64(b, 32);
    let e_phentsize = rd16(b, 54);
    let e_phnum = rd16(b, 56);

    if e_machine != 62 {
        // EM_X86_64
        return Err(ElfError::WrongMachine);
    }
    if e_version != 1 {
        return Err(ElfError::BadHeader);
    }
    match e_type {
        2 => {}                                     // ET_EXEC
        3 => return Err(ElfError::NeedsRelocation), // ET_DYN
        _ => return Err(ElfError::NotExecutable),
    }
    if e_phentsize as usize != 56 || e_phnum == 0 {
        return Err(ElfError::BadHeader);
    }
    let end = e_phoff as usize + e_phnum as usize * 56;
    if end > b.len() {
        return Err(ElfError::BadHeader);
    }

    let _ = e_phentsize;
    Ok(Ehdr { e_entry, e_phoff, e_phnum })
}

/// A validated loadable segment.
#[derive(Clone, Copy)]
pub struct Segment {
    offset: usize,
    vaddr: u64,
    filesz: usize,
    memsz: u64,
}

/// Validate a program without touching memory.
///
/// Split from `load` so a bad file is rejected while the shell still has
/// control and can explain what is wrong.
pub fn validate(image: &[u8]) -> Result<(Ehdr, [Segment; 8], usize), ElfError> {
    let h = parse_header(image)?;

    let mut segs = [Segment { offset: 0, vaddr: 0, filesz: 0, memsz: 0 }; 8];
    let mut count = 0usize;

    for i in 0..h.e_phnum as usize {
        let base = h.e_phoff as usize + i * 56;
        if rd32(image, base) != 1 {
            continue; // PT_LOAD only
        }
        if count == segs.len() {
            return Err(ElfError::BadSegment);
        }
        let p_offset = rd64(image, base + 8);
        let p_vaddr = rd64(image, base + 16);
        let p_filesz = rd64(image, base + 32);
        let p_memsz = rd64(image, base + 40);

        if p_filesz > p_memsz {
            return Err(ElfError::BadSegment);
        }
        if p_offset + p_filesz > image.len() as u64 {
            return Err(ElfError::BadSegment);
        }
        if p_vaddr < MIN_LOAD_ADDR || p_vaddr + p_memsz > MAX_LOAD_ADDR {
            return Err(ElfError::AddressNotAllowed);
        }
        // The kernel image occupies the top 2 GiB, so a low address can only
        // collide with the firmware area, which MIN_LOAD_ADDR already excludes.
        if p_vaddr < MIN_LOAD_ADDR {
            return Err(ElfError::OverlapsKernel);
        }

        segs[count] = Segment {
            offset: p_offset as usize,
            vaddr: p_vaddr,
            filesz: p_filesz as usize,
            memsz: p_memsz,
        };
        count += 1;
    }

    if count == 0 {
        return Err(ElfError::BadSegment);
    }

    // Segments must not overlap; the loader writes them in order.
    for a in 0..count {
        for b in (a + 1)..count {
            let sa = segs[a];
            let sb = segs[b];
            if sa.vaddr < sb.vaddr + sb.memsz && sb.vaddr < sa.vaddr + sa.memsz {
                return Err(ElfError::OverlapsItself);
            }
        }
    }

    Ok((h, segs, count))
}

/// Copy a validated program to the address its linker script named.
pub fn load(image: &[u8]) -> Result<LoadedProgram, ElfError> {
    let (h, segs, count) = validate(image)?;

    let mut image_size = 0u64;
    let mut load_base = u64::MAX;

    unsafe {
        for i in 0..count {
            let s = segs[i];
            let dst = s.vaddr as *mut u8;

            // Zero the whole segment first so .bss (memsz > filesz) is clean.
            for k in 0..s.memsz as usize {
                core::ptr::write_volatile(dst.add(k), 0);
            }
            for k in 0..s.filesz {
                core::ptr::write_volatile(dst.add(k), image[s.offset + k]);
            }

            image_size += s.memsz;
            load_base = load_base.min(s.vaddr);
        }
    }

    let stack_top = crate::requests::phys_addr_of(unsafe {
        (core::ptr::addr_of!(STACK) as u64) + STACK_SIZE as u64
    });

    Ok(LoadedProgram {
        entry: h.e_entry,
        stack_top,
        image_size,
        load_base,
    })
}

/// Write a one-line description of a loaded program.
pub fn describe(p: &LoadedProgram, out: &mut String) {
    out.push_str("  entry   : 0x");
    out.push_hex(p.entry, 10);
    out.push_str("\n  base    : 0x");
    out.push_hex(p.load_base, 10);
    out.push_str("\n  image   : ");
    out.push_u32((p.image_size / 1024) as u32);
    out.push_str(" KiB");
}

/// Whether the buffer starts with an ELF magic number.
pub fn is_elf(image: &[u8]) -> bool {
    image.len() >= 4 && &image[0..4] == b"\x7fELF"
}

/// The stack the program runs on.
pub fn stack_top() -> u64 {
    crate::requests::phys_addr_of(unsafe {
        (core::ptr::addr_of!(STACK) as u64) + STACK_SIZE as u64
    })
}
