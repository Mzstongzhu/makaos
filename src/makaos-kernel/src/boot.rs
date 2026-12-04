//! Boot-time hardware probes: asks Limine what the machine has, then records
//! the answers in `hw`.

use crate::hw;
use crate::limine::*;
use crate::requests::*;
use core::sync::atomic::Ordering;

/// Sum of all "usable" RAM across the bootloader's memory map.
fn total_usable_bytes(resp: &MemmapResponse) -> u64 {
    let mut total = 0u64;
    for i in 0..resp.entry_count {
        let ptr = unsafe { *resp.entries.add(i as usize) };
        let entry = unsafe { core::ptr::read(ptr) };
        if entry.kind == MEMMAP_USABLE {
            total += entry.length;
        }
    }
    total
}

pub fn probe() {
    // --- framebuffer ----------------------------------------------------
    // The response revision is 1 or 2 in current Limine (2 adds mode_count,
    // modes and upright_rotation to `struct limine_framebuffer`). Requiring
    // exactly 0 here is what made UEFI boots fall back to a VGA text mode that
    // does not exist under UEFI, leaving a black screen.
    let fb_resp = framebuffer_response() as *const FramebufferResponse;
    if !fb_resp.is_null() {
        let resp = unsafe { &*fb_resp };
        if resp.framebuffer_count > 0 {
            let fb_ptr = unsafe { *resp.framebuffers };
            if !fb_ptr.is_null() {
                let fb = unsafe { core::ptr::read(fb_ptr) };
                let mut d = hw::DISPLAY.lock();
                d.present = true;
                d.width = fb.width as u32;
                d.height = fb.height as u32;
                d.bpp = fb.bpp as u32;
                d.pitch = fb.pitch as u32;
                d.address = fb.address;
                // Read the rest of what Limine reported: EDID, pixel format
                // and available modes. This also chooses the text scale.
                crate::video::probe(&fb, resp.revision);
                let mut b = crate::text::String::from_str("display: framebuffer ");
                b.push_u32(d.width);
                b.push(b'x');
                b.push_u32(d.height);
                b.push_str(" @0x");
                b.push_hex(d.address, 10);
                crate::serial::log(b.as_str());
            }
        }
    }

    // --- memory map -----------------------------------------------------
    let mm_resp = memmap_response() as *const MemmapResponse;
    if !mm_resp.is_null() {
        let resp = unsafe { &*mm_resp };
        hw::MEM_ENTRIES.store(resp.entry_count, Ordering::Relaxed);
        let usable = total_usable_bytes(resp);
        hw::MEMORY_BYTES.store(usable, Ordering::Relaxed);

        // Find the framebuffer region (type 7) and compare it with the
        // address Limine reported for the framebuffer itself.
        let fb_addr = { let g = hw::DISPLAY.lock(); g.address };
        for i in 0..resp.entry_count {
            let ptr = unsafe { *resp.entries.add(i as usize) };
            let e = unsafe { core::ptr::read(ptr) };
            if e.kind == 7 {
                let mut b = crate::text::String::from_str("memmap: FRAMEBUFFER region base=0x");
                b.push_hex(e.base, 16);
                b.push_str(" len=0x");
                b.push_hex(e.length, 8);
                b.push_str(" | fb addr=0x");
                b.push_hex(fb_addr, 16);
                // Compare without relying on formatting: emit each relation.
                let ge = fb_addr >= e.base;
                let lt = fb_addr < e.base.wrapping_add(e.length);
                b.push_str(" ge=");
                b.push_u32(ge as u32);
                b.push_str(" lt=");
                b.push_u32(lt as u32);
                b.push_str(" end=0x");
                b.push_hex(e.base.wrapping_add(e.length), 16);
                crate::serial::log(b.as_str());
            }
        }
    }

    // --- firmware type ---------------------------------------------------
    // Limine loads the kernel the same way for BIOS and UEFI, so we infer the
    // firmware from the display: a GOP/UEFI framebuffer normally lives above
    // the 4 GiB boundary or is a linear framebuffer, while a BIOS boot leaves
    // us at 0xB8000 text mode with no framebuffer at all.
    let uefi = {
        let d = hw::DISPLAY.lock();
        d.present
    };
    hw::BOOTED_UEFI.store(uefi, Ordering::Relaxed);
    hw::mark_booted();

    let mut msg = crate::text::String::from_str("boot: ");
    msg.push_u64(hw::MEMORY_BYTES.load(Ordering::Relaxed) / (1024 * 1024));
    msg.push_str(" MB usable, ");
    msg.push_u64(hw::MEM_ENTRIES.load(Ordering::Relaxed));
    msg.push_str(" memory regions");
    crate::serial::log(msg.as_str());
}
