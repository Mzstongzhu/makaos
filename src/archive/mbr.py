"""Give the ISO a valid MBR partition table before limine bios-install runs.

Why this is needed
------------------
`limine bios-install` rewrites a hybrid ISO in place. It requires an existing
partition table and refuses a partition that starts below sector 63:

    error: A partition's start sector is less than 63, aborting.

Our hand-built ISO had no partition table at all, so bios-install printed
"No active partition found" and only wrote the stage-1 boot code. Limine's
stage 1 then could not locate limine-bios.sys, faulted, and firmware dropped
back to its own idle loop -- the machine simply did not boot.

The partition therefore has to start at LBA 2048 (1 MiB), the conventional
place, and the ISO filesystem has to live after it. bios-install rewrites the
first 512 bytes with the stage-1 code but keeps the partition table, so the
order is:

    1. build ISO with an initial 1 MiB offset
    2. write the partition table
    3. run limine bios-install (writes stage 1, keeps the table)
    4. patch the El Torito boot-info-table

This module only handles steps 2 and the offset maths; build_iso.py calls it.
"""

import struct

SECTOR_512 = 512
SECTOR_2048 = 2048
START_LBA_512 = 2048          # 1 MiB, the usual first-partition offset
HIDDEN_ISO = 0x17


def add_partition_table(data: bytearray) -> None:
    """Write a single protective partition covering the image after 1 MiB."""
    total_512 = len(data) // SECTOR_512

    entry = bytearray(16)
    entry[0] = 0x80                            # active
    entry[1:4] = bytes([0x00, 0x04, 0x00])     # CHS start (cosmetic)
    entry[4] = HIDDEN_ISO                      # partition type
    entry[5:8] = bytes([0xFE, 0xFF, 0xFF])     # CHS end (cosmetic)
    struct.pack_into("<I", entry, 8, START_LBA_512)
    struct.pack_into("<I", entry, 12, total_512 - START_LBA_512)

    data[446:510] = b"\x00" * 64
    data[446:462] = entry
    data[510:512] = b"\x55\xAA"
    print("  partition: type=0x%02X start_lba=%d sectors=%d"
          % (HIDDEN_ISO, START_LBA_512, total_512 - START_LBA_512))
