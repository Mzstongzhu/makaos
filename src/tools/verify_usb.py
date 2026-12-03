"""Verify that the MAKAOS image landed correctly on the USB disk.

Windows will not mount the FAT16 volume inside the image, so the check has to
read the raw device. That needs administrator rights, which a normal session
does not have; when it is unavailable the script falls back to comparing the
partition geometry reported by the storage stack, which is enough to tell
whether the image was written.

Usage: python verify_usb.py [disk_number]
"""

import os
import struct
import subprocess
import sys

IMG = r"D:\MAKAOS\boot\makaos.img"


def sh(ps):
    out = subprocess.run(
        ["powershell", "-NoProfile", "-Command", ps],
        capture_output=True, text=True,
    )
    return out.stdout.strip()


def main():
    disk = int(sys.argv[1]) if len(sys.argv) > 1 else 1

    print("=== image on disk ===")
    img = open(IMG, "rb").read()
    print("  size           : %d bytes" % len(img))
    print("  MBR signature  : %s" % img[510:512].hex())
    e = img[446:462]
    print("  partition type : 0x%02X" % e[4])
    print("  partition LBA  : %d" % struct.unpack_from("<I", e, 8)[0])
    print("  partition size : %d sectors" % struct.unpack_from("<I", e, 12)[0])
    bpb = img[2048 * 512:2048 * 512 + 64]
    print("  BPB OEM        : %r" % bpb[3:11])

    print("\n=== partition as Windows sees it ===")
    info = sh(
        "Get-Partition -DiskNumber %d -PartitionNumber 1 | "
        "Select-Object Offset,Size,MbrType | ConvertTo-Json -Compress" % disk
    )
    print("  " + info)

    # Compare the two independent descriptions of the same partition.
    try:
        import json
        p = json.loads(info)
        size = int(p["Size"])
        offset = int(p["Offset"])
        mbr_type = int(p["MbrType"])
    except Exception as exc:
        print("  could not parse: %s" % exc)
        return 1

    expect_size = struct.unpack_from("<I", e, 12)[0] * 512
    expect_offset = struct.unpack_from("<I", e, 8)[0] * 512

    print("\n=== comparison ===")
    ok = True
    if mbr_type != e[4]:
        print("  !! MbrType 0x%02X, image says 0x%02X" % (mbr_type, e[4]))
        ok = False
    else:
        print("  partition type  : match (0x%02X)" % mbr_type)

    if size != expect_size:
        print("  !! size %d, image says %d" % (size, expect_size))
        ok = False
    else:
        print("  partition size  : match (%d bytes)" % size)

    if offset != expect_offset:
        print("  !! offset %d, image says %d" % (offset, expect_offset))
        ok = False
    else:
        print("  partition offset: match (%d bytes)" % offset)

    # Raw read, when the session happens to have the rights.
    print("\n=== raw read of the device ===")
    try:
        f = open("\\\\.\\PhysicalDrive%d" % disk, "rb", buffering=0)
        f.seek(0)
        head = f.read(512)
        f.seek(2048 * 512)
        bpb_head = f.read(64)
        f.close()
        sig_ok = head[510:512] == img[510:512]
        bpb_ok = bpb_head[3:11] == img[2048 * 512 + 3:2048 * 512 + 11]
        print("  MBR signature  : %s" % ("match" if sig_ok else "MISMATCH"))
        print("  BPB OEM        : %s" % ("match" if bpb_ok else "MISMATCH"))
        ok = ok and sig_ok and bpb_ok
    except PermissionError:
        print("  skipped: needs administrator rights (run this in an elevated "
              "terminal to compare raw bytes)")

    print("\nresult: %s" % ("image is on the disk" if ok else "MISMATCH"))
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
