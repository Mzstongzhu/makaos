#!/usr/bin/env python3
"""
check_iso.py - verify that boot/makaos.iso is a healthy, bootable image.

Usage (from the MAKAOS folder):
    python src/check_iso.py

This checks the parts that matter for booting:
  * ISO9660 primary volume descriptor
  * the /BOOT directory and all required files
  * the kernel ELF and the embedded limine configuration
  * El Torito boot catalog (BIOS + UEFI entries)
  * the hybrid MBR written by limine.exe

It has no third-party dependencies: every structure is parsed by hand.
"""

import os
import struct
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ISO = os.path.join(ROOT, "boot", "makaos.iso")

SECTOR = 2048
ok = []
failed = []


def check(condition, message):
    if condition:
        ok.append(message)
        print("  [ok]  " + message)
    else:
        failed.append(message)
        print("  [!!]  " + message)


def main():
    print("MAKAOS image check")
    print("file:", ISO)

    if not os.path.exists(ISO):
        print("\n[!!] boot\\makaos.iso not found.")
        return 1

    data = open(ISO, "rb").read()
    print("size: %.2f MB (%d sectors)\n" % (len(data) / 1024 / 1024, len(data) // SECTOR))

    # ---------------------------------------------------------------- volume
    print("ISO9660 volume")
    pvd = data[16 * SECTOR:17 * SECTOR]
    check(pvd[0] == 1, "primary volume descriptor present")
    check(pvd[1:6] == b"CD001", "descriptor identifier is CD001")
    block = struct.unpack_from("<H", pvd, 128)[0]
    check(block == 2048, "logical block size is 2048 (%d)" % block)
    volume = pvd[40:72].decode("ascii", "replace").strip()
    check(volume == "MAKAOS", "volume identifier is MAKAOS (%r)" % volume)
    declared = struct.unpack_from("<I", pvd, 80)[0]
    check(declared == len(data) // SECTOR, "declared size matches the file")

    # ---------------------------------------------------------------- boot record
    print("\nEl Torito")
    br = data[17 * SECTOR:18 * SECTOR]
    check(br[0] == 0, "boot record descriptor at sector 17")
    check(
        br[7:39] == b"EL TORITO SPECIFICATION".ljust(32, b"\x00"),
        "El Torito system identifier",
    )
    catalog_lba = struct.unpack_from("<I", br, 71)[0]
    cat = data[catalog_lba * SECTOR:(catalog_lba + 1) * SECTOR]

    s = sum(struct.unpack("<16H", cat[0:32])) & 0xFFFF
    check(s == 0, "validation entry checksum adds up to zero")
    check(cat[30:32] == b"\x55\xAA", "validation entry signature")
    check(cat[32] == 0x88, "BIOS boot entry is bootable")
    check(cat[64] == 0x91, "EFI section header present")
    check(cat[65] == 0xEF, "EFI platform id is 0xEF")
    check(cat[96] == 0x88, "UEFI boot entry is bootable")

    # ---------------------------------------------------------------- files
    print("\nFiles")
    root_lba = struct.unpack_from("<I", pvd, 156 + 2)[0]
    root_size = struct.unpack_from("<I", pvd, 156 + 10)[0]
    root_dir = data[root_lba * SECTOR:root_lba * SECTOR + root_size]

    def read_dir(block_bytes):
        entries = []
        i = 0
        while i < len(block_bytes) and block_bytes[i] != 0:
            length = block_bytes[i]
            rec = block_bytes[i:i + length]
            name_len = rec[32]
            name = rec[33:33 + name_len]
            is_dir = bool(rec[25] & 0x02)
            extent = struct.unpack_from("<I", rec, 2)[0]
            size = struct.unpack_from("<I", rec, 10)[0]
            entries.append((name, is_dir, extent, size))
            i += length
        return entries

    root_entries = read_dir(root_dir)
    boot = [e for e in root_entries if e[0] == b"BOOT"]
    check(len(boot) == 1, "/BOOT directory exists")

    files = {}
    if boot:
        _, _, boot_lba, boot_size = boot[0]
        boot_dir = data[boot_lba * SECTOR:boot_lba * SECTOR + boot_size]
        for name, is_dir, extent, size in read_dir(boot_dir):
            if not is_dir:
                files[name] = (extent, size)
                print("        %-22s %9d bytes" % (name.decode(), size))

    for required in (
        b"BOOTX64.EFI;1",
        b"LIMINE-BIO.BIN;1",
        b"LIMINE-UEF.BIN;1",
        b"LIMINE.SYS;1",
        b"MAKAOS-KERNEL;1",
    ):
        check(required in files, "required file %s" % required.decode())

    # ---------------------------------------------------------------- kernel
    print("\nKernel")
    if b"MAKAOS-KERNEL;1" in files:
        extent, size = files[b"MAKAOS-KERNEL;1"]
        blob = data[extent * SECTOR:extent * SECTOR + size]
        check(blob[:4] == b"\x7fELF", "kernel file starts with an ELF header")
        magic = blob.find(b"limine\x00\x00")
        check(magic > 0, "embedded limine config block found")
        check(magic % 2048 == 0, "config block is sector aligned")
        if magic > 0:
            conf_size = struct.unpack_from("<Q", blob, magic + 8)[0]
            conf = blob[magic + 26:magic + 26 + conf_size].decode("utf-8", "replace")
            check("protocol: limine" in conf, "config uses the limine protocol")
            check("boot():/BOOT/MAKAOS-KERNEL" in conf, "config points at the kernel")

    # ---------------------------------------------------------------- hybrid
    print("\nHybrid boot (U disk)")
    check(data[510:512] == b"\x55\xAA", "MBR boot signature present")
    check(data[0:1] == b"\xEB", "MBR starts with a jump instruction")
    check(data[0x1000:0x1004] != b"\x00\x00\x00\x00", "Limine stage 2 code present")

    # ---------------------------------------------------------------- result
    print()
    print("=" * 46)
    total = len(ok) + len(failed)
    print("  passed %d / %d" % (len(ok), total))
    if failed:
        print("  FAILED:")
        for f in failed:
            print("    - " + f)
        return 1
    print("  This ISO looks bootable.")
    return 0


if __name__ == "__main__":
    sys.exit(main())

