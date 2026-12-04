#!/usr/bin/env python3
"""
mkefidisk.py - build a UEFI-bootable MAKAOS disk image with real directories.

UEFI firmware looks for the boot loader at the *path*

    /EFI/BOOT/BOOTX64.EFI

on the first FAT partition. That means the FAT volume needs genuine
subdirectories (EFI, EFI/BOOT), not just a flat root listing -- the earlier
version wrote "BOOTX64.EFI" into the root and firmware reported
"No bootable option or device was found".

This module implements enough of FAT16 to create directories the way the
specification says:

  * a directory is a file-like entity whose data area holds 32-byte entries
  * every directory starts with "." and ".." entries pointing at itself and
    its parent
  * a file entry points at the first cluster of a chain in the FAT

Image layout on disc:

    byte 0        MBR: one active FAT16-LBA partition at 1 MiB
    1 MiB         FAT16 partition: reserved | FAT1 | FAT2 | root | data

Files placed:

    /EFI/BOOT/BOOTX64.EFI    Limine's UEFI loader (firmware runs this)
    /LIMINE.CFG              Limine configuration
    /LIMINE.SYS              Limine BIOS stage 2 (harmless under UEFI)
    /MAKAOS.ELF              the kernel
"""

import argparse
import os
import struct
import sys

SECTOR = 512
BYTES_PER_CLUSTER = 4096
RESERVED_SECTORS = 32
NUM_FATS = 2
ROOT_ENTRY_COUNT = 512
PART_START = 2048
PART_TYPE_FAT16_LBA = 0x0E
FAT16_EOC = 0xFFFF

ATTR_DIR = 0x10
ATTR_ARCHIVE = 0x20
ATTR_VOLUME = 0x08


class Layout:
    def __init__(self, capacity_sectors):
        self.capacity = capacity_sectors
        self.spc = BYTES_PER_CLUSTER // SECTOR
        self.root_dir_sectors = (ROOT_ENTRY_COUNT * 32 + SECTOR - 1) // SECTOR
        fat_sectors = 1
        while True:
            data = capacity_sectors - RESERVED_SECTORS - NUM_FATS * fat_sectors - self.root_dir_sectors
            clusters = data // self.spc
            need = ((clusters + 2) * 2 + SECTOR - 1) // SECTOR
            if need <= fat_sectors:
                break
            fat_sectors = need
        self.fat_sectors = fat_sectors
        self.data_sector = RESERVED_SECTORS + NUM_FATS * fat_sectors + self.root_dir_sectors
        self.clusters = (capacity_sectors - self.data_sector) // self.spc
        if self.clusters > 0xFFED:
            raise SystemExit("partition too large for FAT16")
        self.cluster_bytes = self.spc * SECTOR


def short_name(name):
    base, _, ext = name.partition(".")
    if not base or len(base) > 8 or len(ext) > 3:
        raise SystemExit("name %r does not fit 8.3 format" % name)
    return base.upper().ljust(8).encode("ascii") + ext.upper().ljust(3).encode("ascii")


def lfn_entries(long_name):
    """Build FAT long-file-name entries for `long_name` (<= 255 chars).

    Each LFN entry stores 13 UTF-16 characters at offsets 1..10, 14..25 and
    28..31. Entries are written in *reverse* order with a sequence number in
    byte 0; the last one (first on disk) has 0x40 OR-ed in.
    """
    if len(long_name) > 255:
        raise SystemExit("long name too long: %r" % long_name)

    # Checksum of the 8.3 alias, as required by the spec (offset 13).
    base, _, ext = long_name.partition(".")
    alias = (base.upper()[:8].ljust(8) + ext.upper()[:3].ljust(3)).encode("ascii")
    chk = 0
    for b in alias:
        chk = (((chk & 1) << 7) + (chk >> 1) + b) & 0xFF

    chars = list(long_name.encode("utf-16-le"))
    # Pad to a multiple of 26 bytes (13 UTF-16 code units).
    while len(chars) % 26:
        chars += b"\x00".decode().encode("utf-16-le") if False else b"\x00\x00"
    # Terminate if the name length is an exact multiple of 13.
    if len(long_name) % 13 == 0:
        chars += b"\x00\x00"

    units = [bytes(chars[i:i + 2]) for i in range(0, len(chars), 2)]
    groups = [units[i:i + 13] for i in range(0, len(units), 13)]

    out = []
    for seq, group in enumerate(reversed(groups), start=1):
        e = bytearray(32)
        e[0] = seq | (0x40 if seq == len(groups) else 0)
        e[11] = 0x0F
        e[13] = chk
        g = list(group) + [b"\x00\x00"] * (13 - len(group))
        e[1:11] = b"".join(g[0:5])
        e[14:26] = b"".join(g[5:11])
        e[28:32] = b"".join(g[11:13])
        out.append(bytes(e))
    return out


class Dir:
    """A directory being built in memory."""

    def __init__(self, name, parent=None):
        self.name = name
        self.parent = parent
        self.entries = []   # (raw11, attr, first_cluster, size)
        self.cluster = 0

    def add_file(self, name, first_cluster, size):
        self.entries.append((short_name(name), ATTR_ARCHIVE, first_cluster, size))

    def add_dir(self, name, d):
        self.entries.append((short_name(name), ATTR_DIR, d.cluster, 0))


def root_entry(name, attr, cluster, size):
    """Return the directory entries for `name`, including LFN when needed."""
    base, _, ext = name.partition(".")
    needs_lfn = len(base) > 8 or len(ext) > 3 or " " in name or name != name.upper()

    e = bytearray(32)
    if needs_lfn:
        # Use a tilde alias for the short entry, as FAT writers do.
        alias_base = (base[:6] + "~1") if len(base) > 6 else base
        short = (alias_base.upper()[:8].ljust(8) + ext.upper()[:3].ljust(3)).encode("ascii")
        head = b"".join(lfn_entries(name))
    else:
        short = short_name(name)
        head = b""

    e[0:11] = short
    e[11] = attr
    e[26:28] = (cluster & 0xFFFF).to_bytes(2, "little")
    e[28:32] = (size & 0xFFFFFFFF).to_bytes(4, "little")
    return head + bytes(e)


class Fat16Volume:
    def __init__(self, layout):
        self.lay = layout
        self.fat = [0] * (layout.clusters + 2)
        self.fat[0] = 0xFFF8
        self.fat[1] = FAT16_EOC
        self.next_free = 2
        self.data = bytearray()

    def alloc(self, n):
        start = self.next_free
        for i in range(n):
            c = start + i
            if c >= len(self.fat):
                raise SystemExit("disk full")
            self.fat[c] = c + 1 if i + 1 < n else FAT16_EOC
        self.next_free += n
        return start

    def clusters_for(self, size):
        return max(1, (size + self.lay.cluster_bytes - 1) // self.lay.cluster_bytes)

    # -- cluster-addressed storage -------------------------------------
    #
    # `self.data` is the data area of the volume. Cluster N must live at byte
    # offset (N-2)*cluster_bytes, so every write goes through put() and the
    # array is grown as needed. Appending would silently shift every cluster.

    def put(self, cluster, blob):
        off = (cluster - 2) * self.lay.cluster_bytes
        end = off + len(blob)
        if end > len(self.data):
            self.data += b"\x00" * (end - len(self.data))
        self.data[off:end] = blob

    def write_file(self, content):
        n = self.clusters_for(len(content))
        start = self.alloc(n)
        padded = bytes(content) + b"\x00" * (n * self.lay.cluster_bytes - len(content))
        self.put(start, padded)
        return start

    def reserve_dir(self, nclusters):
        """Allocate clusters for a directory; zero-filled via put()."""
        start = self.alloc(nclusters)
        self.put(start, b"\x00" * (nclusters * self.lay.cluster_bytes))
        return start

    def serialize(self):
        lay = self.lay
        img = bytearray(lay.capacity * SECTOR)

        bpb = bytearray(SECTOR)
        bpb[0:3] = b"\xEB\x3C\x90"
        bpb[3:11] = b"MAKAOS  "
        struct.pack_into("<H", bpb, 11, SECTOR)
        bpb[13] = lay.spc
        struct.pack_into("<H", bpb, 14, RESERVED_SECTORS)
        bpb[16] = NUM_FATS
        struct.pack_into("<H", bpb, 17, ROOT_ENTRY_COUNT)
        struct.pack_into("<H", bpb, 19, 0)
        bpb[21] = 0xF8
        struct.pack_into("<H", bpb, 22, lay.fat_sectors)
        struct.pack_into("<H", bpb, 24, 32)
        struct.pack_into("<H", bpb, 26, 64)
        struct.pack_into("<I", bpb, 28, PART_START)
        struct.pack_into("<I", bpb, 32, lay.capacity)
        bpb[36] = 0x80
        bpb[38] = 0x29
        struct.pack_into("<I", bpb, 39, 0x4D414B41)
        bpb[43:54] = b"MAKAOS FAT "
        bpb[54:62] = b"FAT16   "
        bpb[510:512] = b"\x55\xAA"
        img[0:SECTOR] = bpb

        fat = bytearray()
        for v in self.fat:
            fat += struct.pack("<H", v & 0xFFFF)
        fat += b"\x00" * (lay.fat_sectors * SECTOR - len(fat))
        for i in range(NUM_FATS):
            off = (RESERVED_SECTORS + i * lay.fat_sectors) * SECTOR
            img[off:off + len(fat)] = fat

        data_off = lay.data_sector * SECTOR
        img[data_off:data_off + len(self.data)] = self.data
        return img


def build_tree(vol, root, root_dir):
    """Assign clusters to every directory and emit their entries."""
    cb = vol.lay.cluster_bytes

    def emit(d, is_root=False):
        blob = bytearray()
        if not is_root:
            # "." and ".." entries are mandatory for non-root directories.
            dot = bytearray(32)
            dot[0:11] = b".          "
            dot[11] = ATTR_DIR
            struct.pack_into("<H", dot, 26, d.cluster)
            blob += dot
            dotdot = bytearray(32)
            dotdot[0:11] = b"..         "
            dotdot[11] = ATTR_DIR
            parent_cl = 0 if d.parent is root else d.parent.cluster
            struct.pack_into("<H", dotdot, 26, parent_cl)
            blob += dotdot
        for raw, attr, cluster, size in d.entries:
            e = bytearray(32)
            e[0:11] = raw
            e[11] = attr
            struct.pack_into("<H", e, 26, cluster)
            struct.pack_into("<I", e, 28, size)
            blob += e
        if len(blob) > cb:
            raise SystemExit("directory %r too large" % d.name)
        return bytes(blob) + b"\x00" * (cb - len(blob))

    # root entries go in the dedicated root area, not the data area
    root_blob = bytearray()
    for raw, attr, cluster, size in root.entries:
        e = bytearray(32)
        e[0:11] = raw
        e[11] = attr
        struct.pack_into("<H", e, 26, cluster)
        struct.pack_into("<I", e, 28, size)
        root_blob += e

    # child directory contents
    def walk(d):
        for child in d.children:
            blob = emit(child)
            idx = (child.cluster - 2) * cb
            vol.data[idx:idx + len(blob)] = blob
            walk(child)

    for child in root_dir.children:
        blob = emit(child)
        idx = (child.cluster - 2) * cb
        # grow the data area if this directory sits beyond what we appended
        if idx + len(blob) > len(vol.data):
            vol.data += b"\x00" * (idx + len(blob) - len(vol.data))
        vol.data[idx:idx + len(blob)] = blob
        walk(child)

    return bytes(root_blob)


# --- MKFS volume seeding -------------------------------------------------
#
# Lets a freshly built image already contain programs, so a first boot can run
# something instead of requiring the user to type a 15 KiB binary in through
# the shell.
#
# The layout written here must match mkfs.rs exactly:
#   sector 16384        superblock
#   sector 16385        block bitmap (plus inode bitmap in the last sector)
#   ...                 inode table (1024 entries of 96 bytes)
#   ...                 data blocks of 1024 bytes
#
VOLUME_START_LBA = 16384
INODE_COUNT = 1024
INODE_SIZE = 96
BLOCK_SIZE = 1024
MAX_BLOCKS = 262_144
KIND_FILE = 1
KIND_DIR = 2
NO_PARENT = 0xFFFFFFFF
ROOT_INODE = 0


def _super_checksum(data_start, data_blocks, inode_count, root):
    """FNV-1a over the same words mkfs.rs hashes."""
    h = 0x811C9DC5
    for word in (BLOCK_SIZE, 2, data_start, data_blocks, inode_count, root):
        for b in word.to_bytes(4, 'little'):
            h ^= b
            h = (h * 0x01000193) & 0xFFFFFFFF
    return h


def _inode_bytes(name, kind, parent, first, blocks, size):
    """Encode a 96-byte MKFSv2 inode matching mkfs.rs::write_inode."""
    raw = bytearray(INODE_SIZE)
    nb = name.encode('ascii')[:68]
    raw[0:4] = kind.to_bytes(4, 'little')
    raw[4:8] = parent.to_bytes(4, 'little')
    raw[8:12] = first.to_bytes(4, 'little')
    raw[12:16] = blocks.to_bytes(4, 'little')
    raw[16:20] = size.to_bytes(4, 'little')
    raw[20:24] = (0).to_bytes(4, 'little')    # unused
    raw[24:28] = len(nb).to_bytes(4, 'little') # name length
    raw[28:28 + len(nb)] = nb
    return bytes(raw)


def seed_volume(disk, specs):
    """Write NAME=PATH files into the MKFS volume inside the image.

    This must match mkfs.rs::format() geometry exactly, including the bitmap
    sector count used by load_bitmaps().
    """
    files = []
    for spec in specs:
        if '=' not in spec:
            raise SystemExit('--seed needs NAME=PATH, got %r' % spec)
        name, path = spec.split('=', 1)
        if len(name) > 68:
            raise SystemExit('seed name %r exceeds 68 characters' % name)
        if not name.isascii():
            raise SystemExit('seed name %r must be ASCII' % name)
        with open(path, 'rb') as fh:
            files.append((name, fh.read()))

    capacity = len(disk) // 512
    inode_sectors = (INODE_COUNT * INODE_SIZE + 511) // 512

    def geometry(data_start):
        data_blocks = min((capacity - data_start) // (BLOCK_SIZE // 512), MAX_BLOCKS)
        bitmap_bytes = (data_blocks + 7) // 8
        # Same formula as mkfs.rs::flush_bitmaps: round byte count up to u32
        # words, then up to 512-byte sectors.
        block_bitmap_sectors = (((bitmap_bytes + 3) // 4 + 511) // 512)
        bitmap_sectors = block_bitmap_sectors + 1  # +1 for the inode bitmap
        inode_lba = VOLUME_START_LBA + 1 + bitmap_sectors
        data_start2 = inode_lba + inode_sectors
        data_blocks2 = min((capacity - data_start2) // (BLOCK_SIZE // 512), MAX_BLOCKS)
        return data_start2, data_blocks2, block_bitmap_sectors, bitmap_sectors, inode_lba

    # Iterate once: the bitmap size changes data_start only slightly.
    data_start, data_blocks, block_bitmap_sectors, _, inode_lba = geometry(
        VOLUME_START_LBA + 2 + inode_sectors)
    if data_blocks == 0:
        raise SystemExit('image too small for an MKFS volume')

    # Superblock
    sb = bytearray(512)
    sb[0:8] = b'MKFSv2\x00\x00'
    sb[8:12] = (2).to_bytes(4, 'little')
    sb[12:16] = BLOCK_SIZE.to_bytes(4, 'little')
    sb[16:20] = data_start.to_bytes(4, 'little')
    sb[20:24] = data_blocks.to_bytes(4, 'little')
    sb[24:28] = INODE_COUNT.to_bytes(4, 'little')
    sb[28:32] = ROOT_INODE.to_bytes(4, 'little')
    sb[32:36] = _super_checksum(data_start, data_blocks, INODE_COUNT, ROOT_INODE).to_bytes(4, 'little')
    sb[36:40] = VOLUME_START_LBA.to_bytes(4, 'little')
    sb[40:44] = (VOLUME_START_LBA + 1).to_bytes(4, 'little')  # bitmap_lba
    sb[44:48] = inode_lba.to_bytes(4, 'little')
    off = VOLUME_START_LBA * 512
    disk[off:off + 512] = sb

    # Allocation bitmaps.
    bitmap_bytes = (data_blocks + 7) // 8
    block_bits = bytearray(block_bitmap_sectors * 512)
    inode_bits = bytearray(512)
    # Mark blocks used by seeded files.
    block_cursor = 0
    for _, data in files:
        nblocks = max(1, (len(data) + BLOCK_SIZE - 1) // BLOCK_SIZE)
        for b in range(block_cursor, block_cursor + nblocks):
            if b // 8 < len(block_bits):
                block_bits[b // 8] |= 1 << (b % 8)
        block_cursor += nblocks

    # Mark inodes used: root + one per file.
    inode_bits[0] |= 1 << 0
    for i in range(1, len(files) + 1):
        inode_bits[i // 8] |= 1 << (i % 8)

    bitmap_off = (VOLUME_START_LBA + 1) * 512
    disk[bitmap_off:bitmap_off + len(block_bits)] = block_bits
    # Inode bitmap follows the block bitmap run, in the next sector.
    disk[bitmap_off + block_bitmap_sectors * 512:bitmap_off + block_bitmap_sectors * 512 + 512] = inode_bits

    # Inode table.
    table = bytearray(INODE_COUNT * INODE_SIZE)
    table[0:INODE_SIZE] = _inode_bytes('/', KIND_DIR, NO_PARENT, 0, 0, 0)

    block_cursor = 0
    for i, (name, data) in enumerate(files, start=1):
        nblocks = max(1, (len(data) + BLOCK_SIZE - 1) // BLOCK_SIZE)
        table[i * INODE_SIZE:(i + 1) * INODE_SIZE] = _inode_bytes(
            name, KIND_FILE, ROOT_INODE, block_cursor, nblocks, len(data))
        base = (data_start + block_cursor * (BLOCK_SIZE // 512)) * 512
        disk[base:base + len(data)] = data
        block_cursor += nblocks

    table_off = inode_lba * 512
    disk[table_off:table_off + len(table)] = table
    return len(files)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--kernel", required=True)
    ap.add_argument("--limine", required=True)
    ap.add_argument("--conf", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--size-mb", type=int, default=64)
    ap.add_argument("--seed", action="append", default=[],
                    metavar="NAME=PATH",
                    help="write a file into the MKFS volume at build time, " 
                         "as NAME=PATH (repeatable)")
    args = ap.parse_args()

    elf = open(args.kernel, "rb").read()
    if elf[:4] != b"\x7fELF":
        raise SystemExit("kernel is not an ELF")
    conf = open(args.conf, "r", encoding="utf-8").read()
    bootx64 = open(os.path.join(args.limine, "BOOTX64.EFI"), "rb").read()
    bios_sys = open(os.path.join(args.limine, "limine-bios.sys"), "rb").read()

    total = args.size_mb * 1024 * 1024 // SECTOR
    part_sectors = total - PART_START
    lay = Layout(part_sectors)
    vol = Fat16Volume(lay)

    # ---- directories must exist before entries can point at them -------
    # Reserve one cluster each and remember their numbers.
    efi_cluster = vol.reserve_dir(1)
    boot_cluster = vol.reserve_dir(1)
    vol.data += b"\x00" * (2 * lay.cluster_bytes)

    # ---- files ----------------------------------------------------------
    f_boot = vol.write_file(bootx64)
    conf_bytes = conf.encode("utf-8")
    f_cfg = vol.write_file(conf_bytes)
    f_sys = vol.write_file(bios_sys)
    f_elf = vol.write_file(elf)

    # ---- directory entries ---------------------------------------------
    def ent(name, attr, cluster, size):
        e = bytearray(32)
        e[0:11] = short_name(name)
        e[11] = attr
        struct.pack_into("<H", e, 26, cluster)
        struct.pack_into("<I", e, 28, size)
        return bytes(e)

    # root
    root_entries = bytearray()
    root_entries += ent("EFI", ATTR_DIR, efi_cluster, 0)
    root_entries += root_entry("limine.conf", ATTR_ARCHIVE, f_cfg, len(conf_bytes))
    root_entries += ent("LIMINE.SYS", ATTR_ARCHIVE, f_sys, len(bios_sys))
    root_entries += ent("MAKAOS.ELF", ATTR_ARCHIVE, f_elf, len(elf))

    # /EFI
    efi_entries = bytearray()
    dot = bytearray(32)
    dot[0:11] = b".          "
    dot[11] = ATTR_DIR
    struct.pack_into("<H", dot, 26, efi_cluster)
    efi_entries += dot
    dotdot = bytearray(32)
    dotdot[0:11] = b"..         "
    dotdot[11] = ATTR_DIR
    efi_entries += dotdot
    efi_entries += ent("BOOT", ATTR_DIR, boot_cluster, 0)

    # /EFI/BOOT
    boot_entries = bytearray()
    dot = bytearray(32)
    dot[0:11] = b".          "
    dot[11] = ATTR_DIR
    struct.pack_into("<H", dot, 26, boot_cluster)
    boot_entries += dot
    dotdot = bytearray(32)
    dotdot[0:11] = b"..         "
    dotdot[11] = ATTR_DIR
    struct.pack_into("<H", dotdot, 26, efi_cluster)
    boot_entries += dotdot
    boot_entries += ent("BOOTX64.EFI", ATTR_ARCHIVE, f_boot, len(bootx64))

    cb = lay.cluster_bytes

    # Write the directory contents through the same cluster addressing used
    # for files, so everything lands where the FAT says it does.
    vol.put(efi_cluster, bytes(efi_entries) + b"\x00" * (cb - len(efi_entries)))
    vol.put(boot_cluster, bytes(boot_entries) + b"\x00" * (cb - len(boot_entries)))

    img = vol.serialize()

    root_off = (RESERVED_SECTORS + NUM_FATS * lay.fat_sectors) * SECTOR
    img[root_off:root_off + len(root_entries)] = root_entries

    # ---- MBR + partition ------------------------------------------------
    disk = bytearray(total * SECTOR)
    e = bytearray(16)
    e[0] = 0x80
    e[1:4] = bytes([0x00, 0x04, 0x00])
    e[4] = PART_TYPE_FAT16_LBA
    e[5:8] = bytes([0xFE, 0xFF, 0xFF])
    struct.pack_into("<I", e, 8, PART_START)
    struct.pack_into("<I", e, 12, part_sectors)
    disk[446:462] = e
    disk[510:512] = b"\x55\xAA"
    disk[PART_START * SECTOR:PART_START * SECTOR + len(img)] = img

    # Optionally pre-populate the MKFS volume so a fresh image already has a
    # bootable program on it. Layout mirrors mkfs.rs: superblock at sector
    # 16384, inode table next, then 1 KiB data blocks.
    if args.seed:
        seed_volume(disk, args.seed)

    with open(args.out, "wb") as f:
        f.write(disk)

    print("image      : %s (%.1f MB)" % (args.out, len(disk) / 1024 / 1024))
    print("partition  : LBA %d, %d sectors, FAT16" % (PART_START, part_sectors))
    print("directory  : /EFI (cluster %d), /EFI/BOOT (cluster %d)" % (efi_cluster, boot_cluster))
    print("files      :")
    print("   /EFI/BOOT/BOOTX64.EFI  %8d bytes  cluster %d" % (len(bootx64), f_boot))
    print("   /LIMINE.CFG            %8d bytes  cluster %d" % (len(conf), f_cfg))
    print("   /LIMINE.SYS            %8d bytes  cluster %d" % (len(bios_sys), f_sys))
    print("   /MAKAOS.ELF            %8d bytes  cluster %d" % (len(elf), f_elf))


if __name__ == "__main__":
    sys.exit(main())