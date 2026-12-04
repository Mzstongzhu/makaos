# Build a MAKAOS USB stick image that keeps its data partition.
#
# The stick carries two partitions:
#
#   partition 1  FAT16   128 MiB   MAKAOS system: UEFI loader, kernel, MKFS
#   partition 2  FAT32   the rest  data: files copied in from Windows
#
# Windows cannot create a partition inside a raw image, so the image is built
# here in two pieces: the system image comes from mkefidisk.py, and the FAT32
# data area is written after it. The result is a single .img that can be
# written to the stick with any raw writer, and MAKAOS mounts the second
# partition as X: at boot.
#
# Usage:
#   python build_usb.py [--out PATH] [--size-mb N] [--seed-dir DIR]
#
#   --seed-dir copies the contents of DIR into the data partition, which is how
#   sample programs get onto a freshly prepared stick.

import argparse
import os
import struct
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
SECTOR = 512

# Layout, in MiB from the start of the disk.
SYSTEM_OFFSET_MIB = 1
SYSTEM_SIZE_MIB = 128
DATA_OFFSET_MIB = 160          # leaves a gap so the data partition is aligned

# Geometry of the FAT32 data area. 4 KiB clusters keep the FAT small and match
# what Windows picks for a volume this size.
SPC = 8
RESERVED = 32
NUM_FATS = 2


def short_name(name):
    base, _, ext = name.partition('.')
    return (base.upper()[:8].ljust(8) + ext.upper()[:3].ljust(3)).encode('ascii')


def lfn_checksum(short11):
    s = 0
    for b in short11:
        s = (((s & 1) << 7) + (s >> 1) + b) & 0xFF
    return s


def lfn_entries(longname, short11):
    """Encode a long file name as FAT LFN entries, in on-disk order.

    Each entry holds 13 UTF-16 characters. Entries appear in reverse order and
    the first one on disk carries sequence number | 0x40.
    """
    chk = lfn_checksum(short11)
    chars = longname.encode('utf-16-le')
    units = [chars[i:i + 2] for i in range(0, len(chars), 2)]
    while len(units) % 13:
        units.append(b'\x00\x00')
    groups = [units[i:i + 13] for i in range(0, len(units), 13)]

    out = bytearray()
    for seq, g in enumerate(reversed(groups), start=1):
        e = bytearray(32)
        e[0] = seq | (0x40 if seq == len(groups) else 0)
        e[11] = 0x0F
        e[13] = chk
        g = g + [b'\x00\x00'] * (13 - len(g))
        e[1:11] = b''.join(g[0:5])
        e[14:26] = b''.join(g[5:11])
        e[28:32] = b''.join(g[11:13])
        out += e
    return bytes(out)


class Fat32Builder:
    """Assemble a FAT32 filesystem in memory."""

    def __init__(self, total_sectors):
        self.total = total_sectors
        self.clusters = total_sectors // SPC
        self.fat_sectors = ((self.clusters + 2) * 4 + SECTOR - 1) // SECTOR
        self.fat_sectors = (self.fat_sectors + 15) & ~15
        self.data_start = RESERVED + NUM_FATS * self.fat_sectors
        self.fat = [0] * (self.fat_sectors * SECTOR // 4)
        self.fat[0] = 0x0FFFFFF8
        self.fat[1] = 0x0FFFFFFF
        self.next_free = 2
        self.cluster_bytes = SPC * SECTOR
        self.data = bytearray()

    def alloc(self, n):
        start = self.next_free
        for i in range(n):
            self.fat[start + i] = (start + i + 1) if i + 1 < n else 0x0FFFFFFF
        self.next_free += n
        return start

    def write_data(self, blob):
        n = max(1, (len(blob) + self.cluster_bytes - 1) // self.cluster_bytes)
        start = self.alloc(n)
        idx = (start - 2) * self.cluster_bytes
        if idx + n * self.cluster_bytes > len(self.data):
            self.data += b'\x00' * (idx + n * self.cluster_bytes - len(self.data))
        self.data[idx:idx + len(blob)] = blob
        return start

    def dir_entries(self, items):
        """items: list of (name, is_dir, cluster, size)."""
        blob = bytearray()
        for name, is_dir, cluster, size in items:
            short11 = short_name(name)
            needs_lfn = len(name.partition('.')[0]) > 8 or name != name.upper()
            if needs_lfn:
                alias = (name.partition('.')[0][:6].upper() + '~1').encode()[:8].ljust(8)
                alias += name.partition('.')[2].upper().encode()[:3].ljust(3)
                blob += lfn_entries(name, alias)
                short11 = alias
            e = bytearray(32)
            e[0:11] = short11
            e[11] = 0x10 if is_dir else 0x20
            struct.pack_into('<H', e, 20, (cluster >> 16) & 0xFFFF)
            struct.pack_into('<H', e, 26, cluster & 0xFFFF)
            struct.pack_into('<I', e, 28, size)
            blob += e
        return bytes(blob)

    def build(self, tree):
        """tree: dict mapping path components to bytes (file) or dict (dir).

        Returns a bytearray containing only the used prefix of the volume:
        boot sector, FSInfo, FATs, root directory, and any seeded file data.
        The caller is responsible for writing this into a larger file or device
        and extending to `self.total * SECTOR` bytes.
        """
        # Allocate the root first so it is cluster 2.
        root = self.alloc(1)
        assert root == 2
        self._populate(root, tree)

        used_prefix = (self.data_start * SECTOR) + len(self.data)
        img = bytearray(used_prefix)

        bs = bytearray(512)
        bs[0:3] = b'\xEB\x58\x90'
        bs[3:11] = b'MSWIN4.1'
        struct.pack_into('<H', bs, 11, SECTOR)
        bs[13] = SPC
        struct.pack_into('<H', bs, 14, RESERVED)
        bs[16] = NUM_FATS
        struct.pack_into('<H', bs, 17, 0)
        struct.pack_into('<H', bs, 19, 0)
        bs[21] = 0xF8
        struct.pack_into('<H', bs, 22, 0)
        struct.pack_into('<H', bs, 24, 32)
        struct.pack_into('<H', bs, 26, 64)
        struct.pack_into('<I', bs, 32, self.total)
        struct.pack_into('<I', bs, 36, self.fat_sectors)
        struct.pack_into('<I', bs, 44, 2)
        struct.pack_into('<H', bs, 48, 1)
        struct.pack_into('<H', bs, 50, 6)
        bs[64] = 0x80
        bs[66] = 0x29
        struct.pack_into('<I', bs, 67, 0x4D414B41)
        bs[71:82] = b'MAKAOS DATA'
        bs[82:90] = b'FAT32   '
        bs[510:512] = b'\x55\xAA'
        img[0:512] = bs
        img[6 * SECTOR:7 * SECTOR] = bs

        fsinfo = bytearray(512)
        struct.pack_into('<I', fsinfo, 0, 0x41615252)
        struct.pack_into('<I', fsinfo, 484, 0x61417272)
        struct.pack_into('<I', fsinfo, 488, 0xFFFFFFFF)
        struct.pack_into('<I', fsinfo, 492, 0xFFFFFFFF)
        struct.pack_into('<I', fsinfo, 508, 0xAA550000)
        img[SECTOR:2 * SECTOR] = fsinfo

        fatbytes = bytearray(self.fat_sectors * SECTOR)
        for i, v in enumerate(self.fat):
            struct.pack_into('<I', fatbytes, i * 4, v)
        for k in range(NUM_FATS):
            off = (RESERVED + k * self.fat_sectors) * SECTOR
            img[off:off + len(fatbytes)] = fatbytes

        base = self.data_start * SECTOR
        img[base:base + len(self.data)] = self.data
        return img

    def _populate(self, cluster, node):
        items = []
        pending = []
        for name, value in node.items():
            if isinstance(value, dict):
                sub = self.alloc(1)
                items.append((name, True, sub, 0))
                pending.append((sub, value))
            else:
                c = self.write_data(value)
                items.append((name, False, c, len(value)))

        blob = bytearray(self.dir_entries(items))
        # Only subdirectories carry the . and .. entries; the root has neither,
        # and emitting them there makes directories list themselves.
        if cluster != 2:
            dot = bytearray(32)
            dot[0:11] = b'.          '
            dot[11] = 0x10
            struct.pack_into('<H', dot, 26, cluster)
            dotdot = bytearray(32)
            dotdot[0:11] = b'..         '
            dotdot[11] = 0x10
            struct.pack_into('<H', dotdot, 26, 0)
            blob = dot + dotdot + blob

        idx = (cluster - 2) * self.cluster_bytes
        if idx + len(blob) > len(self.data):
            self.data += b'\x00' * (idx + len(blob) - len(self.data))
        self.data[idx:idx + len(blob)] = blob

        for sub, value in pending:
            self._populate(sub, value)


def collect_tree(root_dir):
    tree = {}
    for name in sorted(os.listdir(root_dir)):
        path = os.path.join(root_dir, name)
        if os.path.isdir(path):
            tree[name] = collect_tree(path)
        else:
            tree[name] = open(path, 'rb').read()
    return tree


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--out', default=os.path.join(HERE, '..', 'boot', 'makaos-usb.img'))
    ap.add_argument('--size-mb', type=int, default=1024,
                    help='total image size; the data partition takes what is left')
    ap.add_argument('--seed-dir', default=None,
                    help='copy this directory into the data partition')
    ap.add_argument('--seed', action='append', default=[],
                    metavar='NAME=PATH',
                    help='write a file into the MKFS boot volume at build time, '
                         'as NAME=PATH (repeatable). Without this the system '
                         'volume has no superblock and the kernel reports '
                         '"no MKFS volume (run \'format\')".')
    ap.add_argument('--kernel', default=os.path.join(
        HERE, 'makaos-kernel', 'target', 'x86_64-unknown-none', 'release', 'makaos-kernel'))
    ap.add_argument('--skip-system', action='store_true',
                    help='reuse the existing system image in --out instead of rebuilding it')
    args = ap.parse_args()

    out = os.path.abspath(args.out)
    total_mb = args.size_mb
    if total_mb <= DATA_OFFSET_MIB:
        raise SystemExit('image must be larger than %d MiB' % DATA_OFFSET_MIB)

    # --- system partition ------------------------------------------------
    if args.skip_system:
        if not os.path.exists(out):
            raise SystemExit('--skip-system needs an existing image at %s' % out)
        sysimg = open(out, 'rb').read()[:SYSTEM_SIZE_MIB * 1024 * 1024]
        print('reusing system image from %s' % out)
    else:
        tmp = out + '.system'
        cmd = [
            sys.executable, os.path.join(HERE, 'mkefidisk.py'),
            '--kernel', args.kernel,
            '--limine', os.path.join(HERE, 'limine'),
            '--conf', os.path.join(HERE, 'limine.conf'),
            '--out', tmp, '--size-mb', str(SYSTEM_SIZE_MIB),
        ]
        # Seed the MKFS volume so a freshly flashed stick already carries
        # programs; without a superblock the kernel cannot mount it and `ls`
        # reports "filesystem not mounted".
        for spec in args.seed:
            cmd += ['--seed', spec]
        r = subprocess.run(cmd, capture_output=True, text=True)
        if r.returncode != 0:
            print(r.stdout)
            print(r.stderr)
            raise SystemExit('mkefidisk.py failed')
        sysimg = open(tmp, 'rb').read()
        os.remove(tmp)
        print('system partition : %d MiB' % SYSTEM_SIZE_MIB)

    # --- data partition ---------------------------------------------------
    data_offset_bytes = DATA_OFFSET_MIB * 1024 * 1024
    data_sectors = (total_mb * 1024 * 1024 - data_offset_bytes) // SECTOR
    fb = Fat32Builder(data_sectors)

    tree = {}
    if args.seed_dir and os.path.isdir(args.seed_dir):
        tree = collect_tree(args.seed_dir)
        print('seeding data partition with %d entries from %s'
              % (len(tree), args.seed_dir))
    part = fb.build(tree)
    data_size_mb = (data_sectors * SECTOR) // 1024 // 1024
    print('data partition  : %d MiB FAT32, %d clusters of %d bytes'
          % (data_size_mb, fb.clusters, fb.cluster_bytes))

    # --- assemble ---------------------------------------------------------
    # Write the final image sparsely: a small bytearray for the MBR and
    # metadata blocks is built in memory, but the empty data area is created by
    # seeking without filling it. This lets a 15 GB image fit on a machine that
    # cannot allocate 15 GB of RAM at once.
    sys_part_offset = SYSTEM_OFFSET_MIB * 1024 * 1024 // SECTOR
    sys_fat_start = 2048                       # mkefidisk.py places it here
    sys_fat = sysimg[sys_fat_start * SECTOR:]
    sys_dest = sys_part_offset * SECTOR

    mbr = bytearray(512)
    # Partition 1: FAT16 LBA, the MAKAOS system.
    e = bytearray(16)
    e[0] = 0x80
    e[1:4] = bytes([0x00, 0x04, 0x00])
    e[4] = 0x0E
    e[5:8] = bytes([0xFE, 0xFF, 0xFF])
    struct.pack_into('<I', e, 8, sys_part_offset)
    struct.pack_into('<I', e, 12, len(sys_fat) // SECTOR)
    mbr[446:462] = e
    # Partition 2: FAT32 LBA, the data partition.
    e2 = bytearray(16)
    e2[1:4] = bytes([0x00, 0x08, 0x00])
    e2[4] = 0x0C
    e2[5:8] = bytes([0xFE, 0xFF, 0xFF])
    struct.pack_into('<I', e2, 8, data_offset_bytes // SECTOR)
    struct.pack_into('<I', e2, 12, data_sectors)
    mbr[462:478] = e2
    mbr[510:512] = b'\x55\xAA'

    total_bytes = total_mb * 1024 * 1024
    with open(out, 'wb') as fh:
        fh.write(mbr)
        # System partition starts at 1 MiB.
        fh.seek(sys_dest, 0)
        fh.write(sys_fat)
        # Data partition starts at 160 MiB.
        fh.seek(data_offset_bytes, 0)
        fh.write(part)
        # Extend the file to the requested size; this creates a sparse file on
        # NTFS and leaves any unwritten gaps as zero-filled.
        fh.seek(total_bytes - 1, 0)
        fh.write(b'\x00')

    print('')
    print('wrote %s (%d MiB)' % (out, total_mb))
    print('  partition 1 : FAT16  system, LBA %d' % (SYSTEM_OFFSET_MIB * 1024 * 1024 // SECTOR))
    print('  partition 2 : FAT32  data,   LBA %d' % (data_offset_bytes // SECTOR))
    return 0


if __name__ == '__main__':
    sys.exit(main())
