//! Facts MAKAOS learns about the machine at boot.

use crate::spin_mutex::Mutex;
use crate::text::String;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Display description taken from the Limine framebuffer response.
#[derive(Clone, Copy)]
pub struct DisplayInfo {
    pub present: bool,
    pub width: u32,
    pub height: u32,
    pub bpp: u32,
    pub pitch: u32,
    pub address: u64,
}

pub static DISPLAY: Mutex<DisplayInfo> =
    Mutex::new(DisplayInfo { present: false, width: 0, height: 0, bpp: 0, pitch: 0, address: 0 });

/// Copy the display description without taking the lock.
///
/// The fatal-error screen reads this from inside an exception handler, which
/// may have interrupted code that already held `DISPLAY`.
pub fn display_raw() -> DisplayInfo {
    unsafe { *DISPLAY.raw() }
}

pub static MEMORY_BYTES: AtomicU64 = AtomicU64::new(0);
pub static MEM_ENTRIES: AtomicU64 = AtomicU64::new(0);
pub static BOOTED_UEFI: AtomicBool = AtomicBool::new(false);
/// Timer ticks (100 Hz) at the moment the shell took over.
static BOOT_TICKS: AtomicU64 = AtomicU64::new(0);

pub fn boot_ticks() -> u64 {
    BOOT_TICKS.load(Ordering::Relaxed)
}

pub fn mark_booted() {
    BOOT_TICKS.store(crate::interrupts::TICKS.load(Ordering::Relaxed), Ordering::Relaxed);
}

// --- CPU brand ----------------------------------------------------------

struct Brand([u8; 48], usize);
static CPU_BRAND: Mutex<Brand> = Mutex::new(Brand([0; 48], 0));

fn set_cpu_brand(s: &str) {
    let mut b = CPU_BRAND.lock();
    let n = s.len().min(48);
    b.0[..n].copy_from_slice(&s.as_bytes()[..n]);
    b.1 = n;
}

pub fn cpu_brand() -> String {
    let b = CPU_BRAND.lock();
    String::from_str(core::str::from_utf8(&b.0[..b.1]).unwrap_or("unknown"))
}

/// Read the CPUID brand string.
pub fn detect_cpu_brand() {
    let top = core::arch::x86_64::__cpuid(0x8000_0000).eax;
    if top < 0x8000_0004 {
        set_cpu_brand("unknown");
        return;
    }
    let mut raw = [0u8; 48];
    for leaf in 0..3u32 {
        let regs = core::arch::x86_64::__cpuid(0x8000_0002 + leaf);
        for (i, w) in [regs.eax, regs.ebx, regs.ecx, regs.edx].iter().enumerate() {
            let off = leaf as usize * 16 + i * 4;
            raw[off..off + 4].copy_from_slice(&w.to_le_bytes());
        }
    }
    // Keep printable characters, collapse repeated spaces.
    let mut clean = [0u8; 48];
    let mut n = 0;
    let mut last_space = true;
    for &b in raw.iter() {
        if b == 0 {
            break;
        }
        if !(0x20..0x7F).contains(&b) {
            continue;
        }
        if b == b' ' {
            if last_space {
                continue;
            }
            last_space = true;
        } else {
            last_space = false;
        }
        clean[n] = b;
        n += 1;
    }
    let s = core::str::from_utf8(&clean[..n]).unwrap_or("unknown");
    set_cpu_brand(s.trim());
}

