"""Patch Limine stage 1's stage2 location to match where the tool put it.

Observed with limine.exe 12.11.3 (windows-x86 build):

  * the tool prints   "Stage 2 to be located at byte offset 0x1000"
  * the tool writes   stage 2 at byte offset 0x1000  (sector 8)
  * the tool writes   the stage-1 parameter block with LBA = 0x1000

Stage 1 reads the sector number from that parameter block and loads
`min(count, 0x200)` sectors from it. With LBA 0x1000 it reads sector 4096
(byte offset 0x200000), which is all zeros on our image, so it fails and the
machine returns to the firmware.

Fix: rewrite the parameter block so the LBA matches the actual location.

Stage 1 layout (relative to the boot sector at 0x7c00):
    file offset 0x1a4 : u32 starting LBA of stage 2
    file offset 0x1a8 : u32 sector count (0 = use default 0x200)

We take the real location from wherever the stage-2 signature lives.
"""

import struct
import sys

STAGE2_SIG = bytes.fromhex("fc8b7424048b4c24")

# Parameter block offsets inside the 512-byte boot sector (stage 1 at 0x7c00).
PARAM_OFF = 0x1A4


def patch(path):
    data = bytearray(open(path, "rb").read())

    sig_at = data.find(STAGE2_SIG)
    if sig_at < 0:
        raise SystemExit("stage 2 not found in image")
    if sig_at % 512 != 0:
        raise SystemExit("stage 2 is not sector aligned (offset 0x%x)" % sig_at)

    real_lba = sig_at // 512
    declared = struct.unpack_from("<I", data, PARAM_OFF)[0]
    count = struct.unpack_from("<I", data, PARAM_OFF + 4)[0]

    print("  stage 2 actually at : byte 0x%x = LBA %d" % (sig_at, real_lba))
    print("  stage 1 parameter   : LBA %d, count %d" % (declared, count))

    if declared == real_lba:
        print("  already consistent, nothing to do")
        return

    struct.pack_into("<I", data, PARAM_OFF, real_lba)
    print("  patched parameter to LBA %d" % real_lba)

    open(path, "wb").write(data)


if __name__ == "__main__":
    target = sys.argv[1]
    print("patching", target)
    patch(target)
