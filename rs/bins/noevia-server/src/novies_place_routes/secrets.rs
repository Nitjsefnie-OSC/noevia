//! Finds text that really looks like a password or key, so that it can be covered until the owner
//! taps to show it. Nothing is refused and nothing is removed because of a match.
//!
//! A match needs the shape of a whole key, not only its first letters: ordinary words such as
//! "ring bearer" or "sk-SK" stay as written. Best effort: a key split by tags, zero-width characters
//! or line-break elements is not recognised. It catches accidents, not someone hiding a key.

/// Fixed prefix, and how many key characters must follow it.
const PREFIXES: &[(&str, usize)] = &[
    ("nvs_", 16),
    ("nva_", 16),
    ("ghp_", 20),
    ("gho_", 20),
    ("ghu_", 20),
    ("ghs_", 20),
    ("ghr_", 20),
    ("github_pat_", 20),
    ("AIza", 30),
];
/// How far into a candidate the checks look, so that many candidates in one long run stay cheap.
const LOOK: usize = 64;

fn is_key_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')
}

fn is_bearer_char(b: u8) -> bool {
    is_key_char(b) || matches!(b, b'.' | b'~' | b'+' | b'/' | b'=')
}

/// End of the run of bytes from `at` that satisfy `ok`.
fn run_end(b: &[u8], at: usize, ok: impl Fn(u8) -> bool) -> usize {
    b.get(at..)
        .and_then(|rest| rest.iter().position(|c| !ok(*c)))
        .map_or(b.len(), |n| at + n)
}

/// Random-looking: 12 letters and digits in a row with upper case, lower case and a digit, or 32
/// with a digit.
fn looks_random(key: &[u8]) -> bool {
    let key = key.get(..LOOK).unwrap_or(key);
    key.split(|c| !c.is_ascii_alphanumeric()).any(|run| {
        let has = |f: fn(&u8) -> bool| run.iter().any(f);
        has(u8::is_ascii_digit)
            && (run.len() >= 32
                || (run.len() >= 12 && has(u8::is_ascii_uppercase) && has(u8::is_ascii_lowercase)))
    })
}

/// Does a key start exactly at `at`, inside the run that ends at `end`?
fn key_starts(b: &[u8], at: usize, end: usize) -> bool {
    let Some(run) = b.get(at..end) else {
        return false;
    };
    if PREFIXES
        .iter()
        .any(|(p, n)| run.starts_with(p.as_bytes()) && run.len() >= p.len() + n)
    {
        return true;
    }
    match run {
        [b's' | b'S', b'k' | b'K', b'-', key @ ..] => key.len() >= 20 && looks_random(key),
        [b'x', b'o', b'x', b'a' | b'b' | b'p' | b'r' | b's', b'-', key @ ..] => {
            key.len() >= 10 && key.iter().take(LOOK).any(u8::is_ascii_digit)
        }
        [b'A', b'K' | b'S', b'I', b'A', key @ ..] => {
            key.len() == 16
                && key
                    .iter()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        }
        _ => false,
    }
}

/// End of `.eyJ<10+>.<signature>` when the run that ends at `end` is followed by it.
fn jwt_tail(b: &[u8], end: usize) -> Option<usize> {
    let from = end + 1;
    if b.get(end) != Some(&b'.') || b.get(from..from + 3) != Some(b"eyJ") {
        return None;
    }
    let to = run_end(b, from, is_key_char);
    (to >= from + 13 && b.get(to) == Some(&b'.')).then(|| run_end(b, to + 1, is_key_char))
}

/// `-----BEGIN ... PRIVATE KEY-----` blocks, to their end line or, without one, to the last line that
/// can still be key data.
fn private_key_blocks(s: &str) -> Vec<(usize, usize)> {
    const BEGIN: &str = "-----BEGIN ";
    let mut out = Vec::new();
    let mut from = 0usize;
    // Where the next end line is; `None` once there is none, so it is never searched for again.
    let mut next_end = Some(0usize);
    while let Some(at) = s.get(from..).and_then(|r| r.find(BEGIN)).map(|i| from + i) {
        from = at + BEGIN.len();
        let label = run_end(s.as_bytes(), from, |c| {
            c.is_ascii_uppercase() || c.is_ascii_digit() || c == b' '
        });
        let is_key = s
            .get(from..label)
            .is_some_and(|l| l.len() <= 40 && l.ends_with("PRIVATE KEY"))
            && s.get(label..).is_some_and(|r| r.starts_with("-----"));
        if !is_key {
            continue;
        }
        let body = label + 5;
        if next_end.is_some_and(|e| e < body) {
            next_end = s
                .get(body..)
                .and_then(|r| r.find("-----END "))
                .map(|i| body + i);
        }
        let end = match next_end {
            Some(e) => {
                let tail = run_end(s.as_bytes(), e + 9, |c| {
                    c.is_ascii_uppercase() || c.is_ascii_digit() || c == b' '
                });
                let dashes = s.get(tail..).is_some_and(|r| r.starts_with("-----"));
                tail + if dashes { 5 } else { 0 }
            }
            None => key_lines_end(s, body),
        };
        out.push((at, end));
        from = end;
    }
    out
}

/// End of the lines from `from` that are blank or can be key data. Reads no further than the first
/// character that neither can hold, such as the dashes of the next header.
fn key_lines_end(s: &str, from: usize) -> usize {
    let stop = run_end(s.as_bytes(), from, |c| {
        c.is_ascii_alphanumeric() || matches!(c, b'+' | b'/' | b'=' | b' ' | b'\t' | b'\r' | b'\n')
    });
    let mut end = from;
    for line in s.get(from..stop).unwrap_or_default().split_inclusive('\n') {
        let t = line.trim();
        let whole = line.ends_with('\n') || stop == s.len();
        if !(whole && (t.is_empty() || (t.len() >= 16 && !t.contains([' ', '\t'])))) {
            break;
        }
        end += line.len();
    }
    end
}

/// Byte ranges of everything that looks like a key, in order and without overlap. Linear in `s`.
pub fn secret_ranges(s: &str) -> Vec<(usize, usize)> {
    let b = s.as_bytes();
    let blocks = if s.contains("PRIVATE KEY-----") {
        private_key_blocks(s)
    } else {
        Vec::new()
    };
    let mut out = Vec::new();
    let mut blocks = blocks.into_iter().peekable();
    let mut i = 0usize;
    while i < b.len() {
        if let Some(block) = blocks.next_if(|(at, _)| *at <= i) {
            let from = out
                .last()
                .map_or(block.0, |last: &(usize, usize)| block.0.max(last.1));
            if block.1 > from {
                out.push((from, block.1));
            }
            i = i.max(block.1);
            continue;
        }
        if !b.get(i).copied().is_some_and(is_key_char) {
            i += 1;
            continue;
        }
        // One run of key characters. A key may start at its beginning or after `_` or `-` in it.
        let end = run_end(b, i, is_key_char);
        let block_at = blocks.peek().map_or(b.len(), |(at, _)| *at);
        let jwt = jwt_tail(b, end);
        let mut found = None;
        let mut at = i;
        while at < end.min(block_at) {
            if key_starts(b, at, end) {
                found = Some((at, end));
                break;
            }
            if let Some(tail) = jwt.filter(|_| end >= at + 13 && b.get(at..at + 3) == Some(b"eyJ"))
            {
                found = Some((at, tail));
                break;
            }
            at = run_end(b, at, |c| c.is_ascii_alphanumeric()) + 1;
        }
        let word = b.get(i..end).unwrap_or_default();
        if found.is_none() {
            if word.eq_ignore_ascii_case(b"bearer") {
                let key = run_end(b, end, |c| c == b' ' || c == b'\t');
                let stop = run_end(b, key, is_bearer_char);
                let head = b.get(key..stop.min(key + LOOK)).unwrap_or_default();
                if key > end
                    && stop - key >= 16
                    && head.iter().any(u8::is_ascii_digit)
                    && head.iter().any(u8::is_ascii_alphabetic)
                {
                    found = Some((key, stop));
                }
            } else if word.ends_with(b"ndb1") && b.get(end) == Some(&b'.') {
                let mut stop = run_end(b, end + 1, is_key_char);
                if stop > end + 16 {
                    while b.get(stop) == Some(&b'.')
                        && b.get(stop + 1).copied().is_some_and(is_key_char)
                    {
                        stop = run_end(b, stop + 1, is_key_char);
                    }
                    found = Some((end - 4, stop));
                }
            }
        }
        match found {
            Some((from, to)) => {
                out.push((from, to));
                i = to;
            }
            // A PEM header's dashes are key characters too: do not run past where the block starts.
            None => i = end.min(block_at.max(i + 1)),
        }
    }
    out
}

/// `s` with everything that looks like a key replaced by dots, and how many places that was.
pub fn covered(s: &str) -> (String, usize) {
    let ranges = secret_ranges(s);
    let mut out = String::with_capacity(s.len());
    let mut from = 0usize;
    for (a, b) in &ranges {
        out.push_str(s.get(from..*a).unwrap_or_default());
        out.push_str("\u{2022}\u{2022}\u{2022}\u{2022}");
        from = *b;
    }
    out.push_str(s.get(from..).unwrap_or_default());
    (out, ranges.len())
}
