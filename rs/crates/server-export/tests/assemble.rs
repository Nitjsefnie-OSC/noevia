#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
//! server_export::assemble against the actual Node buildExport (tools/gen-export-assembly-fixtures.cjs).
use base64::Engine;
use js_json::JValue;
use server_export::assemble::{too_large_message, Error, Hole, Limits, Messages};
use std::io::Read;

/// The whole ZIP's bytes.
fn build_export<'a>(
    free: &JValue,
    projects: &JValue,
    read: impl FnMut(&JValue) -> Messages<'a>,
    now: i64,
    limits: Limits,
) -> Result<Vec<u8>, Error> {
    let disk = server_export::disk::Disk::new(&std::env::temp_dir(), server_export::disk::space());
    let (mut zip, len) =
        server_export::assemble::build_export(free, projects, read, now, limits, &disk)?;
    let mut bytes = Vec::new();
    zip.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes.len() as u64, len);
    Ok(bytes)
}

fn messages(history: JValue) -> Messages<'static> {
    match history {
        JValue::Arr(items) => Box::new(items.into_iter().map(Ok)),
        _ => Box::new(std::iter::once(Err(Hole::Rest))),
    }
}

fn run(input: &JValue) -> Result<Vec<u8>, Error> {
    let histories = input.get("histories").clone();
    let mut limits = Limits::default();
    if let Some(n) = input.get("maxBytes").as_num() {
        limits.max_bytes = n as u64;
    }
    if let Some(n) = input.get("maxEntries").as_num() {
        limits.max_entries = n as usize;
    }
    let now = input.get("now").as_num().map(|n| n as i64).unwrap_or(NOW);
    build_export(
        input.get("freeChats"),
        input.get("projects"),
        |id: &JValue| {
            let key = js_json::to_js_string(id).unwrap();
            messages(match &histories {
                JValue::Obj(items) => items
                    .iter()
                    .find(|(k, _)| *k == key)
                    .map(|(_, v)| v.clone())
                    .unwrap_or(JValue::Arr(vec![])),
                _ => JValue::Arr(vec![]),
            })
        },
        now,
        limits,
    )
}

const NOW: i64 = 1791981296789;

#[test]
fn actual_node_bytes_and_error_classes() {
    let fixtures: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/node-assembly.v1.json")).unwrap();
    assert_eq!(fixtures["core"], "22dcb9d387a30fca090d970a2662268abac22c64");
    assert_eq!(
        fixtures["sourceSha256"],
        "866139d47d51e05848b55d497596bd7d1de30f76c97c5b268d2b3ad6858a8538"
    );
    assert_eq!(fixtures["now"].as_i64().unwrap(), NOW);
    let (mut zips, mut notes) = (0, 0);
    for case in fixtures["cases"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        let input = js_json::parse(case["input"].as_str().unwrap()).unwrap();
        let result = run(&input);
        if case["refusal"] == "Unsupported" {
            assert_eq!(result, Err(Error::Unsupported), "{id}");
            continue;
        }
        if let Some(zip) = case["node"]["zip"].as_str() {
            let want = base64::engine::general_purpose::STANDARD
                .decode(zip)
                .unwrap();
            let got = result.unwrap_or_else(|e| panic!("{id}: {e:?}"));
            assert!(
                got == want,
                "{id}: bytes differ ({} vs {})",
                got.len(),
                want.len()
            );
            zips += 1;
            continue;
        }
        // noevia#4507: what Node refused as a whole for one chat's sake comes out, and says what is missing.
        let missing = match id {
            "too-many-bytes" => Some("no more room"),
            "history-null-entry" => Some("a stored message is damaged"),
            "history-object" | "history-string" | "history-null" => {
                Some("could not be read to the end")
            }
            _ => None,
        };
        if id == "bytes-one-under" {
            // Only README.md goes over the limit, by one byte: nothing is left out for that.
            let zip = result.unwrap_or_else(|e| panic!("{id}: {e:?}"));
            assert!(!String::from_utf8_lossy(&zip).contains("Not in this export"));
            notes += 1;
            continue;
        }
        if let Some(words) = missing {
            let zip = result.unwrap_or_else(|e| panic!("{id}: {e:?}"));
            let text = String::from_utf8_lossy(&zip);
            let noted = text.contains("## Not in this export") && text.contains(words);
            assert!(noted, "{id}: {text}");
            notes += 1;
            continue;
        }
        match case["node"]["error"].as_str().unwrap() {
            "TooLarge" => {
                assert_eq!(result, Err(Error::TooLarge), "{id}");
                let mut limits = Limits::default();
                if let Some(n) = input.get("maxBytes").as_num() {
                    limits.max_bytes = n as u64;
                }
                if let Some(n) = input.get("maxEntries").as_num() {
                    limits.max_entries = n as usize;
                }
                // Node's sentence without its size, which no longer refuses anything.
                let node = case["node"]["message"].as_str().unwrap();
                let chats = node.split(" and ").nth(1).unwrap();
                assert_eq!(
                    too_large_message(limits),
                    format!("You have too many conversations to export in one file (the limit is {chats} and try again."),
                    "{id}"
                );
            }
            "TypeError" => assert_eq!(result, Err(Error::Type), "{id}"),
            other => panic!("{id}: unexpected {other}"),
        }
    }
    assert_eq!((zips, notes), (18, 6), "every success case compared");
}

#[test]
fn history_is_read_once_per_chat_in_node_order_and_never_after_the_entry_check() {
    let chats = js_json::parse(r#"[{"id":"a"},{"id":"b"}]"#).unwrap();
    let projects = js_json::parse(r#"[{"id":"p","chats":[{"id":"c"}]}]"#).unwrap();
    let mut seen = Vec::new();
    build_export(
        &chats,
        &projects,
        |id: &JValue| {
            seen.push(id.as_str().unwrap().to_owned());
            messages(JValue::Arr(vec![]))
        },
        NOW,
        Limits::default(),
    )
    .unwrap();
    assert_eq!(seen, ["a", "b", "c"]);
    let limits = Limits {
        max_entries: 4,
        ..Limits::default()
    };
    let r = build_export(
        &chats,
        &projects,
        |_: &JValue| -> Messages<'static> { panic!("read") },
        NOW,
        limits,
    );
    assert_eq!(r, Err(Error::TooLarge));
}

#[test]
fn ten_thousand_identical_titles_stay_linear() {
    let chats = JValue::Arr(
        (0..10_000)
            .map(|_| JValue::obj([("id", JValue::from("k")), ("title", JValue::from("Same"))]))
            .collect(),
    );
    let started = std::time::Instant::now();
    let zip = build_export(
        &chats,
        &JValue::Undefined,
        |_: &JValue| messages(JValue::Arr(vec![])),
        NOW,
        Limits::default(),
    )
    .unwrap();
    assert!(started.elapsed() < std::time::Duration::from_secs(20));
    let text = String::from_utf8_lossy(&zip);
    assert!(text.contains("chats/same-k-10000.md"));
    assert!(!text.contains("chats/same-k-10001.md"));
}
