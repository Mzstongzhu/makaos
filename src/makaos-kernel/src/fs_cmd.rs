//! Shell commands that drive the MKFS filesystem.
//!
//! A tiny path resolver backs them: `resolve_path` walks from the root (or the
//! current directory with `.` / `..`), so commands accept both absolute paths
//! (`/logs/boot.txt`) and relative ones (`boot.txt`, `../docs`).
//!
//! Kept separate from `commands.rs` so the filesystem surface is easy to read
//! and to extend: adding a command means adding one arm to `run` and one entry
//! in `cmdtable.rs`.

use crate::mkfs::{self, FsError, Inode, KIND_DIR};
use crate::text::String;

/// Current working directory inode.
static mut CWD: u32 = mkfs::ROOT_INODE;

pub fn cwd() -> u32 {
    unsafe { CWD }
}

fn set_cwd(v: u32) {
    unsafe { CWD = v }
}

/// Walk a path from the root, returning the inode index.
///
/// Supports absolute and relative paths plus `.` and `..`. The root is `/`.
pub fn resolve_path(path: &str) -> Result<u32, FsError> {
    if !mkfs::mounted() {
        return Err(FsError::NoDisk);
    }
    if path.is_empty() || path == "." {
        return Ok(cwd());
    }

    let mut cur = if path.starts_with('/') { mkfs::ROOT_INODE } else { cwd() };

    for part in path.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            let ino = crate::mkfs::list_get(cur)?;
            cur = if ino.parent == mkfs::NO_PARENT { mkfs::ROOT_INODE } else { ino.parent };
            continue;
        }
        let dir = crate::mkfs::list_get(cur)?;
        if dir.kind != KIND_DIR {
            return Err(FsError::NotADirectory);
        }
        cur = mkfs::lookup(cur, part).ok_or(FsError::NotFound)?;
    }
    Ok(cur)
}

/// Build a human-readable absolute path for an inode.
pub fn path_of(index: u32) -> String {
    let mut chain = [0u32; 16];
    let mut n = 0usize;
    let mut cur = index;
    loop {
        if n >= chain.len() {
            break;
        }
        chain[n] = cur;
        n += 1;
        match crate::mkfs::list_get(cur) {
            Ok(ino) => {
                if ino.parent == mkfs::NO_PARENT {
                    break;
                }
                cur = ino.parent;
            }
            Err(_) => break,
        }
    }

    let mut out = String::new();
    if n <= 1 {
        out.push(b'/');
        return out;
    }
    // chain[0] is the inode itself, the last entry is the root.
    for i in (0..n - 1).rev() {
        let idx = chain[i];
        if let Ok(ino) = crate::mkfs::list_get(idx) {
            out.push(b'/');
            for &b in ino.name_str().as_bytes() {
                out.push(b);
            }
        }
    }
    out
}

fn fail(e: FsError) {
    let mut s = String::from_str("error: ");
    s.push_str(e.text());
    crate::serial::log(s.as_str());
    crate::commands::klog(e.text());
}

fn need_disk() -> bool {
    // Any backend with capacity will do: the RAM arena satisfies this just as
    // well as a real disk, so the check must not test hci::disk().present
    // directly (that made every filesystem command fail with "no disk" on
    // machines where the RAM volume was the active backend).
    if crate::storage::capacity_sectors() == 0 {
        crate::commands::klog("no storage backend");
        crate::serial::log("fs: no storage backend");
        return false;
    }
    true
}

fn need_fs() -> bool {
    if !need_disk() {
        return false;
    }
    if !mkfs::mounted() {
        crate::commands::klog("filesystem not mounted - run 'format' to create one");
        crate::serial::log("fs: not mounted");
        return false;
    }
    true
}

/// `disk` - report the detected ATA device.
pub fn disk() {
    let backend = crate::storage::current();
    let name = match backend {
        crate::storage::Backend::Mem => "RAM arena (volatile)",
        crate::storage::Backend::Disk => "SATA disk (persistent)",
        crate::storage::Backend::None => "none",
    };
    let mut s = String::from_str("  backend : ");
    s.push_str(name);
    crate::commands::klog(s.as_str());

    if backend == crate::storage::Backend::Disk {
        let d = crate::ahci::disk();
        let mut s = String::from_str("  sectors : ");
        s.push_u64(d.sectors);
        s.push_str(" (");
        s.push_u64(d.sectors * 512 / (1024 * 1024));
        s.push_str(" MB)");
        crate::commands::klog(s.as_str());
    }

    let cap = crate::storage::capacity_sectors();
    let mut s = String::from_str("  capacity: ");
    s.push_u32(cap * 512 / 1024);
    s.push_str(" KiB");
    crate::commands::klog(s.as_str());

    crate::commands::klog(if mkfs::mounted() {
        "  volume  : MKFS mounted at /"
    } else {
        "  volume  : not mounted (run 'format')"
    });
}

/// `format` - create a fresh MKFS volume, discarding existing files.
pub fn format() {
    if !need_disk() {
        return;
    }
    crate::commands::klog("formatting disk...");
    match mkfs::format() {
        Ok(blocks) => {
            set_cwd(mkfs::ROOT_INODE);
            let mut s = String::from_str("filesystem created: ");
            s.push_u32(blocks);
            s.push_str(" data blocks of 1024 bytes");
            crate::commands::klog(s.as_str());
            crate::serial::log("fs: formatted");
        }
        Err(e) => fail(e),
    }
}

/// `ls [path]` - list a directory.
pub fn ls(arg: &str) {
    if !need_fs() {
        return;
    }
    let idx = if arg.is_empty() {
        cwd()
    } else {
        match resolve_path(arg) {
            Ok(v) => v,
            Err(e) => return fail(e),
        }
    };
    let ino = match crate::mkfs::list_get(idx) {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    if ino.kind != KIND_DIR {
        // Listing a file just prints the file.
        print_entry(&ino);
        return;
    }

    let mut count = 0u32;
    let mut header = String::from_str("directory ");
    for &b in path_of(idx).as_str().as_bytes() {
        header.push(b);
    }
    crate::commands::klog(header.as_str());
    crate::commands::klog("  type  size  name");

    mkfs::list(idx, |_, child: &Inode| {
        count += 1;
        let mut line = String::from_str("  ");
        line.push_str(if child.kind == KIND_DIR { "dir " } else { "file" });
        line.push_str("  ");
        line.push_u32(child.size);
        // Pad the size column so the names line up.
        for _ in 0..(6usize.saturating_sub(dec_len(child.size))) {
            line.push(b' ');
        }
        for &b in child.name_str().as_bytes() {
            line.push(b);
        }
        crate::commands::klog(line.as_str());
    });

    if count == 0 {
        crate::commands::klog("  (empty)");
    } else {
        let mut s = String::from_str("  ");
        s.push_u32(count);
        s.push_str(" entries");
        crate::commands::klog(s.as_str());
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

fn print_entry(ino: &Inode) {
    let mut s = String::from_str("  ");
    s.push_str(if ino.kind == KIND_DIR { "dir " } else { "file" });
    s.push_str("  ");
    s.push_u32(ino.size);
    s.push_str("  ");
    for &b in ino.name_str().as_bytes() {
        s.push(b);
    }
    crate::commands::klog(s.as_str());
}

/// `cat <file>` - print a file.
pub fn cat(arg: &str) {
    if arg.is_empty() {
        crate::commands::klog("usage: cat <file>");
        return;
    }
    if !need_fs() {
        return;
    }
    let idx = match resolve_path(arg) {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    let ino = match crate::mkfs::list_get(idx) {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    if ino.kind == KIND_DIR {
        return fail(FsError::IsADirectory);
    }
    // 4 KiB is plenty for the notes this shell creates.
    let mut buf = [0u8; 4096];
    match mkfs::read_file(idx, &mut buf) {
        Ok(n) => {
            if n == 0 {
                crate::commands::klog("(empty file)");
                return;
            }
            for line in core::str::from_utf8(&buf[..n]).unwrap_or("<binary>").lines() {
                crate::commands::klog(line);
            }
        }
        Err(e) => fail(e),
    }
}

/// `write <file> <text...>` - create or replace a file.
pub fn write(arg: &str) {
    if !need_fs() {
        return;
    }
    let (name, text) = match arg.split_once(' ') {
        Some((n, t)) => (n, t),
        None => (arg, ""),
    };
    if name.is_empty() {
        crate::commands::klog("usage: write <file> <text...>");
        return;
    }

    let idx = match resolve_path(name) {
        Ok(v) => v,
        Err(FsError::NotFound) => {
                    // Creating in the parent directory; resolve the directory part.
            let (dir, base) = match name.rsplit_once('/') {
                Some((d, b)) => (if d.is_empty() { "/" } else { d }, b),
                None => (".", name),
            };
            let parent = match resolve_path(dir) {
                Ok(v) => v,
                Err(e) => return fail(e),
            };
                    match mkfs::create_file(parent, base, text.as_bytes()) {
                Ok(_) => {
                                    let mut s = String::from_str("created ");
                    for &b in name.as_bytes() {
                        s.push(b);
                    }
                    crate::commands::klog(s.as_str());
                    return;
                }
                Err(e) => return fail(e),
            }
        }
        Err(e) => return fail(e),
    };

    // Existing file: remove and recreate so the data blocks are rewritten.
    let ino = match crate::mkfs::list_get(idx) {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    let base = ino.name_str();
    let parent = ino.parent;
    if let Err(e) = mkfs::remove(idx) {
        return fail(e);
    }
    match mkfs::create_file(parent, base, text.as_bytes()) {
        Ok(_) => {
            let mut s = String::from_str("wrote ");
            s.push_u32(text.len() as u32);
            s.push_str(" bytes to ");
            for &b in name.as_bytes() {
                s.push(b);
            }
            crate::commands::klog(s.as_str());
        }
        Err(e) => fail(e),
    }
}

/// `rm <file|dir>` - delete an entry.
pub fn rm(arg: &str) {
    if arg.is_empty() {
        crate::commands::klog("usage: rm <file>");
        return;
    }
    if !need_fs() {
        return;
    }
    let idx = match resolve_path(arg) {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    match mkfs::remove(idx) {
        Ok(()) => {
            let mut s = String::from_str("removed ");
            for &b in arg.as_bytes() {
                s.push(b);
            }
            crate::commands::klog(s.as_str());
        }
        Err(e) => fail(e),
    }
}

/// `mkdir <dir>` - create a directory.
pub fn mkdir(arg: &str) {
    if arg.is_empty() {
        crate::commands::klog("usage: mkdir <dir>");
        return;
    }
    if !need_fs() {
        return;
    }
    let (dir, base) = match arg.rsplit_once('/') {
        Some((d, b)) => (if d.is_empty() { "/" } else { d }, b),
        None => (".", arg),
    };
    let parent = match resolve_path(dir) {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    match mkfs::create_dir(parent, base) {
        Ok(_) => {
            let mut s = String::from_str("created directory ");
            for &b in arg.as_bytes() {
                s.push(b);
            }
            crate::commands::klog(s.as_str());
        }
        Err(e) => fail(e),
    }
}

/// `cd [path]` - change directory.
pub fn cd(arg: &str) {
    if !need_fs() {
        return;
    }
    let target = if arg.is_empty() { "/" } else { arg };
    let idx = match resolve_path(target) {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    let ino = match crate::mkfs::list_get(idx) {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    if ino.kind != KIND_DIR {
        return fail(FsError::NotADirectory);
    }
    set_cwd(idx);
}

/// `pwd` - print the working directory.
pub fn pwd() {
    if !mkfs::mounted() {
        crate::commands::klog("/ (filesystem not mounted)");
        return;
    }
    crate::commands::klog(path_of(cwd()).as_str());
}

/// `df` - filesystem usage.
pub fn df() {
    if !need_fs() {
        return;
    }
    let g = mkfs::geometry();
    let used = mkfs::used_bytes();
    let cap = g.data_blocks * mkfs::BLOCK_SIZE;

    let mut s = String::from_str("  capacity : ");
    s.push_u32(cap / 1024);
    s.push_str(" KiB");
    crate::commands::klog(s.as_str());

    let mut s = String::from_str("  used     : ");
    s.push_u32(used / 1024);
    s.push_str(" KiB");
    crate::commands::klog(s.as_str());

    let mut s = String::from_str("  free     : ");
    s.push_u32((cap.saturating_sub(used)) / 1024);
    s.push_str(" KiB");
    crate::commands::klog(s.as_str());

    let mut s = String::from_str("  inodes   : ");
    s.push_u32(mkfs::used_inodes());
    s.push_str(" / ");
    s.push_u32(g.inode_count);
    crate::commands::klog(s.as_str());
}

/// `tree` - show the whole volume.
pub fn tree() {
    if !need_fs() {
        return;
    }
    crate::commands::klog("/");
    walk(mkfs::ROOT_INODE, 1);
}

fn walk(parent: u32, depth: usize) {
    mkfs::list(parent, |_, child: &Inode| {
        let mut s = String::new();
        for _ in 0..depth {
            s.push_str("  ");
        }
        s.push_str(if child.kind == KIND_DIR { "+ " } else { "- " });
        for &b in child.name_str().as_bytes() {
            s.push(b);
        }
        if child.kind != KIND_DIR {
            s.push_str(" (");
            s.push_u32(child.size);
            s.push_str(" B)");
        }
        crate::commands::klog(s.as_str());
    });
    // Recurse after listing so entries stay in creation order.
    mkfs::list(parent, |idx, child: &Inode| {
        if child.kind == KIND_DIR {
            walk(idx, depth + 1);
        }
    });
}

/// `resetfs` - remove every entry, keeping the volume formatted.
pub fn resetfs() {
    if !need_fs() {
        return;
    }
    let mut victims: [u32; 64] = [0; 64];
    let mut n = 0usize;
    mkfs::list(mkfs::ROOT_INODE, |idx, _| {
        if n < victims.len() {
            victims[n] = idx;
            n += 1;
        }
    });
    // Remove deepest entries first so directories empty out.
    for i in (0..n).rev() {
        let _ = mkfs::remove(victims[i]);
    }
    // Repeat to clear nested children revealed by the first pass.
    for _ in 0..4 {
        let mut again: [u32; 64] = [0; 64];
        let mut m = 0usize;
        mkfs::list(mkfs::ROOT_INODE, |idx, _| {
            if m < again.len() {
                again[m] = idx;
                m += 1;
            }
        });
        if m == 0 {
            break;
        }
        for i in (0..m).rev() {
            let _ = mkfs::remove(again[i]);
        }
    }
    set_cwd(mkfs::ROOT_INODE);
    crate::commands::klog("volume reset: all entries removed");
}
