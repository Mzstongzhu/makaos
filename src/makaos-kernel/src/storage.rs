//! Storage backend abstraction.
//!
//! The filesystem logic in `mkfs.rs` is written against two operations: read a
//! run of 512-byte sectors and write a run of sectors. Everything else --
//! superblocks, inode tables, directories, paths -- is pure logic on top.
//!
//! That split lets the same filesystem code run on two very different
//! substrates:
//!
//!  * `Mem`   a fixed RAM arena, always available, contents lost on reboot
//!  * `Ahci`  a real SATA disk through `ahci.rs`, persistent
//!
//! `get()` returns whichever backend `select()` last chose. The RAM backend is
//! the fallback so the shell always has a working filesystem to demonstrate,
//! even on a machine with no disk or with a controller the driver cannot yet
//! drive.

use crate::ahci;

pub const SECTOR_SIZE: u32 = 512;

/// Which substrate the filesystem is talking to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Backend {
    None,
    Mem,
    Disk,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum IoError {
    NoBackend,
    OutOfRange,
    DeviceFault,
}

/// The RAM arena. 512 KiB is enough for a 256 KiB volume plus the superblock
/// and inode table, and it costs nothing when unused because it lives in .bss.
// 64 MiB of RAM arena: enough that the filesystem's fixed 8 MiB volume start
// (which keeps MKFS clear of any boot loader on a real disk) leaves plenty of
// room for files.
const MEM_SECTORS: u32 = 131072;

#[repr(C, align(4096))]
struct Arena([u8; (MEM_SECTORS as usize) * (SECTOR_SIZE as usize)]);

static mut ARENA: Arena = Arena([0u8; (MEM_SECTORS as usize) * (SECTOR_SIZE as usize)]);
static mut CURRENT: Backend = Backend::None;
static mut MEM_FORMATTED: bool = false;

/// Choose the backend the filesystem should use.
pub fn select(b: Backend) {
    unsafe { CURRENT = b };
}

/// The backend currently in use.
pub fn current() -> Backend {
    unsafe { CURRENT }
}

/// Total sectors the active backend offers.
pub fn capacity_sectors() -> u32 {
    match current() {
        Backend::Mem => MEM_SECTORS,
        Backend::Disk => {
            let a = ahci::disk();
            if a.present {
                return a.sectors as u32;
            }
            let p = crate::ata::disk();
            if p.present {
                p.sectors
            } else {
                0
            }
        }
        Backend::None => 0,
    }
}

/// Read `count` sectors starting at `lba` into `buf`.
pub fn read(lba: u32, count: u16, buf: &mut [u8]) -> Result<(), IoError> {
    let need = count as usize * SECTOR_SIZE as usize;
    if buf.len() < need {
        return Err(IoError::OutOfRange);
    }
    match current() {
        Backend::None => Err(IoError::NoBackend),
        Backend::Mem => {
            if lba as u64 + count as u64 > MEM_SECTORS as u64 {
                return Err(IoError::OutOfRange);
            }
            let base = lba as usize * SECTOR_SIZE as usize;
            unsafe {
                let src = core::ptr::addr_of!(ARENA) as *const u8;
                for i in 0..need {
                    buf[i] = core::ptr::read_volatile(src.add(base + i));
                }
            }
            Ok(())
        }
        Backend::Disk => {
            if ahci::disk().present {
                return ahci::read_sectors(lba as u64, count, buf).map_err(|_| IoError::DeviceFault);
            }
            crate::ata::read_sectors(lba, count as u8, buf).map_err(|_| IoError::DeviceFault)
        }
    }
}

/// Write `count` sectors starting at `lba` from `buf`.
pub fn write(lba: u32, count: u16, buf: &[u8]) -> Result<(), IoError> {
    let need = count as usize * SECTOR_SIZE as usize;
    if buf.len() < need {
        return Err(IoError::OutOfRange);
    }
    match current() {
        Backend::None => Err(IoError::NoBackend),
        Backend::Mem => {
            if lba as u64 + count as u64 > MEM_SECTORS as u64 {
                return Err(IoError::OutOfRange);
            }
            let base = lba as usize * SECTOR_SIZE as usize;
            unsafe {
                let dst = core::ptr::addr_of_mut!(ARENA) as *mut u8;
                for i in 0..need {
                    core::ptr::write_volatile(dst.add(base + i), buf[i]);
                }
            }
            Ok(())
        }
        Backend::Disk => {
            if ahci::disk().present {
                return ahci::write_sectors(lba as u64, count, buf).map_err(|_| IoError::DeviceFault);
            }
            crate::ata::write_sectors(lba, count as u8, buf).map_err(|_| IoError::DeviceFault)
        }
    }
}

/// True when the RAM arena currently holds a formatted volume.
pub fn mem_formatted() -> bool {
    unsafe { MEM_FORMATTED }
}

pub fn set_mem_formatted(v: bool) {
    unsafe { MEM_FORMATTED = v }
}

/// Wipe the RAM arena so a format always starts from a known state.
pub fn clear_mem() {
    unsafe {
        let dst = core::ptr::addr_of_mut!(ARENA) as *mut u8;
        for i in 0..(MEM_SECTORS as usize) * (SECTOR_SIZE as usize) {
            core::ptr::write_volatile(dst.add(i), 0);
        }
    }
}
