//! The checks only the raw text allows: how deep it nests, and a key given twice in one object (a JSON reader would
//! silently keep one of the two). No recursion, so no input can exhaust the stack.

use std::collections::HashSet;

pub(crate) enum Scan {
    Ok,
    TooDeep,
    /// The path of the object whose repeated key comes first in the text.
    Duplicate(String),
    /// The text could not be walked to its end. Refused, never let through.
    Unreadable,
}

struct Frame {
    list: bool,
    path: String,
    seen: HashSet<String>,
    key: String,
    n: usize,
    want_key: bool,
}

/// A key as a path may name it. A key the format does not know is the model's own text: it is shown as `?`.
fn known(key: &str) -> &str {
    const KEYS: &str = "v root nodes fallback type id mode options label description recommended prompt submitLabel other question rows key value yesLabel noLabel title fields kind required min max maxLength placeholder columns align points xLabel yLabel unit summary steps state items checked edges from to text heading blocks tryIt";
    if KEYS.split(' ').any(|k| k == key) {
        key
    } else {
        "?"
    }
}

/// `text` must already have parsed as JSON.
pub(crate) fn scan(text: &str, max_depth: usize) -> Scan {
    let b = text.as_bytes();
    let mut open: Vec<Frame> = Vec::new();
    let mut dup: Option<String> = None;
    let mut i = 0;
    while let Some(&c) = b.get(i) {
        match c {
            b'{' | b'[' => {
                if open.len() >= max_depth {
                    return Scan::TooDeep;
                }
                let path = match open.last() {
                    None => "spec".to_owned(),
                    Some(t) if t.list => format!("{}[{}]", t.path, t.n),
                    Some(t) => format!("{}.{}", t.path, known(&t.key)),
                };
                open.push(Frame {
                    list: c == b'[',
                    path,
                    seen: HashSet::new(),
                    key: String::new(),
                    n: 0,
                    want_key: c == b'{',
                });
                i += 1;
            }
            b'}' | b']' => {
                open.pop();
                i += 1;
            }
            b',' => {
                if let Some(t) = open.last_mut() {
                    if t.list {
                        t.n += 1;
                    } else {
                        t.want_key = true;
                    }
                }
                i += 1;
            }
            b'"' => {
                let mut j = i + 1;
                loop {
                    match b.get(j) {
                        None => return Scan::Unreadable,
                        Some(b'"') => break,
                        Some(b'\\') => j += 2,
                        Some(_) => j += 1,
                    }
                }
                if let Some(t) = open.last_mut().filter(|t| !t.list && t.want_key) {
                    // Decoded before it is compared, so "a" and "\u0061" are one key.
                    let Some(key) = text
                        .get(i..=j)
                        .and_then(|s| js_json::parse(s).ok())
                        .and_then(|v| v.as_str().map(str::to_owned))
                    else {
                        return Scan::Unreadable;
                    };
                    if !t.seen.insert(key.clone()) && dup.is_none() {
                        dup = Some(t.path.clone());
                    }
                    t.key = key;
                    t.want_key = false;
                }
                i = j + 1;
            }
            _ => i += 1,
        }
    }
    dup.map_or(Scan::Ok, Scan::Duplicate)
}
