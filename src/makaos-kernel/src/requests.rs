//! The Limine request block, laid out exactly as `limine.h` intends.
//!
//! Limine decides which request-discovery path to use by scanning the loaded
//! image for markers:
//!
//!     LIMINE_REQUESTS_START_MARKER   (32 bytes)
//!         ... any number of request structs / the base revision tag ...
//!     LIMINE_REQUESTS_END_MARKER     (16 bytes)
//!
//! If a start marker is found, `base_revision` is reset to 0, and then the
//! base-revision tag inside the block decides whether Limine uses the
//! `.limine_reqs` pointer table. Omitting the markers was the reason Limine
//! never filled in any response: without them its scan had no boundaries and
//! the revision tag was not interpreted as intended.
//!
//! Everything here is placed in `.limine_reqs`, in this exact order:
//!
//!     start marker
//!     base revision tag
//!     framebuffer request
//!     memmap request
//!     end marker
//!     NULL pointer (terminates the pointer table Limine walks)

use crate::limine::*;

/// `LIMINE_REQUESTS_START_MARKER` as a static so the linker keeps it.
#[repr(C)]
pub struct Marker4(pub [u64; 4]);

/// `LIMINE_REQUESTS_END_MARKER`.
#[repr(C)]
pub struct Marker2(pub [u64; 2]);

/// `LIMINE_BASE_REVISION(0)`: two magic words plus the revision.
#[repr(C)]
pub struct BaseRevision {
    pub magic: [u64; 2],
    pub revision: u64,
}

#[used]
#[no_mangle]
#[link_section = ".limine_requests"]
pub static mut START_MARKER: Marker4 = Marker4(REQUESTS_START_MARKER);

#[used]
#[no_mangle]
#[link_section = ".limine_requests"]
pub static mut BASE_REVISION: BaseRevision =
    BaseRevision { magic: [BASE_REVISION_MAGIC_0, BASE_REVISION_MAGIC_1], revision: BASE_REVISION_NUM };

#[used]
#[no_mangle]
#[link_section = ".limine_requests"]
pub static mut FRAMEBUFFER_REQUEST: FramebufferRequest =
    FramebufferRequest { id: FRAMEBUFFER_ID, revision: 0, response: 0 };

#[used]
#[no_mangle]
#[link_section = ".limine_requests"]
pub static mut MEMMAP_REQUEST: MemmapRequest =
    MemmapRequest { id: MEMMAP_ID, revision: 0, response: 0 };

/// Ask where the kernel image was placed, so DMA descriptors can be given
/// physical addresses.
#[used]
#[no_mangle]
#[link_section = ".limine_requests"]
pub static mut EXEC_ADDRESS_REQUEST: ExecAddressRequest =
    ExecAddressRequest { id: EXEC_ADDR_ID, revision: 0, response: 0 };

#[used]
#[no_mangle]
#[link_section = ".limine_requests"]
pub static mut END_MARKER: Marker2 = Marker2(REQUESTS_END_MARKER);

/// Framebuffer response pointer Limine wrote (0 when unavailable).
pub fn framebuffer_response() -> u64 {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(FRAMEBUFFER_REQUEST.response)) }
}

/// Memory-map response pointer Limine wrote (0 when unavailable).
pub fn memmap_response() -> u64 {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(MEMMAP_REQUEST.response)) }
}

/// The executable-address response pointer Limine wrote, or 0.
pub fn exec_address_response() -> u64 {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(EXEC_ADDRESS_REQUEST.response)) }
}

/// Virtual-minus-physical delta for the running kernel image.
///
/// Returns 0 when Limine did not supply the address response, which is the
/// right answer for a kernel loaded at identity-mapped physical addresses.
pub fn phys_delta() -> u64 {
    let r = exec_address_response() as *const crate::limine::ExecAddressResponse;
    if r.is_null() {
        return 0;
    }
    let resp = unsafe { &*r };
    resp.virtual_base.wrapping_sub(resp.physical_base)
}

/// Physical base of the kernel image, for DMA descriptors.
pub fn physical_base() -> u64 {
    let r = exec_address_response() as *const crate::limine::ExecAddressResponse;
    if r.is_null() {
        return 0;
    }
    unsafe { (*r).physical_base }
}

/// Physical address of a kernel symbol.
///
/// Rust statics are addressed by their *link-time* virtual address. The
/// controller needs the physical address of the same byte. Because the image
/// is contiguous, physical_base + (virt - link_base) maps correctly.
pub fn phys_addr_of(virt: u64) -> u64 {
    const LINK_BASE: u64 = 0xFFFF_FFFF_8000_0000;
    physical_base().wrapping_add(virt.wrapping_sub(LINK_BASE))
}
