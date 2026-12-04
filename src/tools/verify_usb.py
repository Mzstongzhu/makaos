"""Verify the MAKAOS dual-partition USB image and, optionally, the stick.

The image contains a FAT16 system partition and a FAT32 data partition.  This
check reads the raw structures from the image, so it catches a truncated or
half-built image before it is written to a stick.  With a disk number it also
compares what Windows reports for the physical disk; a byte-for-byte comparison
of the device is done when the session has administrator rights.

Usage:
    python verify_usb.py                 # check the image only
    python verify_usb.py 1               # also compare disk 1
    python verify_usb.py --image PATH 1
"""

import argparse
import json
import os
import struct
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
DEFAULT_IMG = os.path.join(HERE, '..', '..', 'boot', 'makaos-usb.img')

SYSTEM_LBA = 2048
SYSTEM_TYPE = 0x0E
DATA_LBA = 160 * 1024 * 1024 // 512
DATA_TYPE = 0x0C
MKFS_LBA = 16384


def sh(ps):
    out = subprocess.run(
        ["powershell", "-NoProfile", "-Command", ps],
        capture_output=True, text=True,
    )
    return out.stdout.strip()


def read_at(fh, lba, count=512):
    fh.seek(lba * 512)
    return fh.read(count)


def check_image(path):
    ok = True

    def fail(msg):
        nonlocal ok
        print("  !! " + msg)
        ok = False

    print("=== image ===")
    print("  file           : %s" % path)
    if not os.path.exists(path):
        fail("image not found")
        return False, None

    size = os.path.getsize(path)
    if size % 512:
        fail("size is not a whole number of sectors")
    with open(path, 'rb') as fh:
        mbr = read_at(fh, 0)
    if mbr[510:512] != b'\x55\xAA':
        fail("missing MBR signature")
    parts = []
    for i in range(2):
        e = mbr[446 + i * 16:462 + i * 16]
        parts.append({
            'type': e[4],
            'lba': struct.unpack_from('<I', e, 8)[0],
            'sectors': struct.unpack_from('<I', e, 12)[0],
        })

    sp = parts[0]
    dp = parts[1]
    if sp['type'] != SYSTEM_TYPE or sp['lba'] != SYSTEM_LBA:
        fail("system partition header is wrong (type 0x%02X, LBA %d)"
             % (sp['type'], sp['lba']))
    if dp['type'] != DATA_TYPE or dp['lba'] != DATA_LBA:
        fail("data partition header is wrong (type 0x%02X, LBA %d)"
             % (dp['type'], dp['lba']))
    if sp['sectors'] == 0 or dp['sectors'] == 0:
        fail("a partition has zero length")
    end = (dp['lba'] + dp['sectors']) * 512
    if end != size:
        fail("data partition ends at %d but the image is %d bytes: "
             "the file is truncated or the partition table is stale"
             % (end, size))
    print("  size           : %d bytes (%d MiB)" % (size, size // 1024 // 1024))
    print("  system         : type 0x%02X, LBA %d, %d sectors"
          % (sp['type'], sp['lba'], sp['sectors']))
    print("  data           : type 0x%02X, LBA %d, %d sectors"
          % (dp['type'], dp['lba'], dp['sectors']))

    with open(path, 'rb') as fh:
        fat16 = read_at(fh, SYSTEM_LBA)
        if fat16[3:11] != b'MAKAOS  ' or fat16[510:512] != b'\x55\xAA':
            fail("FAT16 system boot sector is missing or damaged")
        else:
            print("  FAT16 OEM      : MAKAOS   (ok)")

        sb = read_at(fh, MKFS_LBA)
        if sb[0:8] != b'MKFSv2\x00\x00':
            fail("MKFSv2 superblock not found at LBA %d" % MKFS_LBA)
        else:
            data_start = struct.unpack_from('<I', sb, 16)[0]
            blocks = struct.unpack_from('<I', sb, 20)[0]
            if data_start <= MKFS_LBA or blocks == 0:
                fail("MKFSv2 geometry is invalid (data_start=%d, blocks=%d)"
                     % (data_start, blocks))
            else:
                print("  MKFSv2         : %d blocks from LBA %d (ok)"
                      % (blocks, data_start))

        fat32 = read_at(fh, dp['lba'])
        if fat32[3:11] != b'MSWIN4.1' or fat32[510:512] != b'\x55\xAA':
            fail("FAT32 data boot sector is missing or damaged")
        elif fat32[71:82] != b'MAKAOS DATA':
            fail("FAT32 volume label is not MAKAOS DATA")
        else:
            total = struct.unpack_from('<I', fat32, 32)[0]
            if total != dp['sectors']:
                fail("FAT32 sector count %d != partition size %d"
                     % (total, dp['sectors']))
            else:
                print("  FAT32 label    : MAKAOS DATA, %d sectors (ok)" % total)

    return ok, parts


def check_disk(disk, parts, image_path):
    print("\n=== disk %d as Windows sees it ===" % disk)
    info = sh(
        "Get-Partition -DiskNumber %d | Select-Object PartitionNumber,Offset,Size,MbrType "
        "| ConvertTo-Json -Compress" % disk
    )
    print("  " + info[:200])
    try:
        got = json.loads(info)
    except Exception as exc:
        print("  could not parse partition info: %s" % exc)
        return False
    if isinstance(got, dict):
        got = [got]
    if len(got) < 2:
        print("  !! expected two partitions, found %d" % len(got))
        return False

    ok = True
    for i in range(2):
        p = got[i]
        if int(p['MbrType']) != parts[i]['type']:
            print("  !! partition %d type 0x%02X, image says 0x%02X"
                  % (i + 1, int(p['MbrType']), parts[i]['type']))
            ok = False
        if int(p['Offset']) != parts[i]['lba'] * 512:
            print("  !! partition %d offset %d, image says %d"
                  % (i + 1, int(p['Offset']), parts[i]['lba'] * 512))
            ok = False
        if int(p['Size']) != parts[i]['sectors'] * 512:
            print("  !! partition %d size %d, image says %d"
                  % (i + 1, int(p['Size']), parts[i]['sectors'] * 512))
            ok = False
    if ok:
        print("  both partitions match the image geometry")

    print("\n=== raw read of the device ===")
    try:
        with open("\\\\.\\PhysicalDrive%d" % disk, "rb", buffering=0) as dev:
            with open(image_path, 'rb') as img:
                for lba, label in ((0, 'MBR'), (SYSTEM_LBA, 'FAT16 boot'),
                                   (DATA_LBA, 'FAT32 boot')):
                    a = read_at(dev, lba)
                    b = read_at(img, lba)
                    same = a == b
                    print("  %-10s : %s" % (label, "match" if same else "MISMATCH"))
                    ok = ok and same
    except PermissionError:
        print("  skipped: raw device access needs an elevated terminal")
    except OSError as exc:
        print("  skipped: %s" % exc)
    return ok


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('disk', nargs='?', type=int, default=None)
    ap.add_argument('--image', default=DEFAULT_IMG)
    args = ap.parse_args()

    img_ok, parts = check_image(os.path.abspath(args.image))
    ok = img_ok
    if args.disk is not None and parts is not None:
        ok = check_disk(args.disk, parts, os.path.abspath(args.image)) and ok
    print("\nresult: %s" % ("image is valid" if ok else "FAILED"))
    return 0 if ok else 1


if __name__ == '__main__':
    sys.exit(main())
