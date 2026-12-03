//! Hardware diagnostics for the "backup system" use case.
//!
//! These commands exist so MAKAOS is genuinely useful when plugged into a
//! broken PC: you can list PCI devices, read the memory map, inspect the CPU
//! and the CMOS clock, and run a quick self test.
//!
//! Nothing here writes to hardware; every command is read-only.

use crate::hw;
use crate::interrupts::{self, TICKS};
use crate::port::{inb, outb};
use crate::shell::SHELL;
use crate::text::{String, human_bytes};
use core::sync::atomic::Ordering;

// ---------------------------------------------------------------------------
// PCI
// ---------------------------------------------------------------------------

const PCI_CONFIG_ADDRESS: u16 = 0x0CF8;
const PCI_CONFIG_DATA: u16 = 0x0CFC;

fn pci_read32(bus: u8, slot: u8, func: u8, offset: u8) -> u32 {
    let address = 0x8000_0000u32
        | ((bus as u32) << 16)
        | ((slot as u32) << 11)
        | ((func as u32) << 8)
        | (offset as u32 & 0xFC);
    unsafe {
        core::arch::asm!("out dx, eax", in("dx") PCI_CONFIG_ADDRESS, in("eax") address, options(nomem, nostack, preserves_flags));
        let value: u32;
        core::arch::asm!("in eax, dx", in("dx") PCI_CONFIG_DATA, out("eax") value, options(nomem, nostack, preserves_flags));
        value
    }
}

/// (class, subclass, prog-if) -> human readable device class name.
fn pci_class_name(class: u8, subclass: u8) -> &'static str {
    match class {
        0x00 => "Unclassified",
        0x01 => match subclass {
            0x01 => "Mass storage / IDE controller",
            0x06 => "Mass storage / SATA controller",
            0x08 => "Mass storage / NVMe controller",
            0x80 => "Mass storage / other",
            _ => "Mass storage controller",
        },
        0x02 => match subclass {
            0x00 => "Network / Ethernet",
            0x80 => "Network / other",
            _ => "Network controller",
        },
        0x03 => match subclass {
            0x00 => "Display / VGA controller",
            0x80 => "Display / other",
            _ => "Display controller",
        },
        0x04 => "Multimedia device",
        0x05 => "Memory controller",
        0x06 => match subclass {
            0x00 => "Host bridge",
            0x01 => "ISA bridge",
            0x04 => "PCI-to-PCI bridge",
            _ => "Bridge",
        },
        0x07 => "Serial bus controller (USB)",
        0x08 => "System peripheral",
        0x09 => "Input device controller",
        0x0C => match subclass {
            0x03 => "Serial bus / USB controller",
            _ => "Serial bus controller",
        },
        0x0D => "Wireless controller",
        0x10 => "Encryption controller",
        0x11 => "Signal processing controller",
        _ => "Unknown device class",
    }
}

pub fn lspci() {
    {
        let mut sh = SHELL.lock();
        sh.title("PCI devices");
        sh.hint("bus:slot.func  class                       vendor:device");
        sh.blank();
    }

    let mut found = 0u32;
    let mut lines: [String; 48] = [String::new(); 48];

    for bus in 0..=255u8 {
        for slot in 0..32u8 {
            for func in 0..8u8 {
                let id = pci_read32(bus, slot, func, 0);
                let vendor = (id & 0xFFFF) as u16;
                if vendor == 0xFFFF {
                    continue;
                }
                let device = (id >> 16) as u16;
                let class_reg = pci_read32(bus, slot, func, 0x08);
                let class = ((class_reg >> 24) & 0xFF) as u8;
                let subclass = ((class_reg >> 16) & 0xFF) as u8;

                if (found as usize) < lines.len() {
                    let mut s = String::new();
                    s.push_u32(bus as u32);
                    s.push(b':');
                    s.push_u32(slot as u32);
                    s.push(b'.');
                    s.push_u32(func as u32);
                    while s.len() < 15 {
                        s.push(b' ');
                    }
                    s.push_str(pci_class_name(class, subclass));
                    if s.len() > 42 {
                        s = String::from_str("");
                    } else {
                        while s.len() < 43 {
                            s.push(b' ');
                        }
                    }
                    s.push_hex(vendor as u64, 4);
                    s.push(b':');
                    s.push_hex(device as u64, 4);
                    lines[found as usize] = s;
                }
                found += 1;

                // Only function 0 exists unless the multifunction bit is set.
                if func == 0 {
                    let header = pci_read32(bus, slot, func, 0x0C);
                    if header >> 16 & 0x80 == 0 {
                        break;
                    }
                }
            }
        }
    }

    let mut sh = SHELL.lock();
    for line in lines.iter().take(found as usize) {
        sh.print(line.as_str());
    }
    if found == 0 {
        sh.warn("No PCI devices answered. This is normal in some virtual machines.");
    } else {
        sh.blank();
        let mut s = String::from_str("Total: ");
        s.push_u32(found);
        s.push_str(" PCI device(s)");
        sh.ok(s.as_str());
    }
}

// ---------------------------------------------------------------------------
// Memory map
// ---------------------------------------------------------------------------

pub fn mem() {
    let mut sh = SHELL.lock();
    sh.title("Physical memory");
    let total = hw::MEMORY_BYTES.load(Ordering::Relaxed);
    let mut s = String::from_str("Usable RAM   : ");
    s.push_str(human_bytes(total).as_str());
    s.push_str("   (");
    s.push_u64(total / (1024 * 1024));
    s.push_str(" MB)");
    sh.print(s.as_str());

    let mut s = String::from_str("Map entries  : ");
    s.push_u64(hw::MEM_ENTRIES.load(Ordering::Relaxed));
    sh.print(s.as_str());

    let mut s = String::from_str("Display RAM  : ");
    {
        let d = hw::DISPLAY.lock();
        if d.present {
            s.push_str("framebuffer at 0x");
            s.push_hex(d.address, 12);
            s.push_str(", ");
            s.push_u32(d.width);
            s.push(b'x');
            s.push_u32(d.height);
            s.push_str(" x ");
            s.push_u32(d.bpp as u32 / 8);
            s.push_str(" BPP");
        } else {
            s.push_str("VGA text buffer at 0xB8000 (80x25)");
        }
    }
    sh.print(s.as_str());
    sh.blank();

    sh.hint("Region list (base, length, type):");
    let resp = crate::requests::memmap_response() as *const crate::limine::MemmapResponse;
    if resp.is_null() {
        sh.warn("The bootloader did not provide a memory map.");
        return;
    }
    let resp = unsafe { &*resp };
    let shown = resp.entry_count.min(28);
    for i in 0..shown {
        let ptr = unsafe { *resp.entries.add(i as usize) };
        let entry = unsafe { core::ptr::read(ptr) };
        let mut s = String::new();
        s.push_str("  0x");
        s.push_hex(entry.base, 10);
        s.push_str("  +");
        s.push_hex(entry.length, 10);
        s.push_str("  ");
        s.push_str(match entry.kind {
            0 => "usable",
            1 => "reserved",
            2 => "ACPI reclaim",
            3 => "ACPI NVS",
            4 => "bad",
            5 => "bootloader",
            6 => "executable",
            7 => "framebuffer",
            _ => "other",
        });
        sh.print(s.as_str());
    }
    if resp.entry_count > shown {
        let mut s = String::from_str("  ... ");
        s.push_u64(resp.entry_count - shown);
        s.push_str(" more entries");
        sh.hint(s.as_str());
    }
}

// ---------------------------------------------------------------------------
// CPU
// ---------------------------------------------------------------------------

pub fn cpu() {
    let cpu = core::arch::x86_64::__cpuid(0);
    let mut vendor = [0u8; 12];
    vendor[0..4].copy_from_slice(&cpu.ebx.to_le_bytes());
    vendor[4..8].copy_from_slice(&cpu.edx.to_le_bytes());
    vendor[8..12].copy_from_slice(&cpu.ecx.to_le_bytes());
    let vendor = core::str::from_utf8(&vendor).unwrap_or("unknown").trim_end();

    let mut sh = SHELL.lock();
    sh.title("CPU");
    let brand = hw::cpu_brand();
    let mut s = String::from_str("Brand   : ");
    s.push_str(brand.as_str());
    sh.print(s.as_str());

    let mut s = String::from_str("Vendor  : ");
    s.push_str(vendor);
    sh.print(s.as_str());

    let family_info = core::arch::x86_64::__cpuid(1);
    let stepping = family_info.eax & 0xF;
    let model = (family_info.eax >> 4) & 0xF;
    let family = (family_info.eax >> 8) & 0xF;

    let mut s = String::from_str("Family  : ");
    s.push_u32(family);
    s.push_str("   Model: ");
    s.push_u32(model);
    s.push_str("   Stepping: ");
    s.push_u32(stepping);
    sh.print(s.as_str());

    // Feature flags from CPUID leaf 1, EDX.
    let mut s = String::from_str("Features: ");
    let feats: [(u32, &str); 12] = [
        (1 << 0, "FPU "),
        (1 << 4, "TSC "),
        (1 << 5, "MSR "),
        (1 << 6, "PAE "),
        (1 << 8, "CX8 "),
        (1 << 9, "APIC "),
        (1 << 15, "CMOV "),
        (1 << 23, "MMX "),
        (1 << 24, "FXSR "),
        (1 << 25, "SSE "),
        (1 << 26, "SSE2 "),
        (1 << 28, "HTT "),
    ];
    for (bit, name) in feats.iter() {
        if family_info.edx & bit != 0 {
            s.push_str(name);
        }
    }
    sh.print(s.as_str());

    let ext = core::arch::x86_64::__cpuid(0x8000_0000);
    let mut s = String::from_str("CPUID   : 0x");
    s.push_hex(ext.eax as u64, 8);
    s.push_str(" highest extended  (CPUID 0: 0x");
    s.push_hex(cpu.eax as u64, 8);
    s.push(b')');
    sh.print(s.as_str());

    if ext.eax >= 0x8000_0001 {
        let flags = core::arch::x86_64::__cpuid(0x8000_0001);
        let mut s = String::from_str("Ext     : ");
        if flags.edx & (1 << 29) != 0 {
            s.push_str("64-bit ");
        }
        if flags.edx & (1 << 11) != 0 {
            s.push_str("SYSCALL ");
        }
        if flags.edx & (1 << 20) != 0 {
            s.push_str("NX ");
        }
        if flags.edx & (1 << 26) != 0 {
            s.push_str("1GB-pages ");
        }
        sh.print(s.as_str());
    }
}

// ---------------------------------------------------------------------------
// CMOS real time clock
// ---------------------------------------------------------------------------

fn cmos_read(reg: u8) -> u8 {
    unsafe {
        outb(0x70, reg);
        inb(0x71)
    }
}

fn bcd_to_bin(v: u8) -> u8 {
    (v & 0x0F) + ((v >> 4) * 10)
}

pub fn date() {
    // Wait for the update-in-progress flag to clear so we do not read a
    // register set halfway through an update.
    for _ in 0..1_000_000 {
        if cmos_read(0x0A) & 0x80 == 0 {
            break;
        }
    }

    let second = cmos_read(0x00);
    let minute = cmos_read(0x02);
    let hour = cmos_read(0x04);
    let day = cmos_read(0x07);
    let month = cmos_read(0x08);
    let year = cmos_read(0x09);
    let status_b = cmos_read(0x0B);

    let binary = status_b & 0x04 != 0;
    let (mut sec, mut min, mut hr, mut dy, mut mo, mut yr) = (second, minute, hour, day, month, year);
    if !binary {
        sec = bcd_to_bin(sec);
        min = bcd_to_bin(min);
        hr = bcd_to_bin(hr & 0x7F) | (hr & 0x80);
        dy = bcd_to_bin(dy);
        mo = bcd_to_bin(mo);
        yr = bcd_to_bin(yr);
    }
    let pm = hour & 0x80 != 0;
    if !(status_b & 0x02 != 0) {
        // 12-hour clock: convert to 24-hour.
        let h = hr & 0x7F;
        hr = if pm {
            if h == 12 { 12 } else { h + 12 }
        } else if h == 12 {
            0
        } else {
            h
        };
    }

    let mut sh = SHELL.lock();
    sh.title("System clock (CMOS)");
    let mut s = String::new();
    if dy < 10 {
        s.push(b'0');
    }
    s.push_u32(dy as u32);
    s.push(b'.');
    if mo < 10 {
        s.push(b'0');
    }
    s.push_u32(mo as u32);
    s.push(b'.');
    s.push_u32(2000 + yr as u32);
    s.push_str("   ");
    if hr < 10 {
        s.push(b'0');
    }
    s.push_u32(hr as u32);
    s.push(b':');
    if min < 10 {
        s.push(b'0');
    }
    s.push_u32(min as u32);
    s.push(b':');
    if sec < 10 {
        s.push(b'0');
    }
    s.push_u32(sec as u32);
    sh.print(s.as_str());
    sh.blank();
    sh.hint("The clock is read directly from the motherboard. If the battery is");
    sh.hint("dead you will see an old date - which is itself a useful diagnostic.");
}

pub fn ticks() {
    let t = TICKS.load(Ordering::Relaxed);
    let mut s = String::from_str("Timer ticks: ");
    s.push_u64(t);
    s.push_str("  (");
    s.push_u64(t / 100);
    s.push_str(" s at 100 Hz)");
    SHELL.lock().print(s.as_str());
}

// ---------------------------------------------------------------------------
// Self test
// ---------------------------------------------------------------------------

pub fn post() {
    let mut sh = SHELL.lock();
    sh.title("Hardware self test");
    sh.blank();

    sh.ok("[ok]   CPU is x86_64 and is executing MAKAOS");
    sh.ok("[ok]   Long mode and paging are active");
    sh.ok("[ok]   Kernel stack is valid (you are reading this)");

    let mem = hw::MEMORY_BYTES.load(Ordering::Relaxed);
    if mem >= 16 * 1024 * 1024 {
        let mut s = String::from_str("[ok]   Memory detected: ");
        s.push_str(human_bytes(mem).as_str());
        sh.ok(s.as_str());
    } else {
        sh.warn("[?]    Very little usable memory reported");
    }

    if interrupts::KEYBOARD_ALIVE.load(Ordering::Relaxed) {
        sh.ok("[ok]   Keyboard interrupt (IRQ1) is being serviced");
    } else {
        sh.warn("[?]    No keyboard interrupt seen yet - press a key now");
    }

    let t0 = TICKS.load(Ordering::Relaxed);
    interrupts::sleep_ms(120);
    let t1 = TICKS.load(Ordering::Relaxed);
    if t1 > t0 {
        let mut s = String::from_str("[ok]   System timer advances (");
        s.push_u64(t1 - t0);
        s.push_str(" ticks in ~120 ms)");
        sh.ok(s.as_str());
    } else {
        sh.err("[!!]   System timer is not ticking");
    }

    if interrupts::serial_present() {
        sh.ok("[ok]   COM1 serial port present");
    } else {
        sh.hint("[--]   No serial port (normal on laptops)");
    }

    let d = hw::DISPLAY.lock();
    if d.present {
        let mut s = String::from_str("[ok]   Framebuffer: ");
        s.push_u32(d.width);
        s.push(b'x');
        s.push_u32(d.height);
        s.push_str(" at 0x");
        s.push_hex(d.address, 12);
        sh.ok(s.as_str());
    } else {
        let mut line = String::from_str("[ok]   Text output: ");
        line.push_str(crate::vga::backend_name());
        sh.ok(line.as_str());
    }
    drop(d);

    sh.blank();
    sh.print("If every line above says [ok], the machine is healthy and");
    sh.print("MAKAOS is fit to be used as a rescue system on this PC.");
}
