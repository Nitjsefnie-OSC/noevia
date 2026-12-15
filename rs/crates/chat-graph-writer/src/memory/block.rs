use super::model::{kind_of, Item, Provenance, Source, Status};
use crate::scope::Target;
use sha2::{Digest, Sha256};

/// A short, stable tag of an account, for ids that must not collide across accounts.
pub(crate) fn owner_tag(owner: &str) -> String {
    let digest = Sha256::digest(owner.as_bytes());
    digest.iter().take(4).map(|b| format!("{b:02x}")).collect()
}

/// A stable id for a block that carries none: the first 16 hex digits of the SHA-256 of owner, scope kind,
/// source and text.
fn derived_id(owner: &str, scope: &Target, source: Source, text: &str) -> String {
    let mut h = Sha256::new();
    for part in [owner, scope.kind(), source.as_str(), text] {
        h.update(part.as_bytes());
        h.update([0u8]);
    }
    let digest = h.finalize();
    digest.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// Read one block of an existing page as an [`Item`]. `noevia-owned::` is the id; `subject::`, `at::`,
/// `expires::`, `status::`, `superseded-by::`, `deleted-at::` and `pinned::` are the properties of this layer
/// (unknown properties are ignored). `None` for a block with no text (and no tombstone).
pub fn parse_block(
    owner: &str,
    scope: &Target,
    source: Source,
    block: &str,
    default_at_ms: i64,
) -> Option<Item> {
    let mut text: Vec<&str> = Vec::new();
    let (mut id, mut subject, mut status) = (None, None, "active");
    let (mut at, mut expires, mut deleted_at) = (None, None, None);
    let (mut by, mut pinned) = (None, false);
    for (n, raw) in block.lines().enumerate() {
        let line = if n == 0 {
            raw.trim_start()
                .strip_prefix("- ")
                .unwrap_or(raw.trim_start())
        } else {
            raw.trim()
        };
        match crate::doc::property(line) {
            Some(("noevia-owned", v)) if !v.is_empty() => id = Some(v.to_owned()),
            Some(("subject", v)) if !v.is_empty() => subject = Some(v.to_ascii_lowercase()),
            Some(("at", v)) => at = v.parse::<i64>().ok(),
            Some(("expires", v)) => expires = v.parse::<i64>().ok(),
            Some(("status", v)) => status = v,
            Some(("superseded-by", v)) if !v.is_empty() => by = Some(v.to_owned()),
            Some(("deleted-at", v)) => deleted_at = v.parse::<i64>().ok(),
            Some(("pinned", v)) => pinned = v == "true",
            Some(_) => {}
            None => {
                if !line.is_empty() {
                    text.push(line);
                }
            }
        }
    }
    let text = text.join("\n");
    let st = match status {
        "deleted" => Status::Deleted {
            at_ms: deleted_at.unwrap_or(default_at_ms),
        },
        "superseded" => match by {
            Some(by) => Status::Superseded { by },
            // A superseded mark with no successor cannot be followed: keep the item deleted-safe, not live.
            None => Status::Superseded { by: String::new() },
        },
        _ => Status::Active,
    };
    let deleted = matches!(st, Status::Deleted { .. });
    if text.is_empty() && !deleted {
        return None;
    }
    let text = if deleted { String::new() } else { text };
    let id = id.unwrap_or_else(|| derived_id(owner, scope, source, &text));
    Some(Item {
        id,
        kind: kind_of(source),
        subject,
        text,
        prov: Provenance {
            source,
            at_ms: at.unwrap_or(default_at_ms),
            scope: scope.clone(),
            owner: owner.to_owned(),
        },
        expires_at_ms: expires,
        status: st,
        pinned,
        note: None,
    })
}

/// Write an item as a block of the existing format. A deleted item is written without its text.
pub fn render_block(item: &Item) -> String {
    let mut out = String::new();
    let first = match item.status {
        Status::Deleted { .. } => "(forgotten)",
        _ => item.text.lines().next().unwrap_or(""),
    };
    out.push_str("- ");
    out.push_str(first);
    out.push('\n');
    if !matches!(item.status, Status::Deleted { .. }) {
        for rest in item.text.lines().skip(1) {
            out.push_str("  ");
            out.push_str(rest);
            out.push('\n');
        }
    }
    let mut prop = |k: &str, v: &str| {
        out.push_str("  ");
        out.push_str(k);
        out.push_str(":: ");
        out.push_str(v);
        out.push('\n');
    };
    prop("noevia-owned", &item.id);
    if let Some(s) = &item.subject {
        prop("subject", s);
    }
    prop("at", &item.prov.at_ms.to_string());
    if let Some(e) = item.expires_at_ms {
        prop("expires", &e.to_string());
    }
    if item.pinned {
        prop("pinned", "true");
    }
    match &item.status {
        Status::Active => {}
        Status::Superseded { by } => {
            prop("status", "superseded");
            prop("superseded-by", by);
        }
        Status::Deleted { at_ms } => {
            prop("status", "deleted");
            prop("deleted-at", &at_ms.to_string());
        }
    }
    out
}
