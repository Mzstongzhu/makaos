//! FAT32 read-only driver for the MAKAOS data partition.
//!
//! Why read-only
//! -------------
//! Reading needs the boot sector, the FAT, and the directory entries. Writing
//! additionally needs free-cluster allocation, keeping the FSInfo hint
//! consistent, updating *both* FAT copies, and handling the case where a write
//! runs out of space partway through. Since the data partition exists so files
//! can be carried in from Windows, read access covers the actual use case and
//! avoids a whole class of corruption bugs. Writing is a later, separate step.
//!
//! Layout this driver assumes
//! --------------------------
//!     sector 0        MBR, partition table at offset 446
//!     partition start BPB (FAT32: 32-bit cluster count, 28-bit FAT entries,
//!                     FSInfo sector, root directory as a cluster chain)
//!
//! The data partition is found by scanning the MBR for a partition whose type
//! byte is 0x0B or 0x0C (FAT32, CHS or LBA addressed). Looking for the type is
//! more robust than assuming "partition 2": the disk may be repartitioned, and
//! the system partition is FAT16 (type 0x0E) so it cannot be confused with it.
//!
//! Name matching
//! -------------
//! Windows writes long names as a run of LFN entries immediately before the
//! 8.3 entry, each holding 13 UTF-16 characters. This driver assembles them and
//! matches case-insensitively, so `X:\HELLO.ELF` and `X:\hello.elf` both work.

use crate::storage;
use crate::text::String;

pub const SECTOR: u32 = 512;
const MAX_NAME: usize = 255;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FatError {
    NoPartition,
    NotFat32,
    Io,
    NotFound,
    NotADirectory,
    IsADirectory,
    BufferTooSmall,
    TooLarge,
    Corrupt,
}

impl FatError {
    pub fn text(self) -> &'static str {
        match self {
            FatError::NoPartition => "no FAT32 partition found",
            FatError::NotFat32 => "partition is not FAT32",
            FatError::Io => "disk read failed",
            FatError::NotFound => "file not found",
            FatError::NotADirectory => "not a directory",
            FatError::IsADirectory => "is a directory",
            FatError::BufferTooSmall => "buffer too small",
            FatError::TooLarge => "file is too large to read",
            FatError::Corrupt => "filesystem structure is corrupt",
        }
    }
}

/// Everything the driver needs from the boot sector.
#[derive(Clone, Copy)]
pub struct Geometry {
    pub partition_lba: u32,
    pub sectors_per_cluster: u32,
    pub reserved_sectors: u32,
    pub num_fats: u32,
    pub fat_size: u32,
    pub root_cluster: u32,
    pub total_sectors: u32,
}

/// A found directory entry.
#[derive(Clone, Copy)]
pub struct Entry {
    pub name: [u8; 64],
    pub name_len: usize,
    pub size: u32,
    pub first_cluster: u32,
    pub is_dir: bool,
    pub attr: u8,
}

impl Entry {
    const fn empty() -> Entry {
        Entry { name: [0u8; 64], name_len: 0, size: 0, first_cluster: 0, is_dir: false, attr: 0 }
    }

    pub fn name_str(&self) -> &str {
        core::str::from_utf8(&self.name[..self.name_len]).unwrap_or("?")
    }
}

static mut GEOM: Geometry = Geometry {
    partition_lba: 0,
    sectors_per_cluster: 0,
    reserved_sectors: 0,
    num_fats: 0,
    fat_size: 0,
    root_cluster: 2,
    total_sectors: 0,
};
static mut MOUNTED: bool = false;
static mut FAT_CACHE_VALID: bool = false;
static mut FAT_CACHE_SECTOR: u32 = 0;
static mut FAT_CACHE: [u8; 512] = [0u8; 512];

fn rd16(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

fn rd32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

/// Read one 512-byte sector.
fn read_sector(lba: u32, buf: &mut [u8; 512]) -> Result<(), FatError> {
    storage::read(lba, 1, buf).map_err(|_| FatError::Io)
}

/// Find a FAT32 partition in the MBR.
///
/// Partition type 0x0C is FAT32 with LBA addressing, 0x0B is FAT32 with CHS.
/// Both mean the same thing to a driver that only uses the LBA field.
fn find_fat32_partition() -> Option<(u32, u32)> {
    let mut mbr = [0u8; 512];
    read_sector(0, &mut mbr).ok()?;

    // 0x55AA marks a real partition table.
    if mbr[510] != 0x55 || mbr[511] != 0xAA {
        return None;
    }

    for i in 0..4 {
        let base = 446 + i * 16;
        let ptype = mbr[base + 4];
        if ptype == 0x0B || ptype == 0x0C {
            let lba = rd32(&mbr, base + 8);
            let sectors = rd32(&mbr, base + 12);
            if lba != 0 && sectors != 0 {
                return Some((lba, sectors));
            }
        }
    }
    None
}

/// Mount the data partition. Returns false when none is present.
pub fn mount() -> bool {
    unsafe { MOUNTED = false };

    let Some((part_lba, part_sectors)) = find_fat32_partition() else {
        return false;
    };

    let mut bs = [0u8; 512];
    if read_sector(part_lba, &mut bs).is_err() {
        return false;
    }
    if bs[510] != 0x55 || bs[511] != 0xAA {
        return false;
    }
    // Bytes per sector must be 512: the driver reads in 512-byte units.
    if rd16(&bs, 11) != 512 {
        return false;
    }

    let sectors_per_cluster = bs[13] as u32;
    let reserved = rd16(&bs, 14) as u32;
    let num_fats = bs[16] as u32;
    let fat16 = rd16(&bs, 22);
    let total16 = rd16(&bs, 19) as u32;
    let total32 = rd32(&bs, 32);
    let fat32 = rd32(&bs, 36);
    let root_cluster = rd32(&bs, 44);

    // FAT32 is identified by fat16 == 0 and a real 32-bit FAT size.
    if fat16 != 0 || fat32 == 0 {
        return false;
    }
    if sectors_per_cluster == 0 || num_fats == 0 || root_cluster < 2 {
        return false;
    }

    let total = if total16 != 0 { total16 } else { total32 };
    if total == 0 {
        return false;
    }

    unsafe {
        GEOM = Geometry {
            partition_lba: part_lba,
            sectors_per_cluster,
            reserved_sectors: reserved,
            num_fats,
            fat_size: fat32,
            root_cluster,
            total_sectors: total.min(part_sectors),
        };
        MOUNTED = true;
        FAT_CACHE_VALID = false;
    }
    true
}

pub fn mounted() -> bool {
    unsafe { MOUNTED }
}

pub fn geometry() -> Geometry {
    unsafe { GEOM }
}

/// First sector of the data area.
fn data_start_lba() -> u32 {
    let g = unsafe { GEOM };
    g.partition_lba + g.reserved_sectors + g.num_fats * g.fat_size
}

/// LBA of cluster `n`. Cluster numbers below 2 are invalid.
fn cluster_lba(n: u32) -> u32 {
    let g = unsafe { GEOM };
    data_start_lba() + (n - 2) * g.sectors_per_cluster
}

/// Next cluster in a chain, from the first FAT copy.
fn next_cluster(n: u32) -> Result<u32, FatError> {
    let g = unsafe { GEOM };
    let entry_off = n * 4;
    let sector = g.partition_lba + g.reserved_sectors + entry_off / SECTOR;
    let slot = (entry_off % SECTOR) as usize;

    unsafe {
        if !FAT_CACHE_VALID || FAT_CACHE_SECTOR != sector {
            if read_sector(sector, &mut FAT_CACHE as &mut [u8; 512] as &mut [u8; 512]).is_err() {
                return Err(FatError::Io);
            }
            FAT_CACHE_VALID = true;
            FAT_CACHE_SECTOR = sector;
        }
        if slot + 4 > 512 {
            return Err(FatError::Corrupt);
        }
        let cache = core::slice::from_raw_parts(core::ptr::addr_of!(FAT_CACHE) as *const u8, 512);
        let v = rd32(cache, slot) & 0x0FFF_FFFF;
        // 0x0FFFFFF8..0x0FFFFFFF mark the end of a chain.
        if v >= 0x0FFF_FFF8 {
            return Ok(0xFFFF_FFFF);
        }
        if v == 0 || v == 0x0FFF_FFF7 {
            return Err(FatError::Corrupt);
        }
        Ok(v)
    }
}

/// Read cluster `n` into `buf` (must hold one cluster).
fn read_cluster(n: u32, buf: &mut [u8]) -> Result<(), FatError> {
    let g = unsafe { GEOM };
    let need = (g.sectors_per_cluster * SECTOR) as usize;
    if buf.len() < need {
        return Err(FatError::BufferTooSmall);
    }
    let base = cluster_lba(n);
    for s in 0..g.sectors_per_cluster {
        let mut sec = [0u8; 512];
        read_sector(base + s, &mut sec)?;
        let off = (s * SECTOR) as usize;
        buf[off..off + 512].copy_from_slice(&sec);
    }
    Ok(())
}

/// Convert an LFN fragment (UTF-16LE) to ASCII, dropping anything non-ASCII.
fn lfn_to_ascii(chunk: &[u8], out: &mut [u8], len: &mut usize) {
    let mut i = 0;
    while i + 1 < chunk.len() {
        let code = u16::from_le_bytes([chunk[i], chunk[i + 1]]);
        i += 2;
        if code == 0 || code == 0xFFFF {
            break;
        }
        if *len < out.len() {
            out[*len] = if code < 0x80 { code as u8 } else { b'?' };
            *len += 1;
        }
    }
}

/// Normalise an 8.3 short name into `NAME.EXT`.
fn short_name(entry: &[u8], out: &mut [u8], len: &mut usize) {
    let mut base_end = 8;
    while base_end > 0 && entry[base_end - 1] == b' ' {
        base_end -= 1;
    }
    for i in 0..base_end {
        if *len < out.len() {
            out[*len] = entry[i];
            *len += 1;
        }
    }
    let mut ext_end = 3;
    while ext_end > 0 && entry[8 + ext_end - 1] == b' ' {
        ext_end -= 1;
    }
    if ext_end > 0 {
        if *len < out.len() {
            out[*len] = b'.';
            *len += 1;
        }
        for i in 0..ext_end {
            if *len < out.len() {
                out[*len] = entry[8 + i];
                *len += 1;
            }
        }
    }
}

/// Fold a name to lowercase for comparison, treating '\\' as '/'.
fn fold(name: &str, out: &mut [u8]) -> usize {
    let mut n = 0;
    for b in name.bytes() {
        if n >= out.len() {
            break;
        }
        out[n] = if b == b'\\' { b'/' } else { b.to_ascii_lowercase() };
        n += 1;
    }
    n
}

fn name_eq_case_insensitive(a: &str, b: &[u8]) -> bool {
    let mut buf = [0u8; 256];
    let n = fold(a, &mut buf);
    if n != b.len() {
        return false;
    }
    buf[..n]
        .iter()
        .zip(b.iter())
        .all(|(x, y)| *x == y.to_ascii_lowercase())
}

/// Look up one path component inside `dir_cluster`.
///
/// Walks the directory's cluster chain, decoding LFN runs so files written by
/// Windows match by their real names.
fn find_in_dir(dir_cluster: u32, want: &str) -> Result<Entry, FatError> {
    let g = unsafe { GEOM };
    let cluster_bytes = (g.sectors_per_cluster * SECTOR) as usize;
    let mut cluster = dir_cluster;
    let mut guard = 0u32;

    let mut lfn = [0u8; 64];
    let mut lfn_len = 0usize;
    let mut lfn_active = false;

    loop {
        let mut buf = [0u8; 32 * 1024];
        if cluster_bytes > buf.len() {
            return Err(FatError::TooLarge);
        }
        read_cluster(cluster, &mut buf[..cluster_bytes])?;

        let mut off = 0usize;
        while off + 32 <= cluster_bytes {
            let e = &buf[off..off + 32];
            let first = e[0];
            if first == 0x00 {
                // End of directory.
                return Err(FatError::NotFound);
            }
            if first == 0xE5 {
                // Deleted; also cancels any LFN run in progress.
                lfn_active = false;
                lfn_len = 0;
                off += 32;
                continue;
            }

            let attr = e[11];
            if attr == 0x0F {
                // LFN entry: sequence number in byte 0, 13 UTF-16 chars split
                // across three ranges. Sequence 0x40 marks the last (first in
                // the file order) entry, and entries are stored reversed, so
                // the fragments are collected as they come and the whole name
                // is assembled once the 8.3 entry arrives.
                if first & 0x40 != 0 {
                    lfn_len = 0;
                    lfn_active = true;
                }
                if lfn_active {
                    let mut chunk = [0u8; 26];
                    chunk[0..10].copy_from_slice(&e[1..11]);
                    chunk[10..22].copy_from_slice(&e[14..26]);
                    chunk[22..26].copy_from_slice(&e[28..32]);
                    // Prepend: later fragments belong earlier in the name.
                    let mut tmp = [0u8; 64];
                    let mut n = 0usize;
                    lfn_to_ascii(&chunk, &mut tmp, &mut n);
                    let mut merged = [0u8; 64];
                    let mut m = 0usize;
                    for &b in &tmp[..n] {
                        merged[m] = b;
                        m += 1;
                    }
                    if lfn_len + m <= merged.len() {
                        merged[m..m + lfn_len].copy_from_slice(&lfn[..lfn_len]);
                        lfn_len += m;
                        lfn[..lfn_len].copy_from_slice(&merged[..lfn_len]);
                    }
                }
                off += 32;
                continue;
            }

            // Volume label and long-name-less entries with system attributes
            // are not worth exposing.
            if attr & 0x08 != 0 {
                lfn_active = false;
                off += 32;
                continue;
            }

            let mut name = [0u8; 64];
            let mut nlen = 0usize;
            let mut used_lfn = false;
            if lfn_active && lfn_len > 0 {
                name[..lfn_len].copy_from_slice(&lfn[..lfn_len]);
                nlen = lfn_len;
                used_lfn = true;
            }
            if !used_lfn {
                // `0x05` as the first byte means the real name starts with 0xE5.
                let mut short = [0u8; 11];
                short.copy_from_slice(&e[0..11]);
                if short[0] == 0x05 {
                    short[0] = 0xE5;
                }
                short_name(&short, &mut name, &mut nlen);
            }
            lfn_active = false;
            lfn_len = 0;

            let name_str = core::str::from_utf8(&name[..nlen]).unwrap_or("");
            if name_eq_case_insensitive(want, name_str.as_bytes()) {
                let hi = rd16(e, 20) as u32;
                let lo = rd16(e, 26) as u32;
                let first_cluster = (hi << 16) | lo;
                return Ok(Entry {
                    name,
                    name_len: nlen,
                    size: rd32(e, 28),
                    first_cluster,
                    is_dir: attr & 0x10 != 0,
                    attr,
                });
            }
            off += 32;
        }

        let next = next_cluster(cluster)?;
        if next == 0xFFFF_FFFF {
            return Err(FatError::NotFound);
        }
        cluster = next;
        guard += 1;
        if guard > 1_000_000 {
            return Err(FatError::Corrupt);
        }
    }
}

/// Resolve a path like `dir/file.txt` relative to the root of the partition.
pub fn resolve(path: &str) -> Result<Entry, FatError> {
    if !unsafe { MOUNTED } {
        return Err(FatError::NoPartition);
    }
    let g = unsafe { GEOM };
    let mut current = g.root_cluster;

    // A leading separator just means "start at the root".
    let trimmed = path.trim_start_matches(['/', '\\', 'X', 'x', ':']);
    let trimmed = trimmed.trim_start_matches(['/', '\\']);
    if trimmed.is_empty() {
        return Ok(Entry {
            name: [0u8; 64],
            name_len: 1,
            size: 0,
            first_cluster: current,
            is_dir: true,
            attr: 0x10,
        });
    }

    let mut parts = trimmed.split(['/', '\\']);
    let mut entry = Entry::empty();

    while let Some(part) = parts.next() {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            // Walk back by re-resolving from the root: directories do not carry
            // a reliable parent pointer without parsing "." entries.
            current = g.root_cluster;
            continue;
        }
        entry = find_in_dir(current, part)?;
        current = entry.first_cluster;
    }

    if entry.name_len == 0 {
        return Err(FatError::NotFound);
    }
    Ok(entry)
}

/// Read a file into `buf`. Returns the number of bytes read.
pub fn read_file(entry: &Entry, buf: &mut [u8]) -> Result<usize, FatError> {
    if entry.is_dir {
        return Err(FatError::IsADirectory);
    }
    let g = unsafe { GEOM };
    let cluster_bytes = (g.sectors_per_cluster * SECTOR) as usize;
    let want = (entry.size as usize).min(buf.len());
    if want == 0 {
        return Ok(0);
    }

    let mut cluster = entry.first_cluster;
    let mut written = 0usize;
    let mut scratch = [0u8; 32 * 1024];
    if cluster_bytes > scratch.len() {
        return Err(FatError::TooLarge);
    }

    while written < want {
        if cluster < 2 {
            return Err(FatError::Corrupt);
        }
        read_cluster(cluster, &mut scratch[..cluster_bytes])?;
        let take = (want - written).min(cluster_bytes);
        buf[written..written + take].copy_from_slice(&scratch[..take]);
        written += take;
        if written >= want {
            break;
        }
        let next = next_cluster(cluster)?;
        if next == 0xFFFF_FFFF {
            break;
        }
        cluster = next;
    }
    Ok(written)
}

/// Describe every entry in a directory, calling `f` for each.
pub fn list_dir(dir_cluster: u32, mut f: impl FnMut(&Entry)) {
    let g = unsafe { GEOM };
    let cluster_bytes = (g.sectors_per_cluster * SECTOR) as usize;
    let mut cluster = dir_cluster;
    let mut guard = 0u32;

    let mut lfn = [0u8; 64];
    let mut lfn_len = 0usize;
    let mut lfn_active = false;

    loop {
        let mut buf = [0u8; 32 * 1024];
        if cluster_bytes > buf.len() {
            return;
        }
        if read_cluster(cluster, &mut buf[..cluster_bytes]).is_err() {
            return;
        }

        let mut off = 0usize;
        while off + 32 <= cluster_bytes {
            let e = &buf[off..off + 32];
            let first = e[0];
            if first == 0x00 {
                return;
            }
            if first == 0xE5 {
                lfn_active = false;
                lfn_len = 0;
                off += 32;
                continue;
            }
            let attr = e[11];
            if attr == 0x0F {
                if first & 0x40 != 0 {
                    lfn_len = 0;
                    lfn_active = true;
                }
                if lfn_active {
                    let mut chunk = [0u8; 26];
                    chunk[0..10].copy_from_slice(&e[1..11]);
                    chunk[10..22].copy_from_slice(&e[14..26]);
                    chunk[22..26].copy_from_slice(&e[28..32]);
                    let mut tmp = [0u8; 64];
                    let mut n = 0usize;
                    lfn_to_ascii(&chunk, &mut tmp, &mut n);
                    let mut merged = [0u8; 64];
                    let mut m = 0usize;
                    for &b in &tmp[..n] {
                        merged[m] = b;
                        m += 1;
                    }
                    if lfn_len + m <= merged.len() {
                        merged[m..m + lfn_len].copy_from_slice(&lfn[..lfn_len]);
                        lfn_len += m;
                        lfn[..lfn_len].copy_from_slice(&merged[..lfn_len]);
                    }
                }
                off += 32;
                continue;
            }
            if attr & 0x08 != 0 {
                lfn_active = false;
                off += 32;
                continue;
            }

            let mut name = [0u8; 64];
            let mut nlen = 0usize;
            let mut used_lfn = false;
            if lfn_active && lfn_len > 0 {
                name[..lfn_len].copy_from_slice(&lfn[..lfn_len]);
                nlen = lfn_len;
                used_lfn = true;
            }
            if !used_lfn {
                let mut short = [0u8; 11];
                short.copy_from_slice(&e[0..11]);
                if short[0] == 0x05 {
                    short[0] = 0xE5;
                }
                short_name(&short, &mut name, &mut nlen);
            }
            lfn_active = false;
            lfn_len = 0;

            let hi = rd16(e, 20) as u32;
            let lo = rd16(e, 26) as u32;
            let entry = Entry {
                name,
                name_len: nlen,
                size: rd32(e, 28),
                first_cluster: (hi << 16) | lo,
                is_dir: attr & 0x10 != 0,
                attr,
            };
            f(&entry);
            off += 32;
        }

        match next_cluster(cluster) {
            Ok(next) if next != 0xFFFF_FFFF => cluster = next,
            _ => return,
        }
        guard += 1;
        if guard > 1_000_000 {
            return;
        }
    }
}

/// Write a short description of the mounted partition.
pub fn describe(out: &mut String) {
    let g = unsafe { GEOM };
    out.push_str("  partition at LBA ");
    out.push_u32(g.partition_lba);
    out.push_str("\n  cluster size  : ");
    out.push_u32(g.sectors_per_cluster * SECTOR);
    out.push_str(" bytes\n  volume size   : ");
    out.push_u32((g.total_sectors as u64 / 2048) as u32);
    out.push_str(" MiB");
}

/// The constants the rest of the system needs.
pub const MAX_READ: usize = 1024 * 1024;
