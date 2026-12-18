//! Structural CI enforcement test: EVERY outbound HTTP, model-stream, hyper, and object-store
//! client in `rs/bins/noevia-server/src/` MUST go through `src/egress.rs`.
//!
//! Allowlist: `src/egress.rs` ONLY. Any new bypass anywhere else in `rs/bins/noevia-server/src/`
//! fails CI immediately.

#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use std::path::{Path, PathBuf};

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = std::fs::read_dir(dir).unwrap();
    for entry in entries {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

/// Strips `//` line comments and `/* ... */` block comments while preserving newlines so line
/// numbers stay exact for failure messages.
fn strip_comments_preserving_lines(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    let mut in_str = false;
    let mut block_depth: usize = 0;

    while i < bytes.len() {
        if block_depth > 0 {
            if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                block_depth += 1;
                out.push_str("  ");
                i += 2;
            } else if i + 1 < bytes.len() && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                block_depth -= 1;
                out.push_str("  ");
                i += 2;
            } else if bytes[i] == b'\n' {
                out.push('\n');
                i += 1;
            } else {
                out.push(' ');
                i += 1;
            }
            continue;
        }
        if in_str {
            let ch = src[i..].chars().next().unwrap();
            if ch == '\\' && i + 1 < bytes.len() {
                out.push(ch);
                let next = src[i + 1..].chars().next().unwrap();
                out.push(next);
                i += ch.len_utf8() + next.len_utf8();
                continue;
            }
            if ch == '"' {
                in_str = false;
            }
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            block_depth = 1;
            out.push_str("  ");
            i += 2;
            continue;
        }
        let ch = src[i..].chars().next().unwrap();
        if ch == '"' {
            in_str = true;
        }
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

#[test]
fn egress_chokepoint_enforced_across_noevia_server_src() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let src_dir = manifest_dir.join("src");
    let allowlisted = src_dir.join("egress.rs");
    assert!(
        allowlisted.is_file(),
        "expected egress chokepoint module at {}",
        allowlisted.display()
    );

    let mut files = Vec::new();
    collect_rs_files(&src_dir, &mut files);
    files.sort();
    assert!(files.len() > 20, "unexpectedly few source files scanned");

    let forbidden_needles = [
        (
            "reqwest::Client",
            "construct reqwest clients via crate::egress::Client",
        ),
        (
            "reqwest::ClientBuilder",
            "construct client builders via crate::egress::Client::builder()",
        ),
        (
            "hyper::client",
            "use crate::egress::http1_handshake instead of hyper::client directly",
        ),
        (
            "hyper_util::client",
            "use crate::egress instead of hyper_util::client directly",
        ),
        (
            "model_stream::client(",
            "use crate::egress::Client::model_default()",
        ),
        (
            "stream::client(",
            "use crate::egress::Client::model_default()",
        ),
        (
            "this_network_client(",
            "use crate::egress::Client::this_network()",
        ),
        (
            "object_store::",
            "route object-store transports through crate::egress",
        ),
        (
            "AmazonS3Builder",
            "route S3 object-store transports through crate::egress",
        ),
    ];

    let mut violations = Vec::new();
    for path in files {
        if path == allowlisted {
            continue;
        }
        let raw = std::fs::read_to_string(&path).unwrap();
        let stripped = strip_comments_preserving_lines(&raw);
        let rel = path.strip_prefix(manifest_dir).unwrap().display();
        for (idx, line) in stripped.lines().enumerate() {
            let lineno = idx + 1;
            for (needle, advice) in forbidden_needles {
                if line.contains(needle) {
                    violations.push(format!("{rel}:{lineno}: forbidden `{needle}` ({advice})"));
                }
            }
            // Also catch bare `ClientBuilder` unless qualified by `egress::ClientBuilder`.
            if line.contains("ClientBuilder") && !line.contains("egress::ClientBuilder") {
                violations.push(format!(
                    "{rel}:{lineno}: forbidden bare `ClientBuilder` (use crate::egress::ClientBuilder)"
                ));
            }
        }
    }

    assert!(
        violations.is_empty(),
        "Structural egress chokepoint violations found outside src/egress.rs:\n{}",
        violations.join("\n")
    );
}
