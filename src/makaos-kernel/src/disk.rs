//! Disk and filesystem bring-up at boot.
//!
//! The shell always needs a working filesystem. Two backends can provide one:
//!
//!   * the SATA disk (persistent, drives `ahci.rs`)
//!   * a RAM arena (volatile, always available)
//!
//! `probe_disk` tries the disk first, and falls back to RAM so that a machine
//! with no disk, or with a controller the driver cannot yet drive, still gets a
//! usable `ls`/`cat`/`write`. Which backend won is reported on the serial log
//! and shown by the `disk` command, so the difference is never a mystery.

use crate::storage;

pub fn probe_disk() {
    let delta = crate::requests::phys_delta();
    let mut d = crate::text::String::from_str("disk: kernel phys base=0x");
    d.push_hex(crate::requests::physical_base(), 16);
    crate::serial::log(d.as_str());

    // --- try the real disk first ----------------------------------------
    if crate::ahci::init(delta) {
        let disk = crate::ahci::disk();
        storage::select(storage::Backend::Disk);
        let mut s = crate::text::String::from_str("disk: SATA ready, ");
        s.push_u64(disk.sectors);
        s.push_str(" sectors");
        crate::serial::log(s.as_str());

        if crate::mkfs::mount() {
            let g = crate::mkfs::geometry();
            let mut s = crate::text::String::from_str("fs: mounted on disk, ");
            s.push_u32(g.data_blocks);
            s.push_str(" blocks");
            crate::serial::log(s.as_str());
            return;
        }
        // A disk with no MKFS volume stays unmounted: formatting erases data,
        // so it has to be an explicit user action.
        crate::serial::log("fs: disk has no MKFS volume (run 'format')");
        return;
    }
    crate::serial::log("disk: no SATA device");

    // Fall back to the legacy ATA PIO interface, which exists on older
    // machines (i440fx, real hardware with an IDE controller) but not on
    // q35, where it reads 0xFF.
    if crate::ata::init() {
        let d = crate::ata::disk();
        storage::select(storage::Backend::Disk);
        let mut s = crate::text::String::from_str("disk: ATA PIO ready, ");
        s.push_u32(d.sectors);
        s.push_str(" sectors");
        crate::serial::log(s.as_str());
        if crate::mkfs::mount() {
            let g = crate::mkfs::geometry();
            let mut s = crate::text::String::from_str("fs: mounted on disk, ");
            s.push_u32(g.data_blocks);
            s.push_str(" blocks");
            crate::serial::log(s.as_str());
            return;
        }
        crate::serial::log("fs: disk has no MKFS volume (run 'format')");
        return;
    }

    // --- fall back to RAM ------------------------------------------------
    storage::select(storage::Backend::Mem);
    crate::serial::log("disk: using RAM volume (contents lost on reboot)");
    match crate::mkfs::format() {
        Ok(blocks) => {
            storage::set_mem_formatted(true);
            let mut s = crate::text::String::from_str("fs: RAM volume ready, ");
            s.push_u32(blocks);
            s.push_str(" blocks");
            crate::serial::log(s.as_str());
        }
        Err(e) => {
            let mut s = crate::text::String::from_str("fs: RAM volume failed: ");
            s.push_str(e.text());
            crate::serial::log(s.as_str());
        }
    }
}
