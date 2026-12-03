"""
build_iso.py -- build a bootable MAKAOS hybrid ISO using only Python 3.

No xorriso, no make, no WSL: this script writes a standards-compliant
ISO9660 image itself, so building works on any PC with Python installed.

Boots on:
  * real PCs in legacy BIOS mode   (El Torito x86 entry + MBR written by limine.exe)
  * real PCs in UEFI mode          (El Torito EFI entry -> /BOOT/BOOTX64.EFI)
  * QEMU / VirtualBox / VMware      (-cdrom works)

Disc layout produced here (ECMA-119 + El Torito):

    sector 0..14   system area
    sector 15      El Torito boot catalog
    sector 16      primary volume descriptor (PVD)
    sector 17      El Torito boot record volume descriptor
    sector 18      volume descriptor set terminator
    sector 19      path table (type L)
    sector 20      path table (type M)
    sector 21      root directory
    sector 22      BOOT directory
    sector 23...   files

    /BOOT/BOOTX64.EFI      Limine UEFI loader
    /BOOT/LIMINE-BIO.BIN   Limine BIOS CD image (El Torito x86 entry)
    /BOOT/LIMINE-UEF.BIN   Limine UEFI CD image (El Torito EFI entry)
    /BOOT/LIMINE.SYS       Limine BIOS stage 2
    /BOOT/MAKAOS-KERNEL    kernel ELF followed by the embedded limine.conf

How Limine finds the kernel and its configuration
-------------------------------------------------
Limine strips the file extension and the ";1" version suffix, so the stored
name MAKAOS-KERNEL;1 is opened as BOOT/MAKAOS-KERNEL.

The configuration lives 2048 bytes after the kernel file name, inside the
same file:

    "limine" magic (8 bytes)
    u64 little-endian config size
    "limine" bootloader id (8 bytes)
    2 zero bytes
    limine.conf text

`protocol: limine` then loads the ELF stored after the 4096-byte config area.

Usage:
    python build_iso.py --kernel <elf> --limine <dir> \
                        --conf limine.conf --out boot/makaos.iso
"""

import argparse
import os
import struct
import sys

SECTOR = 2048
VOLUME_ID = "MAKAOS"

# ISO filesystem sectors are numbered from the *filesystem start*, not from
# byte 0, because an MBR partition table occupies the first 1 MiB. Readers
# (and Limine) compute file positions relative to wherever the volume starts,
# which the PVD records via its own LBA 0. Limine reads the CD image through
# the El Torito entry, whose LBA is absolute, so we translate below.
FS_START_LBA_512 = 0            # filesystem starts at byte 0 (pure El Torito CD)
FS_START_BYTES = FS_START_LBA_512 * 512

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


# ---------------------------------------------------------------------------
# ECMA-119 helpers
# ---------------------------------------------------------------------------
def _pad(b, size=SECTOR):
    """Zero-pad to a multiple of `size`, returning immutable bytes."""
    b = bytes(b)
    if len(b) % size:
        b += b"\x00" * (size - len(b) % size)
    return b


def both16(v):
    """ECMA-119 "both byte orders" 16-bit field: little-endian, then big."""
    return struct.pack("<H", v) + struct.pack(">H", v)


def both32(v):
    """ECMA-119 "both byte orders" 32-bit field: little-endian, then big."""
    return struct.pack("<I", v) + struct.pack(">I", v)


def path_table(entries, big_endian):
    """Path table records (ECMA-119 9.4); returns the unpadded record series.

    The PVD must advertise the real length, never the sector-padded length.
    """
    out = bytearray()
    for e in entries:
        name = e["name"].encode("ascii")
        if not name:
            name = b"\x00"
        location = struct.pack(">I" if big_endian else "<I", e["extent"])
        parent = struct.pack(">H" if big_endian else "<H", e["parent"])
        out += struct.pack("B", len(name))
        out += b"\x00"  # extended attribute record length
        out += location
        out += parent
        out += name
        if len(name) % 2:
            out += b"\x00"
    return bytes(out)


def dir_record(name, extent, size, is_dir):
    """Build one ISO9660 directory record (ECMA-119 9.1)."""
    if name == "":
        name_bytes = b"\x00"
    elif name == "..":
        name_bytes = b"\x01"
    elif is_dir:
        name_bytes = name.encode("ascii")
    else:
        name_bytes = name.encode("ascii") + b";1"

    base = 33 + len(name_bytes)
    length = base + (1 if base % 2 else 0)
    rec = bytearray(length)
    rec[0] = length
    rec[1] = 0
    rec[2:6] = struct.pack("<I", extent)
    rec[6:10] = struct.pack(">I", extent)
    rec[10:14] = struct.pack("<I", size)
    rec[14:18] = struct.pack(">I", size)
    rec[18:25] = DATE_BIN
    rec[25] = 0x02 if is_dir else 0x00
    rec[26] = 0
    rec[27] = 0
    rec[28:30] = struct.pack("<H", 1)
    rec[30:32] = struct.pack(">H", 1)
    rec[32] = len(name_bytes)
    rec[33:33 + len(name_bytes)] = name_bytes
    return bytes(rec)


def directory_data(entries, self_extent, parent_extent):
    data = bytearray()
    data += dir_record("", self_extent, SECTOR, True)
    data += dir_record("..", parent_extent, SECTOR, True)
    for e in entries:
        data += dir_record(e["name"], e["extent"], e["size"], e["is_dir"])
        if len(data) % 2:
            data += b"\x00"
    if len(data) > SECTOR:
        raise SystemExit("directory too large for the single-sector layout")
    return _pad(data)


# ---------------------------------------------------------------------------
# Limine kernel file assembly
# ---------------------------------------------------------------------------
def limine_config_block(conf_text):
    text = conf_text.replace("\r\n", "\n")
    if not text.endswith("\n"):
        text += "\n"
    raw = text.encode("utf-8")
    if not raw.endswith(b"\x00"):
        raw += b"\x00"

    block = bytearray()
    block += b"limine\x00\x00"
    block += struct.pack("<Q", len(raw))
    block += b"limine\x00\x00"
    block += b"\x00\x00"
    block += raw
    return bytes(block)


def assemble_kernel(elf, conf_text):
    """ELF | pad to sector | 4096-byte config area | ELF again."""
    config = limine_config_block(conf_text)
    if len(config) > 2 * SECTOR:
        raise SystemExit("limine.conf is too large to embed (limit 4096 bytes)")
    config = _pad(config, 2 * SECTOR)

    part = bytearray(elf)
    rem = len(part) % SECTOR
    if rem:
        part += b"\x00" * (SECTOR - rem)
    part += config
    part += elf
    return _pad(part)


# ---------------------------------------------------------------------------
# El Torito boot catalog
# ---------------------------------------------------------------------------
def boot_catalog(bios_lba, bios_sectors, uefi_lba, uefi_sectors):
    """Build the El Torito boot catalog (one 2048-byte sector).

    Layout, per the El Torito specification and matching xorriso's output:

        +0    validation entry (32 bytes)
        +32   initial/default entry -> BIOS image
        +64   section header, platform EFI (32 bytes)
        +96   section entry -> UEFI image

    The validation entry carries a checksum over its own 32 bytes such that
    the 16-bit words sum to zero.
    """
    header = bytearray(32)
    header[0] = 0x01  # validation entry id
    header[1] = 0x00  # platform id: x86 BIOS
    header[2:4] = struct.pack("<H", 0)  # reserved
    header[4:28] = b"MAKAOS BOOT".ljust(24)  # id string
    header[28:30] = b"\x00\x00"  # checksum placeholder
    header[30:32] = b"\x55\xAA"  # key bytes 0x55 0xAA
    total = sum(struct.unpack("<16H", bytes(header))) & 0xFFFF
    header[28:30] = struct.pack("<H", (-total) & 0xFFFF)

    def entry(lba, size_in_512_sectors):
        e = bytearray(32)
        e[0] = 0x88  # bootable
        e[1] = 0x00  # no emulation
        e[2:4] = struct.pack("<H", 0)  # load segment (0 = let firmware choose)
        e[4] = 0
        e[5] = 0
        # El Torito sector count is in 512-byte virtual sectors.
        #
        # Limine requires `-boot-load-size 4`: exactly one 2048-byte ISO
        # sector. Loading the whole 28672-byte image (56 sectors) makes
        # firmware place it wrongly and CD boot never reaches Limine.
        e[6:8] = struct.pack("<H", size_in_512_sectors)
        e[8:12] = struct.pack("<I", lba)
        return bytes(e)

    section = bytearray(32)
    section[0] = 0x91  # final section header
    section[1] = 0xEF  # platform: EFI
    section[2:4] = struct.pack("<H", 1)
    section[4:28] = b"EFI".ljust(24)

    cat = bytes(header) + entry(bios_lba, bios_sectors) + bytes(section) + entry(uefi_lba, uefi_sectors)
    return _pad(cat)


# ---------------------------------------------------------------------------
# Image assembly
# ---------------------------------------------------------------------------
def build(out_path, files):
    file_lba = {}
    cursor = FIRST_FILE_LBA
    for name, data in files:
        file_lba[name] = cursor
        cursor += len(_pad(data)) // SECTOR
    total = cursor

    img = bytearray(total * SECTOR)

    # Path tables first: the PVD must advertise their true size.
    pt_entries = [
        {"name": "", "extent": ROOT_DIR_LBA, "parent": 1},
        {"name": "BOOT", "extent": BOOT_DIR_LBA, "parent": 1},
    ]
    pt_l = path_table(pt_entries, False)
    pt_m = path_table(pt_entries, True)
    img[PATH_L_LBA * SECTOR:PATH_L_LBA * SECTOR + len(_pad(pt_l))] = _pad(pt_l)
    img[PATH_M_LBA * SECTOR:PATH_M_LBA * SECTOR + len(_pad(pt_m))] = _pad(pt_m)

    # Primary volume descriptor.
    pvd = bytearray(SECTOR)
    pvd[0] = 1
    pvd[1:6] = b"CD001"
    pvd[6] = 1
    pvd[8:40] = b" " * 32
    pvd[40:72] = VOLUME_ID.encode("ascii").ljust(32)
    pvd[80:88] = both32(total)
    pvd[88:120] = b"\x00" * 32
    pvd[120:124] = both16(1)          # volume set size
    pvd[124:128] = both16(1)          # volume sequence number
    pvd[128:132] = both16(SECTOR)     # logical block size
    pvd[132:140] = both32(len(pt_l))  # real path table size
    pvd[140:144] = struct.pack("<I", PATH_L_LBA)
    pvd[144:148] = struct.pack("<I", 0)
    pvd[148:152] = struct.pack(">I", PATH_M_LBA)
    pvd[152:156] = struct.pack(">I", 0)
    pvd[156:190] = dir_record("", ROOT_DIR_LBA, SECTOR, True)
    pvd[190:318] = b" " * 128
    pvd[318:446] = b" " * 128
    pvd[446:574] = b" " * 128
    pvd[574:702] = b"MAKAOS".ljust(128)
    pvd[702:739] = b" " * 37
    pvd[739:776] = b" " * 37
    pvd[776:813] = b" " * 37
    pvd[813:830] = DATE_ASCII
    pvd[830:847] = DATE_ASCII
    pvd[847:864] = b"0" * 16 + b"\x00"
    pvd[864:881] = b"0" * 16 + b"\x00"
    pvd[881] = 1
    pvd[882] = 0
    img[PVD_LBA * SECTOR:PVD_LBA * SECTOR + SECTOR] = pvd

    # El Torito boot record volume descriptor (must be at sector 17).
    br = bytearray(SECTOR)
    br[0] = 0
    br[1:6] = b"CD001"
    br[6] = 1
    br[7:39] = b"EL TORITO SPECIFICATION".ljust(32, b"\x00")
    br[71:75] = struct.pack("<I", CATALOG_LBA)
    img[BOOT_RECORD_LBA * SECTOR:BOOT_RECORD_LBA * SECTOR + SECTOR] = br

    # Volume descriptor set terminator.
    term = bytearray(SECTOR)
    term[0] = 255
    term[1:6] = b"CD001"
    term[6] = 1
    img[TERMINATOR_LBA * SECTOR:TERMINATOR_LBA * SECTOR + SECTOR] = term

    # Directories.
    img[ROOT_DIR_LBA * SECTOR:ROOT_DIR_LBA * SECTOR + SECTOR] = directory_data(
        [{"name": "BOOT", "extent": BOOT_DIR_LBA, "size": SECTOR, "is_dir": True}],
        ROOT_DIR_LBA,
        ROOT_DIR_LBA,
    )
    boot_entries = [
        {"name": name, "extent": file_lba[name], "size": len(data), "is_dir": False}
        for name, data in files
    ]
    img[BOOT_DIR_LBA * SECTOR:BOOT_DIR_LBA * SECTOR + SECTOR] = directory_data(
        boot_entries, BOOT_DIR_LBA, ROOT_DIR_LBA
    )

    # Boot catalog.
    bios = dict(files)["LIMINE-BIO.BIN"]
    uefi = dict(files)["LIMINE-UEF.BIN"]
    # BIOS: load exactly one ISO sector (4 x 512), as Limine requires.
    # UEFI: no fixed size is needed; firmware reads the whole image.
    # El Torito sector numbers are absolute (relative to the start of the
    # whole disc), so add the 1 MiB offset to the filesystem-relative LBAs.
    iso_sector_of_fs = FS_START_BYTES // SECTOR
    img[CATALOG_LBA * SECTOR:CATALOG_LBA * SECTOR + SECTOR] = boot_catalog(
        file_lba["LIMINE-BIO.BIN"] + iso_sector_of_fs,
        4,
        file_lba["LIMINE-UEF.BIN"] + iso_sector_of_fs,
        min(len(uefi) // 512, 0xFFFF),
    )

    # File data.
    for name, data in files:
        start = file_lba[name] * SECTOR
        img[start:start + len(data)] = data

    out = img

    with open(out_path, "wb") as f:
        f.write(out)
    return total, file_lba


def _write_partition_table(img):
    """Single active partition covering the filesystem, type 0x17."""
    import struct as _struct
    total_512 = len(img) // 512
    entry = bytearray(16)
    entry[0] = 0x80
    entry[1:4] = bytes([0x00, 0x04, 0x00])
    entry[4] = 0x17
    entry[5:8] = bytes([0xFE, 0xFF, 0xFF])
    _struct.pack_into("<I", entry, 8, FS_START_LBA_512)
    _struct.pack_into("<I", entry, 12, total_512 - FS_START_LBA_512)
    img[446:510] = b"\x00" * 64
    img[446:462] = entry
    img[510:512] = b"\x55\xAA"


def main():
    ap = argparse.ArgumentParser(description="Build a bootable MAKAOS ISO with Python only.")
    ap.add_argument("--kernel", required=True, help="kernel ELF built by cargo")
    ap.add_argument("--limine", required=True, help="folder with the Limine bootloader files")
    ap.add_argument("--conf", required=True, help="limine.conf to embed")
    ap.add_argument("--out", required=True, help="output .iso path")
    args = ap.parse_args()

    elf = open(args.kernel, "rb").read()
    if not elf.startswith(b"\x7fELF"):
        raise SystemExit("not an ELF file: " + args.kernel)
    conf = open(args.conf, "r", encoding="utf-8").read()

    def need(name):
        path = os.path.join(args.limine, name)
        if not os.path.exists(path):
            raise SystemExit("missing Limine file: " + path)
        return open(path, "rb").read()

    files = [
        ("BOOTX64.EFI", need("BOOTX64.EFI")),
        ("LIMINE-BIO.BIN", need("limine-bios-cd.bin")),
        ("LIMINE-UEF.BIN", need("limine-uefi-cd.bin")),
        ("LIMINE.SYS", need("limine-bios.sys")),
        ("MAKAOS-KERNEL", assemble_kernel(elf, conf)),
    ]

    total, lba = build(args.out, files)

    print("kernel ELF  : %d bytes" % len(elf))
    print("ISO sectors : %d (%d bytes)" % (total, total * SECTOR))
    for name, data in files:
        print("  %-16s LBA %-6d %d bytes" % (name, lba[name], len(data)))
    print("written     : %s" % args.out)


if __name__ == "__main__":
    sys.exit(main())
