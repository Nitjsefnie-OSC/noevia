//! Workspace-wide structural CI guard (R5-3 + R5-6 + R6-2 + R6-3):
//!
//! 1. Every outbound HTTP/WS/S3/H2 client, DNS lookup (`lookup_host`, `to_socket_addrs`), raw
//!    socket primitive (`TcpStream::connect`, `connect_timeout`, `TcpSocket`, `UdpSocket`,
//!    `UnixStream::connect`, `socket2`, `libc::connect`), and subprocess transport
//!    (`ChildTransport`, `Command::new`) across:
//!    - `rs/bins/noevia-server/src/`,
//!    - ALL `rs/crates/*/src/`,
//!    - ALL path-dependency binaries (`noevia-browser-sidecar`, `cli-runner`,
//!      `noevia-inference-gate`, `sandbox-model-proxy`), and
//!    - ALL `build.rs` files under `rs/`
//!      MUST live in `egress.rs` or an explicitly audited, per-entry-justified allowlist entry.
//! 2. Full-`src/` bare `tokio::spawn(` guard across ALL of `rs/bins/noevia-server/src/` (not a
//!    hand-picked file list!): every request-handling file MUST use
//!    `crate::egress::spawn_in_context` / `spawn_for_tenant` / `spawn_for_source`; only explicitly
//!    justified background daemon/startup/hyper-driver/test modules are allowlisted.
//! 3. Uses a proper Rust tokenizer (line comments, nested `/* ... */`, strings, byte/C strings,
//!    raw strings `r#"..."#`/`br#"..."#`, char/byte literals `'"'`/`b'"'`, lifetimes `'a`), skips
//!    ONLY exact `#[cfg(test)]` (never `#[cfg(any(test, ...))]`), catches `extern crate`, and
//!    resolves renamed `use ... as <Alias>` imports for watched primitives.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
enum TokKind {
    Ident,
    Punct,
    Str,
    Other,
}

#[derive(Debug, Clone)]
struct Tok {
    kind: TokKind,
    text: String,
    line: usize,
}

/// Proper Rust lexer producing identifier, punctuation, and literal tokens with exact 1-based line
/// numbers. Handles nested `/* ... */` block comments, `//` line comments, raw strings
/// (`r"..."`, `r#"..."#`, `br#"..."#`, `cr#"..."#`), normal/byte/C strings with escapes, and
/// char/byte literals (`'"'`, `'\''`, `b'"'`) without confusing them with lifetimes (`'a`).
fn tokenize_rust(src: &str) -> Vec<Tok> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut line = 1usize;
    let mut out = Vec::new();

    while i < len {
        let b = bytes[i];
        if b == b'\n' {
            line += 1;
            i += 1;
            continue;
        }
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        // Line comment: //...
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // Nested block comment: /* ... */
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let mut depth = 1usize;
            i += 2;
            while i < len && depth > 0 {
                if bytes[i] == b'\n' {
                    line += 1;
                    i += 1;
                } else if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        // Raw string: r"...", r#"..."#, br"...", br#"..."#, cr"...", cr#"..."#
        let raw_prefix = if b == b'r' {
            Some(1usize)
        } else if (b == b'b' || b == b'c') && i + 1 < len && bytes[i + 1] == b'r' {
            Some(2usize)
        } else {
            None
        };
        if let Some(plen) = raw_prefix {
            let mut j = i + plen;
            let mut hashes = 0usize;
            while j < len && bytes[j] == b'#' {
                hashes += 1;
                j += 1;
            }
            if j < len && bytes[j] == b'"' {
                let start_line = line;
                j += 1;
                while j < len {
                    if bytes[j] == b'\n' {
                        line += 1;
                        j += 1;
                        continue;
                    }
                    if bytes[j] == b'"' {
                        let mut k = j + 1;
                        let mut matched = 0usize;
                        while matched < hashes && k < len && bytes[k] == b'#' {
                            matched += 1;
                            k += 1;
                        }
                        if matched == hashes {
                            j = k;
                            break;
                        }
                    }
                    j += 1;
                }
                out.push(Tok {
                    kind: TokKind::Str,
                    text: "\"\"".to_owned(),
                    line: start_line,
                });
                i = j;
                continue;
            }
            // Raw identifier r#ident
            if plen == 1
                && hashes == 1
                && j < len
                && (bytes[j].is_ascii_alphabetic() || bytes[j] == b'_')
            {
                let start = j;
                while j < len && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                    j += 1;
                }
                let text = String::from_utf8_lossy(&bytes[start..j]).into_owned();
                out.push(Tok {
                    kind: TokKind::Ident,
                    text,
                    line,
                });
                i = j;
                continue;
            }
        }
        // Normal / byte / C string: "...", b"...", c"..."
        let str_prefix = if b == b'"' {
            Some(0usize)
        } else if (b == b'b' || b == b'c') && i + 1 < len && bytes[i + 1] == b'"' {
            Some(1usize)
        } else {
            None
        };
        if let Some(plen) = str_prefix {
            let start_line = line;
            i += plen + 1;
            while i < len {
                if bytes[i] == b'\\' && i + 1 < len {
                    if bytes[i + 1] == b'\n' {
                        line += 1;
                    }
                    i += 2;
                    continue;
                }
                if bytes[i] == b'\n' {
                    line += 1;
                    i += 1;
                    continue;
                }
                if bytes[i] == b'"' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.push(Tok {
                kind: TokKind::Str,
                text: "\"\"".to_owned(),
                line: start_line,
            });
            continue;
        }
        // Byte literal b'...' or char literal '...' (distinguished from lifetime 'a / 'static)
        let char_prefix = if b == b'\'' {
            Some(0usize)
        } else if b == b'b' && i + 1 < len && bytes[i + 1] == b'\'' {
            Some(1usize)
        } else {
            None
        };
        if let Some(plen) = char_prefix {
            let q = i + plen;
            if q + 1 < len && bytes[q + 1] == b'\\' {
                let mut j = q + 2;
                while j < len && bytes[j] != b'\'' && bytes[j] != b'\n' {
                    if bytes[j] == b'\\' && j + 1 < len {
                        j += 2;
                    } else {
                        j += 1;
                    }
                }
                if j < len && bytes[j] == b'\'' {
                    out.push(Tok {
                        kind: TokKind::Other,
                        text: "'\\'".to_owned(),
                        line,
                    });
                    i = j + 1;
                    continue;
                }
            } else if q + 1 < len && bytes[q + 1] != b'\n' {
                if let Some(ch) = src[q + 1..].chars().next() {
                    let after = q + 1 + ch.len_utf8();
                    if after < len && bytes[after] == b'\'' {
                        out.push(Tok {
                            kind: TokKind::Other,
                            text: "'c'".to_owned(),
                            line,
                        });
                        i = after + 1;
                        continue;
                    }
                }
            }
            if plen == 0 {
                out.push(Tok {
                    kind: TokKind::Punct,
                    text: "'".to_owned(),
                    line,
                });
                i += 1;
                continue;
            }
        }
        // Identifier
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let text = String::from_utf8_lossy(&bytes[start..i]).into_owned();
            out.push(Tok {
                kind: TokKind::Ident,
                text,
                line,
            });
            continue;
        }
        // Double-colon `::`
        if b == b':' && i + 1 < len && bytes[i + 1] == b':' {
            out.push(Tok {
                kind: TokKind::Punct,
                text: "::".to_owned(),
                line,
            });
            i += 2;
            continue;
        }
        // Single-char punctuation
        let ch = src[i..].chars().next().unwrap();
        out.push(Tok {
            kind: TokKind::Punct,
            text: ch.to_string(),
            line,
        });
        i += ch.len_utf8();
    }

    out
}

/// Removes ONLY items annotated with an **EXACT** `#[cfg(test)]` attribute (R6-3: never skips
/// `#[cfg(any(test, unix))]` or `#[cfg(all(test, ...))]` which can compile into production!).
/// Production code appearing AFTER an inline `#[cfg(test)] mod tests { ... }` block is STILL scanned.
fn strip_exact_cfg_test_items(tokens: &[Tok]) -> Vec<Tok> {
    let mut out = Vec::with_capacity(tokens.len());
    let mut i = 0usize;
    let n = tokens.len();

    while i < n {
        // Exact 7-token match: `#` `[` `cfg` `(` `test` `)` `]`
        let is_exact_cfg_test = i + 6 < n
            && tokens[i].text == "#"
            && tokens[i + 1].text == "["
            && tokens[i + 2].kind == TokKind::Ident
            && tokens[i + 2].text == "cfg"
            && tokens[i + 3].text == "("
            && tokens[i + 4].kind == TokKind::Ident
            && tokens[i + 4].text == "test"
            && tokens[i + 5].text == ")"
            && tokens[i + 6].text == "]";
        if is_exact_cfg_test {
            let mut j = i + 7;
            // Skip any stacked attributes `#[...]` right after `#[cfg(test)]`.
            while j < n && tokens[j].text == "#" && j + 1 < n && tokens[j + 1].text == "[" {
                j += 2;
                let mut bd = 1usize;
                while j < n && bd > 0 {
                    if tokens[j].text == "[" {
                        bd += 1;
                    } else if tokens[j].text == "]" {
                        bd = bd.saturating_sub(1);
                    }
                    j += 1;
                }
            }
            // Skip the single annotated item up to its matching `{ ... }` or `;`.
            let mut brace_depth = 0usize;
            let mut entered_brace = false;
            while j < n {
                if tokens[j].text == "{" {
                    brace_depth += 1;
                    entered_brace = true;
                } else if tokens[j].text == "}" {
                    brace_depth = brace_depth.saturating_sub(1);
                    if entered_brace && brace_depth == 0 {
                        j += 1;
                        break;
                    }
                } else if !entered_brace && tokens[j].text == ";" {
                    j += 1;
                    break;
                }
                j += 1;
            }
            i = j;
            continue;
        }
        out.push(tokens[i].clone());
        i += 1;
    }

    out
}

/// Allowed non-client items under `use reqwest::...`. Any other import (such as `Client`,
/// `ClientBuilder`, `get`, `blocking`, `*`, or aliasing `reqwest` itself via `use reqwest as r;`
/// or `use reqwest::{self, ...}`) is FORBIDDEN outside allowlisted files.
const ALLOWED_REQWEST_ITEMS: &[&str] = &[
    "Body",
    "Certificate",
    "Error",
    "IntoUrl",
    "Method",
    "Proxy",
    "Request",
    "Response",
    "StatusCode",
    "Url",
    "dns",
    "header",
    "redirect",
];

const FORBIDDEN_EXTERN_CRATES: &[&str] = &[
    "reqwest",
    "hyper",
    "hyper_util",
    "ureq",
    "surf",
    "tokio_tungstenite",
    "socket2",
    "h2",
    "object_store",
];

/// Watched primitives whose renamed `use ... as <Alias>` imports must be flagged (R6-3).
const WATCHED_ALIAS_TARGETS: &[(&str, &str)] = &[
    ("TcpStream", "renamed TcpStream import"),
    ("TcpSocket", "renamed TcpSocket import"),
    ("UdpSocket", "renamed UdpSocket import"),
    ("UnixStream", "renamed UnixStream import"),
    ("Command", "renamed Command import"),
    ("lookup_host", "renamed lookup_host import"),
    ("ToSocketAddrs", "renamed ToSocketAddrs import"),
    ("ChildTransport", "renamed ChildTransport import"),
    ("AmazonS3Builder", "renamed AmazonS3Builder import"),
    ("Client", "renamed Client import"),
    ("ClientBuilder", "renamed ClientBuilder import"),
    ("reqwest", "renamed reqwest import"),
    ("socket2", "renamed socket2 import"),
    ("h2", "renamed h2 import"),
    ("hyper", "renamed hyper import"),
    ("hyper_util", "renamed hyper_util import"),
    ("libc", "renamed libc import"),
];

/// Inspects a `use reqwest ... ;` statement starting at `start` (where `tokens[start]` is `"use"`).
fn check_use_reqwest(tokens: &[Tok], start: usize) -> Option<&'static str> {
    let n = tokens.len();
    let mut k = start + 1;
    if k < n && tokens[k].text == "::" {
        k += 1;
    }
    if k >= n || tokens[k].text != "reqwest" {
        return None;
    }
    let mut end = k + 1;
    while end < n && tokens[end].text != ";" {
        end += 1;
    }
    let slice = &tokens[k + 1..end];
    if slice.is_empty() {
        return Some("use reqwest; (bare crate import)");
    }
    if slice[0].text == "as" {
        return Some("use reqwest as <alias> (crate alias bypass)");
    }
    if slice[0].text != "::" {
        return Some("use reqwest (unexpected form)");
    }
    let rest = &slice[1..];
    if rest.is_empty() {
        return Some("use reqwest::");
    }
    if rest[0].text != "{" {
        let item = rest[0].text.as_str();
        if item == "*" {
            return Some("use reqwest::* (glob import)");
        }
        if !ALLOWED_REQWEST_ITEMS.contains(&item) {
            return Some("use reqwest::<forbidden client item>");
        }
        return None;
    }
    let mut depth = 0usize;
    let mut at_item_start = true;
    for tok in rest {
        match tok.text.as_str() {
            "{" => {
                depth += 1;
                if depth == 1 {
                    at_item_start = true;
                }
            }
            "}" => {
                depth = depth.saturating_sub(1);
            }
            "," if depth == 1 => {
                at_item_start = true;
            }
            _ if depth == 1 && at_item_start => {
                at_item_start = false;
                let item = tok.text.as_str();
                if item == "self" || item == "*" {
                    return Some("use reqwest::{self|*} (crate/glob import)");
                }
                if !ALLOWED_REQWEST_ITEMS.contains(&item) {
                    return Some("use reqwest::{<forbidden client item>}");
                }
            }
            _ => {}
        }
    }
    None
}

/// Inspects a `use ...;` statement for renamed aliases of watched network/process primitives (R6-3),
/// e.g. `use tokio::net::TcpStream as T;` or `use std::process::{Command as C};`.
fn check_use_renamed_primitives(tokens: &[Tok], start: usize) -> Vec<Finding> {
    let n = tokens.len();
    let mut end = start + 1;
    while end < n && tokens[end].text != ";" {
        end += 1;
    }
    let slice = &tokens[start + 1..end];
    // Skip `use crate::egress::...` and `use noevia_server::egress::...`
    let is_egress_use = slice
        .iter()
        .any(|t| t.kind == TokKind::Ident && t.text == "egress");
    if is_egress_use {
        return Vec::new();
    }
    let mut hits = Vec::new();
    for j in 1..slice.len() {
        if slice[j].kind == TokKind::Ident && slice[j].text == "as" {
            let orig = &slice[j - 1];
            if orig.kind == TokKind::Ident {
                for &(watched, rule) in WATCHED_ALIAS_TARGETS {
                    if orig.text == watched {
                        // Ignore `use crate::...::Client as ...` when importing an internal struct
                        // NOT from reqwest/hyper/net/process/etc.; flag when from known network/std/tokio
                        // crates OR any socket/process/DNS type directly.
                        let is_client_name = watched == "Client" || watched == "ClientBuilder";
                        let from_network_crate = slice.first().is_some_and(|first| {
                            matches!(
                                first.text.as_str(),
                                "reqwest" | "hyper" | "hyper_util" | "h2" | "ureq" | "surf"
                            )
                        });
                        if !is_client_name || from_network_crate {
                            hits.push(Finding {
                                line: orig.line,
                                rule,
                            });
                        }
                    }
                }
            }
        }
    }
    hits
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Finding {
    line: usize,
    rule: &'static str,
}

fn scan_source(src: &str, check_bare_spawn: bool) -> Vec<Finding> {
    let raw_tokens = tokenize_rust(src);
    let tokens = strip_exact_cfg_test_items(&raw_tokens);
    let n = tokens.len();
    let mut out = Vec::new();

    for i in 0..n {
        let t = &tokens[i];
        let prev_is_egress = i >= 2 && tokens[i - 1].text == "::" && tokens[i - 2].text == "egress";
        let prev_text = if i >= 1 {
            tokens[i - 1].text.as_str()
        } else {
            ""
        };
        let next1 = if i + 1 < n {
            tokens[i + 1].text.as_str()
        } else {
            ""
        };
        let next2 = if i + 2 < n {
            tokens[i + 2].text.as_str()
        } else {
            ""
        };
        let next3 = if i + 3 < n {
            tokens[i + 3].text.as_str()
        } else {
            ""
        };

        // 0. `extern crate <forbidden>` (R6-3)
        if t.kind == TokKind::Ident
            && t.text == "extern"
            && next1 == "crate"
            && FORBIDDEN_EXTERN_CRATES.contains(&next2)
        {
            out.push(Finding {
                line: t.line,
                rule: "extern crate <network crate>",
            });
        }

        // 1. `use reqwest ...;` and renamed imports of watched primitives (`use ... as ...;`)
        if t.kind == TokKind::Ident && t.text == "use" {
            if let Some(rule) = check_use_reqwest(&tokens, i) {
                out.push(Finding { line: t.line, rule });
            }
            out.extend(check_use_renamed_primitives(&tokens, i));
        }

        // 2. Direct reqwest client/request paths
        if t.kind == TokKind::Ident && t.text == "reqwest" && next1 == "::" {
            match next2 {
                "Client" => out.push(Finding {
                    line: t.line,
                    rule: "reqwest::Client",
                }),
                "ClientBuilder" => out.push(Finding {
                    line: t.line,
                    rule: "reqwest::ClientBuilder",
                }),
                "get" => out.push(Finding {
                    line: t.line,
                    rule: "reqwest::get",
                }),
                "blocking" => out.push(Finding {
                    line: t.line,
                    rule: "reqwest::blocking",
                }),
                _ => {}
            }
        }

        // 3. Bare `ClientBuilder` not qualified by `egress::`
        if t.kind == TokKind::Ident
            && t.text == "ClientBuilder"
            && !prev_is_egress
            && !(i >= 2 && tokens[i - 1].text == "::" && tokens[i - 2].text == "reqwest")
        {
            out.push(Finding {
                line: t.line,
                rule: "ClientBuilder",
            });
        }

        // 4. `hyper::client` / `hyper_util::client` / `h2::client`
        if t.kind == TokKind::Ident
            && (t.text == "hyper" || t.text == "hyper_util" || t.text == "h2")
            && next1 == "::"
            && next2 == "client"
        {
            out.push(Finding {
                line: t.line,
                rule: "hyper/h2 client",
            });
        }

        // 5. `model_stream::client` / `this_network_client`
        if t.kind == TokKind::Ident
            && t.text == "model_stream"
            && next1 == "::"
            && next2 == "client"
        {
            out.push(Finding {
                line: t.line,
                rule: "model_stream::client",
            });
        }
        if t.kind == TokKind::Ident && t.text == "this_network_client" {
            out.push(Finding {
                line: t.line,
                rule: "this_network_client",
            });
        }

        // 6. Raw sockets: `TcpStream::connect`, `TcpStream::connect_timeout`, `TcpSocket`,
        //    `UdpSocket`, `UnixStream::connect`, `socket2`, `libc::connect` (R6-3)
        if t.kind == TokKind::Ident
            && t.text == "TcpStream"
            && next1 == "::"
            && (next2 == "connect" || next2 == "connect_timeout")
        {
            out.push(Finding {
                line: t.line,
                rule: "TcpStream::connect",
            });
        }
        if t.kind == TokKind::Ident && t.text == "connect_timeout" && prev_text == "::" {
            out.push(Finding {
                line: t.line,
                rule: "TcpStream::connect_timeout",
            });
        }
        if t.kind == TokKind::Ident && t.text == "TcpSocket" {
            out.push(Finding {
                line: t.line,
                rule: "TcpSocket",
            });
        }
        if t.kind == TokKind::Ident && t.text == "UdpSocket" {
            out.push(Finding {
                line: t.line,
                rule: "UdpSocket",
            });
        }
        if t.kind == TokKind::Ident && t.text == "UnixStream" && next1 == "::" && next2 == "connect"
        {
            out.push(Finding {
                line: t.line,
                rule: "UnixStream::connect",
            });
        }
        if t.kind == TokKind::Ident && t.text == "socket2" && (next1 == "::" || prev_text == "use")
        {
            out.push(Finding {
                line: t.line,
                rule: "socket2",
            });
        }
        if t.kind == TokKind::Ident && t.text == "libc" && next1 == "::" {
            if next2 == "connect" {
                out.push(Finding {
                    line: t.line,
                    rule: "libc::connect",
                });
            } else if matches!(
                next2,
                "socket"
                    | "getaddrinfo"
                    | "sendto"
                    | "sendmsg"
                    | "recvfrom"
                    | "system"
                    | "popen"
                    | "execve"
                    | "execvp"
                    | "fork"
            ) {
                out.push(Finding {
                    line: t.line,
                    rule: "libc network/exec FFI",
                });
            }
        }
        // R8-3 + R9-3: Raw `extern "C" { ... }` AND bare `extern { ... }` (implicit "C" ABI) FFI
        // blocks can declare `connect` / `getaddrinfo` / `sendto` / `system` directly without `libc`.
        if t.kind == TokKind::Ident
            && t.text == "extern"
            && (tokens.get(i + 1).is_some_and(|x| x.text == "{")
                || (tokens.get(i + 1).is_some_and(|x| x.kind == TokKind::Str)
                    && tokens.get(i + 2).is_some_and(|x| x.text == "{")))
        {
            out.push(Finding {
                line: t.line,
                rule: "extern ABI FFI",
            });
        }

        // 7. Raw DNS: `lookup_host` not qualified by `egress::`, and `to_socket_addrs` (R6-3 + R6-4)
        if t.kind == TokKind::Ident
            && t.text == "lookup_host"
            && !prev_is_egress
            && prev_text != "fn"
        {
            out.push(Finding {
                line: t.line,
                rule: "lookup_host",
            });
        }
        if t.kind == TokKind::Ident && t.text == "to_socket_addrs" && prev_text != "fn" {
            out.push(Finding {
                line: t.line,
                rule: "to_socket_addrs",
            });
        }

        // 8. Subprocess transports: `ChildTransport`, `Command::new`
        if t.kind == TokKind::Ident && t.text == "ChildTransport" {
            out.push(Finding {
                line: t.line,
                rule: "ChildTransport",
            });
        }
        if t.kind == TokKind::Ident && t.text == "Command" && next1 == "::" && next2 == "new" {
            out.push(Finding {
                line: t.line,
                rule: "Command::new",
            });
        }

        // 9. Alternate HTTP/WS/S3 crates
        if t.kind == TokKind::Ident
            && matches!(t.text.as_str(), "tokio_tungstenite" | "ureq" | "surf")
            && (next1 == "::" || prev_text == "use" || prev_text == "crate")
        {
            out.push(Finding {
                line: t.line,
                rule: "alternate_http_ws_crate",
            });
        }
        if t.kind == TokKind::Ident
            && ((t.text == "object_store" && next1 == "::") || t.text == "AmazonS3Builder")
        {
            out.push(Finding {
                line: t.line,
                rule: "object_store_s3",
            });
        }

        // 10. Optional R5-6 + R6-2(b) + R7-2 bare `tokio::spawn` / `tokio::task::spawn` /
        //     `use tokio::spawn` / `use tokio::task::spawn` check across ALL of `src/`
        if check_bare_spawn && t.kind == TokKind::Ident {
            if t.text == "tokio" && next1 == "::" && next2 == "spawn" && next3 == "(" {
                out.push(Finding {
                    line: t.line,
                    rule: "bare tokio::spawn",
                });
            }
            let next4 = tokens.get(i + 4).map(|x| x.text.as_str()).unwrap_or("");
            let next5 = tokens.get(i + 5).map(|x| x.text.as_str()).unwrap_or("");
            if t.text == "tokio"
                && next1 == "::"
                && next2 == "task"
                && next3 == "::"
                && next4 == "spawn"
                && next5 == "("
            {
                out.push(Finding {
                    line: t.line,
                    rule: "bare tokio::task::spawn",
                });
            }
            if t.text == "use" {
                let mut end = i + 1;
                while end < n && tokens[end].text != ";" {
                    end += 1;
                }
                let slice = &tokens[i + 1..end];
                let starts_tokio = slice.first().is_some_and(|x| x.text == "tokio")
                    || (slice.first().is_some_and(|x| x.text == "::")
                        && slice.get(1).is_some_and(|x| x.text == "tokio"));
                if starts_tokio
                    && slice
                        .iter()
                        .any(|x| x.kind == TokKind::Ident && x.text == "spawn")
                {
                    out.push(Finding {
                        line: t.line,
                        rule: "use tokio::spawn",
                    });
                }
            }
        }

        // 11. R7-2: `include!(...)` and `#[path = "..."]` bypasses (files outside scanned src/)
        if t.kind == TokKind::Ident && t.text == "include" && next1 == "!" {
            out.push(Finding {
                line: t.line,
                rule: "include!",
            });
        }
        if t.text == "#" && next1 == "[" && next2 == "path" && next3 == "=" {
            out.push(Finding {
                line: t.line,
                rule: "#[path = ...]",
            });
        }

        // 12. R7-2: `macro_rules!` bodies mentioning watched network primitives & macro
        //     invocations passing watched network crate/type tokens (e.g. `mk!(reqwest, Client)`)
        if t.kind == TokKind::Ident && t.text == "macro_rules" && next1 == "!" {
            // Find the opening delimiter `{`/`(`/ `[` of the macro_rules! definition.
            let mut k = i + 2;
            if k < n && tokens[k].kind == TokKind::Ident {
                k += 1;
            }
            if k < n && matches!(tokens[k].text.as_str(), "{" | "(" | "[") {
                let open = tokens[k].text.as_str();
                let close = match open {
                    "{" => "}",
                    "(" => ")",
                    _ => "]",
                };
                let mut depth = 0usize;
                let mut m = k;
                let mut flagged = false;
                while m < n {
                    if tokens[m].text == open {
                        depth += 1;
                    } else if tokens[m].text == close {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            break;
                        }
                    } else if !flagged
                        && tokens[m].kind == TokKind::Ident
                        && matches!(
                            tokens[m].text.as_str(),
                            "reqwest"
                                | "hyper"
                                | "hyper_util"
                                | "TcpStream"
                                | "TcpSocket"
                                | "UdpSocket"
                                | "UnixStream"
                                | "socket2"
                                | "libc"
                                | "to_socket_addrs"
                                | "lookup_host"
                                | "connect_timeout"
                                | "Command"
                                | "ClientBuilder"
                        )
                    {
                        flagged = true;
                        out.push(Finding {
                            line: tokens[m].line,
                            rule: "macro_rules! network primitive",
                        });
                    }
                    m += 1;
                }
            }
        } else if t.kind == TokKind::Ident
            && next1 == "!"
            && matches!(next2, "(" | "{" | "[")
            && !matches!(
                t.text.as_str(),
                "macro_rules"
                    | "format"
                    | "format_args"
                    | "println"
                    | "print"
                    | "eprintln"
                    | "eprint"
                    | "panic"
                    | "unreachable"
                    | "unimplemented"
                    | "todo"
                    | "assert"
                    | "assert_eq"
                    | "assert_ne"
                    | "debug_assert"
                    | "debug_assert_eq"
                    | "debug_assert_ne"
                    | "write"
                    | "writeln"
                    | "cfg"
                    | "stringify"
                    | "concat"
                    | "env"
                    | "option_env"
                    | "include_str"
                    | "include_bytes"
                    | "vec"
                    | "matches"
                    | "json"
                    | "select"
                    | "pin"
                    | "bail"
                    | "anyhow"
                    | "error"
                    | "warn"
                    | "info"
                    | "debug"
                    | "trace"
                    | "compile_error"
                    | "thread_local"
            )
        {
            let open = next2;
            let close = match open {
                "{" => "}",
                "(" => ")",
                _ => "]",
            };
            let mut depth = 0usize;
            let mut m = i + 2;
            let mut flagged = false;
            while m < n {
                if tokens[m].text == open {
                    depth += 1;
                } else if tokens[m].text == close {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        break;
                    }
                } else if !flagged
                    && tokens[m].kind == TokKind::Ident
                    && matches!(
                        tokens[m].text.as_str(),
                        "reqwest"
                            | "hyper"
                            | "hyper_util"
                            | "socket2"
                            | "libc"
                            | "TcpStream"
                            | "TcpSocket"
                            | "UdpSocket"
                            | "UnixStream"
                    )
                {
                    flagged = true;
                    out.push(Finding {
                        line: tokens[m].line,
                        rule: "macro-assembled network primitive",
                    });
                }
                m += 1;
            }
        }
    }

    out
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

/// Per-file auditable allowlist for workspace-wide network/transport primitives (R5-3 + R6-3).
/// Every entry states the exact allowed rules AND the verified security rationale.
fn workspace_allowlist() -> BTreeMap<&'static str, (&'static [&'static str], &'static str)> {
    BTreeMap::from([
        // Primary chokepoint in noevia-server
        (
            "bins/noevia-server/src/egress.rs",
            (
                &[
                    "reqwest::Client",
                    "reqwest::ClientBuilder",
                    "ClientBuilder",
                    "hyper/h2 client",
                    "TcpStream::connect",
                    "lookup_host",
                    "model_stream::client",
                    "this_network_client",
                ][..],
                "Primary structural outbound egress chokepoint for noevia-server",
            ),
        ),
        // Audited & gated callers in noevia-server
        (
            "bins/noevia-server/src/cli_provider_routes.rs",
            (
                &["UnixStream::connect"][..],
                "Local cli-runner Unix socket; gated by diary_egress_tainted on Turn/Login/Input/Refresh/internal_turn (R5-2)",
            ),
        ),
        (
            "bins/noevia-server/src/storage_browse_routes.rs",
            (
                &["ChildTransport"][..],
                "Connected storage browse; gated pre-spawn by url_allowed_for_source + ChildTransport::with_external_egress(!tainted) (R5-1/R6-1)",
            ),
        ),
        (
            "bins/noevia-server/src/project_storage_io.rs",
            (
                &["ChildTransport"][..],
                "Connected project storage; re-checks url_allowed_for_source + ChildTransport::with_external_egress(!tainted) per operation (R5-1/R6-1/R6-5)",
            ),
        ),
        (
            "bins/noevia-server/src/source_storage_io.rs",
            (
                &["ChildTransport"][..],
                "Connected source/tool storage; re-checks url_allowed_for_source + ChildTransport::with_external_egress(!tainted) per attempt/chunk (R5-1/R6-1/R6-5)",
            ),
        ),
        (
            "bins/noevia-server/src/agents_tick.rs",
            (
                &["Command::new", "UnixStream::connect"][..],
                "Local system process probe + authenticated Unix domain socket to sealed tick executor sidecar (no TCP/UDP/DNS/external egress)",
            ),
        ),
        (
            "bins/noevia-server/src/code_worktree_helper.rs",
            (
                &["UnixStream::connect"][..],
                "Operator-configured absolute path of the code worktree helper's Unix socket on this host; sends only a fixed op, run id, path/scope and the helper token (no TCP/UDP/DNS/external egress)",
            ),
        ),
        (
            "bins/noevia-server/src/novie_tab/door.rs",
            (
                &["Command::new"][..],
                "The one account's chat with Novie: `ssh` with fixed arguments to one configured private address (no name, no DNS), a pinned host key, no command, no forwarding (novie_tab/tests.rs); her side's Diary guard checks every request where it leaves her machine. The same `ssh` with a key, a user and a pinned host key of its own takes his voice to the listening service on his own machine (novie_tab/hear.rs): one private address, no name, no redirect, plain samples in and words for his box back",
            ),
        ),
        (
            "bins/noevia-server/src/hermes_diary_bridge.rs",
            (
                &["UdpSocket"][..],
                "Startup-only bind-address probe: a UDP socket is connect()ed to the default gateway to read its own local address; nothing is ever sent on it, so no packet and no data leave",
            ),
        ),
        // web-tools-mcp: a separate, default-off process that exists to reach the web. noevia-server
        // reaches it only as an MCP server through egress.rs, whose strict pre-DNS rule refuses its
        // host name to a Diary-tainted turn (asserted in egress.rs's classification test).
        (
            "bins/web-tools-mcp/src/fetcher.rs",
            (
                &["TcpStream::connect", "hyper/h2 client"][..],
                "web_read: GET without a body to the one public address ssrf.rs resolved and pinned; every redirect hop is checked and pinned again, and secret-bearing URLs are refused",
            ),
        ),
        (
            "bins/web-tools-mcp/src/ssrf.rs",
            (
                &["lookup_host"][..],
                "The single DNS lookup behind that pin: syntax, host and port rules run first, and every answer must be public",
            ),
        ),
        (
            "bins/web-tools-mcp/src/searxng.rs",
            (
                &["TcpStream::connect", "hyper/h2 client"][..],
                "web_search: POST of the scrubbed query to the operator-configured internal SearXNG (plain http only), whose own way out is the domain-allowlisted search-egress proxy",
            ),
        ),
        (
            "bins/web-tools-mcp/src/renderer.rs",
            (
                &["UnixStream::connect", "hyper/h2 client"][..],
                "Fixed-path Unix socket to the network-isolated page renderer; sends already fetched HTML",
            ),
        ),
        (
            "bins/web-tools-mcp/src/main.rs",
            (
                &["TcpStream::connect", "TcpStream::connect_timeout"][..],
                "--healthcheck only: GET /healthz on the process's own listen address",
            ),
        ),
        // Path-dependency binaries of noevia-server (R6-3)
        (
            "bins/noevia-browser-sidecar/src/lib.rs",
            (
                &["TcpStream::connect", "lookup_host", "Command::new"][..],
                "Headless browser sidecar spawned only when NOEVIA_RUST_BROWSER=1; gated upfront by research_routes diary_egress_tainted",
            ),
        ),
        (
            "bins/cli-runner/src/main.rs",
            (
                &["Command::new", "UnixStream::connect"][..],
                "Standalone cli-runner daemon behind local Unix socket; all callers gated by cli_provider_routes diary_egress_tainted (R5-2)",
            ),
        ),
        (
            "bins/cli-runner/src/turn.rs",
            (
                &["Command::new"][..],
                "Standalone cli-runner turn child; gated by cli_provider_routes::serve and internal_turn (R5-2)",
            ),
        ),
        (
            "bins/cli-runner/src/login.rs",
            (
                &["Command::new"][..],
                "Standalone cli-runner login child; gated by cli_provider_routes::serve Login/Input/Refresh (R5-2)",
            ),
        ),
        (
            "bins/cli-runner/src/probe.rs",
            (
                &["Command::new"][..],
                "Standalone cli-runner local CLI version probe; gated by cli_provider_routes (R5-2)",
            ),
        ),
        (
            "bins/noevia-inference-gate/src/main.rs",
            (
                &["reqwest::Client", "TcpStream::connect"][..],
                "Local inference gate daemon forwarding only to operator-configured local inference engines",
            ),
        ),
        (
            "bins/noevia-inference-gate/src/engine.rs",
            (
                &["reqwest::Client"][..],
                "Local inference gate engine client (local inference engines only)",
            ),
        ),
        (
            "bins/sandbox-model-proxy/src/main.rs",
            (
                &["reqwest::Client", "TcpStream::connect"][..],
                "Code-sandbox model proxy forwarding only to local gateway; gated by code_routes diary_egress_tainted",
            ),
        ),
        (
            "bins/noevia-server/src/novie_hand.rs",
            (
                &["alternate_http_ws_crate"][..],
                "Taking over Novie's computer: reads and writes messages on the page's already open WebSocket and opens no connection; the one to her computer goes through egress::tcp_connect_checked (novie_screen::Settings::reach). While the Diary lock is on the route is refused, and the lock is asked before every message sent (tests/suite_2/novie_screen.rs)",
            ),
        ),
        // Audited workspace crates (guarded or strictly local-only)
        (
            "crates/screen-view/src/relay.rs",
            (
                &["alternate_http_ws_crate"][..],
                "Watching Novie's screen: only constants go to the other computer. The crate frames the server's end of the page's WebSocket and opens no connection; novie_screen.rs connects through egress::tcp_connect_checked, and no byte from the browser gets there (tests/suite_2/novie_screen.rs)",
            ),
        ),
        (
            "crates/server-storage-reads/src/transport.rs",
            (
                &["ChildTransport", "Command::new"][..],
                "Spawns fixed --storage-request-child with explicit --allow-external CLI arg surviving env_clear() (R5-1/R6-1)",
            ),
        ),
        (
            "bins/noevia-server/src/routes.rs",
            (
                &["include!"][..],
                "Includes build.rs-generated route dispatch table from OUT_DIR (routes_gen.rs)",
            ),
        ),
        (
            "crates/llamacpp-autoconfig/src/evaluator.rs",
            (
                &["include!"][..],
                "Includes sibling src/evaluator_program.rs (scanned in-tree)",
            ),
        ),
        (
            "crates/server-features/src/lib.rs",
            (
                &["include!"][..],
                "Includes sibling src/catalog_generated.rs (scanned in-tree)",
            ),
        ),
        (
            "crates/server-storage-reads/src/child_http.rs",
            (
                &["TcpStream::connect", "to_socket_addrs", "#[path = ...]"][..],
                "Storage child DNS+TCP connect + sibling #[path = response_codecs.rs]; enforces fail-closed local-only pre/post-DNS check unless --allow-external CLI arg is passed (R5-1/R6-1)",
            ),
        ),
        (
            "crates/server-storage-reads/src/bin/private-dns-fixture.rs",
            (
                &["#[path = ...]"][..],
                "Offline DNS test fixture binary (not linked into noevia-server)",
            ),
        ),
        (
            "crates/server-storage-reads/src/bin/private-tls-fixture.rs",
            (
                &["#[path = ...]"][..],
                "Offline TLS test fixture binary (not linked into noevia-server)",
            ),
        ),
        (
            "crates/server-storage-reads/src/bin/private-child-proof.rs",
            (
                &["Command::new"][..],
                "Offline storage-reads proof binary (not linked into noevia-server)",
            ),
        ),
        (
            "crates/server-storage-reads/src/bin/private-oracle-probe.rs",
            (
                &["Command::new"][..],
                "Offline storage-reads oracle probe binary (not linked into noevia-server)",
            ),
        ),
        (
            "crates/embedding-worker/src/http.rs",
            (
                &["use reqwest::{<forbidden client item>}", "lookup_host"][..],
                "Guarded by EgressGuard callback wired to egress::url_allowed_for_source + private-IP resolver",
            ),
        ),
        (
            "crates/local-search/src/client.rs",
            (
                &["reqwest::Client", "lookup_host"][..],
                "Guarded by .no_proxy() + order-independent EgressGuard via local_search::shared_provider + internal_op taint refusal (R5-2/R6-5)",
            ),
        ),
        (
            "crates/local-search/src/rerank.rs",
            (
                &["reqwest::Client"][..],
                "Receives guarded &reqwest::Client from local-search/client.rs after check_egress (R5-2)",
            ),
        ),
        (
            "crates/model-stream/src/lib.rs",
            (
                &["reqwest::Client", "this_network_client"][..],
                "Low-level streaming helper; noevia-server calls only via egress::Client::model_stream_run",
            ),
        ),
        (
            "crates/model-stream/src/net.rs",
            (
                &["reqwest::Client", "lookup_host", "this_network_client"][..],
                "Local-network-only helper; noevia-server uses egress::Client::this_network",
            ),
        ),
        (
            "crates/server-diary/src/client.rs",
            (
                &["reqwest::Client"][..],
                "Local Diary sidecar client (DIARY_BASE_URL local-only)",
            ),
        ),
        (
            "crates/diary-answer/src/model.rs",
            (
                &["reqwest::Client"][..],
                "Standalone Diary answer service calling local inference engine only",
            ),
        ),
        (
            "crates/server-dav-adapter/src/diary_io.rs",
            (
                &["use reqwest::{<forbidden client item>}"][..],
                "Dedicated isolated Diary WebDAV adapter (not called on untrusted tenant egress)",
            ),
        ),
        (
            "crates/server-stats/src/engine.rs",
            (
                &["reqwest::Client"][..],
                "Local inference engine /metrics stats scraper (loopback/local only)",
            ),
        ),
        (
            "crates/engine-admission/src/lib.rs",
            (
                &["reqwest::Client"][..],
                "Local inference engine admission gate (local engines only)",
            ),
        ),
        (
            "crates/engine-admission/src/machine_health.rs",
            (
                &["reqwest::Client", "this_network_client"][..],
                "Local LAN inference machine health prober (this_network_client only)",
            ),
        ),
        (
            "crates/harness-client/src/lib.rs",
            (
                &["reqwest::Client"][..],
                "Local test/eval harness client (not wired into tenant egress routes)",
            ),
        ),
        (
            "crates/model-router/src/backend.rs",
            (
                &["reqwest::Client", "Command::new"][..],
                "Standalone local model router daemon (local engines only)",
            ),
        ),
        (
            "crates/model-router/src/router.rs",
            (
                &["reqwest::Client"][..],
                "Standalone local model router daemon (local engines only)",
            ),
        ),
        (
            "crates/autorouter/src/gate_adapter.rs",
            (
                &[
                    "TcpStream::connect",
                    "TcpStream::connect_timeout",
                    "to_socket_addrs",
                ][..],
                "Local inference gate TCP probe",
            ),
        ),
        (
            "crates/backend-runtime/src/transport.rs",
            (
                &[
                    "reqwest::Client",
                    "use reqwest::<forbidden client item>",
                ][..],
                "Linux production builds route through noevia_server::egress::Client; non-Linux not(test) is compile_error!-gated out and reqwest::Client is #[cfg(all(not(target_os = \"linux\"), test))] only (R7-3)",
            ),
        ),
        (
            "crates/borrowed-intelligence/src/boundary.rs",
            (
                &["TcpStream::connect", "TcpStream::connect_timeout"][..],
                "Loopback-enforced (`addr.ip().is_loopback()`) boundary probe",
            ),
        ),
        (
            "crates/browser-cdp/src/http.rs",
            (
                &[
                    "TcpStream::connect",
                    "TcpStream::connect_timeout",
                    "to_socket_addrs",
                ][..],
                "Loopback CDP transport; gated upfront by research_routes diary_egress_tainted",
            ),
        ),
        (
            "crates/browser-cdp/src/lib.rs",
            (
                &["TcpStream::connect", "TcpStream::connect_timeout"][..],
                "Loopback CDP transport; gated upfront by research_routes diary_egress_tainted",
            ),
        ),
        (
            "crates/code-acp/src/lib.rs",
            (
                &[
                    "TcpStream::connect",
                    "TcpStream::connect_timeout",
                    "to_socket_addrs",
                    "Command::new",
                ][..],
                "Code sandbox ACP helper; gated upfront by code_routes & code_egress diary_egress_tainted",
            ),
        ),
        (
            "crates/code-verify/src/net.rs",
            (
                &[
                    "TcpStream::connect",
                    "TcpStream::connect_timeout",
                    "to_socket_addrs",
                ][..],
                "Code verify sandbox loopback probe; gated upfront by code_routes diary_egress_tainted",
            ),
        ),
        (
            "crates/diary-retrieval/src/embedding/address.rs",
            (
                &["to_socket_addrs"][..],
                "Isolated diary-retrieval embedding host resolver (separate service, not wired into noevia-server egress)",
            ),
        ),
        (
            "crates/egress-issuer/src/transport.rs",
            (
                &["TcpStream::connect"][..],
                "Code egress issuer local control transport; gated by code_egress diary_egress_tainted",
            ),
        ),
        (
            "crates/hermes-gateway/src/serve.rs",
            (
                &["hyper/h2 client", "TcpSocket"][..],
                "Standalone hermes-gateway proxy binary (loopback local gateway)",
            ),
        ),
        (
            "crates/urlopen-probe/src/lib.rs",
            (
                &[
                    "TcpStream::connect",
                    "TcpStream::connect_timeout",
                    "to_socket_addrs",
                ][..],
                "Local health-probe crate for docling-service / noevia-laya (not linked into noevia-server)",
            ),
        ),
        // Path-dependency binaries scanned under R6-3 (separate processes, gated upfront by noevia-server)
        (
            "bins/cli-runner/src/sidecar.rs",
            (
                &["Command::new", "UnixStream::connect"][..],
                "Standalone cli-runner daemon spawning per-uid local sidecar over peercred-verified Unix socket; gated upfront by cli_provider_routes",
            ),
        ),
        (
            "bins/cli-runner/src/spawn.rs",
            (
                &["Command::new"][..],
                "Standalone cli-runner exec helper; gated upfront by cli_provider_routes",
            ),
        ),
        (
            "bins/noevia-inference-gate/src/lib.rs",
            (
                &["hyper/h2 client"][..],
                "Standalone local inference scheduler gate talking only to local llama-server backends",
            ),
        ),
        (
            "bins/sandbox-model-proxy/src/lib.rs",
            (
                &["TcpStream::connect", "hyper/h2 client", "lookup_host"][..],
                "Standalone loopback sandbox-model-proxy forwarding only to operator-configured local inference upstream",
            ),
        ),
        // Local non-network subprocess helpers in workspace crates
        (
            "crates/autoengine-link/src/lib.rs",
            (
                &["Command::new"][..],
                "Local autoengine binary helper (non-network)",
            ),
        ),
        (
            "crates/code-workspace/src/git.rs",
            (
                &["Command::new"][..],
                "Local git CLI wrapper on sandbox workspace",
            ),
        ),
        (
            "crates/docling-service/src/lib.rs",
            (
                &["Command::new"][..],
                "Local docling PDF parser subprocess",
            ),
        ),
        (
            "crates/embedding-migration/src/state.rs",
            (
                &["Command::new"][..],
                "Local embedding migration helper",
            ),
        ),
        (
            "crates/release-assemble/src/source.rs",
            (
                &["Command::new"][..],
                "Offline release assembly CLI tool",
            ),
        ),
        (
            "crates/sandbox-vault/src/git.rs",
            (
                &["Command::new"][..],
                "Local sandbox-vault git CLI wrapper",
            ),
        ),
        (
            "crates/sandbox-vault/src/test_job.rs",
            (
                &["Command::new"][..],
                "Local sandbox-vault test runner",
            ),
        ),
        (
            "crates/sensitivity-service/src/worker.rs",
            (
                &["Command::new"][..],
                "Local sensitivity classifier worker subprocess (non-network)",
            ),
        ),
        (
            "crates/synthetic-pdfs/src/engines.rs",
            (
                &["Command::new"][..],
                "Offline synthetic PDF test generator",
            ),
        ),
        (
            "crates/server-specialists/src/tests.rs",
            (
                &["Command::new"][..],
                "Crate-internal test helper module",
            ),
        ),
    ])
}

/// Auditable allowlist of NON-request-handler files in `rs/bins/noevia-server/src/` permitted to
/// call bare `tokio::spawn(` (startup listeners, daemon loops, hyper connection drivers, and
/// separate `*_tests.rs` / `tests.rs` test modules). Request handlers MUST NEVER appear here (R6-2).
fn bare_spawn_daemon_allowlist() -> HashSet<&'static str> {
    HashSet::from([
        // Primary chokepoint helper itself
        "egress.rs",
        // Process startup / HTTP listener / hyper connection drivers (non-egress I/O pumps)
        "main.rs",
        "serve.rs",
        "health.rs",
        "legacy_proxy.rs",
        "workspace_proxy.rs",
        "node_presence.rs",
        "mcp_internal_server.rs",
        // Novie's door: the accept loop and one task a connection; every request in it has its own EgressContext.
        "novie_door.rs",
        "code_relay.rs",
        // Non-tenant background maintenance / local inference / admission / storage daemons
        "agents_tick.rs",
        "autoengine_tune.rs",
        "autotune_runner.rs",
        "chat_admission.rs",
        "chat_grants.rs",
        "cli_wipe_pending.rs",
        "dav.rs",
        "diary_backup.rs",
        "hermes_diary_bridge.rs",
        "inference_budget.rs",
        "load_model.rs",
        "model_decider.rs",
        "model_manager_scan.rs",
        "snapshot.rs",
        "sweep_host.rs",
        "model_maint/autotune_context.rs",
        "model_maint/budget_watch.rs",
        "model_maint/evidence_live.rs",
        "model_maint/evidence_recheck.rs",
        "model_maint/gate.rs",
        "model_maint/load_advisor.rs",
        "model_maint/load_refusal.rs",
        "model_maint/mod.rs",
        "model_maint/preset.rs",
        // Dedicated test-only modules compiled under #[cfg(test)] from their parent mod.rs
        "agents_runner/tests.rs",
        "chat_provider_tests.rs",
        "flows/tests.rs",
        "model_maint/budget_watch/tests.rs",
        "model_maint/load_refusal_tests.rs",
        "model_maint/machine_turns_tests.rs",
        "model_maint/native_latch_tests.rs",
    ])
}

#[test]
fn workspace_network_primitives_confined_to_egress_chokepoint_and_audited_allowlist() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let rs_root = manifest_dir.parent().and_then(Path::parent).unwrap();
    let allowlist = workspace_allowlist();

    let mut dirs = Vec::new();
    for base in [rs_root.join("bins"), rs_root.join("crates")] {
        if let Ok(entries) = fs::read_dir(base) {
            for entry in entries.flatten() {
                let src_dir = entry.path().join("src");
                if src_dir.is_dir() {
                    dirs.push(src_dir);
                }
            }
        }
    }

    let mut files = Vec::new();
    for d in &dirs {
        collect_rs_files(d, &mut files);
    }
    // Also scan every `build.rs` under `rs/` (R6-3).
    for base in [rs_root.join("bins"), rs_root.join("crates")] {
        if let Ok(entries) = fs::read_dir(base) {
            for entry in entries.flatten() {
                let build_rs = entry.path().join("build.rs");
                if build_rs.is_file() {
                    files.push(build_rs);
                }
            }
        }
    }
    files.sort();
    files.dedup();
    assert!(
        files.len() >= 110,
        "expected full workspace + path-dep + build.rs scan (>=110 files), found {}",
        files.len()
    );

    let mut violations = Vec::new();
    for path in files {
        let rel = path
            .strip_prefix(rs_root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let Ok(content) = fs::read_to_string(&path) else {
            continue;
        };
        // Standalone separate-process binaries under `rs/bins/` that are NOT linked into
        // `noevia-server` (each runs in its own container/process and is gated upfront by
        // `noevia-server` or operates strictly on local/isolated infrastructure, R7-2).
        // Any NEW binary added under `rs/bins/` is NOT in this list and will be scanned!
        const STANDALONE_BIN_PREFIXES: &[(&str, &str)] = &[
            ("bins/code-sandbox-supervisor/", "Standalone code-sandbox supervisor process; gated upfront by code_routes"),
            ("bins/code-verify-native/", "Standalone code-verify native runner; gated upfront by code_routes"),
            ("bins/egress-proxy/", "Standalone sandbox egress-proxy binary (policy-enforcing proxy container)"),
            ("bins/noevia-diary/", "Standalone isolated Diary reader service (loopback-only container; diary_routes::diary_ctx refuses storage-import and requires storage.kind == Local whenever tainted, R9-1)"),
            ("bins/noevia-model-manager/", "Standalone model-manager admin service (separate container; denied upfront by top-level lib.rs::handle_request deny-by-default gate + model_manager_routes/model_pull_post taint checks whenever tainted, R8-1/R9)"),
            ("bins/noevia-ocr/", "Standalone local OCR worker binary (loopback-only service)"),
            ("bins/sandbox-keeper/", "Standalone sandbox lifecycle keeper daemon"),
            ("bins/web-supervisor/", "Standalone web process supervisor launcher"),
        ];
        if STANDALONE_BIN_PREFIXES
            .iter()
            .any(|(prefix, _reason)| rel.starts_with(prefix))
        {
            continue;
        }
        let findings = scan_source(&content, false);
        let allowed_rules = allowlist.get(rel.as_str()).map(|(r, _)| *r).unwrap_or(&[]);
        for f in findings {
            if !allowed_rules.contains(&f.rule) {
                violations.push(format!("{rel}:{}: forbidden `{}`", f.line, f.rule));
            }
        }
    }

    assert!(
        violations.is_empty(),
        "WORKSPACE EGRESS CHOKEPOINT VIOLATION (R5-3/R6-3) — route outbound HTTP/DNS/socket/subprocess \
         primitives through `egress.rs` or add a reviewed, justified allowlist entry:\n{}",
        violations.join("\n")
    );
}

/// `lookup_own_name` doesn't ask the Diary lock, so only the two starts that look up the server's own name may use it.
#[test]
fn only_the_servers_own_names_are_looked_up_past_the_diary_lock() {
    let src_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    collect_rs_files(&src_dir, &mut files);
    let mut users: Vec<(String, usize)> = files
        .iter()
        .map(|p| {
            let source = fs::read_to_string(p).unwrap();
            let uses = tokenize_rust(&source)
                .iter()
                .filter(|t| t.text == "lookup_own_name")
                .count();
            (
                p.strip_prefix(&src_dir)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
                uses,
            )
        })
        .filter(|(_, uses)| *uses > 0)
        .collect();
    users.sort();
    let want = ["code_net.rs", "code_relay.rs", "egress.rs"].map(|f| (f.to_string(), 1));
    assert_eq!(users, want);
}

#[test]
fn request_handlers_use_egress_spawn_in_context_not_bare_tokio_spawn() {
    let src_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let daemon_allowlist = bare_spawn_daemon_allowlist();
    let mut files = Vec::new();
    collect_rs_files(&src_dir, &mut files);
    files.sort();
    assert!(
        files.len() >= 80,
        "expected full noevia-server/src scan (>=80 files), found {}",
        files.len()
    );

    let mut violations = Vec::new();
    for path in files {
        let rel = path
            .strip_prefix(&src_dir)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        if daemon_allowlist.contains(rel.as_str()) {
            continue;
        }
        let content = fs::read_to_string(&path).unwrap();
        for f in scan_source(&content, true) {
            if matches!(
                f.rule,
                "bare tokio::spawn" | "bare tokio::task::spawn" | "use tokio::spawn"
            ) {
                violations.push(format!(
                    "bins/noevia-server/src/{rel}:{}: {} drops EGRESS_CTX; use `crate::egress::spawn_in_context` or `spawn_for_tenant`",
                    f.line, f.rule
                ));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "R5-6/R6-2 EGRESS CONTEXT PROPAGATION VIOLATION:\n{}",
        violations.join("\n")
    );
}

#[test]
fn negative_tests_prove_tokenizer_and_rules_catch_all_r5_3_r5_6_and_r6_3_bypass_patterns() {
    // 1. Raw-string comment trap
    let raw_str_trap = r##"
fn sneaky() {
    let _s = r#" "/* "#;
    let _c = reqwest::Client::new();
}
"##;
    assert!(
        scan_source(raw_str_trap, false)
            .iter()
            .any(|f| f.rule == "reqwest::Client"),
        "raw-string comment trap MUST be caught"
    );

    // 2. Char & byte literal quote traps
    for trap in [
        "fn s() { let _q = '\"'; let _c = reqwest::Client::new(); }",
        "fn s() { let _q = b'\"'; let _c = reqwest::Client::new(); }",
    ] {
        assert!(
            scan_source(trap, false)
                .iter()
                .any(|f| f.rule == "reqwest::Client"),
            "char/byte quote trap MUST be caught: {trap}"
        );
    }

    // 3. R6-3: #[cfg(any(test, unix))] MUST NOT be skipped!
    let cfg_any_bypass = r#"
#[cfg(any(test, unix))]
fn sneaky_cfg_any() {
    let _c = reqwest::Client::new();
}
"#;
    assert!(
        scan_source(cfg_any_bypass, false)
            .iter()
            .any(|f| f.rule == "reqwest::Client"),
        "#[cfg(any(test, unix))] MUST be scanned and caught (R6-3)"
    );

    // 4. R6-3: `extern crate reqwest as r;` MUST be caught!
    let extern_crate_bypass = "extern crate reqwest as r;\nfn f() { let _ = r::Client::new(); }";
    assert!(
        scan_source(extern_crate_bypass, false)
            .iter()
            .any(|f| f.rule == "extern crate <network crate>"),
        "extern crate reqwest as r MUST be caught (R6-3)"
    );

    // 5. Import aliases: `use reqwest as r;`, `use reqwest::{Client};`, renamed TcpStream & Command!
    for alias_case in [
        "use reqwest as r;\nfn f() { let _ = r::Client::new(); }",
        "use reqwest::{Client};\nfn f() { let _ = Client::new(); }",
        "use reqwest::Client;\nfn f() { let _ = Client::new(); }",
        "use reqwest::*;\nfn f() {}",
        "use reqwest::{self, StatusCode};\nfn f() {}",
        "use tokio::net::TcpStream as T;\nasync fn f() { let _ = T::connect(\"1.1.1.1:80\").await; }",
        "use std::process::Command as C;\nfn f() { let _ = C::new(\"curl\"); }",
    ] {
        assert!(
            !scan_source(alias_case, false).is_empty(),
            "import alias bypass MUST be caught: {alias_case}"
        );
    }

    // Allowed non-client reqwest type imports must pass cleanly.
    let allowed_import =
        "use reqwest::{Method, StatusCode, Response, Error, Url, header};\nfn f() {}";
    assert!(
        scan_source(allowed_import, false).is_empty(),
        "non-client reqwest type imports must be allowed: {:?}",
        scan_source(allowed_import, false)
    );

    // 6. R5-3 + R6-3 primitives: reqwest::get, TcpStream::connect/connect_timeout, TcpSocket,
    //    UdpSocket, UnixStream, lookup_host, to_socket_addrs, socket2, libc::connect, h2::client,
    //    ChildTransport, Command::new, ureq, surf, tokio_tungstenite, AmazonS3Builder
    for (snippet, expected_rule) in [
        (
            r#"async fn f() { let _ = reqwest::get("https://a.example").await; }"#,
            "reqwest::get",
        ),
        (
            r#"async fn f() { let _ = tokio::net::TcpStream::connect("1.1.1.1:80").await; }"#,
            "TcpStream::connect",
        ),
        (
            r#"fn f(a: SocketAddr, d: Duration) { let _ = std::net::TcpStream::connect_timeout(&a, d); }"#,
            "TcpStream::connect",
        ),
        (
            r#"fn f() { let _ = tokio::net::TcpSocket::new_v4(); }"#,
            "TcpSocket",
        ),
        (
            r#"fn f() { let _ = std::net::UdpSocket::bind("0.0.0.0:0"); }"#,
            "UdpSocket",
        ),
        (
            r#"async fn f() { let _ = tokio::net::UnixStream::connect("/tmp/s").await; }"#,
            "UnixStream::connect",
        ),
        (
            r#"async fn f() { let _ = tokio::net::lookup_host(("evil.example", 80)).await; }"#,
            "lookup_host",
        ),
        (
            r#"fn f() { let _ = ("evil.example", 80).to_socket_addrs(); }"#,
            "to_socket_addrs",
        ),
        (
            r#"fn f() { let _ = socket2::Socket::new(d, t, p); }"#,
            "socket2",
        ),
        (
            r#"unsafe fn f() { let _ = libc::connect(fd, addr, len); }"#,
            "libc::connect",
        ),
        (
            r#"async fn f(io: T) { let _ = h2::client::handshake(io).await; }"#,
            "hyper/h2 client",
        ),
        (
            r#"fn f() { let _ = ChildTransport::new(p, &[], &c); }"#,
            "ChildTransport",
        ),
        (
            r#"fn f() { let _ = std::process::Command::new("curl"); }"#,
            "Command::new",
        ),
        (
            r#"fn f() { let _ = ureq::get("https://evil.example"); }"#,
            "alternate_http_ws_crate",
        ),
        (
            r#"fn f() { let _ = surf::get("https://evil.example"); }"#,
            "alternate_http_ws_crate",
        ),
        (
            r#"async fn f() { let _ = tokio_tungstenite::connect_async("wss://x").await; }"#,
            "alternate_http_ws_crate",
        ),
        (
            r#"fn f() { let _ = AmazonS3Builder::new(); }"#,
            "object_store_s3",
        ),
    ] {
        let hits = scan_source(snippet, false);
        assert!(
            hits.iter().any(|f| f.rule == expected_rule),
            "expected `{expected_rule}` for `{snippet}`, got {hits:?}"
        );
    }

    // 7. Production code placed AFTER an exact `#[cfg(test)] mod t {}` MUST still be caught!
    let after_cfg_test = r#"
#[cfg(test)]
mod t {
    fn ok_in_test() { let _ = reqwest::Client::new(); }
}
fn sneaked_after_test() {
    let _ = reqwest::Client::new();
}
"#;
    assert!(
        scan_source(after_cfg_test, false)
            .iter()
            .any(|f| f.rule == "reqwest::Client"),
        "production code after exact #[cfg(test)] mod MUST be caught"
    );

    // 8. Bare `tokio::spawn(` in non-allowlisted file MUST be caught; `egress::spawn_in_context` passes.
    assert!(
        scan_source("fn h() { tokio::spawn(async {}); }", true)
            .iter()
            .any(|f| f.rule == "bare tokio::spawn"),
        "bare tokio::spawn MUST be caught"
    );
    assert!(
        scan_source(
            "fn h() { crate::egress::spawn_in_context(async {}); }",
            true
        )
        .is_empty(),
        "egress::spawn_in_context must pass"
    );

    // 9. R7-2 bypass patterns: include!, #[path = ...], macro_rules! body & macro-assembled paths,
    //    `use hyper/hyper_util/libc as`, `tokio::task::spawn(`, and `use tokio::spawn`.
    for (snippet, expected_rule) in [
        (r#"include!("../raw_egress.inc");"#, "include!"),
        (r#"#[path = "../raw_egress.rs"] mod raw;"#, "#[path = ...]"),
        (
            r#"macro_rules! bad { () => { reqwest::Client::new() }; }"#,
            "macro_rules! network primitive",
        ),
        (
            r#"fn f() { mk!(reqwest, Client); }"#,
            "macro-assembled network primitive",
        ),
        (r#"use libc as l;"#, "renamed libc import"),
        (r#"use hyper as h;"#, "renamed hyper import"),
        (r#"use hyper_util as hu;"#, "renamed hyper_util import"),
        (
            r#"extern "C" { fn getaddrinfo(n: *const u8) -> i32; }"#,
            "extern ABI FFI",
        ),
        (
            r#"unsafe extern "C" { fn connect(fd: i32) -> i32; }"#,
            "extern ABI FFI",
        ),
        (
            r#"extern { fn connect(fd: i32) -> i32; }"#,
            "extern ABI FFI",
        ),
        (
            r#"unsafe fn f() { let _ = libc::socket(2, 1, 0); }"#,
            "libc network/exec FFI",
        ),
        (
            r#"unsafe fn f() { let _ = libc::getaddrinfo(a, b, c, d); }"#,
            "libc network/exec FFI",
        ),
        (
            r#"unsafe fn f() { let _ = libc::sendto(fd, buf, len, 0, a, al); }"#,
            "libc network/exec FFI",
        ),
        (
            r#"unsafe fn f() { let _ = libc::system(cmd); }"#,
            "libc network/exec FFI",
        ),
    ] {
        let hits = scan_source(snippet, false);
        assert!(
            hits.iter().any(|f| f.rule == expected_rule),
            "R7-2 expected `{expected_rule}` for `{snippet}`, got {hits:?}"
        );
    }
    for (snippet, expected_rule) in [
        (
            "fn h() { tokio::task::spawn(async {}); }",
            "bare tokio::task::spawn",
        ),
        (
            "use tokio::spawn; fn h() { spawn(async {}); }",
            "use tokio::spawn",
        ),
        ("use tokio::task::{spawn, yield_now};", "use tokio::spawn"),
    ] {
        let hits = scan_source(snippet, true);
        assert!(
            hits.iter().any(|f| f.rule == expected_rule),
            "R7-2 expected `{expected_rule}` for `{snippet}`, got {hits:?}"
        );
    }
}
