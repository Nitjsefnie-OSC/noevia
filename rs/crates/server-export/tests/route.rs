//! Node-differential tests for `server_export::route` (#1315): every case of
//! tests/fixtures/node-export-route.v1.json (made by tests/route-oracle.cjs from core's own
//! workspace store, readHistory, export route and http.cjs over synthetic tenants on disk) is laid
//! out the same way and exported natively. The answer must be Node's: the same ZIP bytes (and
//! filename day), the same 413 message, the same 500, except for the cases marked `refusal`
//! (route.rs's narrower admission), which must be the front's refusal. Another tenant's data is on
//! disk in every case and must never appear.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use base64::Engine as _;
use serde_json::Value;
use server_export::assemble::Limits;
use server_export::route::{export, export_within, Outcome};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::Path;

fn fixture() -> Value {
    let path = std::env::var("NOEVIA_EXPORT_ROUTE_FIXTURE").unwrap_or_else(|_| {
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/node-export-route.v1.json"
        )
        .to_string()
    });
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn bytes_of(spec: &Value) -> Option<Vec<u8>> {
    if let Some(s) = spec.as_str() {
        return Some(s.as_bytes().to_vec());
    }
    if let Some(h) = spec.get("hex").and_then(Value::as_str) {
        return Some(hex(h));
    }
    if let Some(unit) = spec.get("repeat").and_then(Value::as_str) {
        let n = spec["count"].as_u64().unwrap() as usize;
        let mut out = spec
            .get("prefix")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        out.push_str(&unit.repeat(n));
        out.push_str(spec.get("suffix").and_then(Value::as_str).unwrap_or(""));
        return Some(out.into_bytes());
    }
    None
}

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn layout(root: &Path, user: &str, files: &Value) {
    let dir = root.join("users").join(user);
    std::fs::create_dir_all(&dir).unwrap();
    for (name, spec) in files.as_object().unwrap() {
        let target = dir.join(name);
        match bytes_of(spec) {
            Some(b) => std::fs::write(target, b).unwrap(),
            None => std::fs::create_dir_all(target).unwrap(),
        }
    }
}

/// Stored entries, so the payloads are plain in the ZIP: nothing of the other tenant, of the
/// Diary-internal projects, or of reasoning ever appears.
fn assert_no_secrets(zip: &[u8], case: &str, other: &str) {
    let text = String::from_utf8_lossy(zip);
    for secret in [other, "HIDDEN", "SECRET_REASONING"] {
        assert!(!text.contains(secret), "{case}: {secret} leaked");
    }
}

#[test]
fn every_node_case_is_answered_as_node_answers_it() {
    let f = fixture();
    let (a, b) = (
        f["users"]["a"].as_str().unwrap(),
        f["users"]["b"].as_str().unwrap(),
    );
    let mut checked = 0;
    for c in f["cases"].as_array().unwrap() {
        let id = c["id"].as_str().unwrap();
        let root = tempfile::tempdir().unwrap();
        layout(root.path(), b, &f["other"]);
        if c.get("missingDir").is_none() {
            layout(root.path(), a, &c["files"]);
        }
        let user = c["user"].as_str().unwrap();
        let now = c["now"].as_i64().unwrap();
        let got = if id == "just-enough-chats" {
            // noevia#4776: Node wrote them all in one file, which no import takes.
            let limits = Limits {
                part_chats: usize::MAX,
                ..Limits::default()
            };
            export_within(root.path(), user, now, limits)
        } else {
            export(root.path(), user, now)
        };
        let node = &c["node"];
        if c.get("refusal").is_some() {
            assert!(
                matches!(got, Outcome::Internal),
                "{id}: the front's refusal"
            );
            checked += 1;
            continue;
        }
        match node["status"].as_u64().unwrap() {
            200 => {
                let (bytes, day) = whole(got);
                assert_eq!(
                    hex::encode(Sha256::digest(&bytes)),
                    node["zipSha256"].as_str().unwrap(),
                    "{id}: ZIP bytes"
                );
                assert_eq!(bytes.len() as u64, node["zipLength"].as_u64().unwrap());
                if let Some(z) = node.get("zip").and_then(Value::as_str) {
                    let want = base64::engine::general_purpose::STANDARD.decode(z).unwrap();
                    assert_eq!(bytes, want, "{id}: ZIP bytes");
                }
                assert_eq!(
                    format!("attachment; filename=\"noevia-conversations-{day}.zip\""),
                    node["headers"]["content-disposition"].as_str().unwrap(),
                    "{id}"
                );
                assert_no_secrets(&bytes, id, if user == a { "B SECRET" } else { "A SECRET" });
            }
            // noevia#4507: too many bytes no longer refuses the export.
            413 if id == "too-many-bytes" => {
                let (zip, _) = whole(got);
                let files = entries(&zip);
                assert!(!files["README.md"].contains("Not in this export"));
                assert_eq!(
                    files["conversations.json"].matches("abcdefgh").count(),
                    2 * 2_097_152
                );
            }
            413 => {
                let Outcome::TooLarge(message) = got else {
                    panic!("{id}: Node answered 413, the front {got:?}");
                };
                let body: Value = serde_json::from_str(node["body"].as_str().unwrap()).unwrap();
                let chats = body["error"]
                    .as_str()
                    .unwrap()
                    .split(" and ")
                    .nth(1)
                    .unwrap();
                assert_eq!(
                    message,
                    format!("You have too many conversations to export in one file (the limit is {chats} and try again."),
                    "{id}"
                );
            }
            500 => {
                assert!(matches!(got, Outcome::Internal), "{id}");
                assert_eq!(node["body"], "{\"error\":\"Internal error\"}");
            }
            other => panic!("{id}: unexpected Node status {other}"),
        }
        checked += 1;
    }
    assert!(checked >= 25, "{checked}");
}

#[test]
fn the_fixture_covers_what_it_claims() {
    let f = fixture();
    let cases = f["cases"].as_array().unwrap();
    let status = |s: u64| cases.iter().filter(|c| c["node"]["status"] == s).count();
    assert!(status(200) >= 10 && status(413) == 2 && status(500) >= 6);
    // Node audits exactly the downloads, with the byte count.
    for c in cases {
        let audits = c["node"]["audits"].as_array().unwrap();
        if c["node"]["status"] == 200 {
            let user = c["user"].as_str().unwrap();
            assert_eq!(audits.len(), 1);
            assert_eq!(audits[0][0], "export.conversations");
            assert_eq!(audits[0][1], user);
            assert_eq!(audits[0][2], user);
            assert_eq!(
                audits[0][3],
                format!("{{\"bytes\":{}}}", c["node"]["zipLength"])
            );
        } else {
            assert!(audits.is_empty());
        }
    }
}

#[test]
fn a_user_id_that_is_not_one_never_names_a_directory() {
    let root = tempfile::tempdir().unwrap();
    for bad in ["../users/x", "", "aaaaaaaa-1111-4111-8111-aaaaaaaaaaa/"] {
        assert!(matches!(export(root.path(), bad, 0), Outcome::Internal));
    }
}

/// The ZIP's bytes and its day.
fn whole(got: Outcome) -> (Vec<u8>, String) {
    let Outcome::Zip { mut zip, len, day } = got else {
        panic!("not exported: {got:?}");
    };
    let mut bytes = Vec::new();
    zip.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes.len() as u64, len);
    (bytes, day)
}

/// The ZIP's files by name; every checksum is compared.
fn entries(zip: &[u8]) -> std::collections::BTreeMap<String, String> {
    let n = |at: usize, len: usize| {
        zip[at..at + len]
            .iter()
            .rev()
            .fold(0usize, |v, b| v << 8 | usize::from(*b))
    };
    let mut out = std::collections::BTreeMap::new();
    let mut at = 0;
    while n(at, 4) == 0x0403_4b50 {
        let (crc, size, name) = (n(at + 14, 4), n(at + 18, 4), n(at + 26, 2));
        let start = at + 30 + name;
        let data = &zip[start..start + size];
        assert_eq!(crc32fast::hash(data) as usize, crc);
        let name = String::from_utf8(zip[at + 30..start].to_vec()).unwrap();
        let old = out.insert(name, String::from_utf8(data.to_vec()).unwrap());
        assert!(old.is_none());
        at = start + size;
    }
    out
}

fn tenant() -> (tempfile::TempDir, std::path::PathBuf, &'static str) {
    let root = tempfile::tempdir().unwrap();
    let user = "aaaaaaaa-1111-4111-8111-aaaaaaaaaaaa";
    let dir = root.path().join("users").join(user);
    std::fs::create_dir_all(&dir).unwrap();
    (root, dir, user)
}

/// #1824: a history that is a symlink (even to a valid history of the same user) or a FIFO is never
/// followed or waited on: that chat says so, the others come out (noevia#4507). A directory stays
/// Node's empty history.
#[cfg(unix)]
#[test]
fn history_symlinks_and_fifos_are_not_followed_and_only_their_chat_is_missing() {
    let (root, dir, user) = tenant();
    let list = r#"[{"id":"s","title":"Linked"},{"id":"k","title":"Kept"}]"#;
    std::fs::write(dir.join("free-chats.json"), list).unwrap();
    std::fs::write(dir.join("real.json"), history(&["SECRET"])).unwrap();
    std::fs::write(dir.join("history-k.json"), history(&["kept"])).unwrap();
    let file = dir.join("history-s.json");
    let check = |noted: bool| {
        let (zip, _) = whole(export(root.path(), user, 0));
        assert!(!String::from_utf8_lossy(&zip).contains("SECRET"));
        let files = entries(&zip);
        assert_eq!(said(&files["conversations.json"], "k"), ["kept"]);
        let note = "- Linked: its messages could not be read";
        assert_eq!(files["README.md"].contains(note), noted);
        assert_eq!(
            files["chats/linked-s.md"].contains("_(Not in this export: "),
            noted
        );
    };
    std::os::unix::fs::symlink(dir.join("real.json"), &file).unwrap();
    check(true);
    std::fs::remove_file(&file).unwrap();
    // Returns at once (O_NONBLOCK): not a hang waiting for a writer.
    assert!(std::process::Command::new("mkfifo")
        .arg(&file)
        .status()
        .unwrap()
        .success());
    check(true);
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    check(false);
    // A symlinked store file is refused.
    std::fs::remove_file(dir.join("free-chats.json")).unwrap();
    std::os::unix::fs::symlink(dir.join("real.json"), dir.join("free-chats.json")).unwrap();
    assert!(matches!(export(root.path(), user, 0), Outcome::Internal));
}

/// #1824: a message holding very many values (or very deep nesting) is refused on the text, before any
/// tree is built. Only that message is missing.
#[test]
fn value_count_and_depth_are_refused_before_parsing() {
    use server_export::route::{MAX_FILE_DEPTH, MAX_FILE_VALUES};
    let (root, dir, user) = tenant();
    std::fs::write(dir.join("free-chats.json"), r#"[{"id":"v","title":"V"}]"#).unwrap();
    let with = |x: &str| {
        let text = format!(
            r#"{{"history":[{{"role":"user","content":"a"}},{{"role":"user","content":"b","x":{x}}},{{"role":"user","content":"c"}}]}}"#
        );
        std::fs::write(dir.join("history-v.json"), text).unwrap();
        entries(&whole(export(root.path(), user, 0)).0)
    };
    for x in [
        format!("[{}]", vec!["0"; MAX_FILE_VALUES].join(",")),
        "[".repeat(MAX_FILE_DEPTH) + &"]".repeat(MAX_FILE_DEPTH),
    ] {
        let files = with(&x);
        assert_eq!(said(&files["conversations.json"], "v"), ["a", "c"]);
        assert!(files["README.md"].contains("- V: a message is too large for this export"));
    }
    // Brackets and quotes inside strings are not structure.
    let files = with(&format!(r#""{}\"[{{""#, "[{".repeat(MAX_FILE_DEPTH)));
    assert_eq!(said(&files["conversations.json"], "v"), ["a", "b", "c"]);
}

fn message(text: &str) -> String {
    format!(r#"{{"role":"user","content":"{text}"}}"#)
}

fn history(texts: &[&str]) -> String {
    let all: Vec<String> = texts.iter().map(|t| message(t)).collect();
    format!(r#"{{"history":[{}]}}"#, all.join(","))
}

/// The first word of each message of chat `id` in a conversations.json.
fn said(json: &str, id: &str) -> Vec<String> {
    let v: Value = serde_json::from_str(json).unwrap();
    assert_eq!(v["format"], "noevia-conversations-v1");
    let chat = v["chats"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == id);
    let messages = chat.unwrap()["history"].as_array().unwrap();
    let word = |m: &Value| {
        m["content"]
            .as_str()
            .unwrap()
            .split(' ')
            .next()
            .unwrap()
            .to_owned()
    };
    messages.iter().map(word).collect()
}

/// The first word of each message of a chat's Markdown.
fn written(md: &str) -> Vec<String> {
    md.split("## You\n\n")
        .skip(1)
        .map(|m| m.split_whitespace().next().unwrap().to_owned())
        .collect()
}

/// noevia#4507: a chat far over 12 MiB, most of it archived, is exported whole beside two small ones.
#[test]
fn a_very_long_chat_is_exported_whole_beside_small_ones() {
    let (root, dir, user) = tenant();
    let list = r#"[{"id":"a","title":"A"},{"id":"long","title":"Long"},{"id":"z","title":"Z"}]"#;
    std::fs::write(dir.join("free-chats.json"), list).unwrap();
    for id in ["a", "z"] {
        std::fs::write(dir.join(format!("history-{id}.json")), history(&[id])).unwrap();
    }
    let mib = "x".repeat(1024 * 1024);
    let texts: Vec<String> = (0..33).map(|i| format!("m{i} {mib}")).collect();
    let archive: String = texts[..18].iter().map(|t| message(t) + "\n").collect();
    std::fs::write(dir.join("history-long.archive.jsonl"), archive).unwrap();
    let rest: Vec<&str> = texts[18..].iter().map(String::as_str).collect();
    std::fs::write(dir.join("history-long.json"), history(&rest)).unwrap();
    let (zip, _) = whole(export(root.path(), user, 0));
    let files = entries(&zip);
    let want: Vec<String> = (0..33).map(|i| format!("m{i}")).collect();
    assert_eq!(said(&files["conversations.json"], "long"), want);
    assert_eq!(written(&files["chats/long-long.md"]), want);
    for id in ["a", "z"] {
        assert_eq!(said(&files["conversations.json"], id), [id]);
    }
    assert_eq!(files.len(), 5);
    assert!(!files["README.md"].contains("Not in this export"));
}

/// A message carries its other versions, each with the chat that followed. They are never exported, so their size does not
/// count: neither in a transcript nor in an archive.
#[test]
fn a_message_with_very_large_versions_is_exported() {
    use server_export::route::MAX_FILE_VALUES;
    let (root, dir, user) = tenant();
    std::fs::write(dir.join("free-chats.json"), r#"[{"id":"v","title":"V"}]"#).unwrap();
    let tail = vec!["0"; MAX_FILE_VALUES].join(",") + &",\"x\"".repeat(6 * 1024 * 1024);
    let with = |text: &str| {
        format!(
            r#"{{"role":"user","branches":[{{"tail":[{tail}]}}],"content":"{text}","branch":0}}"#
        )
    };
    let text = format!(r#"{{"history":[{},{}]}}"#, with("c"), message("d"));
    std::fs::write(dir.join("history-v.json"), text).unwrap();
    let lines = format!("{}\n{}\n", message("a"), with("b"));
    std::fs::write(dir.join("history-v.archive.jsonl"), lines).unwrap();
    let files = entries(&whole(export(root.path(), user, 0)).0);
    let json = &files["conversations.json"];
    assert_eq!(said(json, "v"), ["a", "b", "c", "d"]);
    assert!(!json.contains("branch") && json.len() < 2000);
    assert!(!files["README.md"].contains("Not in this export"));
}

/// The page's own mark of a message is not part of an export: an imported chat is a new one.
#[test]
fn the_mark_of_a_message_is_not_exported() {
    let (root, dir, user) = tenant();
    std::fs::write(dir.join("free-chats.json"), r#"[{"id":"m","title":"M"}]"#).unwrap();
    let line = |text: &str| {
        format!(r#"{{"role":"user","content":"{text}","at":1700000000001,"mid":"QA-MARK"}}"#)
    };
    let text = format!(r#"{{"history":[{}]}}"#, line("b"));
    std::fs::write(dir.join("history-m.json"), text).unwrap();
    std::fs::write(dir.join("history-m.archive.jsonl"), line("a") + "\n").unwrap();
    let files = entries(&whole(export(root.path(), user, 0)).0);
    assert_eq!(said(&files["conversations.json"], "m"), ["a", "b"]);
    assert!(files["conversations.json"].contains("1700000000001"));
    for (name, text) in &files {
        assert!(
            !text.contains("QA-MARK") && !text.contains("\"mid\""),
            "{name}"
        );
    }
}

/// A chat too large to parse at once is read message by message: the same bytes as when it is parsed whole. So is one
/// whose oldest messages are in its archive.
#[test]
fn reading_message_by_message_gives_the_same_bytes() {
    let (root, dir, user) = tenant();
    std::fs::write(dir.join("free-chats.json"), r#"[{"id":"c","title":"C"}]"#).unwrap();
    let list = [
        r#"{"role":"user","content":"a \"q\" ] } , \\"}"#,
        r#"{"role":"assistant","content":"é \ud83d","reasoning":"no","n":[1,{"k":[]}],"answers":[{"content":"x"}]}"#,
        r#"[1,2]"#,
        r#""text""#,
        "0",
        r#"{"role":"user","content":""}"#,
    ];
    let file = dir.join("history-c.json");
    let archive = dir.join("history-c.archive.jsonl");
    let get = || whole(export(root.path(), user, 0)).0;
    let json = |from: usize| {
        format!(
            "{{\n \"other\": {{\"history\": [\"no\"]}},\n \"history\" : [ {} ] , \"personalDerived\": true }}",
            list[from..].join(" ,\n ")
        )
    };
    std::fs::write(&file, json(0)).unwrap();
    let want = get();
    let pad = " ".repeat(server_export::route::HISTORY_READ_CAP as usize);
    std::fs::write(&file, json(0) + &pad).unwrap();
    assert!(get() == want, "padded at the end");
    std::fs::write(&file, json(3) + &pad).unwrap();
    std::fs::write(&archive, list[..3].join("\n") + "\n").unwrap();
    assert!(get() == want, "three of them archived");
    std::fs::write(&file, json(3)).unwrap();
    assert!(get() == want, "archived, the rest parsed whole");
}

/// Many large chats: all of them come out, in files an import takes one by one.
#[test]
fn many_large_chats_come_out_in_parts_that_import_again() {
    use server_projects::import::{self, ImportEnv};
    let (root, dir, user) = tenant();
    let ids: Vec<String> = (0..6).map(|i| format!("c-{i}")).collect();
    let list: Vec<String> = ids
        .iter()
        .map(|id| format!(r#"{{"id":"{id}","title":"{id}","updatedAt":5}}"#))
        .collect();
    std::fs::write(dir.join("free-chats.json"), format!("[{}]", list.join(","))).unwrap();
    // Under the 200,000 characters an import keeps of one message.
    let kib = "y".repeat(180 * 1024);
    let texts: Vec<String> = (0..100).map(|i| format!("m{i} {kib}")).collect();
    let all: Vec<&str> = texts.iter().map(String::as_str).collect();
    for id in &ids {
        std::fs::write(dir.join(format!("history-{id}.json")), history(&all)).unwrap();
    }
    let (zip, _) = whole(export(root.path(), user, 0));
    let files = entries(&zip);
    let parts: Vec<&String> = files.keys().filter(|n| n.ends_with(".json")).collect();
    assert_eq!(parts, ["conversations-2.json", "conversations.json"]);
    assert!(files["README.md"].contains("`conversations.json` to `conversations-2.json`"));
    assert!(!files["README.md"].contains("Not in this export"));

    let other = "bbbbbbbb-1111-4111-8111-aaaaaaaaaaaa";
    let home = root.path().join("users").join(other);
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("projects.json"), "[]").unwrap();
    let ctx = server_projects::Ctx {
        data_dir: root.path(),
        user_id: other,
        switch: server_store::RustProjects::owned(),
        now_ms: 0,
    };
    let env = ImportEnv {
        create: &|_| Err(500),
        audit: &|_| Ok(()),
        cards: false,
    };
    for name in parts {
        assert!(files[name].len() <= import::MAX_BYTES, "{name}");
        assert_eq!(
            import::post(ctx, files[name].as_bytes(), false, &env).status,
            200
        );
    }
    let want: Vec<String> = (0..100).map(|i| format!("m{i}")).collect();
    let (zip, _) = whole(export(root.path(), other, 0));
    let files = entries(&zip);
    for id in &ids {
        assert_eq!(written(&files[&format!("chats/{id}-{id}.md")]), want);
    }
}

/// More chats than an import takes in one file (noevia#4776): each file has as many as it takes, and none is lost.
#[test]
fn more_chats_than_an_import_takes_come_out_in_several_files() {
    use server_projects::import::MAX_CHATS;
    let (root, dir, user) = tenant();
    let list: Vec<String> = (0..=2 * MAX_CHATS)
        .map(|i| format!(r#"{{"id":"c-{i}","title":"{i}"}}"#))
        .collect();
    std::fs::write(dir.join("free-chats.json"), format!("[{}]", list.join(","))).unwrap();
    let (zip, _) = whole(export(root.path(), user, 0));
    let files = entries(&zip);
    let mut ids = Vec::new();
    let mut counts = Vec::new();
    for name in [
        "conversations.json",
        "conversations-2.json",
        "conversations-3.json",
    ] {
        let part: Value = files
            .get(name)
            .map_or(Value::Null, |text| serde_json::from_str(text).unwrap());
        let chats = part["chats"].as_array().map_or(&[][..], Vec::as_slice);
        counts.push(chats.len());
        ids.extend(
            chats
                .iter()
                .map(|chat| chat["id"].as_str().unwrap().to_owned()),
        );
    }
    assert_eq!(counts, [MAX_CHATS, MAX_CHATS, 1]);
    let want: Vec<String> = (0..=2 * MAX_CHATS).map(|i| format!("c-{i}")).collect();
    assert!(ids == want, "each chat once, in order");
    assert!(files["README.md"].contains("up to 64 MB and 2,000 chats"));
}

/// Past the limit on a whole export a chat is left out and named; the ones after it still go in.
#[test]
fn a_chat_with_no_room_left_is_named_and_the_others_come_out() {
    let (root, dir, user) = tenant();
    let list = r#"[{"id":"a","title":"A"},{"id":"b","title":"Big\none"},{"id":"z","title":"Z"}]"#;
    std::fs::write(dir.join("free-chats.json"), list).unwrap();
    let big = "b ".repeat(600 * 1024);
    for (id, text) in [("a", "a"), ("b", big.as_str()), ("z", "z")] {
        std::fs::write(dir.join(format!("history-{id}.json")), history(&[text])).unwrap();
    }
    let limits = Limits {
        max_bytes: 1024 * 1024,
        ..Limits::default()
    };
    let (zip, _) = whole(export_within(root.path(), user, 0, limits));
    let files = entries(&zip);
    let json = &files["conversations.json"];
    assert_eq!(
        (said(json, "a"), said(json, "z")),
        (vec!["a".to_owned()], vec!["z".to_owned()])
    );
    assert!(
        !json.contains("\"b\""),
        "an empty chat would be imported as one"
    );
    assert!(files["README.md"].contains("2 chats."));
    let why = "- Big one: the whole chat is missing, because there was no more room (an export holds 1 MB).";
    assert!(files["README.md"].contains(why), "{}", files["README.md"]);
    let note = &files["chats/big-one-b.md"];
    assert!(
        note.contains("not in this export") && note.len() < 300,
        "{note}"
    );
}

/// noevia#4507: a chat's archived entries are in the export, before the rest, in order and once each; an archive that
/// cannot be read is named, and what can be read still comes out.
#[test]
fn archived_entries_are_exported_first_in_order_and_once() {
    use js_json::wtf16;
    use server_projects::transcript::{write, Base, HISTORY_CAP};
    let (root, dir, user) = tenant();
    std::fs::write(
        dir.join("free-chats.json"),
        r#"[{"id":"c-long","title":"Long"}]"#,
    )
    .unwrap();
    // Every third message says the same words: a repeat is a message of its own.
    let texts: Vec<String> = (0..HISTORY_CAP + 7)
        .map(|i| {
            if i % 3 == 0 {
                "ok".to_owned()
            } else {
                format!("m{i}")
            }
        })
        .collect();
    let entries_of: Vec<_> = texts
        .iter()
        .map(|t| wtf16::parse(&message(t)).unwrap())
        .collect();
    write(root.path(), user, "c-long", &entries_of, &Base::Any, None).unwrap();
    let archive = dir.join("history-c-long.archive.jsonl");
    let kept = std::fs::read_to_string(&archive).unwrap();
    assert_eq!(kept.lines().count(), 7);
    let get = || entries(&whole(export(root.path(), user, 0)).0);
    let files = get();
    assert_eq!(said(&files["conversations.json"], "c-long"), texts);
    assert_eq!(written(&files["chats/long-c-long.md"]), texts);

    std::fs::write(&archive, format!("{kept}{{\"role\":\"us")).unwrap();
    let files = get();
    assert_eq!(said(&files["conversations.json"], "c-long"), texts);
    assert!(files["README.md"].contains("- Long: a stored message is damaged"));

    std::fs::remove_file(&archive).unwrap();
    std::os::unix::fs::symlink(dir.join("free-chats.json"), &archive).unwrap();
    let files = get();
    assert_eq!(said(&files["conversations.json"], "c-long"), texts[7..]);
    assert!(files["README.md"].contains("- Long: its older messages could not be read"));
}

/// noevia#4507: the drive is asked before the first byte goes to it and again while the export is written, and what was
/// written is gone when the reserve is reached.
#[cfg(target_os = "linux")]
#[test]
fn an_export_stops_while_the_drive_still_has_its_reserve() {
    use server_export::assemble::Limits;
    use server_export::disk::{Room, Space, RESERVE};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    const MIB: u64 = 1024 * 1024;
    let (root, dir, user) = tenant();
    std::fs::write(dir.join("free-chats.json"), r#"[{"id":"a","title":"A"}]"#).unwrap();
    let text = "a ".repeat(512 * 1024);
    let line = format!("{}\n", message(&text));
    std::fs::write(dir.join("history-a.archive.jsonl"), line.repeat(40)).unwrap();
    // The files are unnamed, so what they hold is counted at this process's open ones.
    fn open(root: &Path) -> u64 {
        std::fs::read_dir("/proc/self/fd")
            .unwrap()
            .filter_map(|e| {
                let path = e.unwrap().path();
                let to = std::fs::read_link(&path).ok()?;
                (to.starts_with(root) && to.to_string_lossy().ends_with("(deleted)"))
                    .then(|| std::fs::metadata(&path).map_or(0, |m| m.len()))
            })
            .sum()
    }
    let run = |free: u64, total: u64, counts: bool| {
        let asked = Arc::new(AtomicUsize::new(0));
        let space: Space = {
            let (asked, root) = (Arc::clone(&asked), root.path().to_owned());
            Arc::new(move |_: &Path| -> std::io::Result<Room> {
                asked.fetch_add(1, Ordering::Relaxed);
                let used = if counts { open(&root) } else { 0 };
                Ok(Room {
                    free: free.saturating_sub(used),
                    total,
                })
            })
        };
        let got = server_export::route::export_on(root.path(), user, 0, Limits::default(), space);
        let on_disk = open(root.path());
        (got, on_disk, asked.load(Ordering::Relaxed))
    };
    let large = 1024 * 1024 * MIB;
    // Full before anything is written.
    let (got, on_disk, asked) = run(RESERVE + MIB, large, true);
    assert!(matches!(got, Outcome::NoSpace), "{got:?}");
    assert_eq!((on_disk, asked), (0, 1));
    // Full after a while; also on a drive that tells nothing of what was just written.
    for counts in [true, false] {
        let (got, on_disk, asked) = run(RESERVE + 60 * MIB, large, counts);
        assert!(matches!(got, Outcome::NoSpace), "{got:?}");
        assert_eq!(on_disk, 0);
        assert!(asked > 2, "asked {asked} times");
    }
    // Enough room: about 80 MiB of ZIP and 40 MiB beside it.
    let (got, _, _) = run(RESERVE + 160 * MIB, large, true);
    assert!(matches!(got, Outcome::Zip { .. }), "{got:?}");
    drop(got);
    // A small drive keeps a twentieth.
    let (got, _, _) = run(100 * MIB + 160 * MIB, 2000 * MIB, true);
    assert!(matches!(got, Outcome::Zip { .. }), "{got:?}");
    let (got, _, _) = run(100 * MIB + 60 * MIB, 2000 * MIB, true);
    assert!(matches!(got, Outcome::NoSpace), "{got:?}");
    // An export that fits in memory needs no room on the drive.
    std::fs::remove_file(dir.join("history-a.archive.jsonl")).unwrap();
    let (got, _, asked) = run(0, large, true);
    assert!(matches!(got, Outcome::Zip { .. }), "{got:?}");
    assert_eq!(asked, 0);
}
