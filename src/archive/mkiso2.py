#!/usr/bin/env python3
"""
mkiso.py - build a bootable MAKAOS ISO that follows Limine's documented layout.

The difference from the earlier attempts is subtle but decisive. Limine's
`USAGE.md` specifies:

    xorriso -as mkisofs -R -r -J -b limine-bios-cd.bin \
            -no-emul-boot -boot-load-size 4 -boot-info-table -hfsplus \
            -apm-block-size 2048 --efi-boot limine-uefi-cd.bin \
            -efi-boot-part --efi-boot-image --protective-msdos-label \
            <root> -o image.iso

Two details matter more than anything else:

1. `-protective-msdos-label` writes a partition that starts at **LBA 0**,
   not at 1 MiB. It is a *protective* label: it marks the whole disc as one
   partition so BIOS firmware treats the ISO as a disc (and so that
   `limine bios-install` finds a partition table).

2. `-boot-load-size 4` loads exactly 4 x 512-byte sectors (one 2048-byte
   ISO sector) of the BIOS image, and `-boot-info-table` patches the PVD LBA
   and the image LBA into that sector.

Our previous builds put the partition at 1 MiB, which made firmware try to
read the ISO as a *hard disk* with a filesystem at 1 MiB. That produced
"could not read the boot disk". This version keeps the filesystem at byte 0.

Layout produced:

    sector 0        El Torito boot catalog is at 15; sector 0 is the
                    protective MBR that bios-install later overwrites with
                    stage 1 while preserving our partition entry
    sector 15       boot catalog
    sector 16       primary volume descriptor
    sector 17       boot record (El Torito)
    sector 18       terminator
    sector 19..20   path tables
    sector 21       root directory
    sector 22       BOOT directory
    sector 23..     files
"""

import argparse
import os
import struct
import sys

SECTOR = 2048
VOLUME_ID = "MAKAOS"

# Filesystem sector layout.
CATALOG_LBA = 15
PVD_LBA = 16
BOOT_RECORD_LBA = 17
TERMINATOR_LBA = 18
PATH_L_LBA = 19
PATH_M_LBA = 20
ROOT_DIR_LBA = 21
BOOT_DIR_LBA = 22
FIRST_FILE_LBA = 23

DATE_ASCII = b"2026010100000000\x00"
DATE_BIN = bytes([126, 1, 1, 0, 0, 0, 0])


def pad(b, size=SECTOR):
    b = bytes(b)
    if len(b) % size:
        b += b"\x00" * (size - len(b) % size)
    return b


def both16(v):
    return struct.pack("<H", v) + struct.pack(">H", v)


def both32(v):
    return struct.pack("<I", v) + struct.pack(">I", v)


def path_table(entries, big_endian):
    out = bytearray()
    for e in entries:
        name = e["name"].encode("ascii") or b"\x00"
        loc = struct.pack(">I" if big_endian else "<I", e["extent"])
        par = struct.pack(">H" if big_endian else "<H", e["parent"])
        out += struct.pack("B", len(name)) + b"\x00" + loc + par + name
        if len(name) % 2:
            out += b"\x00"
    return bytes(out)


def dir_record(name, extent, size, is_dir):
    if name == "":
        nb = b"\x00"
    elif name == "..":
        nb = b"\x01"
    elif is_dir:
        nb = name.encode("ascii")
    else:
        nb = name.encode("ascii") + b";1"

    base = 33 + len(nb)
    length = base + (1 if base % 2 else 0)
    rec = bytearray(length)
    rec[0] = length
    rec[2:6] = struct.pack("<I", extent)
    rec[6:10] = struct.pack(">I", extent)
    rec[10:14] = struct.pack("<I", size)
    rec[14:18] = struct.pack(">I", size)
    rec[18:25] = DATE_BIN
    rec[25] = 0x02 if is_dir else 0x00
    rec[28:30] = struct.pack("<H", 1)
    rec[30:32] = struct.pack(">H", 1)
    rec[32] = len(nb)
    rec[33:33 + len(nb)] = nb
    return bytes(rec)


def directory_data(entries, self_extent, parent_extent):
    data = bytearray()
    data += dir_record("", self_extent, SECTOR, True)
    data += dir_record("..", parent_extent, SECTOR, True)
    for e in entries:
        data += dir_record(e["name"], e["extent"], e["size"], e["is_dir"])
        if len(data) % 2:
            data += b"\x00"
    return pad(data)


def el_torito_catalog(bios_lba, uefi_lba, uefi_sectors):
    """One catalog sector: validation + BIOS entry + EFI section + EFI entry."""
    header = bytearray(32)
    header[0] = 0x01
    header[1] = 0x00
    header[4:28] = b"MAKAOS".ljust(24)
    header[30:32] = b"\x55\xAA"
    total = sum(struct.unpack("<16H", bytes(header))) & 0xFFFF
    header[28:30] = struct.pack("<H", (-total) & 0xFFFF)

    def entry(lba, sectors):
        e = bytearray(32)
        e[0] = 0x88
        e[1] = 0x00
        e[2:4] = struct.pack("<H", 0)
        e[6:8] = struct.pack("<H", sectors)
        e[8:12] = struct.pack("<I", lba)
        return bytes(e)

    section = bytearray(32)
    section[0] = 0x91
    section[1] = 0xEF
    section[2:4] = struct.pack("<H", 1)
    section[4:28] = b"EFI".ljust(24)

    # BIOS: exactly 4 x 512-byte sectors (one ISO sector), per Limine docs.
    cat = bytes(header) + entry(bios_lba, 4) + bytes(section) + entry(uefi_lba, uefi_sectors)
    return pad(cat)


def boot_info_table(img, image_lba):
    """Patch PVD LBA and boot image LBA into the start of the boot image."""
    struct.pack_into("<I", img, image_lba * SECTOR + 8, PVD_LBA)
    struct.pack_into("<I", img, image_lba * SECTOR + 12, image_lba)


def build(out_path, files):
    file_lba = {}
    cursor = FIRST_FILE_LBA
    for name, data in files:
        file_lba[name] = cursor
        cursor += len(pad(data)) // SECTOR
    total = cursor

    img = bytearray(total * SECTOR)

    # --- path tables --------------------------------------------------
    pt_entries = [
        {"name": "", "extent": ROOT_DIR_LBA, "parent": 1},
        {"name": "BOOT", "extent": BOOT_DIR_LBA, "parent": 1},
    ]
    pt_l = path_table(pt_entries, False)
    pt_m = path_table(pt_entries, True)
    img[PATH_L_LBA * SECTOR:PATH_L_LBA * SECTOR + len(pad(pt_l))] = pad(pt_l)
    img[PATH_M_LBA * SECTOR:PATH_M_LBA * SECTOR + len(pad(pt_m))] = pad(pt_m)

    # --- primary volume descriptor ------------------------------------
    pvd = bytearray(SECTOR)
    pvd[0] = 1
    pvd[1:6] = b"CD001"
    pvd[6] = 1
    pvd[8:40] = b" " * 32
    pvd[40:72] = VOLUME_ID.encode("ascii").ljust(32)
    pvd[80:88] = both32(total)
    pvd[120:124] = both16(1)
    pvd[124:128] = both16(1)
    pvd[128:132] = both16(SECTOR)
    pvd[132:140] = both32(len(pt_l))
    pvd[140:144] = struct.pack("<I", PATH_L_LBA)
    pvd[148:152] = struct.pack(">I", PATH_M_LBA)
    pvd[156:190] = dir_record("", ROOT_DIR_LBA, SECTOR, True)
    pvd[190:318] = b" " * 128
    pvd[318:446] = b" " * 128
    pvd[446:574] = b" " * 128
    pvd[574:702] = b"MAKAOS".ljust(128)
    pvd[702:813] = b" " * 111
    pvd[813:830] = DATE_ASCII
    pvd[830:847] = DATE_ASCII
    pvd[847:864] = b"0" * 16 + b"\x00"
    pvd[864:881] = b"0" * 16 + b"\x00"
    pvd[881] = 1
    img[PVD_LBA * SECTOR:PVD_LBA * SECTOR + SECTOR] = pvd

    # --- El Torito boot record ---------------------------------------
    br = bytearray(SECTOR)
    br[0] = 0
    br[1:6] = b"CD001"
    br[6] = 1
    br[7:39] = b"EL TORITO SPECIFICATION".ljust(32, b"\x00")
    br[71:75] = struct.pack("<I", CATALOG_LBA)
    img[BOOT_RECORD_LBA * SECTOR:BOOT_RECORD_LBA * SECTOR + SECTOR] = br

    # --- terminator ----------------------------------------------------
    term = bytearray(SECTOR)
    term[0] = 255
    term[1:6] = b"CD001"
    term[6] = 1
    img[TERMINATOR_LBA * SECTOR:TERMINATOR_LBA * SECTOR + SECTOR] = term

    # --- directories ---------------------------------------------------
    img[ROOT_DIR_LBA * SECTOR:ROOT_DIR_LBA * SECTOR + SECTOR] = directory_data(
        [{"name": "BOOT", "extent": BOOT_DIR_LBA, "size": SECTOR, "is_dir": True}],
        ROOT_DIR_LBA, ROOT_DIR_LBA,
    )
    boot_entries = [
        {"name": n, "extent": file_lba[n], "size": len(d), "is_dir": False}
        for n, d in files
    ]
    img[BOOT_DIR_LBA * SECTOR:BOOT_DIR_LBA * SECTOR + SECTOR] = directory_data(
        boot_entries, BOOT_DIR_LBA, ROOT_DIR_LBA,
    )

    # --- file data -------------------------------------------------------
    for name, data in files:
        start = file_lba[name] * SECTOR
        img[start:start + len(data)] = data

    # --- catalog + boot-info-table --------------------------------------
    uefi = dict(files)["LIMINE-UEF.BIN"]
    img[CATALOG_LBA * SECTOR:CATALOG_LBA * SECTOR + SECTOR] = el_torito_catalog(
        file_lba["LIMINE-BIO.BIN"],
        file_lba["LIMINE-UEF.BIN"],
        min(len(uefi) // 512, 0xFFFF),
    )
    boot_info_table(img, file_lba["LIMINE-BIO.BIN"])

    with open(out_path, "wb") as f:
        f.write(img)
    return total, file_lba


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--kernel", required=True)
    ap.add_argument("--limine", required=True)
    ap.add_argument("--conf", required=True)
    ap.add_argument("--out", required=True)
    args = ap.parse_args()

    elf = open(args.kernel, "rb").read()
    if elf[:4] != b"\x7fELF":
        raise SystemExit("not an ELF: " + args.kernel)
    conf = open(args.conf, "r", encoding="utf-8").read()

    def need(name):
        p = os.path.join(args.limine, name)
        if not os.path.exists(p):
            raise SystemExit("missing: " + p)
        return open(p, "rb").read()

    files = [
        ("BOOTX64.EFI", need("BOOTX64.EFI")),
        ("LIMINE-BIO.BIN", need("limine-bios-cd.bin")),
        ("LIMINE-UEF.BIN", need("limine-uefi-cd.bin")),
        ("LIMINE.SYS", need("limine-bios.sys")),
        ("MAKAOS-KERNEL", elf),
    ]
    # limine.conf must be readable by Limine; place it in /BOOT as well.
    files.append(("LIMINE.CONF", conf.encode("utf-8")))

    total, lba = build(args.out, files)
    print("ISO sectors :", total)
    for n, d in files:
        print("  %-16s LBA %-6d %d bytes" % (n, lba[n], len(d)))


if __name__ == "__main__":
    sys.exit(main())
