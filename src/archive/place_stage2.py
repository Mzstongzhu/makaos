"""Place Limine stage 2 exactly where stage 1 looks for it.

Stage 1 reads its load parameters from offset 0x1a4 of the boot sector:
    u32 starting LBA   (observed value 0x1000)
    u32 sector count   (0 = default 0x200)

`limine.exe bios-install` writes stage 2 at byte offset 0x1000 (LBA 8) but
leaves the parameter block saying LBA 0x1000. So stage 1 reads sector 4096,
finds zeroes, and gives up.

Rather than editing stage 1's parameters (which we tried and which did not
help), the robust fix is to *also* place stage 2 at the LBA the parameters
name. The image is large enough; we simply copy the stage-2 payload there.

This keeps stage 1's own logic untouched and works regardless of which
interpretation is correct, because stage 2 is present at both positions.
"""

import shutil
import struct
import sys

SECTOR = 512
PARAM_OFF = 0x1A4


def duplicate_stage2(path):
    data = bytearray(open(path, "rb").read())

    stage2_lba = struct.unpack_from("<I", data, PARAM_OFF)[0]
    count = struct.unpack_from("<I", data, PARAM_OFF + 4)[0]
    if count == 0:
        count = 0x200      # stage 1's default

    src_off = 0x1000       # where bios-install actually wrote it
    dst_off = stage2_lba * SECTOR
    length = count * SECTOR

    print("  stage 1 reads LBA %d (%d sectors = %d bytes)" % (stage2_lba, count, length))
    print("  copying stage 2 from byte 0x%x to byte 0x%x" % (src_off, dst_off))

    if dst_off + length > len(data):
        # Grow the image so the copy fits.
        grow = dst_off + length - len(data)
        print("  growing image by %d bytes" % grow)
        data += b"\x00" * grow

    data[dst_off:dst_off + length] = data[src_off:src_off + length]

    open(path, "wb").write(data)
    print("  done; image is now %.1f MB" % (len(data) / 1024 / 1024))


if __name__ == "__main__":
    for target in sys.argv[1:]:
        print("processing", target)
        duplicate_stage2(target)
