//! Command dispatch.
//!
//! The shell hands a typed line to `execute()`, which splits off the command
//! word, looks it up (following aliases) and runs it. If nothing matches, it
//! does not just fail: it guesses what was meant and says so.
//!
//! Command *names* live in `cmdtable.rs`, typo correction in `suggest.rs`,
//! hardware diagnostics in `diag.rs`.

use crate::cmdtable;
use crate::diag;
use crate::fs_cmd;
use crate::prog_cmd;
use crate::thread_cmd;
use crate::x_cmd;
use crate::hw;
use crate::interrupts::{self, TICKS};
use crate::shell::{self, SHELL};
use crate::speaker;
use crate::suggest;
use crate::text::{self, String};
use crate::vga::Color;
use core::sync::atomic::Ordering;

/// Tab completion result.
pub enum Completion {
    None,
    One(String),
    Many,
}

pub fn names() -> impl Iterator<Item = &'static str> {
    cmdtable::all_names()
}

/// Tab completion against every name and alias.
pub fn complete(prefix: &str) -> Completion {
    if prefix.is_empty() {
        return Completion::Many;
    }

    // Collect the matches first: the common-prefix scan needs all of them, and
    // the table is small enough that two passes cost nothing.
    let mut first: Option<&str> = None;
    let mut count = 0usize;
    for name in cmdtable::all_names().filter(|n| n.starts_with(prefix)) {
        if first.is_none() {
            first = Some(name);
        }
        count += 1;
    }

    let Some(first) = first else {
        return Completion::None;
    };
    if count == 1 {
        return Completion::One(String::from_str(first));
    }

    // Several commands share the prefix: complete to what they have in common.
    // A shell does this, and it beats doing nothing -- typing \he\ and pressing
    // Tab used to only print a list, because \help\ and \hexdump\ both start
    // that way, so the keystroke made no progress at all.
    let mut common = first.len();
    for name in cmdtable::all_names().filter(|n| n.starts_with(prefix)) {
        let mut i = 0;
        while i < common && i < name.len() && name.as_bytes()[i] == first.as_bytes()[i] {
            i += 1;
        }
        common = i;
    }

    if common > prefix.len() {
        Completion::One(String::from_str(&first[..common]))
    } else {
        // Already at the common prefix: the user needs the list to choose.
        Completion::Many
    }
}

/// Write a command result to both the serial log and the screen.
///
/// This used to be serial-only, which made `write 114514.txt hello` report
/// success and `ls` show nothing at all on a real machine: the file was there,
/// but every filesystem command printed its answer into a port nobody was
/// watching. Output that is meant for the user has to reach the shell grid.
/// Callers must not hold the `SHELL` lock.
pub fn klog(msg: &str) {
    crate::serial::log(msg);
    crate::shell::SHELL.lock().print_colored(Color::LightGray, msg);
}

/// The greeting shown right after boot.
pub fn boot_banner(sh: &mut crate::shell::Shell) {
    let mut t = String::from_str("MAKAOS ");
    t.push_str(crate::credits::VERSION);
    t.push_str("  -  a small, quiet machine.");
    sh.title(t.as_str());
    sh.blank();
    sh.print("Type  help  and press Enter to see what it can do.");
    sh.hint("Up/Down recall what you typed, Tab completes a word, Esc clears it.");
    sh.blank();
    let cpu = hw::cpu_brand();
    let mut s = String::from_str("This machine runs on: ");
    s.push_str(cpu.as_str());
    sh.hint(s.as_str());
    sh.blank();
    sh.print("A handy thing to try first:");
    sh.hint("   post      run a quick hardware self test");
    sh.hint("   sysinfo   show what this machine is made of");
    sh.hint("   video     screen resolution and text size");
    sh.blank();

    // The copyright line belongs in normal output, not behind a command: a
    // system that only states its terms when asked is not really stating them.
    sh.print(crate::credits::COPYRIGHT);
    let mut l = String::from_str("License: ");
    l.push_str(crate::credits::LICENSE);
    sh.hint(l.as_str());
    sh.hint("Type  license  for the full text,  credits  for third-party work.");

    // `boot_banner` is called while the caller holds SHELL, so this one line
    // must stay serial-only: `klog` would deadlock trying to lock it again.
    crate::serial::log("shell ready");
}

/// Split a line into the first word and the remainder.
fn split_word(line: &str) -> (&str, &str) {
    let line = text::trim_left(line);
    let end = line.find(|c: char| c == ' ' || c == '\t').unwrap_or(line.len());
    let word = &line[..end];
    let rest = text::trim_left(&line[end..]);
    (word, rest)
}

pub fn execute(line: &str) {
    let (word, rest) = split_word(line);
    if word.is_empty() {
        return;
    }

    let Some(cmd) = cmdtable::resolve(word) else {
        unknown_command(word);
        return;
    };

    // A command trace is for the serial log only; the screen already shows
    // the exact line the user typed in `run_command`.
    let line = alloc_log("cmd ", cmd);
    crate::serial::log(line.as_str());

    match cmd {
        "help" => help(rest),
        "keys" => crate::hotkey::cmd(),
        "clear" => SHELL.lock().clear(),
        "about" => about(),
        "license" => license(),
        "credits" => credits(),
        "sysinfo" => sysinfo(),
        "video" => crate::video::cmd(rest),
        "post" => diag::post(),
        "lspci" => diag::lspci(),
        "mem" => diag::mem(),
        "cpu" => diag::cpu(),
        "date" => diag::date(),
        "uptime" => uptime(),
        "ticks" => diag::ticks(),
        "fingerprint" => fingerprint(),
        "echo" => {
            let mut sh = SHELL.lock();
            sh.print(rest);
        }
        "calc" => calc(rest),
        "hexdump" => hexdump(rest),
        "color" => color(rest),
        "theme" => theme(rest),
        "beep" => {
            let mut sh = SHELL.lock();
            sh.print("Playing a test tone on the PC speaker...");
            sh.hint("No sound in a virtual machine is normal.");
            drop(sh);
            shell::present(true);
            speaker::test_tone();
            SHELL.lock().ok("done.");
        }
        "whoami" => {
            SHELL.lock().print("you: the person holding the keyboard.");
        }
        // --- filesystem ---------------------------------------------------
        "disk" => fs_cmd::disk(),
        "format" => fs_cmd::format(),
        "ls" => fs_cmd::ls(rest),
        "cat" => fs_cmd::cat(rest),
        "nano" => crate::nano::run(rest),
        "write" => fs_cmd::write(rest),
        "rm" => fs_cmd::rm(rest),
        "mkdir" => fs_cmd::mkdir(rest),
        "cd" => fs_cmd::cd(rest),
        "pwd" => fs_cmd::pwd(),
        "df" => fs_cmd::df(),
        "tree" => fs_cmd::tree(),
        "resetfs" => fs_cmd::resetfs(),
        "kbdlog" => crate::kbdlog::kbdlog(rest),
        "threads" => thread_cmd::threads(),
        "kill" => thread_cmd::kill(rest),
        "tty" => thread_cmd::tty(rest),
        "spawn" => thread_cmd::spawn(rest),
        "xls" => x_cmd::ls(rest),
        "xcat" => x_cmd::cat(rest),
        "xrun" => x_cmd::run(rest),
        "xdrive" => x_cmd::info(),
        "run" => prog_cmd::run(rest),
        "elfinfo" => prog_cmd::elfinfo(rest),
        "reboot" => reboot(),
        "halt" => {
            SHELL.lock().warn("Halted. It is now safe to power off.");
            shell::present(true);
            interrupts::sleep_ms(500);
            // Try a graceful ACPI power-off, then idle with interrupts on.
            crate::fatal::soft_power_off();
        }
        _ => {}
    }
}

/// Build a short debug-log line without allocating.
fn alloc_log(prefix: &str, word: &str) -> String {
    let mut s = String::from_str(prefix);
    s.push_str(word);
    s
}

/// Uppercase a short string into a fixed buffer (no allocation).
fn upper_str(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        out.push(b.to_ascii_uppercase());
    }
    out
}

/// Show a friendly correction when the player types something unknown.
///
/// This is the heart of "allow wrong input and correct it". The message
/// always says three things:
///
///   1. what was wrong            ("I don't know the command 'hlep'")
///   2. the most likely intent     ("Did you mean HELP?")
///   3. the exact words to type    ("Type:  help")
///
/// If nothing is close enough, it points at `help` and `about` instead of
/// guessing wildly.
fn unknown_command(typed: &str) {
    let mut sh = SHELL.lock();

    // --- 1. name the problem -------------------------------------------
    let mut s = String::from_str("I don't know the command '");
    s.push_str(typed);
    s.push_str("'.");
    sh.err(s.as_str());

    // Special case: the player typed only options, e.g. `--help`.
    if typed.starts_with('-') {
        sh.blank();
        sh.print("  That looks like an option, not a command.");
        sh.hint("  Try:  help        (list commands)");
        sh.hint("        help <name> (explain one command)");
        return;
    }

    // --- 2. find the closest commands ----------------------------------
    let (list, count) = suggest::shortlist(typed, cmdtable::all_names());

    if count == 0 {
        // Nothing is close: do not pretend otherwise.
        sh.blank();
        sh.print("  Nothing close enough to guess.");
        sh.hint("  Type  help   to see every command.");
        sh.hint("  Type  about  to learn what this machine can do.");
        return;
    }

    let best = list[0].unwrap_or("help");

    // --- 3. offer the fix ----------------------------------------------
    sh.blank();
    // Only say "or one of these" when there really are alternatives.
    let has_alt = list.iter().flatten().any(|n| *n != best);
    if !has_alt {
        let mut line = String::from_str("  Did you mean  ");
        let up = upper_str(best);
        line.push_str(up.as_str());
        line.push_str(" ?");
        sh.accent(line.as_str());
    } else {
        let mut line = String::from_str("  Did you mean  ");
        let up = upper_str(best);
        line.push_str(up.as_str());
        line.push_str("  or one of these?");
        sh.accent(line.as_str());
        let mut alt = String::from_str("    ");
        let mut first = true;
        for n in list.iter().flatten() {
            if *n == best {
                continue;
            }
            if !first {
                alt.push_str("   ");
            }
            alt.push_str(n);
            first = false;
        }
        if !first {
            sh.print(alt.as_str());
        }
    }

    let mut fix = String::from_str("  Type it like this:   ");
    fix.push_str(best);
    sh.ok(fix.as_str());

    // If the command normally takes arguments, show the shape.
    if let Some(usage) = usage_of(best) {
        sh.hint(usage);
    }

    sh.blank();
    sh.hint("Tip: type the first few letters and press Tab to complete.");
}

/// A short usage hint for commands that take arguments.
fn usage_of(cmd: &str) -> Option<&'static str> {
    match cmd {
        "help" => Some("  e.g.   help post"),
        "theme" => Some("  e.g.   theme 1"),
        "color" => Some("  e.g.   color 14 0"),
        "calc" => Some("  e.g.   calc 12 30"),
        "hexdump" => Some("  e.g.   hexdump hello"),
        "echo" => Some("  e.g.   echo anything you like"),
        _ => None,
    }
}

fn about() {
    let mut sh = SHELL.lock();
    let mut t = String::from_str("MAKAOS ");
    t.push_str(crate::credits::VERSION);
    t.push_str("  -  a small, quiet machine.");
    sh.title(t.as_str());
    sh.print("A tiny text-only operating system written in Rust.");
    sh.print("No windows, no mouse, no network: a screen and a disk.");
    sh.blank();
    sh.print("It is useful for:");
    sh.hint("  checking whether a computer's hardware still works (post)");
    sh.hint("  reading what a machine is made of (sysinfo, lspci, cpu, mem)");
    sh.hint("  keeping notes on a disk that Windows can also read (write, xls)");
    sh.hint("  running small ELF programs (run, xrun)");
    sh.blank();
    sh.print(crate::credits::PLATFORM);
    sh.print(crate::credits::CONTRIBUTOR);
    sh.blank();
    sh.print(crate::credits::COPYRIGHT);
    let mut l = String::from_str("License: ");
    l.push_str(crate::credits::LICENSE);
    sh.hint(l.as_str());
    sh.hint("Type  license  for the full text,  credits  for third-party work.");
}

/// `license` - print the license the system is under.
fn license() {
    let mut sh = SHELL.lock();
    sh.title("License");
    sh.print(crate::credits::COPYRIGHT);
    sh.blank();
    for line in crate::credits::LICENSE_TEXT {
        sh.print(line);
    }
    sh.blank();
    sh.hint("The bootloader bundled with this system has its own license.");
    sh.hint("Type  credits  to see it.");
}

/// `credits` - print third-party credits and the provenance of the code.
fn credits() {
    let mut sh = SHELL.lock();
    sh.title("Credits");
    for line in crate::credits::CREDITS {
        sh.print(line);
    }
    sh.blank();
    sh.print("How this code was written:");
    for line in crate::credits::PROVENANCE {
        sh.hint(line);
    }
}


fn help(filter: &str) {
    let filter = filter.trim();

    // `help <command>`: explain just that one, following aliases.
    if !filter.is_empty() {
        if let Some(cmd) = cmdtable::canonical_of(&filter) {
            show_one(cmd);
            return;
        }
        // Maybe the player mistyped the command they want help for.
        let mut sh = SHELL.lock();
        let mut s = String::from_str("There is no command called '");
        s.push_str(&filter);
        s.push_str("'.");
        sh.err(s.as_str());
        if let Some(g) = suggest::best(&filter, cmdtable::all_names()) {
            let mut line = String::from_str("  Did you mean  ");
            line.push_str(upper_str(g.name).as_str());
            line.push_str(" ?   Try:  help ");
            line.push_str(g.name);
            sh.accent(line.as_str());
        }
        sh.hint("  Type  help  with no argument to see everything.");
        return;
    }

    let mut sh = SHELL.lock();
    sh.title("MAKAOS commands");
    sh.blank();
    for (name, desc) in cmdtable::TABLE.iter() {
        let mut s = String::from_str("  ");
        s.push_str(name);
        while s.len() < 14 {
            s.push(b' ');
        }
        s.push_str(desc);
        sh.print(s.as_str());
    }
    sh.blank();
    for hint in crate::hotkey::HELP_HINTS {
        sh.hint(hint);
    }
    sh.blank();
    sh.print("Shortcuts also work: sys = sysinfo, cls = clear, pci = lspci, ...");
    sh.hint("Type 'keys' for the full shortcut table.");
    sh.hint("New here? Start with  post  to test this machine, then  about .");
}

/// `help <name>`: one command in detail, including its aliases.
fn show_one(cmd: &str) {
    let mut sh = SHELL.lock();
    sh.title(cmd);

    if let Some((_, desc)) = cmdtable::TABLE.iter().find(|(n, _)| *n == cmd) {
        sh.print(desc);
    }
    sh.blank();

    let now = TICKS.load(Ordering::Relaxed);
    let _ = now;

    let aliases: [&str; 8] = {
        let mut out = [""; 8];
        let mut i = 0;
        for &(alias, target) in cmdtable::ALIASES.iter() {
            if target == cmd && i < out.len() {
                out[i] = alias;
                i += 1;
            }
        }
        out
    };
    if aliases[0].is_empty() {
        sh.hint("  No shortcuts.");
    } else {
        let mut s = String::from_str("  Also written as: ");
        let mut first = true;
        for a in aliases.iter().filter(|a| !a.is_empty()) {
            if !first {
                s.push_str(", ");
            }
            s.push_str(a);
            first = false;
        }
        sh.hint(s.as_str());
    }
}

fn sysinfo() {
    let mut sh = SHELL.lock();
    sh.title("System information");
    sh.blank();
    sh.print("  OS           MAKAOS 1.0  (x86_64, text mode)");
    let cpu = hw::cpu_brand();
    let mut s = String::from_str("  CPU          ");
    s.push_str(cpu.as_str());
    sh.print(s.as_str());

    let mem = hw::MEMORY_BYTES.load(Ordering::Relaxed);
    let mut s = String::from_str("  Memory       ");
    s.push_str(text::human_bytes(mem).as_str());
    sh.print(s.as_str());

    let mut s = String::from_str("  Memory map   ");
    s.push_u64(hw::MEM_ENTRIES.load(Ordering::Relaxed));
    s.push_str(" regions");
    sh.print(s.as_str());

    let mut s = String::from_str("  Display      ");
    {
        let d = hw::DISPLAY.lock();
        if d.present {
            s.push_u32(d.width);
            s.push(b'x');
            s.push_u32(d.height);
            s.push_str(" framebuffer, ");
            s.push_u32(d.bpp as u32 / 8);
            s.push_str(" bytes/pixel");
        } else {
            s.push_str("VGA text mode 80x25");
        }
    }
    sh.print(s.as_str());

    let mut s = String::from_str("  Text output  ");
    s.push_str(crate::vga::backend_name());
    sh.print(s.as_str());

    let mut s = String::from_str("  Firmware     ");
    s.push_str(if hw::BOOTED_UEFI.load(Ordering::Relaxed) { "UEFI" } else { "legacy BIOS" });
    sh.print(s.as_str());

    let mut s = String::from_str("  Keyboard     ");
    s.push_str(if interrupts::KEYBOARD_ALIVE.load(Ordering::Relaxed) {
        "working (IRQ1)"
    } else {
        "waiting for the first key"
    });
    sh.print(s.as_str());

    let mut s = String::from_str("  Serial port  ");
    s.push_str(if interrupts::serial_present() { "COM1 present" } else { "none" });
    sh.print(s.as_str());

    sh.blank();
    sh.hint("Need to know more? post, lspci, cpu, mem all dig deeper.");
}

fn uptime() {
    let secs = TICKS.load(Ordering::Relaxed) / 100;
    let mut s = String::from_str("Uptime: ");
    if secs >= 3600 {
        s.push_u32((secs / 3600) as u32);
        s.push_str("h ");
    }
    if secs >= 60 {
        s.push_u32((secs / 60 % 60) as u32);
        s.push_str("m ");
    }
    s.push_u32((secs % 60) as u32);
    s.push(b's');
    SHELL.lock().print(s.as_str());
}

fn theme(rest: &str) {
    let mut sh = SHELL.lock();
    match text::parse_u32_or_hex(rest) {
        Some(n) if (1..=3).contains(&n) => {
            sh.theme = n as u8;
            sh.force_redraw = true;
            match n {
                1 => sh.ok("Theme 1: green terminal."),
                2 => sh.ok("Theme 2: magenta."),
                _ => sh.ok("Theme 3: amber."),
            }
        }
        _ => {
            sh.print("usage: theme <1|2|3>");
            sh.hint("1 green terminal  2 magenta  3 amber");
        }
    }
}

fn fingerprint() {
    let mut sh = SHELL.lock();
    let (w, h) = {
        let d = hw::DISPLAY.lock();
        if d.present {
            (d.width, d.height)
        } else {
            (80, 25)
        }
    };
    let mem_mb = (hw::MEMORY_BYTES.load(Ordering::Relaxed) / (1024 * 1024)) as u32;

    let mut s = String::from_str("FINGERPRINT  ");
    s.push_hex(w as u64, 4);
    s.push(b'-');
    s.push_hex(h as u64, 4);
    s.push(b'-');
    s.push_hex(mem_mb as u64, 4);
    sh.title(s.as_str());
    sh.blank();
    sh.print("Three groups: screen width, screen height, RAM in megabytes.");
    sh.hint("Useful for telling two machines apart in a support call.");
}

fn calc(rest: &str) {
    let mut it = rest.split_whitespace();
    let a = it.next().and_then(text::parse_u32_or_hex);
    let b = it.next().and_then(text::parse_u32_or_hex);
    let (Some(x), Some(y)) = (a, b) else {
        let mut sh = SHELL.lock();
        sh.print("usage: calc <number> <number>");
        sh.hint("Numbers may be decimal (42) or hex (0x2a).");
        return;
    };
    let sum = x.saturating_add(y);
    let mut s = String::new();
    s.push_u32(x);
    s.push_str(" + ");
    s.push_u32(y);
    s.push_str(" = ");
    s.push_u32(sum);
    s.push_str("   (hex 0x");
    s.push_hex(sum as u64, 8);
    s.push(b')');
    SHELL.lock().ok(s.as_str());
}

fn hexdump(rest: &str) {
    let rest = rest.trim();
    let mut sh = SHELL.lock();
    if rest.is_empty() {
        sh.print("usage: hexdump <text or number>");
        sh.hint("Example: hexdump hello");
        return;
    }
    let mut hex = String::from_str("hex  ");
    let mut bin = String::from_str("bin  ");
    for b in rest.bytes() {
        hex.push_hex(b as u64, 2);
        hex.push(b' ');
        for bit in (0..8).rev() {
            bin.push(if (b >> bit) & 1 == 1 { b'1' } else { b'0' });
        }
        bin.push(b' ');
    }
    sh.print(hex.as_str());
    sh.hint(bin.as_str());
    if let Some(n) = text::parse_u32_or_hex(rest) {
        let mut s = String::from_str("value ");
        s.push_u32(n);
        s.push_str("  =  0x");
        s.push_hex(n as u64, 8);
        sh.ok(s.as_str());
    }
}

fn color(rest: &str) {
    let mut it = rest.split_whitespace();
    let fg = it.next().and_then(text::parse_u32_or_hex);
    let bg = it.next().and_then(text::parse_u32_or_hex);
    let mut sh = SHELL.lock();
    match (fg, bg) {
        (Some(f), Some(b)) if f < 16 && b < 16 => {
            let mut bar = [b'#'; 66];
            for (i, c) in bar.iter_mut().enumerate() {
                if i % 2 == 1 {
                    *c = b' ';
                }
            }
            let s = core::str::from_utf8(&bar).unwrap_or("");
            sh.print_colored(Color(f as u8), s);
        }
        _ => {
            sh.print("usage: color <foreground 0-15> <background 0-15>");
            sh.hint("0 black 1 blue 2 green 3 cyan 4 red 5 magenta 6 brown 7 grey");
            sh.hint("8 dark grey 9 blue 10 green 11 cyan 12 red 13 magenta 14 yellow 15 white");
        }
    }
}

fn reboot() {
    {
        let mut sh = SHELL.lock();
        sh.warn("Rebooting...");
    }
    shell::present(true);
    interrupts::sleep_ms(500);
    // Pulse the reset line through the keyboard controller.
    unsafe { crate::port::outb(0x64, 0xFE) };
    interrupts::sleep_ms(1500);
    let mut sh = SHELL.lock();
    sh.err("This machine ignored the soft reboot request.");
    sh.print("Press the reset button, or hold the power button.");
    sh.hint("Also try: halt");
}



