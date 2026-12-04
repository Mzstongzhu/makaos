//! Copyright and license strings shown by the system itself.
//!
//! Keeping them in one place means `about`, the boot banner and the program API
//! cannot drift apart, and the license claim the OS makes about itself always
//! matches the LICENSE file in the repository.

/// One-line copyright notice. Kept identical to the first line of LICENSE.
pub const COPYRIGHT: &str = "Copyright (C) 2026 MAKAOS contributors and HunYuan4 Flash";

/// Short contributor line shown by `about`.
pub const CONTRIBUTOR: &str = "With contributions from HunYuan4 Flash (Hy4 Flash).";

/// The license the kernel itself is under.
pub const LICENSE: &str = "0BSD (use, copy, modify and distribute freely, without attribution)";

/// Full license paragraph, for `license`.
pub const LICENSE_TEXT: &[&str] = &[
    "Permission to use, copy, modify, and/or distribute this software for any",
    "purpose with or without fee is hereby granted.",
    "",
    "THE SOFTWARE IS PROVIDED \"AS IS\" AND THE AUTHOR DISCLAIMS ALL WARRANTIES",
    "WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF",
    "MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR",
    "ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES",
    "WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN",
    "ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF",
    "OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.",
];

/// Credits for the software this system is built on and learns from.
pub const CREDITS: &[&str] = &[
    "Limine bootloader by Mintsuki and contributors (BSD-2-Clause).",
    "  The boot protocol was reimplemented from the published",
    "  specification; no Limine source was copied into the kernel.",
    "",
    "Design ideas from Haribote OS, the educational system from the book",
    "30-nichi de dekiru! OS jisaku nyuumon. OSASK is the reference used when",
    "those materials run out. No code was copied from either.",
    "",
    "MAKAOS is an independent project and is not an official OSASK or",
    "Haribote OS release.",
];

/// Note about how the code was written.
pub const PROVENANCE: &[&str] = &[
    "The original source code was written by DeepSeek V4.1 Flash, an AI",
    "model, under the maintainer's direction. The maintainer set the goals,",
    "ran the builds and tested on real firmware.",
    "",
    "Later work was done with HunYuan4 Flash (Hy4 Flash), also an AI model:",
    "the display driver, fatal-error blue screen, TTY shortcut table, and",
    "the project clean-up. The maintainer directed and verified that work",
    "in the same way.",
];

/// Version string, kept here so every caller agrees.
pub const VERSION: &str = "1.0";

/// Platform line, for `about`.
pub const PLATFORM: &str = "Rust no_std kernel, x86_64, booted by Limine over UEFI";
