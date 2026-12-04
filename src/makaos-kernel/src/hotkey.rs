//! TTY shortcut configuration.
//!
//! Every key mapping lives in this file. The PS/2 driver only reports which
//! key and which modifiers arrived; the shell only asks "what should this do".
//! Keeping the answer in one table means a shortcut can be changed, documented
//! and displayed by `keys` without touching either of them.
//!
//! Naming rules
//! ------------
//! * `combo` uses the spelling shown to the user: `Ctrl+L`, `Alt+F2`,
//!   `Ctrl+Alt+Tab`. Modifiers are always in the order Ctrl, Alt, Shift.
//! * `action` is either a command line from `cmdtable.rs` (`Command`) or one
//!   of the few built-ins that are not commands (`EndTask`, `Editor`,
//!   `Builtin`). A shortcut never invents its own command text.
//! * `group` is the section used by `keys`, so related keys stay together.
//!
//! A key code is the byte the driver queues for the *bare* key: ASCII for
//! printable keys, 0x80.. for special keys. The same value is used for lookup
//! whether the key arrived alone or with modifiers.

use crate::text::String;

/// Modifier bits, shared by the driver and this table.
pub const MOD_CTRL: u8 = 1 << 0;
pub const MOD_ALT: u8 = 1 << 1;
pub const MOD_SHIFT: u8 = 1 << 2;

/// Codes queued for keys that have no ASCII value.
pub mod code {
    pub const ENTER: u8 = 0x80;
    pub const BACKSPACE: u8 = 0x81;
    pub const TAB: u8 = 0x82;
    pub const ESC: u8 = 0x83;
    pub const UP: u8 = 0x84;
    pub const DOWN: u8 = 0x85;
    pub const PAGEUP: u8 = 0x86;
    pub const PAGEDOWN: u8 = 0x87;
    pub const F1: u8 = 0x88;
    pub const F2: u8 = 0x89;
    pub const F3: u8 = 0x8A;
    pub const F5: u8 = 0x8B;
    pub const F10: u8 = 0x8C;
    pub const CTRL_L: u8 = 0x8D;
    pub const CTRL_S: u8 = 0x8E;
    pub const LEFT: u8 = 0x8F;
    pub const RIGHT: u8 = 0x90;
    pub const HOME: u8 = 0x91;
    pub const END: u8 = 0x92;
    /// 0xA0 + index into `SHORTCUTS`. Above every plain key code.
    pub const HOTKEY_BASE: u8 = 0xA0;
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Run a canonical command line, e.g. `tty 2`.
    Command(&'static str),
    /// End the task bound to the active terminal. See `thread_cmd::end_active_task`.
    EndTask,
    /// Consumed by nano; the shell must not act on it.
    Editor,
    /// Handled by the line editor itself, not by command dispatch.
    Builtin,
}

#[derive(Clone, Copy)]
pub struct Shortcut {
    pub mods: u8,
    pub code: u8,
    pub group: &'static str,
    pub combo: &'static str,
    pub action: Action,
    pub desc: &'static str,
}

use Action::{Builtin, Command, Editor, EndTask};

/// The single shortcut table. Order within a group is display order.
pub const SHORTCUTS: &[Shortcut] = &[
    // --- line editing ----------------------------------------------------
    Shortcut { mods: 0, code: code::ENTER,    group: "edit", combo: "Enter",      action: Builtin, desc: "run the line" },
    Shortcut { mods: 0, code: code::BACKSPACE,group: "edit", combo: "Backspace",  action: Builtin, desc: "delete a character" },
    Shortcut { mods: 0, code: code::TAB,      group: "edit", combo: "Tab",        action: Builtin, desc: "complete / indent" },
    Shortcut { mods: 0, code: code::ESC,      group: "edit", combo: "Esc",        action: Builtin, desc: "clear line / quit" },
    Shortcut { mods: 0, code: code::UP,       group: "edit", combo: "Up / Down",  action: Builtin, desc: "command history" },
    Shortcut { mods: 0, code: code::DOWN,     group: "edit", combo: "Up / Down",  action: Builtin, desc: "command history" },
    Shortcut { mods: 0, code: code::PAGEUP,   group: "edit", combo: "PgUp / PgDn",action: Builtin, desc: "scroll output" },
    Shortcut { mods: 0, code: code::PAGEDOWN, group: "edit", combo: "PgUp / PgDn",action: Builtin, desc: "scroll output" },
    Shortcut { mods: 0, code: code::LEFT,     group: "edit", combo: "Arrows",     action: Builtin, desc: "move cursor" },
    Shortcut { mods: 0, code: code::RIGHT,    group: "edit", combo: "Arrows",     action: Builtin, desc: "move cursor" },
    Shortcut { mods: 0, code: code::HOME,     group: "edit", combo: "Home / End", action: Builtin, desc: "line start / end" },
    Shortcut { mods: 0, code: code::END,      group: "edit", combo: "Home / End", action: Builtin, desc: "line start / end" },
    // --- function keys: one key, one common command ----------------------
    Shortcut { mods: 0, code: code::F1,  group: "shell", combo: "F1",  action: Command("help"),    desc: "help" },
    Shortcut { mods: 0, code: code::F2,  group: "shell", combo: "F2",  action: Command("about"),   desc: "about this machine" },
    Shortcut { mods: 0, code: code::F3,  group: "shell", combo: "F3",  action: Command("ls"),      desc: "list files" },
    Shortcut { mods: 0, code: code::F5,  group: "shell", combo: "F5",  action: Command("sysinfo"), desc: "system information" },
    Shortcut { mods: 0, code: code::F10, group: "shell", combo: "F10", action: Command("reboot"),  desc: "restart" },
    // --- screen and editor ----------------------------------------------
    Shortcut { mods: MOD_CTRL, code: b'l', group: "screen", combo: "Ctrl+L", action: Command("clear"), desc: "clear the screen" },
    Shortcut { mods: MOD_CTRL, code: b's', group: "screen", combo: "Ctrl+S", action: Editor,         desc: "save in nano" },
    // --- terminals -------------------------------------------------------
    Shortcut { mods: MOD_ALT, code: code::F1, group: "tty", combo: "Alt+F1", action: Command("tty 1"), desc: "go to TTY1" },
    Shortcut { mods: MOD_ALT, code: code::F2, group: "tty", combo: "Alt+F2", action: Command("tty 2"), desc: "go to TTY2" },
    Shortcut { mods: MOD_ALT, code: code::F3, group: "tty", combo: "Alt+F3", action: Command("tty 3"), desc: "go to TTY3" },
    // --- task control ----------------------------------------------------
    Shortcut { mods: MOD_CTRL | MOD_ALT, code: code::TAB, group: "task", combo: "Ctrl+Alt+Tab", action: EndTask, desc: "end task on this TTY" },
];

/// Section order for `keys`. Editing keys first, then actions.
pub const GROUPS: &[(&str, &str)] = &[
    ("edit", "Line editing"),
    ("shell", "One-key commands"),
    ("screen", "Screen and editor"),
    ("tty", "Terminals"),
    ("task", "Task control"),
];

/// Compact hints reused by `help` so the two never disagree.
pub const HELP_HINTS: &[&str] = &[
    "Keys: F1 help  F2 about  F3 ls  F5 sysinfo  F10 reboot",
    "      Ctrl+L clear  Alt+F1/2/3 tty  Ctrl+Alt+Tab end task",
    "      Tab completes  Up/Down history  Esc clears  PgUp/PgDn scroll",
];

/// Build a modifier byte from the driver's atomic flags.
pub const fn mods(shift: bool, ctrl: bool, alt: bool) -> u8 {
    let mut m = 0;
    if shift { m |= MOD_SHIFT; }
    if ctrl { m |= MOD_CTRL; }
    if alt { m |= MOD_ALT; }
    m
}

/// Exact match: modifiers and key code must both agree. Letters are compared
/// case-insensitively because Caps Lock changes the byte the driver reports.
pub fn lookup(mods: u8, code: u8) -> Option<(usize, &'static Shortcut)> {
    let key = if code.is_ascii_alphabetic() {
        code.to_ascii_lowercase()
    } else {
        code
    };
    SHORTCUTS.iter().enumerate().find(|(_, s)| s.mods == mods && s.code == key)
}

/// Look up a shortcut that the driver should turn into a `Key::Hotkey` event.
///
/// Plain keys stay as they are: the shell handles them through `lookup(0, ..)`.
/// Editor-only combinations stay as `Key::CtrlS` so nano can save.
pub fn combo(mods: u8, code: u8) -> Option<(usize, &'static Shortcut)> {
    if mods & !MOD_SHIFT == 0 {
        return None;
    }
    lookup(mods, code).filter(|(_, s)| !matches!(s.action, Editor | Builtin))
}

/// Run a shortcut by table index. The index comes from the keyboard queue.
pub fn run_at(index: usize) {
    if let Some(s) = SHORTCUTS.get(index) {
        run(s);
    }
}

/// Run a shortcut found by key code, e.g. a function key.
pub fn run_code(mods: u8, code: u8) -> bool {
    match lookup(mods, code) {
        Some((_, s)) => { run(s); true }
        None => false,
    }
}

fn run(s: &Shortcut) {
    match s.action {
        Command(line) => crate::commands::execute(line),
        EndTask => crate::thread_cmd::end_active_task(),
        // The editor and the line editor consume these themselves.
        Editor | Builtin => {}
    }
}

/// One entry formatted for a two-column row: `combo   description`.
fn entry(s: &Shortcut) -> String {
    let mut e = String::from_str("  ");
    e.push_str(s.combo);
    while e.len() < 17 {
        e.push(b' ');
    }
    e.push_str(s.desc);
    // Two columns of 37 characters leave room for the gutter on an 80-col screen.
    while e.len() < 37 {
        e.push(b' ');
    }
    e
}

/// `keys` - list the shortcut table and a short command cheat sheet.
pub fn cmd() {
    let mut sh = crate::shell::SHELL.lock();
    // No title line: the 80x25 output area holds exactly this table plus the
    // two hint lines, so nothing has to scroll off to be read.
    for (id, heading) in GROUPS {
        sh.print_colored(crate::vga::Color::Cyan, heading);
        // Up/Down and PgUp/PgDn share one label: print it once per group.
        let mut seen: [&str; 16] = [""; 16];
        let mut count = 0;
        let mut left: Option<String> = None;
        for s in SHORTCUTS.iter().filter(|s| s.group == *id) {
            if seen[..count].contains(&s.combo) {
                continue;
            }
            seen[count] = s.combo;
            count += 1;
            let cell = entry(s);
            if let Some(l) = left.take() {
                let mut row = l;
                row.push_str(cell.as_str());
                sh.print(row.as_str());
            } else {
                left = Some(cell);
            }
        }
        if let Some(l) = left {
            sh.print(l.as_str());
        }
    }
    sh.hint("Common: help/?  ls/dir  cat/type  clear/cls  sys/sysinfo  ps/threads  kill");
    sh.hint("        video/gfx  post/selftest  restart/reboot  shutdown/halt  (help = all)");
}
