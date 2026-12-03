//! Shell commands for running programs: `run` and `elfinfo`.
//!
//! Both read the file through the filesystem layer, so a program is just a
//! file on the volume. `elfinfo` prints what the loader sees without executing
//! anything, which is the quickest way to find out why `run` refused a binary.

use crate::commands::klog;
use crate::elf;
use crate::mkfs;
use crate::prog;
use crate::text::String;

/// Largest program the shell will read. The loader validates the real limits;
/// this only bounds the read buffer.
const MAX_PROGRAM_SIZE: usize = 256 * 1024;

fn read_program(name: &str) -> Option<(usize, &'static [u8])> {
    if name.is_empty() {
        klog("usage: run <file>");
        return None;
    }
    if !mkfs::mounted() {
        klog("filesystem not mounted - run 'format' first");
        return None;
    }

    let idx = match crate::fs_cmd::resolve_path(name) {
        Ok(v) => v,
        Err(e) => {
            let mut s = String::from_str("error: ");
            s.push_str(e.text());
            klog(s.as_str());
            return None;
        }
    };

    let ino = match mkfs::list_get(idx) {
        Ok(v) => v,
        Err(e) => {
            let mut s = String::from_str("error: ");
            s.push_str(e.text());
            klog(s.as_str());
            return None;
        }
    };
    if ino.kind == mkfs::KIND_DIR {
        klog("error: that is a directory");
        return None;
    }
    if ino.size as usize > MAX_PROGRAM_SIZE {
        klog("error: program is larger than 256 KiB");
        return None;
    }

    // A single static buffer keeps the loader free of allocation.
    static mut BUF: [u8; MAX_PROGRAM_SIZE] = [0u8; MAX_PROGRAM_SIZE];
    let buf = unsafe { &mut *core::ptr::addr_of_mut!(BUF) };

    match mkfs::read_file(idx, buf) {
        Ok(n) => Some((n, unsafe { core::slice::from_raw_parts(buf.as_ptr(), n) })),
        Err(e) => {
            let mut s = String::from_str("error: ");
            s.push_str(e.text());
            klog(s.as_str());
            None
        }
    }
}

/// `run <file>` - load an ELF program and call it.
pub fn run(arg: &str) {
    let Some((_, image)) = read_program(arg) else {
        return;
    };

    if !elf::is_elf(image) {
        klog("error: not an ELF file");
        klog("hint: programs are compiled ELF executables, not text files");
        return;
    }

    match prog::run(image) {
        Ok(rc) => {
            let mut s = String::from_str("program returned ");
            s.push_u32(rc as u32);
            klog(s.as_str());
        }
        Err(e) => {
            let mut s = String::from_str("error: ");
            s.push_str(e.text());
            klog(s.as_str());
        }
    }
}

/// `elfinfo <file>` - describe an ELF file without running it.
pub fn elfinfo(arg: &str) {
    let Some((size, image)) = read_program(arg) else {
        return;
    };

    if !elf::is_elf(image) {
        klog("not an ELF file");
        return;
    }

    let mut s = String::from_str("  size    : ");
    s.push_u32((size / 1024) as u32);
    s.push_str(" KiB");
    klog(s.as_str());

    match elf::validate(image) {
        Ok((_, _, count)) => {
            let mut s = String::from_str("  segments: ");
            s.push_u32(count as u32);
            s.push_str(" loadable");
            klog(s.as_str());

            match elf::load(image) {
                Ok(p) => {
                    let mut d = String::from_str("  status  : loadable");
                    elfinfo_detail(&p, &mut d);
                    klog(d.as_str());
                }
                Err(e) => {
                    let mut d = String::from_str("  status  : ");
                    d.push_str(e.text());
                    klog(d.as_str());
                }
            }
        }
        Err(e) => {
            let mut d = String::from_str("  status  : ");
            d.push_str(e.text());
            klog(d.as_str());
        }
    }
}

fn elfinfo_detail(p: &elf::LoadedProgram, out: &mut String) {
    out.push_str("\n  entry   : 0x");
    out.push_hex(p.entry, 10);
    out.push_str("\n  base    : 0x");
    out.push_hex(p.load_base, 10);
    out.push_str("\n  image   : ");
    out.push_u32((p.image_size / 1024) as u32);
    out.push_str(" KiB");
}
