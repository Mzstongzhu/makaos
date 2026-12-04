//! Fixed-capacity text helpers (no heap exists in MAKAOS).

/// Longest input line the shell accepts.
pub const MAX_LINE: usize = 256;

/// A fixed 512-byte ASCII string builder.
#[derive(Clone, Copy)]
pub struct String {
    len: usize,
    buf: [u8; 512],
}

impl String {
    pub const fn new() -> String {
        String { len: 0, buf: [0; 512] }
    }

    pub fn from_str(s: &str) -> String {
        let mut out = String::new();
        out.push_str(s);
        out
    }

    pub fn push_str(&mut self, s: &str) {
        for b in s.bytes() {
            self.push(b);
        }
    }

    pub fn push(&mut self, b: u8) {
        if self.len < self.buf.len() {
            self.buf[self.len] = b;
            self.len += 1;
        }
    }

    pub fn push_u32(&mut self, mut v: u32) {
        if v == 0 {
            self.push(b'0');
            return;
        }
        let mut tmp = [0u8; 10];
        let mut i = tmp.len();
        while v > 0 {
            i -= 1;
            tmp[i] = b'0' + (v % 10) as u8;
            v /= 10;
        }
        for &b in &tmp[i..] {
            self.push(b);
        }
    }

    pub fn push_u64(&mut self, mut v: u64) {
        if v == 0 {
            self.push(b'0');
            return;
        }
        let mut tmp = [0u8; 20];
        let mut i = tmp.len();
        while v > 0 {
            i -= 1;
            tmp[i] = b'0' + (v % 10) as u8;
            v /= 10;
        }
        for &b in &tmp[i..] {
            self.push(b);
        }
    }

    pub fn push_hex(&mut self, mut v: u64, digits: usize) {
        const HEX: &[u8; 16] = b"0123456789ABCDEF";
        let mut tmp = [b'0'; 16];
        for k in (0..16).rev() {
            tmp[k] = HEX[(v & 0xF) as usize];
            v >>= 4;
        }
        let start = 16usize.saturating_sub(digits.min(16));
        for &b in &tmp[start..] {
            self.push(b);
        }
    }

    pub fn push_repeat(&mut self, b: u8, n: usize) {
        for _ in 0..n {
            self.push(b);
        }
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }
}

/// Let `core::fmt` write panic messages into a fixed buffer without a heap.
impl core::fmt::Write for String {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        self.push_str(s);
        Ok(())
    }
}

/// Trim leading and trailing blanks.
pub fn trim_left(s: &str) -> &str {
    s.trim_start_matches([' ', '\t'])
}

/// Trim leading and trailing blanks.
pub fn trim(s: &str) -> &str {
    s.trim_matches([' ', '\t'])
}

/// Case-insensitive comparison of two strings.
pub fn eq_ignore_case(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).all(|(x, y)| x.eq_ignore_ascii_case(&y))
}

/// Parse a whole string as a decimal number, or a 0x-prefixed hex number.
pub fn parse_u32_or_hex(s: &str) -> Option<u32> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        let mut v: u64 = 0;
        if hex.is_empty() {
            return None;
        }
        for c in hex.chars() {
            let d = c.to_digit(16)? as u64;
            v = v * 16 + d;
            if v > u32::MAX as u64 {
                return None;
            }
        }
        return Some(v as u32);
    }
    let mut v: u64 = 0;
    for c in s.chars() {
        let d = c.to_digit(10)? as u64;
        v = v * 10 + d;
        if v > u32::MAX as u64 {
            return None;
        }
    }
    Some(v as u32)
}

/// Trim leading/trailing blanks from a byte slice, returning a &str.
pub fn trim_bytes(buf: &mut [u8], len: usize) -> usize {
    let mut start = 0;
    let mut end = len;
    while start < end && (buf[start] == b' ' || buf[start] == b'\t') {
        start += 1;
    }
    while end > start && (buf[end - 1] == b' ' || buf[end - 1] == b'\t') {
        end -= 1;
    }
    if start > 0 {
        buf.copy_within(start..end, 0);
    }
    end - start
}

/// Format bytes as a human readable string, e.g. "16.0 MB".
pub fn human_bytes(bytes: u64) -> String {
    let mut s = String::new();
    if bytes >= 1024 * 1024 * 1024 {
        let tenths = bytes * 10 / (1024 * 1024 * 1024);
        s.push_u32((tenths / 10) as u32);
        s.push(b'.');
        s.push_u32((tenths % 10) as u32);
        s.push_str(" GB");
    } else if bytes >= 1024 * 1024 {
        let tenths = bytes * 10 / (1024 * 1024);
        s.push_u32((tenths / 10) as u32);
        s.push(b'.');
        s.push_u32((tenths % 10) as u32);
        s.push_str(" MB");
    } else if bytes >= 1024 {
        s.push_u32((bytes / 1024) as u32);
        s.push_str(" KB");
    } else {
        s.push_u32(bytes as u32);
        s.push_str(" B");
    }
    s
}
