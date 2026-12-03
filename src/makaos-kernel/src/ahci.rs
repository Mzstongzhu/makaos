//! AHCI (SATA) disk driver.
//!
//! Design rationale
//! ----------------
//! The legacy ATA PIO interface at ports 0x1F0..0x1F7 exists only on machines
//! with an IDE controller (i440fx, older hardware). Modern platforms -- QEMU's
//! `q35`, and anything with an ICH9 or later chipset -- expose SATA only
//! through AHCI, with memory-mapped registers and bus-master DMA.
//!
//! Rules that break naive implementations
//! --------------------------------------
//! 1. **Every address is physical.** AHCI performs DMA. MAKAOS runs at
//!    0xFFFFFFFF80000000, so a Rust `&static` is a virtual address the
//!    controller cannot dereference. `requests::phys_addr_of` converts.
//!
//! 2. **GHC.AE gates the port registers.** With AE clear, PORT_SIG reads
//!    0xFFFFFFFF even on a port with a disk attached. AE must be set, and
//!    confirmed, before any per-port register is touched.
//!
//! 3. **The PRDT pointer lives in the command table at offset 0x80**, not in
//!    the command list header. Writing it through the header corrupts the
//!    headers of the other command slots.
//!
//! Command lifecycle
//! -----------------
//! A command is described twice: a 32-byte header in the command list names
//! the command table and says how long the FIS is, and the table holds the FIS
//! followed by the PRDT. Issuing means setting bit 0 of PxCI; completion means
//! that bit clearing with TFD.BSY low.

use crate::port::{inl, outl};

pub const SECTOR_SIZE: u32 = 512;

const MAX_PORTS: u8 = 6;

// Generic host control registers, relative to ABAR.
const HBA_CAP: u64 = 0x00;
const HBA_GHC: u64 = 0x04;
const HBA_IS: u64 = 0x08;
const HBA_PI: u64 = 0x0C;
const HBA_VS: u64 = 0x10;

// Per-port registers, relative to PORT_BASE + port * 0x80.
const PORT_BASE: u64 = 0x100;
const PORT_CLB: u64 = 0x00;
const PORT_CLBU: u64 = 0x04;
const PORT_FB: u64 = 0x08;
const PORT_FBU: u64 = 0x0C;
const PORT_IS: u64 = 0x10;
const PORT_CMD: u64 = 0x18;
const PORT_TFD: u64 = 0x20;
const PORT_SIG: u64 = 0x24;
const PORT_SSTS: u64 = 0x28;
const PORT_SERR: u64 = 0x30;
const PORT_CI: u64 = 0x38;

const PORT_CMD_ST: u32 = 1 << 0;
const PORT_CMD_SUD: u32 = 1 << 1;
const PORT_CMD_POD: u32 = 1 << 2;
const PORT_CMD_FRE: u32 = 1 << 4;
const PORT_CMD_FR: u32 = 1 << 14;
const PORT_CMD_CR: u32 = 1 << 15;

const GHC_AE: u32 = 1 << 31;

const TFD_BSY: u32 = 1 << 7;
const TFD_DRQ: u32 = 1 << 3;
const TFD_ERR: u32 = 1 << 0;

const SIG_ATA: u32 = 0x0000_0101;

const FIS_TYPE_REG_H2D: u8 = 0x27;
const ATA_CMD_READ_DMA_EX: u8 = 0x25;
const ATA_CMD_WRITE_DMA_EX: u8 = 0x35;
const ATA_CMD_IDENTIFY: u8 = 0xEC;
const ATA_CMD_FLUSH: u8 = 0xEA;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AhciError {
    NoDevice,
    Timeout,
    DeviceFault,
    BufferTooSmall,
    OutOfRange,
}

#[derive(Clone, Copy)]
pub struct Disk {
    pub present: bool,
    pub port: u8,
    pub sectors: u64,
}

static mut ABAR: u64 = 0;
static mut DISK: Disk = Disk { present: false, port: 0, sectors: 0 };
static mut READY: bool = false;

// --- DMA memory ---------------------------------------------------------
//
// Alignment follows the specification: the command list is 1 KiB aligned, the
// FIS receive area 256 B, the command table 128 B, and the DMA buffer a whole
// page so a PRDT run can never straddle a 4 GiB boundary.

#[repr(C, align(1024))]
struct CommandList([u8; 1024]);

#[repr(C, align(256))]
struct FisArea([u8; 256]);

#[repr(C, align(128))]
struct CommandTable([u8; 256]);

#[repr(C, align(4096))]
struct DmaBuf([u8; 4096]);

static mut CMD_LIST: CommandList = CommandList([0u8; 1024]);
static mut FIS_AREA: FisArea = FisArea([0u8; 256]);
static mut CMD_TABLE: CommandTable = CommandTable([0u8; 256]);
static mut DMA: DmaBuf = DmaBuf([0u8; 4096]);

fn cmd_list_virt() -> u64 {
    unsafe { core::ptr::addr_of!(CMD_LIST) as u64 }
}
fn fis_virt() -> u64 {
    unsafe { core::ptr::addr_of!(FIS_AREA) as u64 }
}
fn cmd_table_virt() -> u64 {
    unsafe { core::ptr::addr_of!(CMD_TABLE) as u64 }
}
fn dma_virt() -> u64 {
    unsafe { core::ptr::addr_of!(DMA) as u64 }
}

fn phys_of(virt: u64) -> u64 {
    crate::requests::phys_addr_of(virt)
}

// --- register access ----------------------------------------------------

fn mmio_read(off: u64) -> u32 {
    unsafe { core::ptr::read_volatile((ABAR + off) as *const u32) }
}

fn mmio_write(off: u64, v: u32) {
    unsafe { core::ptr::write_volatile((ABAR + off) as *mut u32, v) }
}

fn port_read(port: u8, reg: u64) -> u32 {
    mmio_read(PORT_BASE + port as u64 * 0x80 + reg)
}

fn port_write(port: u8, reg: u64, v: u32) {
    mmio_write(PORT_BASE + port as u64 * 0x80 + reg, v);
}

fn spin_until(mut f: impl FnMut() -> bool) -> bool {
    for _ in 0..4_000_000u32 {
        if f() {
            return true;
        }
        core::hint::spin_loop();
    }
    false
}

// --- controller discovery -----------------------------------------------

fn read32(bus: u32, dev: u32, fun: u32, off: u32) -> u32 {
    let addr = (bus << 16) | (dev << 11) | (fun << 8) | (off & 0xFC);
    unsafe {
        outl(0xCF8, addr | 0x8000_0000);
        core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
        inl(0xCFC)
    }
}

/// Find an AHCI controller by PCI class code (0x01 / 0x06 / 0x01).
///
/// Every function is visited: the ICH9 SATA controller sits at 0:31.2 while
/// 0:31.1 does not exist, so stopping at the first absent function misses it.
fn find_controller() -> Option<u64> {
    for bus in 0..8u32 {
        for dev in 0..32u32 {
            for fun in 0..8u32 {
                if read32(bus, dev, fun, 0x00) == 0xFFFF_FFFF {
                    continue;
                }
                let class = read32(bus, dev, fun, 0x08);
                if (class >> 24) & 0xFF != 0x01
                    || (class >> 16) & 0xFF != 0x06
                    || (class >> 8) & 0xFF != 0x01
                {
                    continue;
                }
                let bar5 = read32(bus, dev, fun, 0x24);
                if bar5 == 0 || bar5 == 0xFFFF_FFFF {
                    continue;
                }
                let cmd = read32(bus, dev, fun, 0x04) | 0x0000_0006;
                unsafe {
                    outl(0xCF8, ((bus << 16) | (dev << 11) | (fun << 8) | 0x04) | 0x8000_0000);
                    core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
                    outl(0xCFC, cmd);
                }
                return Some((bar5 & 0xFFFF_FFF0) as u64);
            }
        }
    }
    None
}

// --- bring-up -----------------------------------------------------------

pub fn init(_phys_delta: u64) -> bool {
    unsafe {
        READY = false;
        DISK = Disk { present: false, port: 0, sectors: 0 };
    }

    let Some(abar) = find_controller() else {
        return false;
    };
    unsafe { ABAR = abar };

    mmio_write(HBA_GHC, mmio_read(HBA_GHC) | GHC_AE);
    if !spin_until(|| mmio_read(HBA_GHC) & GHC_AE != 0) {
        return false;
    }
    if mmio_read(HBA_CAP) == 0xFFFF_FFFF && mmio_read(HBA_VS) == 0xFFFF_FFFF {
        return false;
    }

    let pi = mmio_read(HBA_PI);
    for p in 0..MAX_PORTS {
        if pi & (1 << p) == 0 {
            continue;
        }
        let port = p as u8;
        if port_read(port, PORT_SIG) != SIG_ATA {
            continue;
        }
        if port_read(port, PORT_SSTS) & 0x0F != 3 {
            continue;
        }
        if setup_port(port).is_none() {
            continue;
        }
        let Some(sectors) = identify(port) else {
            continue;
        };
        unsafe {
            DISK = Disk { present: true, port, sectors };
            READY = true;
        }
        return true;
    }
    false
}

/// Point the port at its command list and FIS area, then start both engines.
fn setup_port(port: u8) -> Option<()> {
    let cmd = port_read(port, PORT_CMD);
    port_write(port, PORT_CMD, cmd & !(PORT_CMD_ST | PORT_CMD_FRE));
    if !spin_until(|| port_read(port, PORT_CMD) & (PORT_CMD_CR | PORT_CMD_FR) == 0) {
        return None;
    }

    port_write(port, PORT_SERR, 0xFFFF_FFFF);
    port_write(port, PORT_IS, 0xFFFF_FFFF);

    let cl = phys_of(cmd_list_virt());
    let fb = phys_of(fis_virt());
    let ct = phys_of(cmd_table_virt());

    port_write(port, PORT_CLB, cl as u32);
    port_write(port, PORT_CLBU, (cl >> 32) as u32);
    port_write(port, PORT_FB, fb as u32);
    port_write(port, PORT_FBU, (fb >> 32) as u32);

    unsafe {
        for i in 0..1024usize {
            core::ptr::write_volatile((cmd_list_virt() as *mut u8).add(i), 0);
        }
        for i in 0..256usize {
            core::ptr::write_volatile((fis_virt() as *mut u8).add(i), 0);
        }
        for i in 0..256usize {
            core::ptr::write_volatile((cmd_table_virt() as *mut u8).add(i), 0);
        }

        // Command header 0:
        //   dw0/dw1  command table base (physical)
        //   dw2      CFL = 5 dwords (a 20-byte command FIS)
        //   dw3      PRDTL = 1 entry
        let hdr = cmd_list_virt() as *mut u32;
        core::ptr::write_volatile(hdr, ct as u32);
        core::ptr::write_volatile(hdr.add(1), (ct >> 32) as u32);
        core::ptr::write_volatile(hdr.add(2), 5);
        core::ptr::write_volatile(hdr.add(3), 1);

        // The PRDT pointer belongs to the command *table*, at its offset 0x80.
        let tbl = cmd_table_virt() as *mut u32;
        let prdt_phys = phys_of(cmd_table_virt() + 0x80);
        core::ptr::write_volatile(tbl.add(0x80 / 4), prdt_phys as u32);
        core::ptr::write_volatile(tbl.add(0x80 / 4 + 1), (prdt_phys >> 32) as u32);
    }

    port_write(port, PORT_CMD, port_read(port, PORT_CMD) | PORT_CMD_POD | PORT_CMD_SUD);
    port_write(port, PORT_CMD, port_read(port, PORT_CMD) | PORT_CMD_ST | PORT_CMD_FRE);
    Some(())
}

/// Fill the host-to-device command FIS.
fn build_fis(command: u8, lba: u64, count: u16) {
    unsafe {
        let fis = cmd_table_virt() as *mut u8;
        for i in 0..64usize {
            core::ptr::write_volatile(fis.add(i), 0);
        }
        core::ptr::write_volatile(fis, FIS_TYPE_REG_H2D);
        core::ptr::write_volatile(fis.add(1), 0x80); // command register update
        core::ptr::write_volatile(fis.add(2), command);
        core::ptr::write_volatile(fis.add(4), (lba & 0xFF) as u8);
        core::ptr::write_volatile(fis.add(5), ((lba >> 8) & 0xFF) as u8);
        core::ptr::write_volatile(fis.add(6), ((lba >> 16) & 0xFF) as u8);
        core::ptr::write_volatile(fis.add(7), 0x40); // LBA mode
        core::ptr::write_volatile(fis.add(8), ((lba >> 24) & 0xFF) as u8);
        core::ptr::write_volatile(fis.add(9), ((lba >> 32) & 0xFF) as u8);
        core::ptr::write_volatile(fis.add(10), ((lba >> 40) & 0xFF) as u8);
        core::ptr::write_volatile(fis.add(12), (count & 0xFF) as u8);
        core::ptr::write_volatile(fis.add(13), ((count >> 8) & 0xFF) as u8);
    }
}

/// Program PRDT entry 0 to describe `bytes` at physical address `dma_phys`.
fn build_prdt(dma_phys: u64, bytes: u32) {
    unsafe {
        let prdt = (cmd_table_virt() + 0x80) as *mut u32;
        core::ptr::write_volatile(prdt, dma_phys as u32);
        core::ptr::write_volatile(prdt.add(1), (dma_phys >> 32) as u32);
        core::ptr::write_volatile(prdt.add(2), 0);
        // Byte count is stored as size-1; bit 31 asks for an interrupt when
        // the entry completes.
        let bc = if bytes == 0 { 0 } else { bytes - 1 };
        core::ptr::write_volatile(prdt.add(3), (bc & 0x003F_FFFF) | (1 << 31));
    }
}

/// Set the direction bit in the command header (bit 5 of dw2): set for writes.
fn set_direction(to_host: bool) {
    unsafe {
        let hdr = cmd_list_virt() as *mut u32;
        let dw2 = core::ptr::read_volatile(hdr.add(2));
        let dw2 = if to_host { dw2 & !(1 << 5) } else { dw2 | (1 << 5) };
        core::ptr::write_volatile(hdr.add(2), dw2);
    }
}

/// Wait for slot 0 to retire, then check the task file for errors.
fn wait_command(port: u8) -> bool {
    let finished = spin_until(|| {
        if port_read(port, PORT_TFD) & TFD_BSY != 0 {
            return false;
        }
        port_read(port, PORT_CI) & 1 == 0
    });
    if !finished {
        return false;
    }
    port_read(port, PORT_TFD) & TFD_ERR == 0
}

fn issue(port: u8) {
    port_write(port, PORT_IS, 0xFFFF_FFFF);
    port_write(port, PORT_CI, 1);
}

/// Read the IDENTIFY parameter block and derive the sector count.
///
/// IDENTIFY is a protocol command with a 512-byte reply. AHCI delivers that
/// reply through the PRDT like any other device-to-host transfer, so the
/// command needs a valid PRDT entry pointing at a physical buffer.
fn identify(port: u8) -> Option<u64> {
    build_fis(ATA_CMD_IDENTIFY, 0, 0);
    build_prdt(phys_of(dma_virt()), SECTOR_SIZE);
    set_direction(true);
    issue(port);

    if !wait_command(port) {
        return None;
    }

    let mut ident = [0u16; 256];
    unsafe {
        let src = dma_virt() as *const u8;
        for i in 0..256usize {
            let lo = core::ptr::read_volatile(src.add(i * 2)) as u16;
            let hi = core::ptr::read_volatile(src.add(i * 2 + 1)) as u16;
            ident[i] = lo | (hi << 8);
        }
    }
    if ident[0] == 0 {
        return None;
    }

    // Prefer the 48-bit LBA count when the device reports support for it.
    if ident[83] & (1 << 10) != 0 {
        let lo = ident[100] as u64 | ((ident[101] as u64) << 16);
        let hi = ident[102] as u64 | ((ident[103] as u64) << 16);
        let v = lo | (hi << 32);
        if v > 0 {
            return Some(v);
        }
    }
    let v = ident[60] as u64 | ((ident[61] as u64) << 16);
    if v > 0 {
        Some(v)
    } else {
        None
    }
}

/// Issue one DMA transfer of up to 8 sectors.
fn dma_transfer(port: u8, command: u8, lba: u64, count: u16, to_host: bool) -> bool {
    let bytes = count as u32 * SECTOR_SIZE;
    if bytes == 0 || bytes > 4096 {
        return false;
    }
    build_fis(command, lba, count);
    build_prdt(phys_of(dma_virt()), bytes);
    set_direction(to_host);
    issue(port);
    wait_command(port)
}

pub fn disk() -> Disk {
    unsafe { DISK }
}

pub fn read_sectors(lba: u64, count: u16, buf: &mut [u8]) -> Result<(), AhciError> {
    let need = count as usize * SECTOR_SIZE as usize;
    if buf.len() < need {
        return Err(AhciError::BufferTooSmall);
    }
    let d = disk();
    if !d.present {
        return Err(AhciError::NoDevice);
    }
    if count == 0 || count > 8 {
        return Err(AhciError::OutOfRange);
    }
    if !dma_transfer(d.port, ATA_CMD_READ_DMA_EX, lba, count, true) {
        return Err(AhciError::DeviceFault);
    }
    unsafe {
        let src = dma_virt() as *const u8;
        for i in 0..need {
            buf[i] = core::ptr::read_volatile(src.add(i));
        }
    }
    Ok(())
}

pub fn write_sectors(lba: u64, count: u16, buf: &[u8]) -> Result<(), AhciError> {
    let need = count as usize * SECTOR_SIZE as usize;
    if buf.len() < need {
        return Err(AhciError::BufferTooSmall);
    }
    let d = disk();
    if !d.present {
        return Err(AhciError::NoDevice);
    }
    if count == 0 || count > 8 {
        return Err(AhciError::OutOfRange);
    }
    unsafe {
        let dst = dma_virt() as *mut u8;
        for i in 0..need {
            core::ptr::write_volatile(dst.add(i), buf[i]);
        }
    }
    if !dma_transfer(d.port, ATA_CMD_WRITE_DMA_EX, lba, count, false) {
        return Err(AhciError::DeviceFault);
    }
    let _ = dma_transfer(d.port, ATA_CMD_FLUSH, 0, 0, false);
    Ok(())
}
