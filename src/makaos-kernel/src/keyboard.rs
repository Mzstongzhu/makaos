//! PS/2 keyboard driver: scancode set 1, IRQ 1.
//!
//! The controller raises IRQ 1 for every key. `irq1_handler` reads the scancode
//! from port 0x60, folds the modifier state into a `Key`, and queues a compact
//! byte for the shell. A small ring buffer decouples the interrupt from the
//! consumer, so fast typing is not lost while the shell repaints.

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
    PageUp,
    PageDown,
    F1,
    F2,
    F3,
    F5,
    F10,
    /// Ctrl+L, used as "clear the screen".
    CtrlL,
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
static EXTENDED: AtomicBool = AtomicBool::new(false);

/// True once the keyboard has delivered at least one interrupt.
pub static ALIVE: AtomicBool = AtomicBool::new(false);

/// Translate a scancode from set 1 into a character.
///
/// The tables are indexed by `scancode - 0x02`, so index 0 is the "1" key and
/// index 55 is scancode 0x39, the space bar. Space must translate to a real
/// space: mapping it to 0x00 makes the key invisible, the shell can no longer
/// separate a command from its arguments, and every command that takes an
/// argument appears to do nothing at all.
pub fn translate(sc: u8, shift: bool) -> Option<u8> {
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
    Some(if shift { UPPER[idx] } else { lower })
}

// Queue encoding: printable characters are stored as themselves; the values
// from 0x80 up are the special keys. Keeping the ring buffer in bytes keeps
// it small and copy-free across the interrupt boundary.
const K_ENTER: u8 = 0x80;
const K_BACKSPACE: u8 = 0x81;
const K_TAB: u8 = 0x82;
const K_ESC: u8 = 0x83;
const K_UP: u8 = 0x84;
const K_DOWN: u8 = 0x85;
const K_PAGEUP: u8 = 0x86;
const K_PAGEDOWN: u8 = 0x87;
const K_F1: u8 = 0x88;
const K_F2: u8 = 0x89;
const K_F3: u8 = 0x8A;
const K_F5: u8 = 0x8B;
const K_F10: u8 = 0x8C;
const K_CTRL_L: u8 = 0x8D;

fn decode(b: u8) -> Key {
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
    // changes: there is no "key up" event for the shell to act on.
    if sc & 0x80 != 0 {
        if !extended {
            match sc & 0x7F {
                0x2A | 0x36 => SHIFT.store(false, Ordering::Relaxed),
                0x1D => CTRL.store(false, Ordering::Relaxed),
                _ => {}
            }
        }
        return;
    }

    if extended {
        if let Some(k) = special(sc, true) {
            unsafe { QUEUE.push(k) };
        }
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
        _ => {}
    }

    if let Some(k) = special(sc, false) {
        unsafe { QUEUE.push(k) };
        return;
    }

    if let Some(ch) = translate(sc, SHIFT.load(Ordering::Relaxed)) {
        // Ctrl+L clears the screen; every other Ctrl combination is ignored.
        if CTRL.load(Ordering::Relaxed) {
            if ch == b'l' || ch == b'L' {
                unsafe { QUEUE.push(K_CTRL_L) };
            }
            return;
        }
        unsafe { QUEUE.push(ch) };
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
