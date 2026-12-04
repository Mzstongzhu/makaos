//! The command table: every command the shell understands plus its short
//! description, shown by `help` and used by Tab completion and the
//! "did you mean" corrector.
//!
//! Aliases are listed as separate entries pointing at the same handler, so a
//! misspelled alias also gets corrected.

pub const TABLE: &[(&str, &str)] = &[
    // --- getting started -------------------------------------------------
    ("help", "list commands, or explain one: help <name>"),
    ("keys", "keyboard shortcuts and command cheat sheet"),
    ("clear", "wipe the screen"),
    ("about", "what MAKAOS is and what it can do"),
    ("license", "the license this system is under"),
    ("credits", "third-party credits and provenance"),
    // --- machine information --------------------------------------------
    ("sysinfo", "CPU, memory, firmware and display"),
    ("video", "display driver: resolution, monitor, modes, text scale"),
    ("post", "run a hardware self test and show results"),
    ("lspci", "list PCI devices found on the bus"),
    ("mem", "physical memory map and how much RAM is usable"),
    ("cpu", "CPUID details: vendor, family, features"),
    ("date", "current date and time from the CMOS clock"),
    ("uptime", "how long MAKAOS has been running"),
    ("ticks", "timer ticks since boot (100 per second)"),
    ("fingerprint", "a short hardware fingerprint of this computer"),
    // --- small tools ------------------------------------------------------
    ("echo", "print your text back"),
    ("calc", "add two numbers: calc 12 30 (hex allowed)"),
    ("hexdump", "show text or a number as hex and binary"),
    ("color", "paint a colour strip: color <fg> <bg>"),
    ("theme", "colour scheme: theme 1, theme 2 or theme 3"),
    ("beep", "play a test tone on the PC speaker"),
    ("whoami", "who you are"),
    // --- filesystem: the disk-backed volume -------------------------------
    ("disk", "show the detected ATA disk and its volume"),
    ("format", "create a fresh MKFS volume (erases all files)"),
    ("ls", "list a directory: ls [path]"),
    ("cat", "print a file: cat <file>"),
    ("nano", "edit a text file: nano <file>"),
    ("write", "create or replace a file: write <file> <text...>"),
    ("rm", "delete a file or empty directory: rm <name>"),
    ("mkdir", "create a directory: mkdir <name>"),
    ("cd", "change directory: cd <path>"),
    ("pwd", "print the working directory"),
    ("df", "filesystem usage"),
    ("tree", "show the whole volume as a tree"),
    ("resetfs", "delete every file, keeping the volume formatted"),
    // --- threads and terminals --------------------------------------------
    ("threads", "list running threads"),
    ("kill", "end a background task: kill [thread id]"),
    ("kbdlog", "show the last keys the keyboard sent"),
    ("tty", "switch terminal: tty 1, tty 2 or tty 3"),
    ("spawn", "start a background demo thread: spawn [n]"),
    // --- X: the FAT32 data partition --------------------------------------
    ("xls", "list the FAT32 data partition: xls [path]"),
    ("xcat", "print a file from X: xcat <file>"),
    ("xrun", "run a program from X: xrun <file.elf>"),
    ("xdrive", "describe the X: partition"),
    // --- programs ---------------------------------------------------------
    ("run", "load and run an ELF program from disk: run <file>"),
    ("elfinfo", "inspect an ELF file without running it: elfinfo <file>"),
    // --- power ------------------------------------------------------------
    ("reboot", "restart the machine"),
    ("halt", "stop the machine"),
];

/// Every accepted spelling, mapped to the canonical command name used by the
/// dispatcher. Keeping aliases here (rather than only in the `match`) lets
/// Tab completion and typo correction know about them too.
pub const ALIASES: &[(&str, &str)] = &[
    ("?", "help"),
    ("hotkeys", "keys"),
    ("binds", "keys"),
    ("cls", "clear"),
    ("sys", "sysinfo"),
    ("uname", "sysinfo"),
    ("gfx", "video"),
    ("fb", "video"),
    ("screen", "video"),
    ("resolution", "video"),
    ("selftest", "post"),
    ("pci", "lspci"),
    ("free", "mem"),
    ("time", "date"),
    ("fp", "fingerprint"),
    ("hex", "hexdump"),
    ("colour", "color"),
    ("sound", "beep"),
    ("dir", "ls"),
    ("type", "cat"),
    ("ps", "threads"),
    ("taskkill", "kill"),
    ("endtask", "kill"),
    ("rmdir", "rm"),
    ("del", "rm"),
    ("erase", "rm"),
    ("md", "mkdir"),
    ("chdir", "cd"),
    ("usage", "df"),
    ("restart", "reboot"),
    ("shutdown", "halt"),
    ("poweroff", "halt"),
    ("init", "halt"),
];

/// All canonical command names.
pub fn names() -> impl Iterator<Item = &'static str> {
    TABLE.iter().map(|(n, _)| *n)
}

/// All names including aliases, for completion and correction.
pub fn all_names() -> impl Iterator<Item = &'static str> {
    names().chain(ALIASES.iter().map(|(n, _)| *n))
}

/// Canonical name for a typed word, if it is a known command or alias.
///
/// An alias must resolve to its target here, not merely be recognised: the
/// dispatcher matches on canonical names only. Returning the typed word made
/// every alias in the table a no-op while `help` claimed it worked.
pub fn resolve(word: &str) -> Option<&'static str> {
    if let Some((_, target)) = ALIASES.iter().find(|(n, _)| n.eq_ignore_ascii_case(word)) {
        return Some(*target);
    }
    TABLE.iter().map(|(n, _)| *n).find(|n| n.eq_ignore_ascii_case(word))
}

/// The command a given alias points at (used by `help <alias>`).
pub fn canonical_of(word: &str) -> Option<&'static str> {
    if let Some((_, target)) = ALIASES.iter().find(|(n, _)| n.eq_ignore_ascii_case(word)) {
        return Some(*target);
    }
    TABLE.iter().map(|(n, _)| *n).find(|n| n.eq_ignore_ascii_case(word))
}
