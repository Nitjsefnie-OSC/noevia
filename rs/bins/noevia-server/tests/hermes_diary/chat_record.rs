//! Which of Novie's chats have read the Diary. The bridge, the chats and the Diary are made up.
use super::proof_v2::{collected, read, started};
use super::*;
use noevia_server::hermes_diary_bridge::{chats_never_read_diary, MAX_RECORDED_CHATS};
use std::path::PathBuf;

const MIN: i64 = 60_000;

fn record_file(dir: &Path, uid: &str) -> PathBuf {
    dir.join("users").join(uid).join("hermes-diary-chats.json")
}

fn lock_file(dir: &Path) -> PathBuf {
    dir.join("users")
        .join(OWNER_A)
        .join("hermes-diary-tainted.json")
}

fn json_of(file: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap()
}

/// The number Hermes gives a chat begun `minutes` ago.
fn chat(minutes: i64, n: u32) -> String {
    format!("api_{}_{n:08x}", (now_ms() - minutes * MIN) / 1000)
}

fn clean(b: &Booted, chats: &[&str]) -> bool {
    let chats: Vec<String> = chats.iter().map(|c| (*c).to_owned()).collect();
    chats_never_read_diary(&b.app, OWNER_A, &chats)
}

/// Rewrites the record as the server would have written it just now, changed by `edit`.
fn edit_record(dir: &Path, edit: impl FnOnce(&mut Value)) {
    let file = record_file(dir, OWNER_A);
    let mut v = json_of(&file);
    v["writtenAtMs"] = json!(now_ms());
    edit(&mut v);
    write_0600(&file, v.to_string().as_bytes());
}

/// As if the record had begun ten hours ago, with nothing but named marks since.
fn age(dir: &Path) {
    let then = now_ms() - 600 * MIN;
    edit_record(dir, |v| {
        v["runningSinceMs"] = json!(then);
        v["markedUntilMs"] = json!(then);
    });
}

/// Sets the last Diary read the lock's file knows of.
fn set_lock_read(dir: &Path, at: i64) {
    let mut v = json_of(&lock_file(dir));
    for group in ["tokens", "sessionLineages"] {
        for entry in v[group].as_object_mut().unwrap().values_mut() {
            entry["firstTaintedAtMs"] = json!(1);
            entry["lastReadAtMs"] = json!(at);
        }
    }
    write_0600(&lock_file(dir), v.to_string().as_bytes());
}

async fn aged(dir: &Path) -> (Booted, String) {
    let b = started(dir).await;
    let bearer = collected(&b).await;
    let first = read(&b, &bearer, Some(&chat(700, 0))).await;
    assert_eq!(first.status, 200, "{}", first.body);
    age(dir);
    (b, bearer)
}

#[tokio::test]
async fn a_read_with_a_number_marks_that_chat_and_no_other() {
    let d = tempfile::tempdir().unwrap();
    let (b, bearer) = aged(d.path()).await;
    let (reader, other) = (chat(60, 1), chat(60, 2));
    assert!(clean(&b, &[&reader]) && clean(&b, &[&other]));
    let r = read(&b, &bearer, Some(&reader)).await;
    assert!(r.status == 200 && r.body.contains(DIARY_MARKER));
    assert!(!clean(&b, &[&reader]));
    assert!(clean(&b, &[&other]));
    assert!(!clean(&b, &[&other, &reader]), "one parent marked");

    let file = record_file(d.path(), OWNER_A);
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(!text.contains(&reader) && !text.contains(DIARY_MARKER));
    let entry = json_of(&file)["chats"][sha256_hex(&reader)].clone();
    assert_eq!(entry.as_object().unwrap().len(), 2, "{entry}");
    assert!(entry["firstReadAtMs"].is_i64() && entry["lastReadAtMs"].is_i64());
    use std::os::unix::fs::PermissionsExt as _;
    let mode = std::fs::metadata(&file).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);

    // A second read keeps the first time.
    assert_eq!(read(&b, &bearer, Some(&reader)).await.status, 200);
    let again = json_of(&file)["chats"][sha256_hex(&reader)].clone();
    assert_eq!(again["firstReadAtMs"], entry["firstReadAtMs"]);
    assert!(again["lastReadAtMs"].as_i64() > entry["lastReadAtMs"].as_i64());
}

#[tokio::test]
async fn a_read_without_a_number_marks_every_chat_until_now() {
    let d = tempfile::tempdir().unwrap();
    let (b, bearer) = aged(d.path()).await;
    let (old, young) = (chat(60, 1), chat(1, 2));
    assert!(clean(&b, &[&old, &young]));
    let before = now_ms();
    let r = read(&b, &bearer, None).await;
    assert!(r.status == 200 && r.body.contains(DIARY_MARKER));
    assert!(!clean(&b, &[&old]) && !clean(&b, &[&young]));
    let until = json_of(&record_file(d.path(), OWNER_A))["markedUntilMs"].clone();
    assert!((before..=now_ms()).contains(&until.as_i64().unwrap()));
}

/// A grant without a device key signs nothing: a number beside it is not believed.
#[tokio::test]
async fn an_unsigned_number_marks_every_chat_too() {
    let d = tempfile::tempdir().unwrap();
    let (b, _) = aged(d.path()).await;
    let (named, other) = (chat(60, 1), chat(60, 2));
    let (_, timed, r) = unlock_and_read_months(&b, "timed", TOK_A2_LOCAL, SVC_A2_LOCAL).await;
    assert_eq!(r.status, 200, "{}", r.body);
    age(d.path());
    assert!(clean(&b, &[&other]));
    let mut headers = bridge_hdrs(&timed, "timed", SVC_A2_LOCAL);
    headers.push(proof_v2::chat_header(&named));
    let r = send(b.internal_addr, "GET", READ_MONTHS, &headers, "").await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(!clean(&b, &[&named]) && !clean(&b, &[&other]));
    let chats = json_of(&record_file(d.path(), OWNER_A))["chats"].clone();
    assert!(chats.get(sha256_hex(&named)).is_none());
}

#[tokio::test]
async fn no_text_goes_out_when_the_record_cannot_be_written() {
    let d = tempfile::tempdir().unwrap();
    let (b, bearer) = aged(d.path()).await;
    let file = record_file(d.path(), OWNER_A);
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    let other = chat(60, 2);
    for id in [Some(chat(60, 1)), None] {
        let r = read(&b, &bearer, id.as_deref()).await;
        assert_eq!(r.json()["error"], "chat_record_failed", "{}", r.body);
        assert_eq!(r.status, 500);
        assert!(!r.body.contains(DIARY_MARKER));
        assert!(!clean(&b, &[&other]));
    }
    std::fs::remove_dir(&file).unwrap();
    let r = read(&b, &bearer, Some(&chat(60, 1))).await;
    assert!(r.status == 200 && r.body.contains(DIARY_MARKER));
    assert!(!clean(&b, &[&other]), "it began while nothing was written");
}

#[tokio::test]
async fn a_broken_or_unreadable_record_marks_every_chat() {
    use std::os::unix::fs::PermissionsExt as _;
    let d = tempfile::tempdir().unwrap();
    let (b, bearer) = aged(d.path()).await;
    let file = record_file(d.path(), OWNER_A);
    let id = chat(60, 1);
    let good = std::fs::read_to_string(&file).unwrap();
    assert!(clean(&b, &[&id]));
    let mut newer = json_of(&file);
    newer["version"] = json!(2);
    let mut extra = json_of(&file);
    extra["x"] = json!(1);
    let mut bad_hash = json_of(&file);
    bad_hash["chats"]["zz"] = json!({"firstReadAtMs": 1, "lastReadAtMs": 1});
    let twice = good.replacen('{', r#"{"version":1,"#, 1);
    for bad in [
        String::new(),
        "{".to_owned(),
        newer.to_string(),
        extra.to_string(),
        bad_hash.to_string(),
        twice,
    ] {
        write_0600(&file, bad.as_bytes());
        assert!(!clean(&b, &[&id]), "{bad}");
    }
    write_0600(&file, good.as_bytes());
    assert!(clean(&b, &[&id]));
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(!clean(&b, &[&id]), "anyone may read it");
    std::fs::remove_file(&file).unwrap();
    assert!(!clean(&b, &[&id]), "missing");

    // The next read still works, and begins a record that marks every chat until now.
    write_0600(&file, b"{");
    let r = read(&b, &bearer, Some(&chat(60, 2))).await;
    assert!(r.status == 200 && r.body.contains(DIARY_MARKER));
    assert!(!clean(&b, &[&id]));
    let since = json_of(&file)["runningSinceMs"].as_i64().unwrap();
    assert!(now_ms() - since < MIN);
    // A lock's file nobody can read tells nothing either.
    age(d.path());
    assert!(clean(&b, &[&id]));
    write_0600(&lock_file(d.path()), b"{");
    assert!(!clean(&b, &[&id]));
}

#[tokio::test]
async fn it_lasts_across_a_restart_and_starts_by_itself() {
    let d = tempfile::tempdir().unwrap();
    let (b, bearer) = aged(d.path()).await;
    let (reader, other) = (chat(60, 1), chat(60, 2));
    assert_eq!(read(&b, &bearer, Some(&reader)).await.status, 200);
    let before = std::fs::read(record_file(d.path(), OWNER_A)).unwrap();
    drop(b);
    let b = boot_with_grants(d.path(), Some("token"), None, true).await;
    assert_eq!(
        std::fs::read(record_file(d.path(), OWNER_A)).unwrap(),
        before
    );
    assert!(!clean(&b, &[&reader]) && clean(&b, &[&other]));
    drop(b);

    // The first start with this version, or after the file was lost: everything until now.
    std::fs::remove_file(record_file(d.path(), OWNER_A)).unwrap();
    let b = boot_with_grants(d.path(), Some("token"), None, true).await;
    assert!(!clean(&b, &[&reader]) && !clean(&b, &[&other]));
    age(d.path());
    assert!(clean(&b, &[&other]), "a chat begun since");
}

#[tokio::test]
async fn a_full_record_marks_more_and_never_less() {
    let d = tempfile::tempdir().unwrap();
    let (b, bearer) = aged(d.path()).await;
    // Full: read one by one, 9 hours ago and later, each begun a minute before it read.
    let ids: Vec<String> = (0..MAX_RECORDED_CHATS)
        .map(|i| chat(541 - i64::try_from(i).unwrap(), 9))
        .collect();
    edit_record(d.path(), |v| {
        let chats = ids.iter().enumerate().map(|(i, id)| {
            let at = now_ms() - (540 - i64::try_from(i).unwrap()) * MIN;
            let reads = json!({"firstReadAtMs": at, "lastReadAtMs": at});
            (sha256_hex(id), reads)
        });
        v["chats"] = Value::Object(chats.collect());
    });
    let (before_all, between) = (chat(560, 1), chat(500, 1));
    assert!(clean(&b, &[&before_all]) && clean(&b, &[&between]));
    // One that is in it already needs no room.
    assert_eq!(read(&b, &bearer, Some(&ids[0])).await.status, 200);
    assert!(clean(&b, &[&before_all]));

    let newcomer = chat(2, 3);
    let r = read(&b, &bearer, Some(&newcomer)).await;
    assert!(r.status == 200 && r.body.contains(DIARY_MARKER));
    let chats = json_of(&record_file(d.path(), OWNER_A))["chats"].clone();
    assert_eq!(chats.as_object().unwrap().len(), MAX_RECORDED_CHATS);
    assert!(chats.get(sha256_hex(&ids[0])).is_none(), "the oldest went");
    for id in ids.iter().chain([&newcomer]) {
        assert!(!clean(&b, &[id]), "{id}");
    }
    assert!(!clean(&b, &[&before_all]));
    assert!(clean(&b, &[&between]));
}

/// An older version reads, writes the lock's file and knows nothing of the record.
#[tokio::test]
async fn reads_of_an_older_version_mark_every_chat_until_then() {
    let d = tempfile::tempdir().unwrap();
    let (b, bearer) = aged(d.path()).await;
    let (during, since) = (chat(90, 1), chat(30, 1));
    let hour_ago = now_ms() - 60 * MIN;
    set_lock_read(d.path(), hour_ago);
    edit_record(d.path(), |v| v["lastReadAtMs"] = json!(hour_ago));
    assert!(clean(&b, &[&during]) && clean(&b, &[&since]), "no gap");

    edit_record(d.path(), |v| v["lastReadAtMs"] = json!(hour_ago - 60 * MIN));
    assert!(!clean(&b, &[&during]));
    assert!(clean(&b, &[&since]));
    // The next read keeps that, when both files agree again.
    assert_eq!(read(&b, &bearer, Some(&chat(2, 2))).await.status, 200);
    assert!(!clean(&b, &[&during]));
    assert!(clean(&b, &[&since]));

    // Without the lock's file nothing tells what was read meanwhile.
    std::fs::remove_file(lock_file(d.path())).unwrap();
    assert!(!clean(&b, &[&since]));
}

/// The record and the lock's file agree, but both came back from a copy: reads after it are lost.
#[tokio::test]
async fn a_record_put_back_from_a_copy_marks_every_chat_until_then() {
    let d = tempfile::tempdir().unwrap();
    let (b, bearer) = aged(d.path()).await;
    let id = chat(6, 1);
    assert!(clean(&b, &[&id]));
    edit_record(d.path(), |v| v["writtenAtMs"] = json!(now_ms() - 300 * MIN));
    assert!(!clean(&b, &[&id]));
    assert_eq!(read(&b, &bearer, Some(&chat(2, 2))).await.status, 200);
    assert!(!clean(&b, &[&id]), "and the next read keeps that");
}

#[tokio::test]
async fn only_a_number_that_tells_when_its_chat_began_can_be_unmarked() {
    let d = tempfile::tempdir().unwrap();
    let (b, _) = aged(d.path()).await;
    let good = chat(60, 1);
    assert!(clean(&b, &[&good]));
    let begun = good.split('_').nth(1).unwrap().to_owned();
    let ms = format!("api_{begun}000_00000001");
    let no_tail = format!("api_{begun}");
    let long_tail = format!("api_{begun}_000000012");
    let upper = format!("api_{begun}_0000000A");
    let (before, ahead) = (chat(601, 1), chat(-30, 1));
    for bad in [
        "",
        "api_",
        "20261224_130000_abcdef",
        "cron_job-1_20261224_130000",
        "00000000-0000-4000-8000-000000000001",
        &ms,
        &no_tail,
        &long_tail,
        &upper,
        &before,
        &ahead,
    ] {
        assert!(!clean(&b, &[bad]), "{bad}");
        assert!(!clean(&b, &[&good, bad]), "{bad}");
    }
    assert!(!clean(&b, &[]));
}

#[tokio::test]
async fn another_account_is_not_touched() {
    let d = tempfile::tempdir().unwrap();
    let (b, bearer) = aged(d.path()).await;
    let id = chat(60, 1);
    // The other account has a record of its own, as old and as empty.
    let mut own = json_of(&record_file(d.path(), OWNER_A));
    own["chats"] = json!({});
    own["lastReadAtMs"] = json!(0);
    let file = record_file(d.path(), OWNER_B);
    write_0600(&file, own.to_string().as_bytes());
    let before = std::fs::read(&file).unwrap();
    let theirs = |uid: &str| chats_never_read_diary(&b.app, uid, std::slice::from_ref(&id));
    assert!(theirs(OWNER_B));
    for chat in [Some(id.as_str()), None] {
        assert_eq!(read(&b, &bearer, chat).await.status, 200);
    }
    assert!(!theirs(OWNER_A));
    assert!(theirs(OWNER_B));
    assert_eq!(std::fs::read(&file).unwrap(), before);
    assert!(!theirs("nobody") && !theirs("../x"));
}

#[tokio::test]
async fn the_audit_says_only_whether_a_number_came() {
    let d = tempfile::tempdir().unwrap();
    let (b, bearer) = aged(d.path()).await;
    let id = chat(60, 1);
    assert_eq!(read(&b, &bearer, None).await.status, 200);
    assert_eq!(read(&b, &bearer, Some(&id)).await.status, 200);
    let audit = owner_call(&b, "GET", "audit", COOKIE_A, Value::Null).await;
    let doc = audit.json();
    let rows = doc["entries"].as_array().unwrap();
    let came: Vec<&Value> = rows
        .iter()
        .filter(|e| e["eventType"] == "read")
        .map(|e| &e["chatNumberCame"])
        .collect();
    assert_eq!(came, [&json!(true), &json!(false), &json!(true)]);
    let log = d.path().join("users").join(OWNER_A);
    let log = std::fs::read_to_string(log.join("hermes-diary-audit.jsonl")).unwrap();
    for secret in [id.as_str(), &sha256_hex(&id)[..12], DIARY_MARKER] {
        assert!(!audit.body.contains(secret) && !log.contains(secret));
    }
}
