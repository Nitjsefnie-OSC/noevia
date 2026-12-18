//! Workspace-wide structural CI guard (R5-3 + R5-6):
//!
//! 1. Every outbound HTTP/WS/S3 client, DNS lookup, raw socket connect, and network child transport
//!    across `rs/bins/noevia-server/src/` AND `rs/crates/*/src/` MUST live in `egress.rs` or an
//!    explicitly audited, per-entry-justified allowlist entry.
//! 2. Request-handling modules in `rs/bins/noevia-server/src/` MUST NOT call bare `tokio::spawn(`
//!    (which drops task-local `EGRESS_CTX` and breaks per-tenant isolation); they MUST use
//!    `crate::egress::spawn_in_context` / `spawn_for_tenant` / `spawn_for_source`.
//! 3. Uses a proper Rust tokenizer (handling `//`, nested `/* ... */`, strings, byte strings,
//!    raw strings `r#"..."#`/`br#"..."#`, char/byte literals `'"'`/`b'"'`, lifetimes `'a`, and
//!    precise `#[cfg(test)]`-item skipping) so comment-stripper traps and import aliases cannot
//!    bypass detection.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use std::collections::BTreeMap;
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
/// numbers. Correctly handles nested `/* ... */` block comments, `//` line comments, raw strings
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
            // Raw identifier r#ident (only when plen == 1 and hashes == 1 and next is ident start)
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
                // Escaped char/byte literal: '\'', '\n', '\x7f', '\u{1234}'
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
                // Decode one UTF-8 scalar after opening quote and check for immediate closing quote.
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
            // Otherwise it is a lifetime ('a, 'static, '_): skip quote and let ident follow.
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

/// Removes ONLY items annotated with `#[cfg(test)]` (or `#[cfg(all(..., test, ...))]`) by skipping
/// their exact balanced `{ ... }` body or `;`-terminated statement. Production code appearing
/// AFTER an inline `#[cfg(test)] mod tests { ... }` block is STILL scanned.
fn strip_cfg_test_items(tokens: &[Tok]) -> Vec<Tok> {
    let mut out = Vec::with_capacity(tokens.len());
    let mut i = 0usize;
    let n = tokens.len();

    while i < n {
        // Detect `#[cfg(test)]`
        if tokens[i].text == "#"
            && i + 6 < n
            && tokens[i + 1].text == "["
            && tokens[i + 2].text == "cfg"
            && tokens[i + 3].text == "("
        {
            // Find matching `]` for this attribute.
            let mut j = i + 2;
            let mut bracket_depth = 1usize;
            let mut has_test = false;
            while j < n && bracket_depth > 0 {
                if tokens[j].text == "[" {
                    bracket_depth += 1;
                } else if tokens[j].text == "]" {
                    bracket_depth -= 1;
                } else if tokens[j].kind == TokKind::Ident && tokens[j].text == "test" {
                    // Exclude `not(test)`
                    let prev_not =
                        j >= 2 && tokens[j - 1].text == "(" && tokens[j - 2].text == "not";
                    if !prev_not {
                        has_test = true;
                    }
                }
                j += 1;
            }
            if has_test {
                // Skip any stacked attributes `#[...]` right after `#[cfg(test)]`.
                while j < n && tokens[j].text == "#" && j + 1 < n && tokens[j + 1].text == "[" {
                    j += 2;
                    let mut bd = 1usize;
                    while j < n && bd > 0 {
                        if tokens[j].text == "[" {
                            bd += 1;
                        } else if tokens[j].text == "]" {
                            bd -= 1;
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

/// Inspects a `use reqwest ... ;` statement starting at `start` (where `tokens[start]` is `"use"`).
/// Returns `Some(reason)` if the import brings in a client/request constructor or aliases `reqwest`.
fn check_use_reqwest(tokens: &[Tok], start: usize) -> Option<&'static str> {
    let n = tokens.len();
    let mut k = start + 1;
    if k < n && tokens[k].text == "::" {
        k += 1;
    }
    if k >= n || tokens[k].text != "reqwest" {
        return None;
    }
    // Collect tokens up to `;`.
    let mut end = k + 1;
    while end < n && tokens[end].text != ";" {
        end += 1;
    }
    let slice = &tokens[k + 1..end];
    if slice.is_empty() {
        return Some("use reqwest; (bare crate import)");
    }
    // `use reqwest as r;`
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
    // Single item: `use reqwest::Item;` or `use reqwest::Item::Sub;` or `use reqwest::*;`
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
    // Grouped import: `use reqwest::{A, B::C, ...};`
    // Walk top-level items inside `{ ... }` (depth 1).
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

#[derive(Debug, Clone, PartialEq, Eq)]
struct Finding {
    line: usize,
    rule: &'static str,
}

fn scan_source(src: &str, check_bare_spawn: bool) -> Vec<Finding> {
    let raw_tokens = tokenize_rust(src);
    let tokens = strip_cfg_test_items(&raw_tokens);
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

        // 1. `use reqwest ...;`
        if t.kind == TokKind::Ident && t.text == "use" {
            if let Some(rule) = check_use_reqwest(&tokens, i) {
                out.push(Finding { line: t.line, rule });
            }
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

        // 4. `hyper::client` / `hyper_util::client`
        if t.kind == TokKind::Ident
            && (t.text == "hyper" || t.text == "hyper_util")
            && next1 == "::"
            && next2 == "client"
        {
            out.push(Finding {
                line: t.line,
                rule: "hyper client",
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

        // 6. Raw sockets: `TcpStream::connect`, `UdpSocket`, `UnixStream::connect`
        if t.kind == TokKind::Ident && t.text == "TcpStream" && next1 == "::" && next2 == "connect"
        {
            out.push(Finding {
                line: t.line,
                rule: "TcpStream::connect",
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

        // 7. Raw DNS `lookup_host` not qualified by `egress::`
        if t.kind == TokKind::Ident && t.text == "lookup_host" && !prev_is_egress {
            // Skip method definitions `fn lookup_host` on traits if any; flag all calls/imports.
            if prev_text != "fn" {
                out.push(Finding {
                    line: t.line,
                    rule: "lookup_host",
                });
            }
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

        // 9. Alternate HTTP/WS/S3 crates (matched as exact crate/type path tokens!)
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

        // 10. Optional R5-6 bare `tokio::spawn(` check for request-handling files
        if check_bare_spawn
            && t.kind == TokKind::Ident
            && t.text == "tokio"
            && next1 == "::"
            && next2 == "spawn"
            && next3 == "("
        {
            out.push(Finding {
                line: t.line,
                rule: "bare tokio::spawn",
            });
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

/// Per-file auditable allowlist for workspace-wide network/transport primitives (R5-3).
/// Every entry MUST state the exact allowed rules AND the security justification why it cannot
/// bypass Diary egress taint.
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
                    "hyper client",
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
                "Connected storage browse; gated pre-spawn by url_allowed_for_source + ChildTransport::with_external_egress(!tainted) (R5-1)",
            ),
        ),
        (
            "bins/noevia-server/src/project_storage_io.rs",
            (
                &["ChildTransport"][..],
                "Connected project storage; gated pre-open by url_allowed_for_source + ChildTransport::with_external_egress(!tainted) (R5-1)",
            ),
        ),
        (
            "bins/noevia-server/src/source_storage_io.rs",
            (
                &["ChildTransport"][..],
                "Connected source/tool storage; gated pre-open by url_allowed_for_source + ChildTransport::with_external_egress(!tainted) (R5-1)",
            ),
        ),
        (
            "bins/noevia-server/src/agents_tick.rs",
            (
                &["Command::new"][..],
                "Local system process probe (non-network rhythm tick helper)",
            ),
        ),
        // Audited workspace crates (guarded or strictly local-only)
        (
            "crates/server-storage-reads/src/transport.rs",
            (
                &["ChildTransport", "Command::new"][..],
                "Spawns fixed --storage-request-child with fail-closed NOEVIA_STORAGE_CHILD_ALLOW_EXTERNAL (R5-1)",
            ),
        ),
        (
            "crates/server-storage-reads/src/child_http.rs",
            (
                &["TcpStream::connect"][..],
                "Storage child TCP connect; enforces fail-closed local-only pre/post-DNS check unless ALLOW_EXTERNAL_ENV=1 (R5-1)",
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
                "Guarded by .no_proxy() + EgressGuard callback + internal_op taint refusal (R5-2)",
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
            "crates/backend-runtime/src/mcp.rs",
            (
                &["use reqwest::{<forbidden client item>}"][..],
                "Standalone backend runtime crate (not linked into noevia-server request paths)",
            ),
        ),
        (
            "crates/backend-runtime/src/transport.rs",
            (
                &["use reqwest::{<forbidden client item>}"][..],
                "Standalone backend runtime crate (not linked into noevia-server request paths)",
            ),
        ),
        (
            "crates/autorouter/src/gate_adapter.rs",
            (
                &["TcpStream::connect"][..],
                "Local inference gate TCP probe",
            ),
        ),
        (
            "crates/borrowed-intelligence/src/boundary.rs",
            (
                &["TcpStream::connect"][..],
                "Local boundary probe",
            ),
        ),
        (
            "crates/browser-cdp/src/http.rs",
            (
                &["TcpStream::connect"][..],
                "Loopback CDP transport; gated upfront by research_routes diary_egress_tainted",
            ),
        ),
        (
            "crates/browser-cdp/src/lib.rs",
            (
                &["TcpStream::connect"][..],
                "Loopback CDP transport; gated upfront by research_routes diary_egress_tainted",
            ),
        ),
        (
            "crates/code-acp/src/lib.rs",
            (
                &["TcpStream::connect", "Command::new"][..],
                "Code sandbox ACP helper; gated upfront by code_routes & code_egress diary_egress_tainted",
            ),
        ),
        (
            "crates/code-verify/src/net.rs",
            (
                &["TcpStream::connect"][..],
                "Code verify sandbox loopback probe; gated upfront by code_routes diary_egress_tainted",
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
                &["hyper client"][..],
                "Standalone hermes-gateway proxy binary (separate local gateway)",
            ),
        ),
        (
            "crates/urlopen-probe/src/lib.rs",
            (
                &["TcpStream::connect"][..],
                "Standalone CLI probe crate (not linked into noevia-server)",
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

#[test]
fn workspace_network_primitives_confined_to_egress_chokepoint_and_audited_allowlist() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let rs_root = manifest_dir.parent().and_then(Path::parent).unwrap();
    let allowlist = workspace_allowlist();

    let mut dirs = vec![rs_root.join("bins/noevia-server/src")];
    if let Ok(entries) = fs::read_dir(rs_root.join("crates")) {
        for entry in entries.flatten() {
            let src_dir = entry.path().join("src");
            if src_dir.is_dir() {
                dirs.push(src_dir);
            }
        }
    }

    let mut files = Vec::new();
    for d in &dirs {
        collect_rs_files(d, &mut files);
    }
    files.sort();
    assert!(
        files.len() >= 100,
        "expected full workspace scan (>=100 files), found {}",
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
        "WORKSPACE EGRESS CHOKEPOINT VIOLATION (R5-3) — route outbound HTTP/DNS/socket/subprocess \
         primitives through `egress.rs` or add a reviewed, justified allowlist entry:\n{}",
        violations.join("\n")
    );
}

#[test]
fn request_handlers_use_egress_spawn_in_context_not_bare_tokio_spawn() {
    let src_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let guarded_request_files = [
        "chat_native.rs",
        "chat_detach.rs",
        "research_routes.rs",
        "specialists_routes.rs",
        "source_job_routes.rs",
        "gateway_chat.rs",
        "flows.rs",
        "flows_routes.rs",
        "chat_decision_native.rs",
        "feature_context_native.rs",
        "tool_runner.rs",
        "provider_routes.rs",
        "mcp_directory_routes.rs",
        "gdrive.rs",
        "project_config_routes.rs",
        "model_prefs_routes.rs",
        "secrets_rotate_routes.rs",
        "admin_user_routes.rs",
        "auto_roles_routes.rs",
        "model_writes_routes.rs",
        "slot_routes.rs",
        "model_state_routes.rs",
    ];
    let mut violations = Vec::new();
    for rel in guarded_request_files {
        let path = src_dir.join(rel);
        let content = fs::read_to_string(&path).unwrap();
        for f in scan_source(&content, true) {
            if f.rule == "bare tokio::spawn" {
                violations.push(format!(
                    "bins/noevia-server/src/{rel}:{}: bare `tokio::spawn(` drops EGRESS_CTX; use `crate::egress::spawn_in_context`",
                    f.line
                ));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "R5-6 EGRESS CONTEXT PROPAGATION VIOLATION:\n{}",
        violations.join("\n")
    );
}

#[test]
fn negative_tests_prove_tokenizer_and_rules_catch_all_r5_3_and_r5_6_bypass_patterns() {
    // 1. Raw-string comment trap (previously bypassed naive in_str toggle!)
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

    // 2. Char literal `'"'` quote trap
    let char_lit_trap = r#"
fn sneaky_char() {
    let _q = '"';
    let _c = reqwest::Client::new();
}
"#;
    assert!(
        scan_source(char_lit_trap, false)
            .iter()
            .any(|f| f.rule == "reqwest::Client"),
        "char literal quote trap MUST be caught"
    );

    // 3. Byte literal `b'"'` quote trap
    let byte_lit_trap = r#"
fn sneaky_byte() {
    let _q = b'"';
    let _c = reqwest::Client::new();
}
"#;
    assert!(
        scan_source(byte_lit_trap, false)
            .iter()
            .any(|f| f.rule == "reqwest::Client"),
        "byte literal quote trap MUST be caught"
    );

    // 4. Import aliases: `use reqwest as r;`, `use reqwest::{Client};`, `use reqwest::*;`
    for alias_case in [
        "use reqwest as r;\nfn f() { let _ = r::Client::new(); }",
        "use reqwest::{Client};\nfn f() { let _ = Client::new(); }",
        "use reqwest::Client;\nfn f() { let _ = Client::new(); }",
        "use reqwest::*;\nfn f() {}",
        "use reqwest::{self, StatusCode};\nfn f() {}",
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

    // 5. Direct `reqwest::get`, raw sockets, `lookup_host`, subprocess, and alt HTTP/WS/S3 crates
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

    // 6. Production code placed AFTER an inline `#[cfg(test)] mod t {}` MUST still be caught!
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
        "production code after inline #[cfg(test)] mod MUST be caught"
    );

    // 7. Bare `tokio::spawn(` in request handler MUST be caught; `egress::spawn_in_context` passes.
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
}
