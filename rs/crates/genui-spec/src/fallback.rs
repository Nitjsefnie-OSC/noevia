//! The plain text of a card. Deterministic, and only the server writes it.

use crate::{limits as L, Spec};
use js_json::{number_to_string, JValue};

fn text<'v>(o: &'v JValue, key: &str) -> &'v str {
    o.get(key).as_str().unwrap_or_default()
}

fn items<'v>(o: &'v JValue, key: &str) -> &'v [JValue] {
    match o.get(key) {
        JValue::Arr(items) => items,
        _ => &[],
    }
}

fn numbered(options: &[JValue]) -> impl Iterator<Item = String> + '_ {
    options.iter().enumerate().map(|(i, o)| {
        let mut line = format!("{}. {}", i + 1, text(o, "label"));
        if !text(o, "description").is_empty() {
            line.push_str(&format!(" ({})", text(o, "description")));
        }
        if o.get("recommended").as_bool() == Some(true) {
            line.push_str(" (recommended)");
        }
        line
    })
}

fn pairs(rows: &[JValue]) -> impl Iterator<Item = String> + '_ {
    rows.iter()
        .map(|r| format!("{}: {}", text(r, "key"), text(r, "value")))
}

fn part(n: &JValue) -> String {
    let mut lines: Vec<String> = Vec::new();
    let heading = match text(n, "type") {
        "choices" => text(n, "prompt"),
        _ => text(n, "title"),
    };
    if !heading.is_empty() {
        lines.push(heading.to_owned());
    }
    match text(n, "type") {
        "choices" => {
            let options = items(n, "options");
            lines.extend(numbered(options));
            if n.get("other").as_bool() == Some(true) {
                lines.push(format!(
                    "{}. Something else (in your own words)",
                    options.len() + 1
                ));
            }
        }
        "confirm" => {
            lines.push(format!("{} (yes/no)", text(n, "question")));
            lines.extend(pairs(items(n, "rows")));
        }
        "form" => {
            for f in items(n, "fields") {
                let options: Vec<&str> = items(f, "options")
                    .iter()
                    .map(|o| text(o, "label"))
                    .collect();
                lines.push(if options.is_empty() {
                    format!("- {}", text(f, "label"))
                } else {
                    format!("- {} ({})", text(f, "label"), options.join(", "))
                });
            }
        }
        "table" => {
            lines.push(
                items(n, "columns")
                    .iter()
                    .map(|c| text(c, "label"))
                    .collect::<Vec<_>>()
                    .join(" | "),
            );
            lines.extend(items(n, "rows").iter().map(|r| {
                match r {
                    JValue::Arr(cells) => cells
                        .iter()
                        .map(|c| c.as_str().unwrap_or_default())
                        .collect::<Vec<_>>()
                        .join(" | "),
                    _ => String::new(),
                }
            }));
        }
        "chart" => {
            let unit = text(n, "unit");
            for p in items(n, "points") {
                let value = p
                    .get("value")
                    .as_num()
                    .map(number_to_string)
                    .unwrap_or_default();
                lines.push(format!(
                    "{}: {value}{}{unit}",
                    text(p, "label"),
                    if unit.is_empty() { "" } else { " " }
                ));
            }
            if !text(n, "summary").is_empty() {
                lines.push(text(n, "summary").to_owned());
            }
        }
        "progress" => lines.extend(
            items(n, "steps")
                .iter()
                .map(|s| format!("[{}] {}", text(s, "state"), text(s, "label"))),
        ),
        "checklist" => lines.extend(items(n, "items").iter().map(|i| {
            let mark = if i.get("checked").as_bool() == Some(true) {
                'x'
            } else {
                ' '
            };
            format!("[{mark}] {}", text(i, "label"))
        })),
        "diagram" => {
            let nodes = items(n, "nodes");
            let edges = items(n, "edges");
            let label = |id: &str| {
                nodes
                    .iter()
                    .find(|v| text(v, "id") == id)
                    .map_or("", |v| text(v, "label"))
            };
            for e in edges {
                let mut line = format!("{} → {}", label(text(e, "from")), label(text(e, "to")));
                if !text(e, "label").is_empty() {
                    line.push_str(&format!(" ({})", text(e, "label")));
                }
                lines.push(line);
            }
            // A box no arrow touches would be lost otherwise.
            lines.extend(
                nodes
                    .iter()
                    .filter(|v| {
                        !edges.iter().any(|e| {
                            text(e, "from") == text(v, "id") || text(e, "to") == text(v, "id")
                        })
                    })
                    .map(|v| text(v, "label").to_owned()),
            );
            if !text(n, "summary").is_empty() {
                lines.push(text(n, "summary").to_owned());
            }
        }
        _ => lines.extend(pairs(items(n, "rows"))),
    }
    lines.join("\n")
}

/// The card in words, at most [`L::FALLBACK`] code points. Plain text only: joined parts can spell markup or an address
/// that no single part may hold, so it must never be drawn as Markdown or HTML.
pub fn fallback(spec: &Spec) -> String {
    let all = spec
        .nodes()
        .iter()
        .map(part)
        .collect::<Vec<_>>()
        .join("\n\n");
    all.chars().take(L::FALLBACK).collect()
}
