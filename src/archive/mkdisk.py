#!/usr/bin/env python3
"""
mkdisk.py - build a bootable MAKAOS *disk image* (not an ISO).

Why a disk image
----------------
Getting Limine's CD boot path to work from a hand-written ISO9660 image kept
failing: the firmware loaded stage 1 into 0x7c00, stage 1 then could not find
limine-bios.sys, and the machine silently fell back to the BIOS.

A plain disk image avoids all of that:

    byte 0          MBR + partition table (written by limine bios-install)
    0x1000          Limine BIOS stage 2 (written by limine bios-install)
    LBA 2048        one FAT16 partition containing:
                        LIMINE.SYS
                        LIMINE.CONF
                        MAKAOS-KERNEL

BIOS reads the MBR, jumps to the stage-1 code, stage 1 loads stage 2 from
sector 2, and stage 2 reads the FAT partition to find its files. This is the
layout the Limine project itself tests against, and it is also exactly what a
U-disk image should look like.

The image is written with plain Python: no xorriso, no mkfs, no external
tools. Everything (MBR, BPB, FAT tables, root directory, clusters) is
produced here.

Usage
-----
    python mkdisk.py --kernel <elf> --limine <dir> --conf <file> --out <img>
                     [--size-mb 64]
"""

import argparse
import os
import struct
import sys

SECTOR = 512
BYTES_PER_CLUSTER = 4096          # 8 sectors: the classic FAT16 default
RESERVED_SECTORS = 32             # stage 2 lands at 0x1000 = sector 8
NUM_FATS = 2
ROOT_ENTRY_COUNT = 512
PART_START = 2048                 # 1 MiB: what limine bios-install requires
PART_TYPE_FAT16_LBA = 0x0E

# Cluster values
FAT16_EOC = 0xFFFF
FAT16_BAD = 0xFFF7


class Layout:
    """Sector layout of the FAT16 partition."""

    def __init__(self, capacity_sectors):
        self.capacity = capacity_sectors
        self.spc = BYTES_PER_CLUSTER // SECTOR
        self.root_dir_sectors = (ROOT_ENTRY_COUNT * 32 + SECTOR - 1) // SECTOR

        # Grow the FAT until it can describe every cluster.
        fat_sectors = 1
        while True:
            data_sectors = (
                capacity_sectors
                - RESERVED_SECTORS
                - NUM_FATS * fat_sectors
                - self.root_dir_sectors
            )
            clusters = data_sectors // self.spc
            need = ((clusters + 2) * 2 + SECTOR - 1) // SECTOR
            if need <= fat_sectors:
                break
            fat_sectors = need

        self.fat_sectors = fat_sectors
        self.data_sector = RESERVED_SECTORS + NUM_FATS * fat_sectors + self.root_dir_sectors
        self.clusters = (capacity_sectors - self.data_sector) // self.spc
        if self.clusters > 0xFFED:
            raise SystemExit("partition too large for FAT16")


def short_name(name):
    """Convert a filename to an 8.3 FAT entry (name, ext) of bytes.

    FAT stores short names only: up to 8 characters, a dot, up to 3. Longer
    names are truncated, which silently breaks any config that refers to the
    full name. We refuse to truncate instead of guessing.
    """
    base, _, ext = name.partition(".")
    if len(base) > 8 or len(ext) > 3 or not base:
        raise SystemExit(
            "file name %r does not fit the 8.3 short-name format required by "
            "this FAT image (max 8 characters + 3-character extension)" % name
        )
    return base.upper().ljust(8).encode("ascii"), ext.upper().ljust(3).encode("ascii")


class FatBuilder:
    def __init__(self, layout, first_cluster_offset_bytes=0):
        self.lay = layout
        self.fat = [0] * (layout.clusters + 2)
        self.fat[0] = 0xFFF8   # media descriptor
        self.fat[1] = FAT16_EOC  # dirty/clean bit clear
        self.next_free = 2
        self.root_entries = []  # list of (name8, ext3, attr, cluster, size)
        self.data = bytearray()

    def alloc(self, count):
        start = self.next_free
        for i in range(count):
            c = start + i
            if c >= len(self.fat):
                raise SystemExit("disk full")
            self.fat[c] = c + 1 if i + 1 < count else FAT16_EOC
        self.next_free += count
        return start

    def add_file(self, name, content):
        clusters = max(1, (len(content) + BYTES_PER_CLUSTER - 1) // BYTES_PER_CLUSTER)
        start = self.alloc(clusters)
        padded = bytes(content) + b"\x00" * (clusters * BYTES_PER_CLUSTER - len(content))
        self.data += padded
        n8, e3 = short_name(name)
        self.root_entries.append((n8, e3, 0x20, start, len(content)))
        return start

    def serialize(self):
        lay = self.lay
        img = bytearray(lay.capacity * SECTOR)

        # Boot sector / BPB.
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

        # FAT copies.
        fat_bytes = bytearray()
        for v in self.fat:
            fat_bytes += struct.pack("<H", v & 0xFFFF)
        fat_bytes += b"\x00" * (lay.fat_sectors * SECTOR - len(fat_bytes))
        for i in range(NUM_FATS):
            off = (RESERVED_SECTORS + i * lay.fat_sectors) * SECTOR
            img[off:off + len(fat_bytes)] = fat_bytes

        # Root directory.
        root_off = (RESERVED_SECTORS + NUM_FATS * lay.fat_sectors) * SECTOR
        for idx, (n8, e3, attr, cluster, size) in enumerate(self.root_entries):
            e = bytearray(32)
            e[0:8] = n8
            e[8:11] = e3
            e[11] = attr
            struct.pack_into("<H", e, 26, cluster)
            struct.pack_into("<I", e, 28, size)
            img[root_off + idx * 32:root_off + idx * 32 + 32] = e

        # Data area.
        data_off = lay.data_sector * SECTOR
        img[data_off:data_off + len(self.data)] = self.data
        return img


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--kernel", required=True)
    ap.add_argument("--limine", required=True)
    ap.add_argument("--conf", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--size-mb", type=int, default=64)
    args = ap.parse_args()

    elf = open(args.kernel, "rb").read()
    if elf[:4] != b"\x7fELF":
        raise SystemExit("kernel is not an ELF: " + args.kernel)
    conf = open(args.conf, "r", encoding="utf-8").read()

    limine_sys = open(os.path.join(args.limine, "limine-bios.sys"), "rb").read()

    total_sectors = args.size_mb * 1024 * 1024 // SECTOR
    part_sectors = total_sectors - PART_START
    lay = Layout(part_sectors)

    fb = FatBuilder(lay)
    fb.add_file("LIMINE.SYS", limine_sys)
    fb.add_file("LIMINE.CFG", conf.encode("utf-8"))
    fb.add_file("MAKAOS.ELF", elf)
    part_img = fb.serialize()

    # Assemble the full disk: MBR area + partition.
    disk = bytearray(total_sectors * SECTOR)

    # Partition table entry: active FAT16 LBA partition at 1 MiB.
    entry = bytearray(16)
    entry[0] = 0x80
    entry[1:4] = bytes([0x00, 0x04, 0x00])
    entry[4] = PART_TYPE_FAT16_LBA
    entry[5:8] = bytes([0xFE, 0xFF, 0xFF])
    struct.pack_into("<I", entry, 8, PART_START)
    struct.pack_into("<I", entry, 12, part_sectors)
    disk[446:462] = entry
    disk[510:512] = b"\x55\xAA"

    disk[PART_START * SECTOR:PART_START * SECTOR + len(part_img)] = part_img

    with open(args.out, "wb") as f:
        f.write(disk)

    print("disk image   : %s" % args.out)
    print("size         : %.1f MB" % (len(disk) / 1024 / 1024))
    print("partition    : starts LBA %d, %d sectors, FAT16" % (PART_START, part_sectors))
    print("cluster size : %d bytes (%d sectors)" % (BYTES_PER_CLUSTER, lay.spc))
    print("files        :")
    for n8, e3, _, c, sz in fb.root_entries:
        print("   %-8s %-3s  %8d bytes  first cluster %d"
              % (n8.decode(), e3.decode(), sz, c))


if __name__ == "__main__":
    sys.exit(main())
