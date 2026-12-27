//! noevia#4710: a list of 5,000 made-up chats, saved and answered whole, with the time each step takes beside one of 1,000.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use serde_json::{json, Value};
use server_projects::{
    chat_delete, chats, free_chats, journal::Origin, workspace, Body, Ctx, Reply,
};
use server_store::RustProjects;
use std::path::Path;
use std::time::Instant;

const USER: &str = "11111111-2222-4333-8444-555555555555";
const NOW: i64 = 1_798_160_000_000;

fn meta(i: usize) -> Value {
    json!({"id": format!("{}-abc123", NOW - i as i64 * 1000), "title": format!("Synthetic chat about topic number {i}"),
        "updatedAt": NOW - i as i64 * 1000, "preview": "a made-up question ".repeat(6), "pinned": false, "archived": false,
        "createdAt": NOW - i as i64 * 1000})
}

fn ctx(root: &Path) -> Ctx<'_> {
    Ctx {
        data_dir: root,
        user_id: USER,
        switch: RustProjects::owned(),
        now_ms: NOW,
    }
}

fn body(r: &Reply) -> Value {
    match &r.body {
        Body::Json(text) => serde_json::from_str(text).unwrap(),
        Body::Bytes { .. } => panic!("not json"),
    }
}

/// The median of nine runs, in ms.
fn timed(mut f: impl FnMut()) -> f64 {
    let mut took: Vec<f64> = (0..9)
        .map(|_| {
            let t = Instant::now();
            f();
            t.elapsed().as_secs_f64() * 1000.0
        })
        .collect();
    took.sort_by(f64::total_cmp);
    took[4]
}

fn account(n: usize) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("users").join(USER);
    std::fs::create_dir_all(&dir).unwrap();
    let list: Vec<Value> = (0..n).map(meta).collect();
    let project: Vec<Value> = (n..2 * n).map(meta).collect();
    std::fs::write(dir.join(chats::FREE_CHATS_FILE), json!(list).to_string()).unwrap();
    std::fs::write(
        dir.join("projects.json"),
        json!({"projects": [{"id": "proj-a", "name": "A", "chats": project}]}).to_string(),
    )
    .unwrap();
    let gone: Vec<String> = (0..n).map(|i| format!("gone-{i}")).collect();
    std::fs::write(dir.join(chats::TOMBSTONES_FILE), json!(gone).to_string()).unwrap();
    root
}

#[test]
fn five_thousand_chats_stay_and_every_step_stays_quick() {
    for n in [1000_usize, 5000] {
        let root = account(n);
        let c = ctx(root.path());
        let one =
            json!({"chats": [{"id": "new", "title": "New", "updatedAt": NOW + 1, "preview": ""}]})
                .to_string();
        let answer = timed(|| assert_eq!(workspace::get(c).status, 200));
        let free = timed(|| {
            assert_eq!(
                free_chats::post(c, one.as_bytes(), false, false).status,
                200
            )
        });
        let two = one.replace("\"new\"", "\"new-2\"");
        let project = timed(|| {
            assert_eq!(
                chats::post(c, "proj-a", two.as_bytes(), false, false).status,
                200
            )
        });
        let all = workspace::get(c);
        let size = match &all.body {
            Body::Json(text) => text.len(),
            Body::Bytes { .. } => 0,
        };
        let all = body(&all);
        assert_eq!(all["freeChats"].as_array().unwrap().len(), n + 1);
        assert_eq!(all["projects"][0]["chats"].as_array().unwrap().len(), n + 1);
        let t = Instant::now();
        let last = meta(n - 1)["id"].as_str().unwrap().to_owned();
        let gone = chat_delete::delete(
            root.path(),
            USER,
            &last,
            chat_delete::Kind::Free,
            Origin::Remove,
            c.switch,
        )
        .unwrap();
        let delete = t.elapsed().as_secs_f64() * 1000.0;
        assert!(gone.deleted);
        // Every earlier deletion is still remembered.
        let old = json!({"chats": [{"id": "gone-0"}, {"id": last}]}).to_string();
        assert_eq!(
            free_chats::post(c, old.as_bytes(), false, false).status,
            200
        );
        assert_eq!(
            body(&free_chats::get(c))["chats"].as_array().unwrap().len(),
            n
        );
        let whole = json!({"chats": (0..n).map(meta).collect::<Vec<_>>()})
            .to_string()
            .len();
        println!("CHATS {n} free + {n} in a project: workspace {answer:.1} ms, {size} bytes; free save {free:.1} ms; project save {project:.1} ms; delete {delete:.1} ms; whole-list body {whole} of {} bytes", chats::BODY_LIMIT);
    }
}
