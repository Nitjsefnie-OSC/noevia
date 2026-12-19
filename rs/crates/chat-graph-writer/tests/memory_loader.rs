#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
//! The loader: Brain graph pages -> memory views, through the existing reader. Synthetic pages only.
mod memory_support;
use chat_graph_writer::memory::*;
use chat_graph_writer::scope::Target;
use chat_graph_writer::{GraphReader, ReadLimits};
use memory_support::*;
use std::fs;
use std::path::Path;

const T: i64 = 1_794_968_700_000; // 2026-11-18T02:25:00Z
const DAY0: i64 = 1_794_960_000_000; // 2026-11-18T00:00:00Z

fn put(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, text).unwrap();
}

fn graph() -> tempfile::TempDir {
    let t = tempfile::tempdir().unwrap();
    let r = t.path();
    put(
        r,
        "pages/Profile.md",
        "title:: Profile\npinned:: true\n\n- Maren prefers metric units\n  noevia-owned:: prof-1\n",
    );
    put(r, "pages/Garden notes.md", "title:: Garden notes\nupdated:: 2026-11-18T02:25:00Z\n\n- Compost heap turns every second Sunday\n- Tomato seedlings need 14 hours of grow light\n");
    put(r, "pages/Tomato run.md", "title:: Tomato run\ntype:: chat\nnoevia-chat:: aaaa\nupdated:: 2026-11-18T02:25:00Z\n\n- user: how long for seedlings\n  noevia-owned:: m1\n");
    put(r, "pages/Today chat.md", "title:: Today chat\ntype:: chat\nnoevia-chat:: bbbb\n\n- user: what about the lemon tree\n  noevia-owned:: m2\n");
    put(r, "pages/Corrections.md", "title:: Corrections\ntype:: memory-log\nlog-kind:: corrections\n\n- Never schedule watering before sunrise\n  noevia-owned:: corr-1\n");
    put(r, "pages/Tools.md", "title:: Tools\nlog-kind:: tools\n\n- The soil probe needs recalibration after battery swaps\n");
    put(
        r,
        "pages/Shed.md",
        "title:: Shed\ntype:: project\nnoevia-project:: cccc\n\n- [[Tomato run]]\n",
    );
    put(
        r,
        "journals/2026_11_18.md",
        "- Repotted the lemon tree after the cold snap\n",
    );
    t
}

fn load(root: &Path, owner: &str, scope: Target, max_pages: usize) -> Loaded {
    let reader = GraphReader::open(root).unwrap();
    let cfg = LoadConfig {
        owner,
        scope,
        current_chat: Some("today chat"),
        max_item_chars: 2000,
    };
    load_graph(&reader, &cfg, &ReadLimits::default(), max_pages)
}

fn find<'a>(l: &'a Loaded, needle: &str) -> &'a Item {
    l.items
        .iter()
        .find(|i| i.text.contains(needle))
        .unwrap_or_else(|| panic!("no item with {needle}"))
}

#[test]
fn each_page_becomes_the_kind_of_the_store_it_is() {
    let g = graph();
    let l = load(g.path(), A, Target::Global, 100);
    let kind = |n: &str| (find(&l, n).kind, find(&l, n).prov.source);
    assert_eq!(kind("metric units"), (Kind::Personal, Source::Profile));
    assert_eq!(kind("Compost heap"), (Kind::Semantic, Source::TopicPage));
    assert_eq!(
        kind("how long for seedlings"),
        (Kind::Episodic, Source::PastChat)
    );
    assert_eq!(kind("lemon tree after"), (Kind::Episodic, Source::Journal));
    assert_eq!(
        kind("what about the lemon"),
        (Kind::Working, Source::ChatPage),
        "the current chat is working memory"
    );
    assert_eq!(
        kind("before sunrise"),
        (Kind::Reflective, Source::CorrectionLog)
    );
    assert_eq!(kind("soil probe"), (Kind::Procedural, Source::ToolLog));
    assert_eq!(kind("[[Tomato run]]"), (Kind::Project, Source::ProjectPage));
    assert!(
        find(&l, "metric units").pinned,
        "a pinned page pins its blocks"
    );
    assert!(!find(&l, "Compost").pinned);
    assert_eq!(l.skipped, 0);
}

#[test]
fn provenance_names_the_owner_scope_time_and_store() {
    let g = graph();
    let l = load(g.path(), A, Target::Project("proj-1".into()), 100);
    for i in &l.items {
        assert_eq!(i.prov.owner, A);
        assert_eq!(i.prov.scope, Target::Project("proj-1".into()));
    }
    assert_eq!(find(&l, "Compost").prov.at_ms, T, "the page's updated::");
    assert_eq!(
        find(&l, "lemon tree after").prov.at_ms,
        DAY0,
        "a journal's own day"
    );
    assert_eq!(
        find(&l, "before sunrise").prov.at_ms,
        0,
        "unknown time is 0, never invented"
    );
    // in a project scope a plain page is project memory
    assert_eq!(find(&l, "Compost").kind, Kind::Project);
}

#[test]
fn the_layer_properties_in_a_block_are_read_and_a_tombstone_has_no_text() {
    let t = tempfile::tempdir().unwrap();
    put(
        t.path(),
        "pages/Facts.md",
        concat!(
            "title:: Facts\n\n",
            "- The shed door is blue\n  noevia-owned:: d1\n  subject:: shed door\n  at:: 1000\n",
            "- The shed door is green\n  noevia-owned:: d2\n  subject:: Shed Door\n  at:: 2000\n",
            "- Old tip\n  noevia-owned:: s1\n  status:: superseded\n  superseded-by:: s2\n",
            "- New tip\n  noevia-owned:: s2\n  at:: 3000\n",
            "- (forgotten)\n  noevia-owned:: x1\n  status:: deleted\n  deleted-at:: 4000\n",
            "- Short lived\n  noevia-owned:: e1\n  expires:: 5000\n",
        ),
    );
    let l = load(t.path(), A, Target::Global, 10);
    let mut v = MemoryView::new();
    for i in l.items {
        v.insert(i).unwrap();
    }
    let (c, s) = (caller(), settings());
    let ask = |text: &str, now: i64| {
        v.search(&Query {
            viewer: A,
            caller: &c,
            settings: &s,
            text,
            now_ms: now,
            limit: 10,
            kinds: None,
        })
        .into_iter()
        .map(|h| h.text)
        .collect::<Vec<_>>()
    };
    assert_eq!(
        ask("shed door", 10_000),
        ["The shed door is green"],
        "newest record wins the conflict"
    );
    assert_eq!(
        ask("tip", 10_000),
        ["New tip"],
        "a superseded block is not retrieved"
    );
    assert!(
        ask("forgotten", 10_000).is_empty(),
        "a tombstone has no text"
    );
    assert_eq!(ask("short lived", 4_000), ["Short lived"]);
    assert!(ask("short lived", 6_000).is_empty(), "expired");
}

#[test]
fn unsafe_files_are_skipped_and_counted_and_their_text_never_loads() {
    let t = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("secret.md"), "- OUTSIDE-MARKER\n").unwrap();
    put(t.path(), "pages/Real.md", "- A real page about hives\n");
    fs::create_dir_all(t.path().join("pages")).unwrap();
    std::os::unix::fs::symlink(
        outside.path().join("secret.md"),
        t.path().join("pages/Link.md"),
    )
    .unwrap();
    let l = load(t.path(), A, Target::Global, 10);
    assert!(l.items.iter().all(|i| !i.text.contains("OUTSIDE-MARKER")));
    assert!(l.items.iter().any(|i| i.text.contains("hives")));
    assert!(l.skipped >= 1);
}

#[test]
fn the_page_cap_truncates_and_says_so() {
    let t = tempfile::tempdir().unwrap();
    for n in 0..5 {
        put(
            t.path(),
            &format!("pages/P{n}.md"),
            &format!("- Fact number {n}\n"),
        );
    }
    let l = load(t.path(), A, Target::Global, 2);
    assert_eq!(l.items.len(), 2);
    assert!(l.truncated);
    let all = load(t.path(), A, Target::Global, 100);
    assert_eq!((all.items.len(), all.truncated), (5, false));
}

#[test]
fn two_accounts_with_the_same_block_keys_stay_apart_in_one_view() {
    let ga = graph();
    let gb = tempfile::tempdir().unwrap();
    put(
        gb.path(),
        "pages/Profile.md",
        "title:: Profile\n\n- Quince jam needs two lemons\n  noevia-owned:: prof-1\n",
    );
    let (la, lb) = (
        load(ga.path(), A, Target::Global, 100),
        load(gb.path(), B, Target::Global, 100),
    );
    let mut v = MemoryView::new();
    for i in la.items.into_iter().chain(lb.items) {
        v.insert(i).unwrap(); // same `prof-1` key, no IdTaken
    }
    let (c, s) = (caller(), settings());
    let ask = |viewer: &str, text: &str| {
        v.search(&Query {
            viewer,
            caller: &c,
            settings: &s,
            text,
            now_ms: NOW,
            limit: 10,
            kinds: None,
        })
        .into_iter()
        .map(|h| h.text)
        .collect::<Vec<_>>()
    };
    assert_eq!(ask(B, "quince jam lemons"), ["Quince jam needs two lemons"]);
    assert!(ask(A, "quince jam lemons").is_empty());
    assert!(ask(B, "maren metric units").is_empty());
    assert_eq!(ask(A, "maren metric units"), ["Maren prefers metric units"]);
}

#[test]
fn a_loaded_graph_answers_from_its_pages_and_abstains_without_them() {
    let g = graph();
    let l = load(g.path(), A, Target::Global, 100);
    let mut v = MemoryView::new();
    for i in l.items {
        v.insert(i).unwrap();
    }
    let (c, s) = (caller(), settings());
    let ask = |text: &str| {
        let hits = v.search(&Query {
            viewer: A,
            caller: &c,
            settings: &s,
            text,
            now_ms: NOW,
            limit: 5,
            kinds: None,
        });
        answer(&hits, &AnswerConfig::default())
    };
    match ask("how many hours of grow light do tomato seedlings need") {
        Answer::Grounded { text, citations } => {
            assert!(text.contains("14 hours"));
            assert_eq!(citations.len(), 1);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        ask("what is the boiler model"),
        Answer::Abstain(Abstain::NoEvidence)
    );
}
