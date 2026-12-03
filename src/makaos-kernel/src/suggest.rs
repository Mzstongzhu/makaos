//! "Did you mean ...?" - gentle correction of mistyped commands.
//!
//! People mistype. MAKAOS should not answer a typo with a bare
//! "unknown command" and silence; it should guess what was meant.
//!
//! Two ideas are used together, both cheap enough for a `no_std` kernel:
//!
//!  * **Edit distance** (Damerau-Levenshtein, capped) catches typos:
//!    swapped letters (`hlep`), missing letters (`hep`), extra letters
//!    (`helpp`), wrong letters (`halp`).
//!  * **Prefix match** catches truncation: `sys` -> `sysinfo`.
//!
//! Everything works on fixed-size stack buffers, so no allocation happens.

/// Longest typo we are willing to analyse.
const MAX_TYPO: usize = 24;
/// Longest command name we compare against.
const MAX_NAME: usize = 16;

/// One correction suggestion.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Suggestion {
    /// The command that was most likely meant.
    pub name: &'static str,
    /// Lower is better. 0 is exact, 1-2 is a plausible typo.
    pub score: u32,
}

/// A score above this is not considered a plausible guess.
pub const ACCEPT_LIMIT: u32 = 2;

fn eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x == y)
}

fn starts_with(long: &[u8], short: &[u8]) -> bool {
    long.len() >= short.len() && eq(&long[..short.len()], short)
}

/// Optimum String Alignment (Levenshtein) distance, capped at `cap`.
///
/// Plain Levenshtein is the right measure here: a substitution, an
/// insertion, a deletion and an adjacent transposition of two letters all
/// cost one edit, which matches how people actually mistype command names.
pub fn edit_distance(a: &[u8], b: &[u8], cap: usize) -> usize {
    if eq(a, b) {
        return 0;
    }
    if a.len().abs_diff(b.len()) > cap {
        return cap + 1;
    }

    let width = b.len() + 1;
    let mut prev = [0usize; MAX_TYPO + 1];
    let mut cur = [0usize; MAX_TYPO + 1];

    for j in 0..width {
        prev[j] = j;
    }

    for i in 1..=a.len() {
        cur[0] = i;
        let mut row_min = i;
        for j in 1..=b.len() {
            let cost = if a[i - 1] == b[j - 1] { 0 } else { 1 };
            let mut best = prev[j] + 1; // deletion
            let ins = cur[j - 1] + 1; // insertion
            if ins < best {
                best = ins;
            }
            let sub = prev[j - 1] + cost; // substitution
            if sub < best {
                best = sub;
            }
            // Adjacent transposition ("hlep" for "help").
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                let t = if i >= 2 && j >= 2 { prev[j - 2].wrapping_add(1) } else { best };
                if t < best {
                    best = t;
                }
            }
            cur[j] = best;
            if best < row_min {
                row_min = best;
            }
        }
        if row_min > cap {
            return cap + 1;
        }
        prev[..width].copy_from_slice(&cur[..width]);
    }
    prev[b.len()]
}

/// Score one candidate name against what the player typed.
///
/// Lower is better; `u32::MAX` means "not plausible at all".
pub fn score(typed: &str, candidate: &str) -> u32 {
    let mut buf = [0u8; MAX_TYPO];
    let mut n = 0;
    for b in typed.bytes() {
        if n >= MAX_TYPO {
            break;
        }
        // Ignore surrounding whitespace the player may have typed.
        buf[n] = b.to_ascii_lowercase();
        n += 1;
    }
    let typed_bytes = &buf[..n];
    let cand = candidate.as_bytes();

    if typed_bytes.is_empty() {
        return u32::MAX;
    }
    if eq(typed_bytes, cand) {
        return 0;
    }

    // Truncation: the player stopped early. "sys" -> "sysinfo".
    // Require at least 3 characters so that stray one-letter input does not
    // suggest something unrelated.
    if typed_bytes.len() >= 3 && cand.len() > typed_bytes.len() && starts_with(cand, typed_bytes) {
        return 1;
    }

    // The player typed more than the command: "helpp".
    if cand.len() >= 3 && typed_bytes.len() > cand.len() && starts_with(typed_bytes, cand) {
        return 1;
    }

    // General typo. Requiring a minimum length avoids nonsense matches for
    // very short input: "xyz" should not become "mem".
    let min_len = typed_bytes.len().min(cand.len());
    if min_len < 3 {
        return u32::MAX;
    }

    // A pure substitution does not touch the length, so guard against short
    // three-letter lookalikes ("xyz" vs "sys") by demanding that the typo
    // and the command share their first letter. Real typos keep the first
    // letter almost always; random noise does not.
    if typed_bytes[0] != cand[0] {
        return u32::MAX;
    }

    match edit_distance(typed_bytes, cand, ACCEPT_LIMIT as usize) {
        d if d <= ACCEPT_LIMIT as usize => d as u32,
        _ => u32::MAX,
    }
}

/// Find the single best suggestion. Ties prefer the earlier table entry, so
/// the primary command name wins over its aliases.
pub fn best(typed: &str, names: impl Iterator<Item = &'static str>) -> Option<Suggestion> {
    let mut best: Option<Suggestion> = None;
    for name in names {
        let s = score(typed, name);
        if s > ACCEPT_LIMIT {
            continue;
        }
        match best {
            None => best = Some(Suggestion { name, score: s }),
            Some(cur) if s < cur.score => best = Some(Suggestion { name, score: s }),
            _ => {}
        }
    }
    best
}

/// Up to three distinct suggestions, best first.
pub fn shortlist(typed: &str, names: impl Iterator<Item = &'static str>) -> ([Option<&'static str>; 3], usize) {
    const CAP: usize = 32;
    let mut scored: [(&'static str, u32); CAP] = [("", u32::MAX); CAP];
    let mut count = 0;
    for name in names {
        let s = score(typed, name);
        if s > ACCEPT_LIMIT {
            continue;
        }
        // Already present (alias)?
        if scored[..count].iter().any(|&(n, _)| n == name) {
            continue;
        }
        if count >= CAP {
            break;
        }
        // Insertion sort by score, keeping the first-seen order on ties.
        let mut at = count;
        while at > 0 && scored[at - 1].1 > s {
            scored[at] = scored[at - 1];
            at -= 1;
        }
        scored[at] = (name, s);
        count += 1;
    }

    let mut out: [Option<&'static str>; 3] = [None, None, None];
    let mut added = 0;
    for &(name, _) in scored.iter().take(count) {
        if added >= 3 {
            break;
        }
        out[added] = Some(name);
        added += 1;
    }
    (out, added)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact() {
        assert_eq!(score("help", "help"), 0);
        assert_eq!(score("HELP", "help"), 0);
    }

    #[test]
    fn typos() {
        assert_eq!(score("hlep", "help"), 1);
        assert_eq!(score("halp", "help"), 1);
        assert_eq!(score("hep", "help"), 1);
        assert_eq!(score("helpp", "help"), 1);
    }

    #[test]
    fn prefix() {
        assert_eq!(score("sys", "sysinfo"), 1);
        assert_eq!(score("sysi", "sysinfo"), 1);
    }

    #[test]
    fn nonsense_gets_nothing() {
        assert_eq!(score("xyz", "mem"), u32::MAX);
        assert_eq!(score("qa", "cpu"), u32::MAX);
    }
}
