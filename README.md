# MAKAOS

> A very small text-only operating system with a **hard-disk filesystem**.
> Runs on x86_64 UEFI machines from a USB stick or a disk image.
> Written in Rust, `no_std`, no heap, no external crates.

---

## How this code was written

**The source code in this repository was written by an AI model:
DeepSeek V4.1 Flash, through the DeepSeek Harness.**

**Later work, and the current source tree, were produced with HunYuan4 Flash
(Hy4 Flash)**, an AI model working under the same maintainer's direction. That
work includes the display driver, the fatal-error blue screen, the TTY shortcut
configuration, and the project clean-up. HunYuan4 Flash is named in the
copyright notice and in the system's `about` output.

A human directed the work: chose the goals, ran the builds, tested on real
hardware and against real firmware, reported what broke, and decided what to
build next. The model wrote the code and the debugging. Every claim in this
README about behaviour was checked by actually running the system -- the
serial logs, the QEMU screenshots and the shell transcripts quoted here come
from real runs, not from the model's expectations.

That distinction matters when reading this repository:

* **The design is the model's.** Where a choice looks odd, the reasoning is
  usually written next to it, and several of those comments record a bug that
  was hit and fixed rather than a plan that was followed.
* **The verification is real.** Bugs found along the way include a stack frame
  written in the wrong order, an IDT selector hard-coded to the wrong value,
  a filesystem superblock placed on top of the boot loader, and a Python slice
  assignment that silently did nothing. Each is documented where it happened.
* **It is not finished.** The AHCI driver does not work; see
  [Known limitations](#known-limitations). A model wrote that too, and reports
  it rather than hiding it.

If you are evaluating whether to trust this code, treat it the way you would
treat any unfamiliar contribution: read it, build it, run it.

---
## What it is

MAKAOS boots through UEFI firmware, hands control to Limine, and starts a
Rust kernel that owns the machine: it talks to the hardware directly, keeps a
persistent filesystem, and offers a shell that corrects mistyped commands.

| Layer | What it does |
|---|---|
| UEFI firmware | loads `EFI/BOOT/BOOTX64.EFI` from the FAT partition |
| Limine 12.11.3 | loads the kernel, hands over memory map, framebuffer, disk info |
| MAKAOS kernel | memory, interrupts, timer, keyboard, storage, shell |

Everything the system shows is stored as **plain ASCII**, so it renders
identically on any machine regardless of the host's code page or language
settings. There is no dependency on GB2312, UTF-8 byte order marks, or any
locale.

---

## Getting it running

Two raw disk images are shipped:

```
boot/makaos.img      128 MiB, one FAT16 partition (system only)
boot/makaos-usb.img  1 GiB, FAT16 system + FAT32 data partition
```

Both are UEFI bootable. Use `makaos-usb.img` for a USB stick: its second
partition is the X: drive that Windows can also read and write.

### QEMU

The image works with both QEMU machine types, but they behave differently:

```powershell
# i440fx ('pc'): has a real IDE controller, so the ATA PIO driver works
& 'C:\Program Files\qemu\qemu-system-x86_64.exe' `
  -m 512M -machine pc `
  -drive if=ide,file=D:\MAKAOS\boot\makaos.img,format=raw `
  -drive if=pflash,format=raw,unit=0,readonly=on,file=C:\ovmf.fd `
  -serial stdio
```

Replace `C:\ovmf.fd` with your UEFI firmware file; on many installs it is
`share/edk2-x86_64-code.fd` inside the QEMU directory.

On `q35` the storage controller is AHCI only, which this kernel does not yet
drive, so the disk backend falls back to RAM. The `pc` machine type gives a
real IDE controller and full disk support.

### VMware / VirtualBox / real hardware

1. Create a VM and **set firmware type to UEFI** (not BIOS).
2. Attach `boot/makaos.img` as a hard disk.
3. Boot.

On real hardware, write `boot/makaos-usb.img` to a USB stick with a raw image
writer, then select the UEFI boot entry. From an elevated PowerShell:

```powershell
D:\MAKAOS\src\tools\flash_usb.ps1 -DiskNumber 1
```

The script checks that the target is a USB disk, erases it, writes both
partitions and prints the resulting layout afterwards. Always check the disk
number first with `Get-Disk`; the wrong number destroys the wrong disk. From a
standard-user session, double-click `src\tools\FLASH_USB.bat` and approve the
administrator prompt instead; it opens the same script for disk 1.

To rebuild the image with sample files on X::

```powershell
cd D:\MAKAOS\src
python build_usb.py --seed hello.elf=examples\usbdata\hello.elf `
                    --seed-dir examples\usbdata
python tools\verify_usb.py 1
```

---

## The filesystem

MAKAOS stores files on the **hard disk** in its own small format, called MKFS.
Data survives a reboot.

```
Sector 0        MBR + boot area (never touched by the filesystem)
...
Sector 16384    MKFSv2 superblock
Sector 16385    allocation bitmaps (block bitmap + inode bitmap)
...             inode table (1024 entries of 96 bytes)
...             data blocks (1 KiB each)
```

The volume deliberately starts at sector 16384, well past the MBR, the
partition table and the boot loader. An earlier version placed the superblock
at sector 0 and destroyed the boot path the first time `format` ran.

If no disk is present the kernel falls back to a 512 KiB RAM volume, so the
filesystem commands always work; that volume is lost on reboot and the
`disk` command says so.

### Filesystem limits

The system volume (MKFS) was rebuilt to remove the limits of the first version:

| Property | Before | Now |
|---|---|---|
| inodes (files + directories) | 64 | 1024 |
| name length | 15 characters | 68 characters |
| deleted space | leaked | reclaimed via a block bitmap |
| name case | significant | case-insensitive |

Deleting a file now returns its blocks to the free pool. In the first version
blocks were only ever appended, so a long session of writing and deleting filled
the volume even though nothing was stored in it.

The block and inode bitmaps live in their own sectors straight after the
superblock, so a mount reads them once and every allocation is a bit scan
instead of a walk over the inode table.

Names are matched case-insensitively: `cat notes.txt` finds a file created as
`Notes.TXT`. That matches what people expect from a Windows-adjacent system and
avoids a whole class of "file not found" confusion.

---
### Filesystem commands

| Command | Meaning | Example |
|---|---|---|
| `disk` | show the storage backend and volume state | `disk` |
| `format` | create a fresh MKFS volume (**erases all files**) | `format` |
| `ls [path]` | list a directory | `ls`, `ls docs` |
| `cat <file>` | print a file | `cat notes.txt` |
| `nano <file>` | edit a text file full-screen | `nano notes.txt` |
| `write <file> <text...>` | create or replace a file | `write notes.txt hello` |
| `rm <name>` | delete a file or empty directory | `rm notes.txt` |
| `mkdir <name>` | create a directory | `mkdir docs` |
| `cd <path>` | change directory | `cd docs`, `cd /`, `cd ..` |
| `pwd` | print the working directory | `pwd` |
| `df` | filesystem usage | `df` |
| `tree` | show the whole volume as a tree | `tree` |
| `resetfs` | delete every file, keeping the volume formatted | `resetfs` |

Aliases: `dir`, `type`, `del`, `erase`, `rmdir`, `md`, `chdir`, `usage`.

File names are limited to 68 characters, ASCII only. `write` stores the text
given on the command line; `nano` edits a file interactively, creating it on the
first save. Its keys are arrows/Home/End/PgUp/PgDn to move, Enter and Backspace
to edit, Ctrl+S (or F2) to save, and Esc (or F10) to quit.

### First run

```
disk                      # confirm the backend is the disk
format                    # create the volume (erases everything)
write readme.txt hello    # create a file
ls                        # it is there
cat readme.txt            # hello
mkdir docs
write docs/a.txt note
tree
```

Reboot, and `ls` still shows the files.

---

## The X: drive: sharing files with Windows

The stick carries two partitions, so files can move between MAKAOS and Windows
without rebuilding anything:

```
USB stick
  partition 1   FAT16   128 MiB   MAKAOS system: UEFI loader, kernel, MKFS
  partition 2   FAT32   the rest  data partition, mounted as X:
```

Windows sees the second partition as **MAKAOS-DATA**. Copy an ELF onto it, then
run it on MAKAOS:

```
makaos> xls
X:/
  type  size  name
  file  12680 hello.elf
  file  323   readme.txt

makaos> xrun hello.elf
program loaded:
  entry   : 0x000040011D
  base    : 0x0000400000
  image   : 3 KiB
running...
hello from a program running on MAKAOS
usable memory : 386 MB
timer ticks   : 621
after 150 ms  : 638  (17 ticks later)
program finished.
```

| Command | Meaning |
|---|---|
| `xdrive` | describe the data partition |
| `xls [path]` | list it |
| `xcat <file>` | print a text file from it |
| `xrun <file.elf>` | load and run a program from it |

Paths accept either form: `xrun hello.elf` and `xrun X:\hello.elf` both work.

### Why the data partition is read-only

Reading needs the boot sector, the FAT and the directory entries. Writing also
needs free-cluster allocation, keeping the FSInfo hint consistent, updating
*both* FAT copies, and rolling back cleanly when the volume fills up mid-write.
Since the partition exists to carry files in from Windows, read access covers
the real use case and avoids a whole class of corruption bugs. Copy files from
Windows; read and run them on MAKAOS.

### Name handling

Windows stores long names as a run of LFN entries before the 8.3 entry, each
holding 13 UTF-16 characters. The driver reassembles them and matches
case-insensitively, so a file created as `Hello.ELF` in Explorer runs from
`xrun hello.elf`.

---

## Threads and terminals

Three threads, each owning one virtual terminal:

| Command | Meaning |
|---|---|
| `threads` (`ps`) | list threads, with state and terminal |
| `tty 1` / `tty 2` / `tty 3` | switch terminal |
| `spawn` | start a background demo thread on TTY2 |
| `kill [id]` | end a background task, by id or on the current TTY |

```
makaos> threads
  id  tty  state    stack  name
  0   1    running  0 KiB  shell  <- running
  1   2    ready    0 KiB  heartbeat
  2 of 3 thread slots in use
```

`kill 1` stops that thread and frees its slot. `kill` with no argument does the
same for the task bound to the terminal you are looking at. **Ctrl+Alt+Tab is
that command**: it ends the background task on the active TTY, never the shell
(thread 0). If the terminal has no background task, it says so instead of
doing nothing. `run` and `xrun` execute a program inside the shell thread, so
there is no separate process to interrupt there; those programs finish on
their own.

### Why scheduling is cooperative

A thread runs until it calls `yield_now` or blocks. There is no timer
preemption.

Preemptive scheduling needs a full register save on the interrupt stack,
per-thread kernel stacks, care around a thread interrupted inside allocator-like
code, and locks that are preemption-safe. Cooperative scheduling needs one rule:
every waiting loop must yield. The only long-running code here is the shell
waiting for a key, which is a single call site.

The catch, and the bug it caused: `sleep_until_key()` originally went straight
to `hlt`, so a background thread was never scheduled and stayed `ready` forever.
It now yields first and only then halts.

### The stack frame that must run backwards

`switch_context` pushes `rbx rbp r12 r13 r14 r15` and pops them in reverse, so a
fresh thread's frame has to be written from the *highest* address down: entry
point lowest, `r15` at the stack pointer, `rbx` highest. Written in push order
instead, the first switch jumps into garbage and faults. That is exactly what
happened, and it is why `prepare_stack` builds the frame from the bottom of the
list upward.

---
## Running programs

MAKAOS can load and run a single ELF program at a time. The image ships with
one already on the disk, so this works on first boot:

```
makaos> run hello.elf
program loaded:
  entry   : 0x000040011D
  base    : 0x0000400000
  image   : 3 KiB
running...
hello from a program running on MAKAOS
usable memory : 392 MB
timer ticks   : 388
after 150 ms  : 405  (17 ticks later)
program finished.
```

`elfinfo hello.elf` describes a binary without running it, which is the quickest
way to find out why `run` refused one.

### How a program talks to the system

There is no `int 0x80` and no `syscall` instruction. The kernel passes a
pointer, in `rdi`, to a table of function pointers:

```c
typedef struct {
    void     (*print)(const char *s);
    void     (*write)(const char *s);      // alias of print
    uint64_t (*ticks)(void);
    void     (*sleep_ms)(uint64_t ms);
    uint64_t (*memory_bytes)(void);
    void     (*clear)(void);
    void     (*putc)(char c);
    uint64_t (*getc)(void);                // 0 when no key is waiting
    void     (*exit)(void);                // leave with code 0
    const char *(*version)(void);
    const char *(*copyright)(void);
    const char *(*license)(void);
} makaos_api;

void _start(const makaos_api *api);
```

`exit` takes no arguments and returns code 0. A program that needs to report a
value returns it from `program_main`; the unwinder records that value in `rax`.

A direct function-pointer table was chosen over a trap interface because it
needs no privilege transition, no IDT entry per service and no ABI negotiation:
the program and the kernel share an address space by construction. The tradeoff
is that a program can corrupt kernel memory, so **programs must be trusted** --
the right model for a single-user system that loads its own binaries.

### Leaving a program

A program ends by calling `api->exit()`. Without it the kernel would still be
waiting inside the call, and the prompt would never come back:

```rust
#[no_mangle]
pub extern "C" fn _start(api: *const Api) -> ! {
    let api = unsafe { &*api };
    ...
    (api.exit)();
    unreachable!();
}
```

`exit` unwinds to the point right after the call, restoring the shell's stack.
It never returns, so anything after it is unreachable.

---
### Writing a program

Programs are `ET_EXEC` ELF64 binaries linked at a low address, built with
`x86_64-unknown-none`. The example in `src/examples/` is a complete, working
program in 120 lines:

```
src/examples/
  build.ps1          builds hello.elf
  progtest/main.rs   the program
  progtest/link.ld   linker script (loads at 0x400000)
```

A minimal program is:

```rust
#![no_std]
#![no_main]
use core::panic::PanicInfo;

#[panic_handler]
fn panic(_: &PanicInfo) -> ! { loop {} }

extern "C" fn print(api: &Api, s: &[u8]) { /* call api.print */ }

#[no_mangle]
pub extern "C" fn _start(api: *const Api) -> ! {
    let api = unsafe { &*api };
    (api.print)(b"hello\0".as_ptr());
    loop { unsafe { core::arch::asm!("hlt", options(nomem, nostack)) }; }
}
```

### What the loader supports

| Feature | Status |
|---|---|
| ELF64 little-endian x86-64 | yes |
| `ET_EXEC` at a fixed address | yes |
| `PT_LOAD` with `memsz >= filesz` (`.bss`) | yes |
| `ET_DYN` / position-independent | rejected: needs relocation |
| Dynamic linking | not supported |
| Multiple processes | not supported |
| User mode (ring 3) | not supported: programs run in ring 0 |

Load addresses below 1 MiB are rejected, because the firmware's real-mode
structures, the EBDA and the VGA windows live there. Addresses above 4 GiB are
rejected too: only the low 4 GiB are guaranteed identity mapped, and a program
is executed at the address it was linked for.

### Getting a program onto the disk

Two ways:

**Build it into the image** (the demo uses this):

```powershell
cd D:\MAKAOS\src
python mkefidisk.py `
  --kernel makaos-kernel\target\x86_64-unknown-none\release\makaos-kernel `
  --limine limine --conf limine.conf `
  --out D:\MAKAOS\boot\makaos.img --size-mb 128 `
  --seed hello.elf=examples\progtest\hello.elf
```

**Copy it from the filesystem** -- not yet possible: there is no `cp` command
and no way to type a binary in. Until a small transfer routine exists, programs
are placed at build time with `--seed`.

---
### The system states its own license

The copyright line is part of normal output, not something hidden behind a
command:

```
MAKAOS 1.0  -  a small, quiet machine.
...
With contributions from HunYuan4 Flash (Hy4 Flash).
Copyright (C) 2026 MAKAOS contributors and HunYuan4 Flash
License: 0BSD (use, copy, modify and distribute freely, without attribution)
```

| Command | Shows |
|---|---|
| `about` | version, platform, copyright, license |
| `license` | the full 0BSD text |
| `credits` | Limine, Haribote OS and OSASK attribution, and how the code was written |

The strings live in one module (`credits.rs`), so the claim the system makes
about itself cannot drift away from the `LICENSE` file.

Programs can show the same information: the service table exposes `version()`,
`copyright()` and `license()`, each returning a C string.

---
## Commands

### Getting started

| Command | Meaning |
|---|---|
| `help` | list every command |
| `help <name>` | explain one command |
| `keys` (`hotkeys`, `binds`) | shortcut table and command cheat sheet |
| `clear` (`cls`) | wipe the screen |
| `about` | what MAKAOS is |

### Machine information

| Command | Meaning |
|---|---|
| `sysinfo` | CPU, memory, firmware, display |
| `video` (`gfx`, `fb`, `screen`) | display driver: resolution, monitor, modes, text size |
| `post` | hardware self test |
| `lspci` | PCI devices on the bus |
| `mem` | physical memory map |
| `cpu` | CPUID details |
| `date` | date and time from the CMOS clock |
| `uptime` / `ticks` | how long the machine has been running |
| `fingerprint` | short hardware fingerprint |
| `kbdlog` | last 32 scancodes and what the driver decoded them into |

`kbdlog clear` discards the recorded history. Press a key first, then run
`kbdlog`; it is the quickest way to tell a keyboard that never sent a code from
one that sent an unexpected one. The first line also reports whether Caps Lock
is on.

### Display

`video` reports what the display driver found: the framebuffer resolution and
pixel format, the monitor name and native resolution decoded from EDID, the
preferred refresh rate, and the video modes Limine offered. This is also the
quickest way to confirm that a real machine handed MAKAOS the mode you expected.

The driver does not reprogram the GPU; it uses the mode the bootloader set up.
It does choose a text magnification from the detected resolution so the 80x25
console is not a tiny patch in the middle of a high-DPI screen:

```
video            show the display report
video scale 1    original 8x16 characters
video scale 2    twice as large (default on 1080p and up)
video scale 3    largest, for high-resolution panels
video scale auto go back to the detected default
```

The blue error screen uses the same magnification. On a BIOS boot with no
linear framebuffer, `video` says so and scaling has no effect.

### Small tools

`echo`, `calc`, `hexdump`, `color`, `theme`, `beep`, `whoami`

### Power

`reboot`, `halt`

---

## Making the shell your own

The shell is intentionally easy to extend. Everything about it lives in a
small number of files, and adding a command touches three of them.

### Where things live

| File | Responsibility |
|---|---|
| `src/makaos-kernel/src/cmdtable.rs` | which commands exist, and their aliases |
| `src/makaos-kernel/src/commands.rs` | what each command does |
| `src/makaos-kernel/src/suggest.rs` | "did you mean" correction |
| `src/makaos-kernel/src/shell.rs` | line editing, prompt, screen layout |
| `src/makaos-kernel/src/vga.rs` | how text reaches the screen |
| `src/makaos-kernel/src/keyboard.rs` | scancodes, modifier flags, key queue |
| `src/makaos-kernel/src/hotkey.rs` | key-to-command mapping, shown by `keys` |

### Adding a command in three steps

**1. Register it** in `cmdtable.rs`:

```rust
pub const TABLE: &[(&str, &str)] = &[
    // ...
    ("hello", "greet the user: hello [name]"),
];
```

Optional aliases go in `ALIASES`:

```rust
pub const ALIASES: &[(&str, &str)] = &[
    // ...
    ("hi", "hello"),
];
```

**2. Implement it** in `commands.rs`, inside the `match cmd { ... }` block:

```rust
"hello" => {
    let mut sh = SHELL.lock();
    sh.print("Hello from MAKAOS.");
    if !rest.is_empty() {
        sh.print(rest);
    }
}
```

`rest` is everything typed after the command word. Use `SHELL.lock()` for
anything the user reads, and `klog(...)` for the serial log.

**3. Rebuild:**

```powershell
cd D:\MAKAOS\src\makaos-kernel
cargo build --release
cd D:\MAKAOS\src
python mkefidisk.py `
  --kernel makaos-kernel\target\x86_64-unknown-none\release\makaos-kernel `
  --limine limine --conf limine.conf `
  --out D:\MAKAOS\boot\makaos.img --size-mb 128
```

Tab completion and typo correction pick the new command up automatically,
because both work from `cmdtable.rs`.

### Changing the prompt and banner

`commands.rs` contains `boot_banner`, which draws the text shown at startup.
The prompt string is in `shell.rs`; look for `makaos>`.

### Changing colours

`color <fg> <bg>` changes the palette at runtime. Colour numbers are the
standard VGA set: `0` black, `1` blue, `2` green, `3` cyan, `4` red,
`5` magenta, `6` brown, `7` light grey, `8` dark grey, `9` bright blue,
`10` bright green, `11` bright cyan, `12` bright red, `13` bright magenta,
`14` yellow, `15` white.

```rust
color 14 1     // yellow on blue
color 7 0      // back to the default
```

### Extended key handling

Scancode set 1 sends the arrow and paging keys as two bytes: `0xE0` followed by
the code. The release of such a key is `0xE0` followed by the code with bit 7
set, so the prefix arrives *before* the handler can tell a press from a release.

An earlier version checked for a release code first. The `0xE0` byte set an
"extended" flag, and the release byte then returned early without clearing it,
so the flag survived into the *next* keystroke: one arrow-key press made the
following character vanish, which is why `Up`, `Down`, `PgUp` and `PgDn` all
looked dead and typing after them lost a letter.

The flag is now consumed on both paths, so it cannot outlive the byte it
belongs to.

Tab completes to the longest common prefix of all matching commands, the way a
shell does. `he` + Tab used to only print a list, because `help` and `hexdump`
both start that way and the keystroke made no progress.

---
### Keyboard shortcuts

Run `keys` to print this table on the machine. It is generated from
`src/makaos-kernel/src/hotkey.rs`, the single place where keys, commands and
names are defined. Shortcuts act on the shell unless the row says otherwise.

| Key | Action |
|---|---|
| `Enter` | run the line |
| `Backspace` | delete a character |
| `Tab` | complete a command name (insert spaces in `nano`) |
| `Esc` | clear the line (quit `nano`) |
| `Up` / `Down` | command history |
| `PgUp` / `PgDn` | scroll output |
| `Arrows`, `Home`, `End` | move the cursor in `nano` |
| `Caps Lock` | toggle uppercase letters (LED and `CAPS` indicator follow it) |
| `Shift` + letter | invert Caps Lock for that letter |
| `F1` | `help` |
| `F2` | `about` (save, inside `nano`) |
| `F3` | `ls` |
| `F5` | `sysinfo` |
| `F10` | `reboot` (quit `nano`) |
| `Ctrl+L` | `clear` |
| `Ctrl+S` | save, inside `nano` only |
| `Alt+F1` / `Alt+F2` / `Alt+F3` | switch to TTY1 / TTY2 / TTY3 |
| `Ctrl+Alt+Tab` | end the background task on the active TTY (`kill`) |

Modifier order is always Ctrl, Alt, Shift. `Ctrl+Alt+Tab` targets the task
bound to the terminal on screen; it never stops the shell. See
[Threads and terminals](#threads-and-terminals).

### Command shorthands

Aliases resolve to canonical commands, so they complete, correct and display
like the long form. The most useful ones:

| Short | Full | Short | Full |
|---|---|---|---|
| `?` | `help` | `cls` | `clear` |
| `dir` | `ls` | `type` | `cat` |
| `sys` / `uname` | `sysinfo` | `gfx` / `fb` / `screen` | `video` |
| `ps` | `threads` | `kill` | `kill [id]` |
| `pci` | `lspci` | `selftest` | `post` |
| `hex` | `hexdump` | `fp` | `fingerprint` |
| `restart` | `reboot` | `shutdown` / `poweroff` | `halt` |

---

## Typo correction

A mistyped command is not simply rejected. MAKAOS compares the word against
every known name (including aliases) using Damerau-Levenshtein distance,
requires the first letter to agree, and prints the closest match:

```
makaos> lspc
I don't know the command 'lspc'.
  Did you mean  LSPCI ?
  Type it like this:   lspci
```

When nothing is close enough it says so and points at `help`, rather than
inventing a suggestion.

---

## Building from source

Requirements: Rust toolchain with the `x86_64-unknown-none` target, Python 3.
No C compiler, no linker script generator, no xorriso.

```powershell
rustup target add x86_64-unknown-none
cd D:\MAKAOS\src\makaos-kernel
cargo build --release        # builds cleanly; no_std static-access lint warnings remain

cd D:\MAKAOS\src
python mkefidisk.py --help
python build_usb.py --help
```

`mkefidisk.py` builds the single-partition system image; `build_usb.py` wraps
it and adds the FAT32 data partition for a USB stick.

`mkefidisk.py` writes a FAT16 partition containing:

```
/EFI/BOOT/BOOTX64.EFI    Limine UEFI loader (the firmware runs this)
/limine.conf             Limine configuration (long name, via LFN entries)
/LIMINE.SYS              Limine BIOS stage 2
/MAKAOS.ELF              the kernel
```

The FAT16 layout is built by hand: directories, cluster chains and a long
file name for `limine.conf`, which cannot be expressed as an 8.3 name.

---

## Design notes

### Why the display sometimes looks blank in QEMU

The kernel paints a 1280x800 framebuffer. QEMU's standard VGA device keeps
scanning out in its own mode, so `screendump` may show the firmware's last
frame even though the pixels are really in video memory. This was verified by
reading the framebuffer back from inside the kernel (`mismatched=0`) and by
reading the same physical address from the QEMU monitor. On VMware and on real
UEFI hardware the framebuffer displays normally. Use `-serial stdio` to watch
the system regardless.

### Interrupt selector

The IDT entries take their code selector from the live `CS` register rather
than a hard-coded `0x08`. Limine loads the kernel with selector `0x28`;
assuming `0x08` makes the very first interrupt fault while the CPU is pushing
the frame, which is an unrecoverable triple fault. The symptom is a machine
that dies the instant interrupts are enabled.

### IRQ handlers

Timer and keyboard handlers are assembly stubs that save the caller-saved
registers, call a Rust body and leave with `iretq`. Installing a plain Rust
function in the IDT looks fine until the first interrupt: the function returns
with `ret`, which does not pop the interrupt frame.

### Storage drivers

Two drivers exist:

* `ata.rs` -- legacy ATA PIO on ports 0x1F0..0x1F7. Works on i440fx and real
  hardware with an IDE controller.
* `ahci.rs` -- SATA through memory-mapped registers and DMA. The controller is
  detected and its ports configured, but commands are not yet completed on
  QEMU's ICH9 controller; the disk backend therefore uses ATA PIO where
  available and RAM otherwise.

`storage.rs` hides the difference: the filesystem only sees "read sectors" and
"write sectors".

---

### Crash reports

An unhandled CPU exception or a Rust panic no longer leaves a frozen screen.
The kernel paints a blue screen on whichever display the firmware actually
provided -- the linear framebuffer on UEFI, the text buffer on BIOS -- and
prints the same report to COM1:

```
MAKAOS - KERNEL FAULT
Page fault (#PF)
Page fault: memory was accessed that is not mapped.
Vector: 0x0E (14)   Code: 0x0000000000000002
RIP: 0x000000000040000A   CS: 0x0028
RFLAGS: 0x0000000000010216   RSP: 0x00000000154DF378
CR2 (faulting address): 0x0000000100000000
--- last serial log lines ---
...
Machine halted. Reset or power off.
```

The last twelve log lines are kept in a small lock-free ring buffer, so the
report still shows what happened immediately before the fault. Every
exception stub unpacks the frame the CPU pushed: vectors that carry an error
code (#DF, #TS, #NP, #SS, #AC, #MC, #GP, #PF, #CP) have their own assembly
entry, because a plain Rust handler would `ret` through that error code and
triple-fault before anything could be reported. The blue screen itself takes
no locks, so it works even when the fault happened inside code holding one.

---

## Known limitations

* AHCI disk access is not finished; use the `pc` machine type, or real
  hardware with an IDE controller, for a persistent volume.
* Text scale 3 repaints millions of pixels per keystroke, so it is slower on
  very large framebuffers. Use `video scale 2` if redraw feels sluggish.
* File names are ASCII, at most 68 characters.
* `nano` is a plain ASCII editor with an 8 KiB buffer; larger or binary files
  are outside its reach.
* A single directory tree, no permissions, no symlinks.
* Maximum 1024 files and directories in total.
* Scheduling is cooperative: a program that loops forever without calling
  `exit` still freezes the shell. No CPU exception occurs in that case, so
  there is no error code to show on the blue screen.

---

## Layout of this repository

```
boot/makaos.img        the bootable disk image
src/                   everything needed to rebuild it
  makaos-kernel/       the Rust kernel
  mkefidisk.py         disk image builder (FAT16 + Limine)
  limine.conf          boot menu configuration
  limine/              Limine binaries
  tools/               helper scripts
docs/                  additional documentation
```

---

## Acknowledgements

MAKAOS is an AI-assisted operating system project initiated and maintained by its repository owner.

Its development references the pseudocode, technical explanations, and design concepts of Haribote OS (the educational operating system presented in *30日でできる！OS自作入門*).

OSASK is the primary technical reference for future development when the Haribote OS materials do not provide sufficient guidance.

The implementation is developed with AI assistance under the maintainer's direction. MAKAOS is an independent project and is not an official OSASK or Haribote OS release.

The current source tree also carries contributions from **HunYuan4 Flash
(Hy4 Flash)**, an AI assistant working under the maintainer's direction. It is
named in the copyright notice and shown by the system's `about` command.

Third-party code, documentation, and assets remain subject to their respective licenses.

---
## License

MAKAOS is released under **0BSD**, which means you can use, copy, modify and
distribute it for any purpose, with or without a fee, and without being
required to keep the copyright notice:

```
Copyright (C) 2026 MAKAOS contributors and HunYuan4 Flash

Permission to use, copy, modify, and/or distribute this software for any
purpose with or without fee is hereby granted.

THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES ...
```

The executable this ecosystem builds on is **Limine**, which is a separate work
under a different license:

| Component | License | Notes |
|---|---|---|
| MAKAOS kernel and tooling | 0BSD | this repository |
| `limine.h` protocol definitions | 0BSD | the protocol was reimplemented from the specification |
| Limine binaries (`BOOTX64.EFI`, `limine-bios.sys`, ...) | BSD-2-Clause | bundled in `src/limine/`, see `src/limine/LICENSE` |

The bundled Limine binaries carry their own notice, which is preserved in
`src/limine/LICENSE` and reproduced here:

```
Copyright (C) 2019-2026 Mintsuki and contributors.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

1. Redistributions of source code must retain the above copyright notice, this
   list of conditions and the following disclaimer.

2. Redistributions in binary form must reproduce the above copyright notice,
   this list of conditions and the following disclaimer in the documentation
   and/or other materials provided with the distribution.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" ...
```

A bootable image built from this repository contains those binaries, so it is a
combined distribution: the kernel is 0BSD, the bootloader stays BSD-2-Clause.

### Attribution

**Written by:** DeepSeek V4.1 Flash, an AI model, driven through the DeepSeek
Harness. A human set the goals, ran every build, tested on real firmware, and
directed the debugging. See [How this code was written](#how-this-code-was-written).

**Additional work by:** HunYuan4 Flash (Hy4 Flash), an AI model, which produced
the display driver, fatal-error reporting, the TTY shortcut configuration and
the project clean-up. HunYuan4 Flash is also named in the copyright line and in
the `about` output.

**Boot protocol:** the Limine bootloader, by Mintsuki and contributors. The
protocol was reimplemented from the published specification (`limine.h`, 0BSD);
no Limine source code was copied into the kernel.

**Design ideas:** the cooperative scheduler and the filesystem layout were
designed after reading about **OSASK**, a small operating system by Hidemi
Kawai. No code was copied. The idea that carried over is that a system should
stay small enough for one person to understand end to end, and that a small
system can still be a real one rather than a demonstration.
