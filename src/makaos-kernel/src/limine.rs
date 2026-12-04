//! Limine boot protocol definitions.
//!
//! Transcribed from the official `limine.h` (limine-protocol repository,
//! 0BSD licence), which is the authoritative source. Three details here are
//! easy to get wrong and produce a kernel that boots but receives no data:
//!
//!  * A request is `id[4] + revision + response`. There is **no separate
//!    magic field**: `id[0..1]` *is* the common magic pair.
//!  * `LIMINE_BASE_REVISION(N)` is `{ 0xf9562b2d5c95a6c8,
//!    0x6a7b384944536bdc, N }`: the second word ends in `6bdc`, not `6369`.
//!  * The request ids are 128-bit values after the common magic, and were
//!    different from the ones guessed earlier.

// --- magic values -------------------------------------------------------

/// `LIMINE_COMMON_MAGIC`
pub const COMMON_MAGIC_0: u64 = 0xc7b1dd30df4c8b88;
pub const COMMON_MAGIC_1: u64 = 0x0a82e883a194f07b;

/// `LIMINE_REQUESTS_START_MARKER`
pub const REQUESTS_START_MARKER: [u64; 4] = [
    0xf6b8f4b39de7d1ae,
    0xfab91a6940fcb9cf,
    0x785c6ed015d3e316,
    0x181e920a7852b9d9,
];

/// `LIMINE_REQUESTS_END_MARKER`
pub const REQUESTS_END_MARKER: [u64; 2] = [0xadc0e0531bb10d03, 0x9572709f31764c62];

/// `LIMINE_BASE_REVISION(0)` magic words.
pub const BASE_REVISION_MAGIC_0: u64 = 0xf9562b2d5c95a6c8;
pub const BASE_REVISION_MAGIC_1: u64 = 0x6a7b384944536bdc;

/// The base revision this kernel targets. 0 selects the `.limine_reqs`
/// pointer-table lookup path.
pub const BASE_REVISION_NUM: u64 = 0;

// --- request ids --------------------------------------------------------

/// `LIMINE_FRAMEBUFFER_REQUEST_ID`
pub const FRAMEBUFFER_ID: [u64; 4] = [COMMON_MAGIC_0, COMMON_MAGIC_1, 0x9d5827dcd881dd75, 0xa3148604f6fab11b];

/// `LIMINE_MEMMAP_REQUEST_ID`
pub const MEMMAP_ID: [u64; 4] = [COMMON_MAGIC_0, COMMON_MAGIC_1, 0x67cf3d9d378a806f, 0xe304acdfc50c3c62];

/// `LIMINE_EXECUTABLE_ADDRESS_REQUEST_ID`
///
/// Tells us where the kernel image was actually placed. The delta between
/// `virtual_base` and `physical_base` is what converts a kernel pointer into
/// the physical address a DMA engine needs.
pub const EXEC_ADDR_ID: [u64; 4] = [
    COMMON_MAGIC_0,
    COMMON_MAGIC_1,
    0x71ba76863cc55f63,
    0xb2644a48c516a487,
];

#[repr(C)]
pub struct ExecAddressResponse {
    pub revision: u64,
    pub physical_base: u64,
    pub virtual_base: u64,
}

#[repr(C)]
pub struct ExecAddressRequest {
    pub id: [u64; 4],
    pub revision: u64,
    pub response: u64,
}

// --- structures ---------------------------------------------------------

/// `struct limine_framebuffer` (response revision 2 layout).
#[repr(C)]
pub struct Framebuffer {
    pub address: u64,
    pub width: u64,
    pub height: u64,
    pub pitch: u64,
    pub bpp: u16,
    pub memory_model: u8,
    pub red_mask_size: u8,
    pub red_mask_shift: u8,
    pub green_mask_size: u8,
    pub green_mask_shift: u8,
    pub blue_mask_size: u8,
    pub blue_mask_shift: u8,
    pub unused: [u8; 7],
    pub edid_size: u64,
    pub edid: u64,
    pub mode_count: u64,
    pub modes: u64,
    pub upright_rotation: u64,
}

/// `struct limine_video_mode`, the mode descriptor the framebuffer's `modes`
/// array points to. Note the unusual field order: pitch comes first.
#[repr(C)]
pub struct VideoMode {
    pub pitch: u64,
    pub width: u64,
    pub height: u64,
    pub bpp: u16,
    pub memory_model: u8,
    pub red_mask_size: u8,
    pub red_mask_shift: u8,
    pub green_mask_size: u8,
    pub green_mask_shift: u8,
    pub blue_mask_size: u8,
    pub blue_mask_shift: u8,
}

#[repr(C)]
pub struct FramebufferResponse {
    pub revision: u64,
    pub framebuffer_count: u64,
    pub framebuffers: *const *const Framebuffer,
}

/// `struct limine_framebuffer_request`
#[repr(C)]
pub struct FramebufferRequest {
    pub id: [u64; 4],
    pub revision: u64,
    pub response: u64,
}

#[repr(C)]
pub struct MemmapEntry {
    pub base: u64,
    pub length: u64,
    pub kind: u64,
}

#[repr(C)]
pub struct MemmapResponse {
    pub revision: u64,
    pub entry_count: u64,
    pub entries: *const *const MemmapEntry,
}

/// `struct limine_memmap_request`
#[repr(C)]
pub struct MemmapRequest {
    pub id: [u64; 4],
    pub revision: u64,
    pub response: u64,
}

pub const MEMMAP_USABLE: u64 = 0;

/// A generic Limine request, for documentation purposes.
#[repr(C)]
pub struct Request {
    pub id: [u64; 4],
    pub revision: u64,
    pub response: u64,
}
