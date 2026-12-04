//! PS/2 keyboard driver: scancode set 1, IRQ 1.
//!
//! The controller raises IRQ 1 for every key. `irq1_handler` reads the scancode
//! from port 0x60, folds the modifier state into a `Key`, and queues a compact
//! byte for the shell. A small ring buffer decouples the interrupt from the
//! consumer, so fast typing is not lost while the shell repaints.

use crate::hotkey::{self, code as kc};
use crate::port::{inb, outb};
use core::sync::atomic::{AtomicBool, Ordering};

pub const QUEUE_SIZE: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Char(u8),
    Enter,
    Backspace,
    Tab,
    Esc,
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
    Home,
    End,
    F1,
    F2,
    F3,
    F5,
    F10,
    /// Ctrl+L, kept for callers that still decode an old queue byte.
    CtrlL,
    /// Ctrl+S, "save" inside the editor.
    CtrlS,
    /// A configured shortcut from `hotkey::SHORTCUTS`, by table index.
    Hotkey(usize),
}

impl Key {
    /// The bare key code, used to look up function keys in the shortcut table.
    pub fn code(self) -> u8 {
        match self {
            Key::Char(c) => c,
            Key::Enter => K_ENTER,
            Key::Backspace => K_BACKSPACE,
            Key::Tab => K_TAB,
            Key::Esc => K_ESC,
            Key::Up => K_UP,
            Key::Down => K_DOWN,
            Key::Left => K_LEFT,
            Key::Right => K_RIGHT,
            Key::PageUp => K_PAGEUP,
            Key::PageDown => K_PAGEDOWN,
            Key::Home => K_HOME,
            Key::End => K_END,
            Key::F1 => K_F1,
            Key::F2 => K_F2,
            Key::F3 => K_F3,
            Key::F5 => K_F5,
            Key::F10 => K_F10,
            Key::CtrlS => K_CTRL_S,
            Key::CtrlL => K_CTRL_L,
            Key::Hotkey(_) => 0,
        }
    }
}

struct Queue {
    buf: [u8; QUEUE_SIZE],
    head: usize,
    tail: usize,
}

impl Queue {
    const fn new() -> Queue {
        Queue { buf: [0u8; QUEUE_SIZE], head: 0, tail: 0 }
    }

    fn push(&mut self, b: u8) {
        let next = (self.head + 1) % QUEUE_SIZE;
        if next != self.tail {
            self.buf[self.head] = b;
            self.head = next;
        }
    }

    fn pop(&mut self) -> Option<u8> {
        if self.head == self.tail {
            return None;
        }
        let v = self.buf[self.tail];
        self.tail = (self.tail + 1) % QUEUE_SIZE;
        Some(v)
    }
}

static mut QUEUE: Queue = Queue::new();
static SHIFT: AtomicBool = AtomicBool::new(false);
static CTRL: AtomicBool = AtomicBool::new(false);
static ALT: AtomicBool = AtomicBool::new(false);
static CAPS: AtomicBool = AtomicBool::new(false);
static EXTENDED: AtomicBool = AtomicBool::new(false);

/// Modifier bits for the shortcut table. Both Shift keys, both Ctrl keys and
/// both Alt keys feed the same flags, so `Ctrl+Alt+Tab` works from either side.
pub fn modifiers() -> u8 {
    hotkey::mods(
        SHIFT.load(Ordering::Relaxed),
        CTRL.load(Ordering::Relaxed),
        ALT.load(Ordering::Relaxed),
    )
}

/// Whether Caps Lock is currently active. Read by the shell status bar and
/// by `kbdlog`, so the user can see the state without guessing from the text.
pub fn caps_on() -> bool {
    CAPS.load(Ordering::Relaxed)
}

/// Send the keyboard LEDs (scroll/num/caps) to the controller.
///
/// Caps Lock is bit 2 in the LED byte. This is best-effort: a keyboard that
/// does not acknowledge 0xED still types with the right case, it just has no
/// light to show for it.
fn update_leds() {
    let leds: u8 = if caps_on() { 0x04 } else { 0x00 };
    unsafe {
        for _ in 0..64 {
            if inb(0x64) & 2 == 0 {
                break;
            }
        }
        outb(0x60, 0xED); // "set LEDs"
        for _ in 0..64 {
            if inb(0x64) & 2 == 0 {
                break;
            }
        }
        outb(0x60, leds);
    }
}

/// True once the keyboard has delivered at least one interrupt.
pub static ALIVE: AtomicBool = AtomicBool::new(false);

/// Translate a scancode from set 1 into a character.
///
/// The tables are indexed by `scancode - 0x02`, so index 0 is the "1" key and
/// index 55 is scancode 0x39, the space bar. Space must translate to a real
/// space: mapping it to 0x00 makes the key invisible, the shell can no longer
/// separate a command from its arguments, and every command that takes an
/// argument appears to do nothing at all.
pub fn translate(sc: u8, shift: bool, caps: bool) -> Option<u8> {
    // 56 entries: scancode 0x02..0x39 mapped to index 0..55. Index 55 is the
    // space bar, and it has to be a real space character -- see the note above.
    // 56 entries: scancode 0x02..0x39 mapped to index 0..55.
    // Index 55 is the space bar and carries a real space character;
    // 0x00 there makes space invisible to the shell.
    const LOWER: [u8; 56] = [
        b'1', b'2', b'3', b'4', b'5', b'6', b'7', b'8', b'9', b'0', b'-', b'=', 0x00, 0x00,
        b'q', b'w', b'e', b'r', b't', b'y', b'u', b'i', b'o', b'p', b'[', b']', 0x00, 0x00,
        b'a', b's', b'd', b'f', b'g', b'h', b'j', b'k', b'l', b';', b'\'', b'`', 0x00, 0x00,
        b'z', b'x', b'c', b'v', b'b', b'n', b'm', b',', b'.', b'/', 0x00, 0x00, 0x00, b' ',
    ];
    const UPPER: [u8; 56] = [
        b'!', b'@', b'#', b'$', b'%', b'^', b'&', b'*', b'(', b')', b'_', b'+', 0x00, 0x00,
        b'Q', b'W', b'E', b'R', b'T', b'Y', b'U', b'I', b'O', b'P', b'{', b'}', 0x00, 0x00,
        b'A', b'S', b'D', b'F', b'G', b'H', b'J', b'K', b'L', b':', b'"', b'~', 0x00, 0x00,
        b'Z', b'X', b'C', b'V', b'B', b'N', b'M', b'<', b'>', b'?', 0x00, 0x00, 0x00, b' ',
    ];

    if !(0x02..=0x39).contains(&sc) {
        return None;
    }
    if sc == 0x2B {
        // The backslash key does not follow the table ordering.
        return Some(if shift { b'|' } else { b'\\' });
    }
    let idx = (sc - 0x02) as usize;
    let lower = LOWER[idx];
    if lower == 0x00 {
        return None;
    }
    // Caps Lock only affects letters. Shift inverts it for letters, so
    // Shift+A with Caps Lock on produces a lowercase 'a', as on a real
    // keyboard. Digits and punctuation keep their normal shifted symbols.
    let is_letter = (0x10..=0x19).contains(&sc)
        || (0x1E..=0x26).contains(&sc)
        || (0x2C..=0x35).contains(&sc);
    let upper = shift ^ (caps && is_letter);
    Some(if upper { UPPER[idx] } else { lower })
}

// Queue encoding: printable characters are stored as themselves; the values
// from 0x80 up are the special keys. Keeping the ring buffer in bytes keeps
// it small and copy-free across the interrupt boundary.
// The numeric values live in `hotkey::code`, the one place both the driver
// and the shortcut table read. These aliases keep the driver code readable.
const K_ENTER: u8 = kc::ENTER;
const K_BACKSPACE: u8 = kc::BACKSPACE;
const K_TAB: u8 = kc::TAB;
const K_ESC: u8 = kc::ESC;
const K_UP: u8 = kc::UP;
const K_DOWN: u8 = kc::DOWN;
const K_PAGEUP: u8 = kc::PAGEUP;
const K_PAGEDOWN: u8 = kc::PAGEDOWN;
const K_F1: u8 = kc::F1;
const K_F2: u8 = kc::F2;
const K_F3: u8 = kc::F3;
const K_F5: u8 = kc::F5;
const K_F10: u8 = kc::F10;
const K_CTRL_L: u8 = kc::CTRL_L;
const K_CTRL_S: u8 = kc::CTRL_S;
const K_LEFT: u8 = kc::LEFT;
const K_RIGHT: u8 = kc::RIGHT;
const K_HOME: u8 = kc::HOME;
const K_END: u8 = kc::END;

fn decode(b: u8) -> Key {
    if b >= kc::HOTKEY_BASE {
        return Key::Hotkey((b - kc::HOTKEY_BASE) as usize);
    }
    match b {
        K_ENTER => Key::Enter,
        K_BACKSPACE => Key::Backspace,
        K_TAB => Key::Tab,
        K_ESC => Key::Esc,
        K_UP => Key::Up,
        K_DOWN => Key::Down,
        K_PAGEUP => Key::PageUp,
        K_PAGEDOWN => Key::PageDown,
        K_F1 => Key::F1,
        K_F2 => Key::F2,
        K_F3 => Key::F3,
        K_F5 => Key::F5,
        K_F10 => Key::F10,
        K_CTRL_L => Key::CtrlL,
        K_CTRL_S => Key::CtrlS,
        K_LEFT => Key::Left,
        K_RIGHT => Key::Right,
        K_HOME => Key::Home,
        K_END => Key::End,
        c => Key::Char(c),
    }
}

/// Scancodes for the non-printing keys. `extended` marks the E0-prefixed set.
fn special(sc: u8, extended: bool) -> Option<u8> {
    match (sc, extended) {
        (0x1C, false) => Some(K_ENTER),
        (0x0E, false) => Some(K_BACKSPACE),
        (0x0F, false) => Some(K_TAB),
        (0x01, false) => Some(K_ESC),
        (0x3E, false) => Some(K_F1),
        (0x3C, false) => Some(K_F2),
        (0x3D, false) => Some(K_F3),
        (0x3F, false) => Some(K_F5),
        (0x44, false) => Some(K_F10),
        (0x48, true) => Some(K_UP),
        (0x50, true) => Some(K_DOWN),
        (0x4B, true) => Some(K_LEFT),
        (0x4D, true) => Some(K_RIGHT),
        (0x47, true) => Some(K_HOME),
        (0x4F, true) => Some(K_END),
        (0x49, true) => Some(K_PAGEUP),
        (0x51, true) => Some(K_PAGEDOWN),
        _ => None,
    }
}

/// Called from the IRQ 1 handler: read one scancode and queue what it implies.
///
/// Scancode set 1 sends extended keys as two bytes: `0xE0` followed by the
/// actual code. The release of such a key is `0xE0` followed by the code with
/// bit 7 set, so the prefix arrives *before* the handler knows whether what
/// follows is a press or a release.
///
/// That ordering is the whole difficulty. An earlier version handled the
/// release check first, which meant `0xE0` set the extended flag and the
/// release byte then returned early without clearing it. The flag stayed set,
/// and the *next* ordinary keypress was consumed as an unknown extended code
/// and dropped. One arrow-key press quietly broke the keyboard until the flag
/// happened to be reset: `up`, `down`, `pageup`, `pagedown` all appeared dead,
/// and typing a letter right after pressing one of them lost that letter.
///
/// The fix is to consume the extended flag on *both* paths, so the state can
/// never survive past the byte it belongs to.
pub fn irq1_handler() {
    let sc = unsafe { inb(0x60) };

    // An E0 prefix: the next byte is the real code, press or release.
    if sc == 0xE0 {
        EXTENDED.store(true, Ordering::Relaxed);
        return;
    }

    // Consume the prefix state now, whatever this byte turns out to be. Taking
    // it here rather than after the release check is what keeps the flag from
    // leaking into the following keystroke.
    let extended = EXTENDED.swap(false, Ordering::Relaxed);

    // Release codes have bit 7 set. Modifier state is the only thing a release
    // changes: there is no "key up" event for the shell to act on. The E0
    // prefix marks right Ctrl and right Alt, which must clear the same flags.
    if sc & 0x80 != 0 {
        let raw = sc & 0x7F;
        if extended {
            match raw {
                0x1D => CTRL.store(false, Ordering::Relaxed),
                0x38 => ALT.store(false, Ordering::Relaxed),
                _ => {}
            }
        } else {
            match raw {
                0x2A | 0x36 => SHIFT.store(false, Ordering::Relaxed),
                0x1D => CTRL.store(false, Ordering::Relaxed),
                0x38 => ALT.store(false, Ordering::Relaxed),
                _ => {}
            }
        }
        return;
    }

    if extended {
        match sc {
            0x1D => { CTRL.store(true, Ordering::Relaxed); return; }
            0x38 => { ALT.store(true, Ordering::Relaxed); return; }
            _ => {}
        }
        let code = special(sc, true).unwrap_or(0);
        if code != 0 {
            if let Some((idx, _)) = hotkey::combo(modifiers(), code) {
                let q = kc::HOTKEY_BASE + idx as u8;
                unsafe { QUEUE.push(q) };
                crate::kbdlog::record(sc, true, q);
                return;
            }
        }
        if code != 0 {
            unsafe { QUEUE.push(code) };
        }
        crate::kbdlog::record(sc, true, code);
        return;
    }

    match sc {
        0x2A | 0x36 => {
            SHIFT.store(true, Ordering::Relaxed);
            return;
        }
        0x1D => {
            CTRL.store(true, Ordering::Relaxed);
            return;
        }
        0x38 => {
            ALT.store(true, Ordering::Relaxed);
            return;
        }
        0x3A => {
            // Caps Lock is a latching key: toggle on the make code only.
            CAPS.store(!caps_on(), Ordering::Relaxed);
            update_leds();
            crate::kbdlog::record(sc, false, 0);
            return;
        }
        _ => {}
    }

    // The bare key code is what the shortcut table is keyed by. Check it
    // before the ordinary paths so a combination never leaks into the line
    // editor as an extra character.
    let code = special(sc, false)
        .or_else(|| translate(sc, SHIFT.load(Ordering::Relaxed), caps_on()));
    if let Some(code) = code {
        let mods = modifiers();
        if let Some((idx, _)) = hotkey::combo(mods, code) {
            let q = kc::HOTKEY_BASE + idx as u8;
            unsafe { QUEUE.push(q) };
            crate::kbdlog::record(sc, false, q);
            return;
        }
        // Ctrl+S is editor-scoped: nano needs the key itself to save.
        if mods & hotkey::MOD_CTRL != 0 && (code == b's' || code == b'S') {
            unsafe { QUEUE.push(K_CTRL_S) };
            crate::kbdlog::record(sc, false, K_CTRL_S);
            return;
        }
        unsafe { QUEUE.push(code) };
        crate::kbdlog::record(sc, false, code);
    }
}

/// Take the next key, if any.
pub fn pop_key() -> Option<Key> {
    unsafe { QUEUE.pop().map(decode) }
}

pub fn has_key() -> bool {
    unsafe { QUEUE.head != QUEUE.tail }
}

/// Throw away anything left in the controller or the queue.
///
/// The firmware may have left make/break codes in the output buffer, and the
/// shell should not start with a phantom key press.
pub fn drain() {
    for _ in 0..16 {
        let status = unsafe { inb(0x64) };
        if status & 1 == 0 {
            break;
        }
        unsafe {
            let _ = inb(0x60);
        }
    }
    unsafe {
        QUEUE.head = 0;
        QUEUE.tail = 0;
    }
    SHIFT.store(false, Ordering::Relaxed);
    CTRL.store(false, Ordering::Relaxed);
    ALT.store(false, Ordering::Relaxed);
    EXTENDED.store(false, Ordering::Relaxed);
}

/// Enable the keyboard interface and clear its buffers.
pub fn init() {
    // IRQ 1 is the controller's default; nothing needs programming. Just make
    // sure the interface is enabled and no stale byte is waiting.
    unsafe {
        outb(0x64, 0xAE);
    }
    drain();
}
