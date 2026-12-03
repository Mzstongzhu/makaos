//! The `X:` drive: commands that expose the FAT32 data partition.
//!
//! The data partition is the one Windows can see, so it is where programs and
//! files are carried in from the host. These commands make it usable from the
//! shell: list it, read a file from it, and run a program straight off it.
//!
//! Paths may be written either as `X:\dir\file` or as plain `dir/file`; the
//! `X:` prefix is accepted for clarity and stripped by the driver.

use crate::commands::klog;
use crate::fat32;
use crate::text::String;

/// Mount the data partition and report what was found.
pub fn probe() {
    if fat32::mount() {
        let mut s = String::from_str("disk: FAT32 data partition mounted as X:");
        fat32::describe(&mut s);
        crate::serial::log(s.as_str());
    } else {
        crate::serial::log("disk: no FAT32 data partition (X: unavailable)");
    }
}

fn need_x() -> bool {
    if !fat32::mounted() {
        klog("no X: drive - no FAT32 data partition was found");
        klog("hint: create it with prepare_usb.ps1 on the host");
        return false;
    }
    true
}

/// Strip a leading `X:` so the driver sees a plain path.
fn strip(path: &str) -> &str {
    let p = path.trim();
    if p.len() >= 2 && (p.as_bytes()[0] == b'X' || p.as_bytes()[0] == b'x') && p.as_bytes()[1] == b':' {
        p[2..].trim_start_matches(['/', '\\'])
    } else {
        p
    }
}

/// `xls [path]` - list the data partition.
pub fn ls(arg: &str) {
    if !need_x() {
        return;
    }
    let path = if arg.is_empty() { "/" } else { arg };

    let entry = match fat32::resolve(strip(path)) {
        Ok(v) => v,
        Err(e) => {
            let mut s = String::from_str("error: ");
            s.push_str(e.text());
            klog(s.as_str());
            return;
        }
    };

    if !entry.is_dir {
        print_entry(&entry);
        return;
    }

    let mut header = String::from_str("X:");
    for &b in strip(path).as_bytes() {
        header.push(b);
    }
    klog(header.as_str());
    klog("  type  size  name");

    let mut count = 0u32;
    let mut dirs = 0u32;
    let mut bytes = 0u64;
    fat32::list_dir(entry.first_cluster, |e| {
        count += 1;
        if e.is_dir {
            dirs += 1;
        } else {
            bytes += e.size as u64;
        }
        let mut line = String::from_str("  ");
        line.push_str(if e.is_dir { "dir " } else { "file" });
        line.push_str("  ");
        line.push_u32(e.size);
        for _ in 0..(6usize.saturating_sub(dec_len(e.size))) {
            line.push(b' ');
        }
        for &b in e.name_str().as_bytes() {
            line.push(b);
        }
        klog(line.as_str());
    });

    if count == 0 {
        klog("  (empty)");
    } else {
        let mut s = String::from_str("  ");
        s.push_u32(count);
        s.push_str(" entries, ");
        s.push_u32(dirs);
        s.push_str(" directories, ");
        s.push_u32((bytes / 1024) as u32);
        s.push_str(" KiB of files");
        klog(s.as_str());
    }
}

fn dec_len(mut v: u32) -> usize {
    if v == 0 {
        return 1;
    }
    let mut n = 0;
    while v > 0 {
        n += 1;
        v /= 10;
    }
    n
}

fn print_entry(e: &fat32::Entry) {
    let mut s = String::from_str("  ");
    s.push_str(if e.is_dir { "dir " } else { "file" });
    s.push_str("  ");
    s.push_u32(e.size);
    s.push_str("  ");
    for &b in e.name_str().as_bytes() {
        s.push(b);
    }
    klog(s.as_str());
}

/// `xcat <file>` - print a file from the data partition.
pub fn cat(arg: &str) {
    if arg.is_empty() {
        klog("usage: xcat <file>");
        return;
    }
    if !need_x() {
        return;
    }
    let entry = match fat32::resolve(strip(arg)) {
        Ok(v) => v,
        Err(e) => {
            let mut s = String::from_str("error: ");
            s.push_str(e.text());
            klog(s.as_str());
            return;
        }
    };
    if entry.is_dir {
        klog("error: is a directory");
        return;
    }

    static mut BUF: [u8; 32 * 1024] = [0u8; 32 * 1024];
    let buf = unsafe { &mut *core::ptr::addr_of_mut!(BUF) };

    match fat32::read_file(&entry, buf) {
        Ok(n) => {
            if n == 0 {
                klog("(empty file)");
                return;
            }
            for line in core::str::from_utf8(&buf[..n]).unwrap_or("<binary file>").lines() {
                klog(line);
            }
        }
        Err(e) => {
            let mut s = String::from_str("error: ");
            s.push_str(e.text());
            klog(s.as_str());
        }
    }
}

/// Read a program from X: and run it.
///
/// This is the whole point of the data partition: copy an ELF onto the stick
/// from Windows, then run it here without rebuilding the image.
pub fn run(arg: &str) {
    if arg.is_empty() {
        klog("usage: xrun <file.elf>");
        return;
    }
    if !need_x() {
        return;
    }
    let entry = match fat32::resolve(strip(arg)) {
        Ok(v) => v,
        Err(e) => {
            let mut s = String::from_str("error: ");
            s.push_str(e.text());
            klog(s.as_str());
            return;
        }
    };
    if entry.is_dir {
        klog("error: is a directory");
        return;
    }
    if entry.size as usize > crate::fat32::MAX_READ {
        klog("error: program is larger than 1 MiB");
        return;
    }

    static mut BUF: [u8; 1024 * 1024] = [0u8; 1024 * 1024];
    let buf = unsafe { &mut *core::ptr::addr_of_mut!(BUF) };

    let n = match fat32::read_file(&entry, buf) {
        Ok(n) => n,
        Err(e) => {
            let mut s = String::from_str("error: ");
            s.push_str(e.text());
            klog(s.as_str());
            return;
        }
    };

    let image = &buf[..n];
    if !crate::elf::is_elf(image) {
        klog("error: not an ELF file");
        return;
    }

    match crate::prog::run(image) {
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

/// `xdrive` - describe the data partition.
pub fn info() {
    if !need_x() {
        return;
    }
    let mut s = String::from_str("X: FAT32 data partition");
    fat32::describe(&mut s);
    klog(s.as_str());
}
