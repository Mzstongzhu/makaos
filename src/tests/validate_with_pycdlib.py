"""Final validation of the shipped MAKAOS ISO."""
import io
import struct
import sys

import pycdlib

ISO = r"D:\MAKAOS\boot\makaos.iso"
iso = pycdlib.PyCdlib()
iso.open(ISO)

ok = []

print("== ISO9660 volume ==")
print("  volume id   :", iso.pvd.volume_identifier.decode().strip())
print("  block size  :", iso.pvd.log_block_size)
print("  sectors     :", iso.pvd.space_size)
ok.append(iso.pvd.volume_identifier.decode().strip() == "MAKAOS")
ok.append(iso.pvd.log_block_size == 2048)

print("\n== files ==")
root = iso.pvd.root_dir_record
boot_dir = next(c for c in root.children if c.file_identifier() == b"BOOT")
files = {}
for c in boot_dir.children:
    if bool(c.file_flags & 0x02):
        continue
    name = c.file_identifier().decode()
    files[name] = c.data_length
    print(f"  {name:22} {c.data_length:>9} bytes")
for want in ("BOOTX64.EFI;1", "LIMINE-BIO.BIN;1", "LIMINE-UEF.BIN;1", "LIMINE.SYS;1", "MAKAOS-KERNEL;1"):
    ok.append(want in files)

print("\n== kernel payload ==")
buf = io.BytesIO()
iso.get_file_from_iso_fp(buf, iso_path="/BOOT/MAKAOS-KERNEL;1")
blob = buf.getvalue()
ok.append(blob[:4] == b"\x7fELF")
magic = blob.find(b"limine\x00\x00")
size = struct.unpack_from("<Q", blob, magic + 8)[0]
conf = blob[magic + 26:magic + 26 + size].decode("utf-8", "replace")
print("  ELF magic    :", blob[:4].hex())
print("  config magic :", magic, "2048-aligned:", magic % 2048 == 0)
print("  config bytes :", size)
ok.append(magic >= 0 and magic % 2048 == 0)
ok.append("protocol: limine" in conf)
ok.append("MAKAOS-KERNEL" in conf)
print("  config preview:")
for line in conf.splitlines():
    if line.strip() and not line.strip().startswith("#"):
        print("     ", line)

print("\n== El Torito ==")
cat = iso.eltorito_boot_catalog
ok.append(cat is not None)
ie = cat.initial_entry
print(f"  BIOS entry   : bootable={ie.boot_indicator:#x} load_seg={ie.load_segment} "
      f"LBA={ie.load_rba} sectors={ie.sector_count}")
ok.append(ie.boot_indicator == 0x88)
for s in cat.sections:
    for e in s.section_entries:
        print(f"  UEFI entry   : platform={s.platform_id:#x} bootable={e.boot_indicator:#x} LBA={e.load_rba}")
        ok.append(e.boot_indicator == 0x88)

iso.close()

print("\n== hybrid boot (raw disk) ==")
raw = open(ISO, "rb").read()
print("  MBR signature:", raw[510:512].hex())
print("  stage1 jump  :", raw[0:2].hex())
ok.append(raw[510:512] == b"\x55\xaa")
ok.append(raw[0:1] == b"\xeb")

print("\n=============== RESULT ===============")
passed = sum(1 for x in ok if x)
print(f"checks passed: {passed} / {len(ok)}")
sys.exit(0 if all(ok) else 1)
