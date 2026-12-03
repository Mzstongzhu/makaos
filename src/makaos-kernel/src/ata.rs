//! ATA (IDE) disk driver using programmed I/O.
//!
//! Why ATA PIO rather than AHCI or NVMe: the PIO interface needs no DMA
//! descriptors, no memory allocation, and no bus enumeration. It talks to the
//! disk through eight I/O ports, which is exactly the level of machinery a
//! small kernel can own outright.
//!
//! Primary bus port layout (all relative to the command block base 0x1F0):
//!
//!     0x1F0  data      16-bit data register
//!     0x1F1  error / features
//!     0x1F2  sector count
//!     0x1F3  LBA low
//!     0x1F4  LBA mid
//!     0x1F5  LBA high
//!     0x1F6  drive / head
//!     0x1F7  status / command
//!
//! Every operation is:
//!
//!   1. select the drive and the top four LBA bits
//!   2. wait until the device is not busy
//!   3. program sector count and the low 24 LBA bits
//!   4. issue READ SECTORS (0x20) or WRITE SECTORS (0x30)
//!   5. for each sector, wait for DRQ and move 256 words
//!
//! Timing matters: after each command the device asserts BSY and then DRQ.
//! Reading a port while BSY is set returns garbage, so every wait loop checks
//! status before touching the data register. A 400ns delay (four reads of the
//! alternate status port) is required after drive selection before the status
//! is meaningful.

use crate::port::{inb, inw, outb};

/// Command block base (primary bus, master drive).
const CMD_BASE: u16 = 0x1F0;

const REG_DATA: u16 = CMD_BASE;
const REG_ERROR: u16 = CMD_BASE + 1;
const REG_SECCOUNT0: u16 = CMD_BASE + 2;
const REG_LBA0: u16 = CMD_BASE + 3;
const REG_LBA1: u16 = CMD_BASE + 4;
const REG_LBA2: u16 = CMD_BASE + 5;
const REG_DRIVE: u16 = CMD_BASE + 6;
const REG_STATUS: u16 = CMD_BASE + 7;
const REG_COMMAND: u16 = CMD_BASE + 7;
const REG_ALT_STATUS: u16 = 0x3F6;

const CMD_READ_SECTORS: u8 = 0x20;
const CMD_WRITE_SECTORS: u8 = 0x30;
const CMD_CACHE_FLUSH: u8 = 0xE7;
const CMD_IDENTIFY: u8 = 0xEC;

const STATUS_ERR: u8 = 1 << 0;
const STATUS_DRQ: u8 = 1 << 3;
const STATUS_DF: u8 = 1 << 5;
const STATUS_BSY: u8 = 1 << 7;

pub const SECTOR_SIZE: u32 = 512;

/// Result of a disk operation.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DiskError {
    NoDevice,
    Timeout,
    DeviceFault,
}

/// A detected ATA disk.
#[derive(Clone, Copy)]
pub struct Disk {
    pub present: bool,
    /// Number of 28-bit addressable sectors.
    pub sectors: u32,
}

static mut DISK: Disk = Disk { present: false, sectors: 0 };

fn status() -> u8 {
    unsafe { inb(REG_STATUS) }
}

/// Read the alternate status port four times to give the device ~400ns.
fn delay_400ns() {
    for _ in 0..4 {
        unsafe {
            let _ = inb(REG_ALT_STATUS);
        }
    }
}

/// Wait until BSY clears. Returns the final status, or `None` on timeout.
fn wait_not_busy() -> Option<u8> {
    for _ in 0..1_000_000u32 {
        let s = status();
        if s & STATUS_BSY == 0 {
            return Some(s);
        }
    }
    None
}

/// Wait until the device is ready to transfer a sector.
fn wait_for_drq() -> Option<u8> {
    for _ in 0..1_000_000u32 {
        let s = status();
        if s & STATUS_BSY != 0 {
            continue;
        }
        if s & STATUS_ERR != 0 || s & STATUS_DF != 0 {
            return None;
        }
        if s & STATUS_DRQ != 0 {
            return Some(s);
        }
    }
    None
}

/// Probe for a disk on the primary bus, master position.
///
/// Returns whether a device answered. Safe to call more than once.
pub fn init() -> bool {
    unsafe {
        // Select master drive.
        outb(REG_DRIVE, 0xA0);
        delay_400ns();

        // A floating bus reads 0xFF; a real device clears BSY.
        if status() == 0xFF {
            DISK = Disk { present: false, sectors: 0 };
            return false;
        }

        if wait_not_busy().is_none() {
            DISK = Disk { present: false, sectors: 0 };
            return false;
        }

        outb(REG_SECCOUNT0, 0);
        outb(REG_LBA0, 0);
        outb(REG_LBA1, 0);
        outb(REG_LBA2, 0);
        outb(REG_COMMAND, CMD_IDENTIFY);
        delay_400ns();

        let st = status();
        if st == 0 || status() == 0xFF {
            // No drive attached.
            DISK = Disk { present: false, sectors: 0 };
            return false;
        }

        // Wait for the device to publish its parameter block.
        let mut ready = false;
        for _ in 0..1_000_000u32 {
            let s = status();
            if s == 0 {
                break;
            }
            if s & STATUS_ERR != 0 {
                break;
            }
            if s & STATUS_DRQ != 0 {
                ready = true;
                break;
            }
        }
        if !ready {
            DISK = Disk { present: false, sectors: 0 };
            return false;
        }

        // Read the 256-word IDENTIFY block; words 60-61 hold the 28-bit
        // sector count, low word first.
        let mut ident = [0u16; 256];
        for w in ident.iter_mut() {
            *w = inw(REG_DATA);
        }

        let lba_lo = ident[60] as u32;
        let lba_hi = ident[61] as u32;
        let sectors = lba_lo | (lba_hi << 16);

        DISK = Disk { present: sectors > 0, sectors };
        DISK.present
    }
}

/// The detected disk (by copy).
pub fn disk() -> Disk {
    unsafe { DISK }
}

/// Read `count` sectors of `buf` starting at LBA `lba`.
pub fn read_sectors(lba: u32, count: u8, buf: &mut [u8]) -> Result<(), DiskError> {
    let need = count as usize * SECTOR_SIZE as usize;
    if buf.len() < need {
        return Err(DiskError::DeviceFault);
    }
    let d = disk();
    if !d.present {
        return Err(DiskError::NoDevice);
    }

    unsafe {
        // Drive select plus the top four LBA bits.
        outb(REG_DRIVE, 0xE0 | ((lba >> 24) & 0x0F) as u8);
        delay_400ns();

        if wait_not_busy().is_none() {
            return Err(DiskError::Timeout);
        }

        outb(REG_SECCOUNT0, count);
        outb(REG_LBA0, (lba & 0xFF) as u8);
        outb(REG_LBA1, ((lba >> 8) & 0xFF) as u8);
        outb(REG_LBA2, ((lba >> 16) & 0xFF) as u8);
        outb(REG_COMMAND, CMD_READ_SECTORS);

        for s in 0..count as usize {
            if wait_for_drq().is_none() {
                return Err(DiskError::Timeout);
            }
            let base = s * SECTOR_SIZE as usize;
            for w in 0..(SECTOR_SIZE as usize / 2) {
                let v = inw(REG_DATA);
                buf[base + w * 2] = (v & 0xFF) as u8;
                buf[base + w * 2 + 1] = (v >> 8) as u8;
            }
        }
    }
    Ok(())
}

/// Write `count` sectors from `buf` starting at LBA `lba`, then flush.
pub fn write_sectors(lba: u32, count: u8, buf: &[u8]) -> Result<(), DiskError> {
    let need = count as usize * SECTOR_SIZE as usize;
    if buf.len() < need {
        return Err(DiskError::DeviceFault);
    }
    let d = disk();
    if !d.present {
        return Err(DiskError::NoDevice);
    }

    unsafe {
        outb(REG_DRIVE, 0xE0 | ((lba >> 24) & 0x0F) as u8);
        delay_400ns();

        if wait_not_busy().is_none() {
            return Err(DiskError::Timeout);
        }

        outb(REG_SECCOUNT0, count);
        outb(REG_LBA0, (lba & 0xFF) as u8);
        outb(REG_LBA1, ((lba >> 8) & 0xFF) as u8);
        outb(REG_LBA2, ((lba >> 16) & 0xFF) as u8);
        outb(REG_COMMAND, CMD_WRITE_SECTORS);

        for s in 0..count as usize {
            if wait_not_busy().is_none() {
                return Err(DiskError::Timeout);
            }
            // A write is ready when BSY clears; DRQ follows immediately after.
            for _ in 0..1_000_000u32 {
                let st = status();
                if st & STATUS_BSY == 0 && st & STATUS_DRQ != 0 {
                    break;
                }
                if st & (STATUS_ERR | STATUS_DF) != 0 {
                    return Err(DiskError::DeviceFault);
                }
            }
            let base = s * SECTOR_SIZE as usize;
            for w in 0..(SECTOR_SIZE as usize / 2) {
                let lo = buf[base + w * 2] as u16;
                let hi = buf[base + w * 2 + 1] as u16;
                crate::port::outw(REG_DATA, lo | (hi << 8));
            }
        }

        // Make sure the data reaches the medium before anyone reads it back.
        outb(REG_COMMAND, CMD_CACHE_FLUSH);
        let _ = wait_not_busy();
    }
    Ok(())
}

/// Read the device error register, for diagnostics.
pub fn last_error() -> u8 {
    unsafe { inb(REG_ERROR) }
}

/// Diagnostic: report what the ATA port actually answers at each step.
pub fn probe_diagnostic() {
    use crate::port::{inb, outb};
    let mut s = crate::text::String::from_str("ata: status before select=0x");
    s.push_hex(unsafe { inb(0x1F7) } as u64, 2);
    crate::serial::log(s.as_str());

    unsafe {
        outb(0x1F6, 0xA0);
    }
    for _ in 0..4 {
        unsafe { let _ = inb(0x3F6); }
    }
    let mut s = crate::text::String::from_str("ata: status after select=0x");
    s.push_hex(unsafe { inb(0x1F7) } as u64, 2);
    crate::serial::log(s.as_str());

    unsafe {
        outb(0x1F2, 0);
        outb(0x1F3, 0);
        outb(0x1F4, 0);
        outb(0x1F5, 0);
        outb(0x1F7, 0xEC);
    }
    for i in 0..8 {
        let st = unsafe { inb(0x1F7) };
        let mut s = crate::text::String::from_str("ata: identify status[");
        s.push_u32(i);
        s.push_str("]=0x");
        s.push_hex(st as u64, 2);
        crate::serial::log(s.as_str());
        if st & 0x80 == 0 && (st & 0x08 != 0 || st & 0x01 != 0) {
            break;
        }
    }
}


/// Diagnostic: report the primary-bus status register, so it is obvious
/// whether a legacy IDE controller exists at all (0xFF means the bus is
/// floating, i.e. there is no IDE controller -- q35 is AHCI-only).
pub fn probe_status() -> u8 {
    unsafe { inb(REG_STATUS) }
}
