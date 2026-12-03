//! MKFS: the on-disk filesystem used for the MAKAOS system volume.
//!
//! Layout
//! ------
//!     sector 0        MBR and boot loader (never written by this filesystem)
//!     ...
//!     sector 16384    superblock
//!     sector 16385    block bitmap
//!     ...             inode table
//!     ...             data blocks of 1 KiB
//!
//! Keeping the volume away from sector 0 matters: an earlier version put the
//! superblock there and the first `format` destroyed the boot path, after which
//! the machine would not start at all.
//!
//! Superblock (512 bytes)
//! ----------------------
//!     offset  size  field
//!     0       8     magic "MKFSv2\0\0"
//!     8       4     version (2)
//!     12      4     block size (1024)
//!     16      4     first data block LBA
//!     20      4     data block count
//!     24      4     inode count
//!     28      4     root inode index
//!     32      4     checksum of the words above
//!     36      4     volume start LBA
//!     40      4     block bitmap LBA
//!     44      4     inode table LBA
//!
//! Inode (96 bytes)
//! ----------------
//!     offset  size  field
//!     0       4     kind (0 free, 1 file, 2 directory)
//!     4       4     parent inode
//!     8       4     first block
//!     12      4     block count
//!     16      4     size in bytes
//!     20      4     unused
//!     24      4     name length
//!     28      68    name, ASCII, not NUL terminated
//!     96 (end)
//!
//! Names are stored with their length instead of NUL padding, so a 68-byte
//! field holds names up to 68 characters -- enough for anything a shell command
//! line will carry, and far beyond the 15 the first version allowed.
//!
//! Free space
//! ----------
//! A bitmap records which data blocks and which inodes are in use. Deleting a
//! file clears its bits, so space is reusable: without this, every write-then-
//! delete cycle leaked blocks until the volume filled up.
//!
//! The bitmap lives in its own sectors right after the superblock, so a mount
//! reads it once and lookups never have to walk the inode table to work out
//! what is free.

use crate::storage;

pub const BLOCK_SIZE: u32 = 1024;
pub const INODE_SIZE: u32 = 96;
pub const INODE_COUNT: u32 = 1024;
pub const MAX_NAME: usize = 68;
pub const ROOT_INODE: u32 = 0;
pub const NO_PARENT: u32 = 0xFFFF_FFFF;
pub const KIND_FREE: u32 = 0;
pub const KIND_FILE: u32 = 1;
pub const KIND_DIR: u32 = 2;

/// Sectors reserved for the boot loader before the volume starts.
const VOLUME_START_LBA: u32 = 16384;
const MAGIC: &[u8; 8] = b"MKFSv2\x00\x00";
const VERSION: u32 = 2;

/// Highest number of data blocks the bitmap can describe in one sector run.
const MAX_BLOCKS: u32 = 262_144;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FsError {
    NoDisk,
    Io,
    NoSpace,
    NotFound,
    NotADirectory,
    IsADirectory,
    NameTooLong,
    NameInUse,
    BadFormat,
    NotEmpty,
    Protected,
}

impl FsError {
    pub fn text(self) -> &'static str {
        match self {
            FsError::NoDisk => "no disk",
            FsError::Io => "disk i/o error",
            FsError::NoSpace => "no space left",
            FsError::NotFound => "not found",
            FsError::NotADirectory => "not a directory",
            FsError::IsADirectory => "is a directory",
            FsError::NameTooLong => "name too long",
            FsError::NameInUse => "name already exists",
            FsError::BadFormat => "filesystem not formatted",
            FsError::NotEmpty => "directory not empty",
            FsError::Protected => "entry is protected",
        }
    }
}

/// One inode.
#[derive(Clone, Copy)]
pub struct Inode {
    pub kind: u32,
    pub parent: u32,
    pub first_block: u32,
    pub block_count: u32,
    pub size: u32,
    pub name_len: u32,
    pub name: [u8; MAX_NAME],
}

impl Inode {
    const fn empty() -> Inode {
        Inode {
            kind: KIND_FREE,
            parent: NO_PARENT,
            first_block: 0,
            block_count: 0,
            size: 0,
            name_len: 0,
            name: [0u8; MAX_NAME],
        }
    }

    pub fn is_free(&self) -> bool {
        self.kind == KIND_FREE
    }

    pub fn is_dir(&self) -> bool {
        self.kind == KIND_DIR
    }

    pub fn name_str(&self) -> &str {
        let n = (self.name_len as usize).min(MAX_NAME);
        core::str::from_utf8(&self.name[..n]).unwrap_or("?")
    }

    fn set_name(&mut self, name: &str) {
        self.name = [0u8; MAX_NAME];
        let b = name.as_bytes();
        let n = b.len().min(MAX_NAME);
        self.name[..n].copy_from_slice(&b[..n]);
        self.name_len = n as u32;
    }
}

#[derive(Clone, Copy)]
pub struct Geometry {
    pub data_start: u32,
    pub data_blocks: u32,
    pub inode_count: u32,
    pub root: u32,
    pub bitmap_lba: u32,
    pub inode_lba: u32,
}

static mut GEOM: Geometry = Geometry {
    data_start: 0,
    data_blocks: 0,
    inode_count: 0,
    root: ROOT_INODE,
    bitmap_lba: 0,
    inode_lba: 0,
};
static mut READY: bool = false;

/// In-memory copy of the allocation bitmap: one bit per data block.
static mut BLOCK_BITS: [u8; (MAX_BLOCKS / 8) as usize] = [0u8; (MAX_BLOCKS / 8) as usize];
/// One bit per inode.
static mut INODE_BITS: [u8; (INODE_COUNT / 8) as usize] = [0u8; (INODE_COUNT / 8) as usize];

fn bit_get(bits: &[u8], i: u32) -> bool {
    let byte = (i / 8) as usize;
    let bit = (i % 8) as u8;
    byte < bits.len() && bits[byte] & (1 << bit) != 0
}

fn bit_set(bits: &mut [u8], i: u32, v: bool) {
    let byte = (i / 8) as usize;
    let bit = (i % 8) as u8;
    if byte < bits.len() {
        if v {
            bits[byte] |= 1 << bit;
        } else {
            bits[byte] &= !(1 << bit);
        }
    }
}

fn block_used(i: u32) -> bool {
    unsafe { bit_get(&BLOCK_BITS, i) }
}

fn set_block_used(i: u32, v: bool) {
    unsafe { bit_set(&mut BLOCK_BITS, i, v) }
}

fn inode_used(i: u32) -> bool {
    unsafe { bit_get(&INODE_BITS, i) }
}

fn set_inode_used(i: u32, v: bool) {
    unsafe { bit_set(&mut INODE_BITS, i, v) }
}

// --- serialisation -------------------------------------------------------

fn sector_of_inode(index: u32) -> (u32, usize) {
    let g = unsafe { GEOM };
    let per = 512 / INODE_SIZE;
    (g.inode_lba + index / per, (index % per) as usize * INODE_SIZE as usize)
}

fn read_inode(index: u32) -> Result<Inode, FsError> {
    let g = unsafe { GEOM };
    if index >= g.inode_count {
        return Err(FsError::NotFound);
    }
    let (sector, off) = sector_of_inode(index);
    let mut buf = [0u8; 512];
    storage::read(sector, 1, &mut buf).map_err(|_| FsError::Io)?;

    let rd = |o: usize| u32::from_le_bytes([buf[o], buf[o + 1], buf[o + 2], buf[o + 3]]);
    let mut ino = Inode::empty();
    ino.kind = rd(off);
    ino.parent = rd(off + 4);
    ino.first_block = rd(off + 8);
    ino.block_count = rd(off + 12);
    ino.size = rd(off + 16);
    ino.name_len = rd(off + 24).min(MAX_NAME as u32);
    let n = ino.name_len as usize;
    ino.name[..n].copy_from_slice(&buf[off + 28..off + 28 + n]);
    Ok(ino)
}

fn write_inode(index: u32, ino: &Inode) -> Result<(), FsError> {
    let g = unsafe { GEOM };
    if index >= g.inode_count {
        return Err(FsError::NotFound);
    }
    let (sector, off) = sector_of_inode(index);
    let mut buf = [0u8; 512];
    storage::read(sector, 1, &mut buf).map_err(|_| FsError::Io)?;

    let put = |buf: &mut [u8; 512], o: usize, v: u32| {
        buf[o..o + 4].copy_from_slice(&v.to_le_bytes());
    };
    put(&mut buf, off, ino.kind);
    put(&mut buf, off + 4, ino.parent);
    put(&mut buf, off + 8, ino.first_block);
    put(&mut buf, off + 12, ino.block_count);
    put(&mut buf, off + 16, ino.size);
    put(&mut buf, off + 20, 0);
    put(&mut buf, off + 24, ino.name_len.min(MAX_NAME as u32));
    // Clear the name area so a shorter name cannot inherit stale bytes.
    for k in 0..MAX_NAME {
        buf[off + 28 + k] = 0;
    }
    let n = ino.name_len.min(MAX_NAME as u32) as usize;
    buf[off + 28..off + 28 + n].copy_from_slice(&ino.name[..n]);

    storage::write(sector, 1, &buf).map_err(|_| FsError::Io)?;
    Ok(())
}

fn super_checksum(data_start: u32, data_blocks: u32, inode_count: u32, root: u32) -> u32 {
    let mut h: u32 = 0x811C_9DC5;
    for w in [BLOCK_SIZE, VERSION, data_start, data_blocks, inode_count, root] {
        for b in w.to_le_bytes() {
            h ^= b as u32;
            h = h.wrapping_mul(0x0100_0193);
        }
    }
    h
}

/// Persist the in-memory bitmaps to disk.
fn flush_bitmaps() -> Result<(), FsError> {
    let g = unsafe { GEOM };
    let block_bytes = (g.data_blocks as usize + 7) / 8;
    let sectors = (((block_bytes + 3) / 4 + 511) / 512) as u32;
    let bits = unsafe { core::slice::from_raw_parts(core::ptr::addr_of!(BLOCK_BITS) as *const u8, block_bytes) };

    let mut buf = [0u8; 512];
    for s in 0..sectors.max(1) {
        buf = [0u8; 512];
        let start = (s * 512) as usize;
        for k in 0..512 {
            if start + k < block_bytes {
                buf[k] = bits[start + k];
            }
        }
        storage::write(g.bitmap_lba + s, 1, &buf).map_err(|_| FsError::Io)?;
    }

    // The inode bitmap shares the last sector of the block bitmap run: it is
    // only 128 bytes for 1024 inodes, so it fits without its own allocation.
    let inode_bytes = (g.inode_count as usize + 7) / 8;
    let ib = unsafe { core::slice::from_raw_parts(core::ptr::addr_of!(INODE_BITS) as *const u8, inode_bytes) };
    buf = [0u8; 512];
    buf[..inode_bytes].copy_from_slice(ib);
    storage::write(g.bitmap_lba + sectors, 1, &buf).map_err(|_| FsError::Io)?;
    Ok(())
}

fn load_bitmaps() -> Result<(), FsError> {
    let g = unsafe { GEOM };
    let block_bytes = (g.data_blocks as usize + 7) / 8;
    let sectors = (((block_bytes + 3) / 4 + 511) / 512) as u32;
    let dst = unsafe { core::slice::from_raw_parts_mut(core::ptr::addr_of_mut!(BLOCK_BITS) as *mut u8, (MAX_BLOCKS / 8) as usize) };
    for b in dst.iter_mut() {
        *b = 0;
    }

    let mut buf = [0u8; 512];
    for s in 0..sectors.max(1) {
        storage::read(g.bitmap_lba + s, 1, &mut buf).map_err(|_| FsError::Io)?;
        let start = (s * 512) as usize;
        for k in 0..512 {
            if start + k < block_bytes && start + k < dst.len() {
                dst[start + k] = buf[k];
            }
        }
    }

    let inode_bytes = (g.inode_count as usize + 7) / 8;
    storage::read(g.bitmap_lba + sectors, 1, &mut buf).map_err(|_| FsError::Io)?;
    let ib = unsafe { core::slice::from_raw_parts_mut(core::ptr::addr_of_mut!(INODE_BITS) as *mut u8, (INODE_COUNT / 8) as usize) };
    for b in ib.iter_mut() {
        *b = 0;
    }
    ib[..inode_bytes].copy_from_slice(&buf[..inode_bytes]);
    Ok(())
}

// --- volume lifecycle ----------------------------------------------------

/// Create a fresh volume. Destroys any existing files.
pub fn format() -> Result<u32, FsError> {
    let capacity = storage::capacity_sectors();
    if capacity == 0 {
        return Err(FsError::NoDisk);
    }
    if storage::current() == storage::Backend::Mem {
        storage::clear_mem();
    }

    let super_lba = VOLUME_START_LBA;
    let inode_lba = super_lba + 2;
    let inode_sectors = (INODE_COUNT * INODE_SIZE + 511) / 512;
    let data_start = inode_lba + inode_sectors;
    if capacity <= data_start {
        return Err(FsError::NoSpace);
    }
    let data_blocks = ((capacity - data_start) / (BLOCK_SIZE / storage::SECTOR_SIZE)).min(MAX_BLOCKS);
    if data_blocks == 0 {
        return Err(FsError::NoSpace);
    }

    // Bitmap: one bit per data block, plus the inode bitmap in the next sector.
    let bitmap_bytes = (data_blocks as usize + 7) / 8;
    let bitmap_sectors = ((bitmap_bytes + 511) / 512 + 1) as u32;
    let inode_lba2 = super_lba + 1 + bitmap_sectors;

    // Recompute now that the bitmap size is known.
    let inode_sectors = (INODE_COUNT * INODE_SIZE + 511) / 512;
    let data_start2 = inode_lba2 + inode_sectors;
    if capacity <= data_start2 {
        return Err(FsError::NoSpace);
    }
    let data_blocks2 =
        ((capacity - data_start2) / (BLOCK_SIZE / storage::SECTOR_SIZE)).min(MAX_BLOCKS);

    let ck = super_checksum(data_start2, data_blocks2, INODE_COUNT, ROOT_INODE);
    let mut sb = [0u8; 512];
    sb[0..8].copy_from_slice(MAGIC);
    sb[8..12].copy_from_slice(&VERSION.to_le_bytes());
    sb[12..16].copy_from_slice(&BLOCK_SIZE.to_le_bytes());
    sb[16..20].copy_from_slice(&data_start2.to_le_bytes());
    sb[20..24].copy_from_slice(&data_blocks2.to_le_bytes());
    sb[24..28].copy_from_slice(&INODE_COUNT.to_le_bytes());
    sb[28..32].copy_from_slice(&ROOT_INODE.to_le_bytes());
    sb[32..36].copy_from_slice(&ck.to_le_bytes());
    sb[36..40].copy_from_slice(&super_lba.to_le_bytes());
    sb[40..44].copy_from_slice(&(super_lba + 1).to_le_bytes());
    sb[44..48].copy_from_slice(&inode_lba2.to_le_bytes());
    storage::write(super_lba, 1, &sb).map_err(|_| FsError::Io)?;

    unsafe {
        GEOM = Geometry {
            data_start: data_start2,
            data_blocks: data_blocks2,
            inode_count: INODE_COUNT,
            root: ROOT_INODE,
            bitmap_lba: super_lba + 1,
            inode_lba: inode_lba2,
        };
        READY = true;
    }

    // Clear the inode table.
    let zero = [0u8; 512];
    for s in 0..inode_sectors {
        storage::write(inode_lba2 + s, 1, &zero).map_err(|_| FsError::Io)?;
    }

    // Fresh bitmaps: everything free except the root inode.
    let bb = unsafe { core::slice::from_raw_parts_mut(core::ptr::addr_of_mut!(BLOCK_BITS) as *mut u8, (MAX_BLOCKS / 8) as usize) };
    for b in bb.iter_mut() {
        *b = 0;
    }
    let ib = unsafe { core::slice::from_raw_parts_mut(core::ptr::addr_of_mut!(INODE_BITS) as *mut u8, (INODE_COUNT / 8) as usize) };
    for b in ib.iter_mut() {
        *b = 0;
    }
    set_inode_used(ROOT_INODE, true);
    flush_bitmaps()?;

    // Root directory.
    let mut root = Inode::empty();
    root.set_name("/");
    root.kind = KIND_DIR;
    root.parent = NO_PARENT;
    write_inode(ROOT_INODE, &root)?;

    let _ = inode_lba;
    Ok(data_blocks2)
}

/// Mount an existing volume. Returns false when none is present.
pub fn mount() -> bool {
    unsafe { READY = false };
    if storage::capacity_sectors() == 0 {
        return false;
    }

    let super_lba = VOLUME_START_LBA;
    let mut sb = [0u8; 512];
    if storage::read(super_lba, 1, &mut sb).is_err() {
        return false;
    }
    if &sb[0..8] != MAGIC {
        return false;
    }

    let rd = |o: usize| u32::from_le_bytes([sb[o], sb[o + 1], sb[o + 2], sb[o + 3]]);
    let version = rd(8);
    let block_size = rd(12);
    let data_start = rd(16);
    let data_blocks = rd(20);
    let inode_count = rd(24);
    let root = rd(28);
    let ck = rd(32);
    let bitmap_lba = rd(40);
    let inode_lba = rd(44);

    if version != VERSION || block_size != BLOCK_SIZE {
        return false;
    }
    if ck != super_checksum(data_start, data_blocks, inode_count, root) {
        return false;
    }
    if inode_count == 0 || inode_count > INODE_COUNT || root >= inode_count {
        return false;
    }
    if data_blocks == 0 || data_blocks > MAX_BLOCKS || bitmap_lba == 0 || inode_lba == 0 {
        return false;
    }

    unsafe {
        GEOM = Geometry { data_start, data_blocks, inode_count, root, bitmap_lba, inode_lba };
        READY = true;
    }
    if load_bitmaps().is_err() {
        unsafe { READY = false };
        return false;
    }
    true
}

pub fn mounted() -> bool {
    unsafe { READY }
}

pub fn geometry() -> Geometry {
    unsafe { GEOM }
}

// --- lookups -------------------------------------------------------------

/// Compare two names, ignoring ASCII case. Shell commands should not care about
/// whether the user typed `Notes.txt` or `notes.txt`.
fn name_matches(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.bytes().zip(b.bytes()).all(|(x, y)| x.to_ascii_lowercase() == y.to_ascii_lowercase())
}

/// Find a child of `parent` by name.
pub fn lookup(parent: u32, name: &str) -> Option<u32> {
    let g = unsafe { GEOM };
    if !unsafe { READY } {
        return None;
    }
    for i in 0..g.inode_count {
        if !inode_used(i) {
            continue;
        }
        if let Ok(ino) = read_inode(i) {
            if !ino.is_free() && ino.parent == parent && name_matches(ino.name_str(), name) {
                return Some(i);
            }
        }
    }
    None
}

fn alloc_inode() -> Option<u32> {
    let g = unsafe { GEOM };
    for i in 0..g.inode_count {
        if !inode_used(i) {
            set_inode_used(i, true);
            return Some(i);
        }
    }
    None
}

/// Allocate `count` free data blocks and return the first.
fn alloc_blocks(count: u32) -> Option<u32> {
    let g = unsafe { GEOM };
    if count == 0 {
        return Some(0);
    }
    let mut first = None;
    let mut run = 0u32;
    let mut start = 0u32;
    for i in 0..g.data_blocks {
        if !block_used(i) {
            if run == 0 {
                start = i;
            }
            run += 1;
            if run == count {
                first = Some(start);
                break;
            }
        } else {
            run = 0;
        }
    }
    let Some(base) = first else {
        return None;
    };
    for k in 0..count {
        set_block_used(base + k, true);
    }
    Some(base)
}

fn free_blocks(first: u32, count: u32) {
    for k in 0..count {
        set_block_used(first + k, false);
    }
}

fn lba_of_block(block: u32) -> u32 {
    let g = unsafe { GEOM };
    g.data_start + block * (BLOCK_SIZE / storage::SECTOR_SIZE)
}

// --- operations ----------------------------------------------------------

fn check_name(name: &str) -> Result<(), FsError> {
    if name.is_empty() || name == "/" {
        return Err(FsError::NotFound);
    }
    if name.len() > MAX_NAME {
        return Err(FsError::NameTooLong);
    }
    if name.contains('/') {
        return Err(FsError::NotFound);
    }
    Ok(())
}

/// Create a file and write `data` to it.
pub fn create_file(parent: u32, name: &str, data: &[u8]) -> Result<u32, FsError> {
    check_name(name)?;
    if lookup(parent, name).is_some() {
        return Err(FsError::NameInUse);
    }
    let pin = read_inode(parent)?;
    if !pin.is_dir() {
        return Err(FsError::NotADirectory);
    }

    let idx = alloc_inode().ok_or(FsError::NoSpace)?;
    let blocks = if data.is_empty() { 0 } else { (data.len() as u32 + BLOCK_SIZE - 1) / BLOCK_SIZE };
    let first = if blocks == 0 {
        0
    } else {
        match alloc_blocks(blocks) {
            Some(v) => v,
            None => {
                set_inode_used(idx, false);
                return Err(FsError::NoSpace);
            }
        }
    };

    if blocks > 0 {
        let start_lba = lba_of_block(first);
        let sectors = blocks * (BLOCK_SIZE / storage::SECTOR_SIZE);
        let mut buf = [0u8; 512];
        for s in 0..sectors {
            let off = (s * storage::SECTOR_SIZE) as usize;
            buf = [0u8; 512];
            if off < data.len() {
                let n = (data.len() - off).min(512);
                buf[..n].copy_from_slice(&data[off..off + n]);
            }
            storage::write(start_lba + s, 1, &buf).map_err(|_| FsError::Io)?;
        }
    }

    let mut ino = Inode::empty();
    ino.set_name(name);
    ino.kind = KIND_FILE;
    ino.parent = parent;
    ino.first_block = first;
    ino.block_count = blocks;
    ino.size = data.len() as u32;
    write_inode(idx, &ino)?;
    let _ = flush_bitmaps();
    Ok(idx)
}

pub fn create_dir(parent: u32, name: &str) -> Result<u32, FsError> {
    check_name(name)?;
    if lookup(parent, name).is_some() {
        return Err(FsError::NameInUse);
    }
    let pin = read_inode(parent)?;
    if !pin.is_dir() {
        return Err(FsError::NotADirectory);
    }
    let idx = alloc_inode().ok_or(FsError::NoSpace)?;
    let mut ino = Inode::empty();
    ino.set_name(name);
    ino.kind = KIND_DIR;
    ino.parent = parent;
    write_inode(idx, &ino)?;
    let _ = flush_bitmaps();
    Ok(idx)
}

pub fn read_file(index: u32, out: &mut [u8]) -> Result<usize, FsError> {
    let ino = read_inode(index)?;
    if ino.is_dir() {
        return Err(FsError::IsADirectory);
    }
    let n = (ino.size as usize).min(out.len());
    if n == 0 {
        return Ok(0);
    }
    let start = lba_of_block(ino.first_block);
    let sectors = ((n as u32) + storage::SECTOR_SIZE - 1) / storage::SECTOR_SIZE;
    let mut buf = [0u8; 512];
    let mut written = 0usize;
    for s in 0..sectors {
        storage::read(start + s, 1, &mut buf).map_err(|_| FsError::Io)?;
        let take = (n - written).min(512);
        out[written..written + take].copy_from_slice(&buf[..take]);
        written += take;
        if written >= n {
            break;
        }
    }
    Ok(written)
}

/// Delete a file or empty directory, freeing its blocks and inode.
pub fn remove(index: u32) -> Result<(), FsError> {
    if index == ROOT_INODE {
        return Err(FsError::Protected);
    }
    let ino = read_inode(index)?;
    if ino.is_free() {
        return Err(FsError::NotFound);
    }
    if ino.is_dir() {
        let g = unsafe { GEOM };
        for i in 0..g.inode_count {
            if !inode_used(i) {
                continue;
            }
            if let Ok(child) = read_inode(i) {
                if !child.is_free() && child.parent == index {
                    return Err(FsError::NotEmpty);
                }
            }
        }
    }

    // Give the blocks back before the inode disappears, so the bitmap and the
    // inode table never disagree about what is free.
    if ino.block_count > 0 {
        free_blocks(ino.first_block, ino.block_count);
    }

    let blank = Inode::empty();
    write_inode(index, &blank)?;
    set_inode_used(index, false);
    let _ = flush_bitmaps();
    Ok(())
}

pub fn list(parent: u32, mut f: impl FnMut(u32, &Inode)) {
    let g = unsafe { GEOM };
    for i in 0..g.inode_count {
        if !inode_used(i) {
            continue;
        }
        if let Ok(ino) = read_inode(i) {
            if !ino.is_free() && ino.parent == parent {
                f(i, &ino);
            }
        }
    }
}

pub fn used_bytes() -> u32 {
    let g = unsafe { GEOM };
    let mut n = 0u32;
    for i in 0..g.inode_count {
        if !inode_used(i) {
            continue;
        }
        if let Ok(ino) = read_inode(i) {
            if !ino.is_free() {
                n += ino.size;
            }
        }
    }
    n
}

pub fn used_inodes() -> u32 {
    let g = unsafe { GEOM };
    let mut n = 0u32;
    for i in 0..g.inode_count {
        if inode_used(i) {
            n += 1;
        }
    }
    n
}

pub fn used_blocks() -> u32 {
    let g = unsafe { GEOM };
    let mut n = 0u32;
    for i in 0..g.data_blocks {
        if block_used(i) {
            n += 1;
        }
    }
    n
}

pub fn available_blocks() -> u32 {
    let g = unsafe { GEOM };
    g.data_blocks.saturating_sub(used_blocks())
}

/// Read one inode for callers that need its metadata.
pub fn list_get(index: u32) -> Result<Inode, FsError> {
    read_inode(index)
}
