//! `GET /api/diary/on-this-day`: date matching (Feb 29, zone edges), isolation between people and the failure answers,
//! against a synthetic sidecar that holds a synthetic Diary per person. No real Diary is read; every text below is invented.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
mod support;

use bytes::Bytes;
use chrono::DateTime;
use http_body_util::Full;
use js_json::{wtf16, JValue};
use server_diary::{Reply, ReplyBody, Request, Route};
use support::*;

fn at(rfc3339: &str) -> i64 {
    DateTime::parse_from_rfc3339(rfc3339).unwrap().timestamp_millis()
}

fn body(reply: &Reply) -> JValue {
    let ReplyBody::Json(text) = &reply.body else {
        panic!("not json")
    };
    wtf16::parse(text).unwrap()
}

fn days(reply: &Reply) -> Vec<String> {
    let JValue::Arr(entries) = body(reply).get("entries").clone() else {
        panic!("no entries")
    };
    entries.iter().map(|e| e.get("day").as_str().unwrap().to_owned()).collect()
}

/// The synthetic Diaries: one month log per (person, month). MEMBER and OTHER both wrote on Dec 14 of 2025.
fn log(person: &str, month: &str) -> Option<&'static str> {
    match (person, month) {
        (MEMBER, "2025-12") => Some("# 2025-12-14\n\nA synthetic walk by the harbour with a thermos of tea.\n\n# 2025-12-15\n\nSynthetic: the day after.\n"),
        (MEMBER, "2024-12") => Some("# 2024-12-14\n\n## Morning\n- Wrote the synthetic outline\n"),
        (MEMBER, "2023-12") => Some("# 2023-12-13\n\nNot the 14th.\n\n# 2023-12-14\n\n"),
        (MEMBER, "2026-12") => Some("# 2026-12-14\n\nThis year is not an earlier year.\n"),
        (MEMBER, "2024-02") => Some("# 2024-02-28\n\nSynthetic: the day before the leap day.\n\n# 2024-02-29\n\nSynthetic leap day dinner.\n"),
        (MEMBER, "2025-02") => Some("# 2025-02-28\n\nSynthetic: a plain February day.\n"),
        (OTHER, "2025-12") => Some("# 2025-12-14\n\nOTHER-PERSON-PRIVATE-TEXT must never reach another account.\n"),
        (OTHER, "2022-12") => Some("# 2022-12-14\n\nOTHER-PERSON-SECOND-ENTRY.\n"),
        _ => None,
    }
}

fn months_of(person: &str) -> &'static str {
    match person {
        MEMBER => r#"{"months":[{"id":"2026-12"},{"id":"2025-12"},{"id":"2024-12"},{"id":"2023-12"},{"id":"2025-11"},{"id":"2024-02"},{"id":"2025-02"}]}"#,
        _ => r#"{"months":[{"id":"2025-12"},{"id":"2022-12"}]}"#,
    }
}

async fn stub() -> Stub {
    Stub::start(|seen, _| {
        let person = seen.header("x-cowork-user-id").unwrap_or("").to_owned();
        match seen.path() {
            "/api/months" => Out::json(200, months_of(&person)),
            "/api/day" => {
                let month = seen.query().strip_prefix("month=").unwrap_or("");
                match log(&person, month) {
                    Some(text) => Out::json(
                        200,
                        &wtf16::stringify(&JValue::obj([("log", JValue::Str(text.to_owned()))])).unwrap(),
                    ),
                    None => Out::json(200, r#"{"log":""}"#),
                }
            }
            _ => Out::json(404, r#"{"error":"not found"}"#),
        }
    })
    .await
}

/// With a fixed `now` the clock is injected; with an empty one the request goes through `serve` (and the real clock).
async fn ask(stub: &Stub, person: &str, diary_on: bool, now: &str, query: &str) -> Reply {
    let world = World::new(&[]);
    let d = diary(stub, TENANT_KEY);
    let ctx = world.ctx(person, diary_on);
    if now.is_empty() {
        return d
            .serve(
                Route::OnThisDay,
                ctx,
                Request { method: "GET".into(), target: format!("/api/diary/on-this-day{query}"), content_length: None },
                Full::new(Bytes::new()),
            )
            .await;
    }
    let tz = query.strip_prefix("?tz=");
    d.on_this_day_at(&ctx, tz, at(now)).await
}

#[tokio::test]
async fn returns_the_same_month_and_day_of_earlier_years_newest_first_with_excerpts() {
    let s = stub().await;
    let r = ask(&s, MEMBER, true, "2026-12-14T12:00:00Z", "?tz=UTC").await;
    assert_eq!(r.status, 200);
    let b = body(&r);
    assert_eq!(b.get("today").as_str(), Some("2026-12-14"));
    assert_eq!(b.get("timezone").as_str(), Some("UTC"));
    assert_eq!(days(&r), ["2025-12-14", "2024-12-14"], "this year, other days and a heading-only day are left out");
    let JValue::Arr(entries) = b.get("entries").clone() else { panic!() };
    assert_eq!(entries[0].get("year").as_num(), Some(2025.0));
    assert_eq!(entries[0].get("excerpt").as_str(), Some("A synthetic walk by the harbour with a thermos of tea."));
    assert_eq!(entries[1].get("excerpt").as_str(), Some("Morning Wrote the synthetic outline"));
}

#[tokio::test]
async fn the_date_is_computed_in_the_callers_zone() {
    let s = stub().await;
    // 23:30Z on Dec 14 is already Dec 15 in Auckland: the entry from Dec 15 of 2025 is "on this day" there.
    let r = ask(&s, MEMBER, true, "2026-12-14T23:30:00Z", "?tz=Pacific/Auckland").await;
    assert_eq!(body(&r).get("today").as_str(), Some("2026-12-15"));
    assert_eq!(days(&r), ["2025-12-15"]);
    let r = ask(&s, MEMBER, true, "2026-12-14T23:30:00Z", "?tz=UTC").await;
    assert_eq!(days(&r), ["2025-12-14", "2024-12-14"]);
    // 00:30Z on the 15th is still the 14th in New York.
    let r = ask(&s, MEMBER, true, "2026-12-15T00:30:00Z", "?tz=America/New_York").await;
    assert_eq!(body(&r).get("today").as_str(), Some("2026-12-14"));
    assert_eq!(days(&r), ["2025-12-14", "2024-12-14"]);
    // No zone named: UTC.
    let r = ask(&s, MEMBER, true, "2026-12-14T23:30:00Z", "").await;
    assert_eq!(body(&r).get("timezone").as_str(), Some("UTC"));
}

#[tokio::test]
async fn an_unknown_zone_is_a_400_not_a_guess() {
    let s = stub().await;
    let r = ask(&s, MEMBER, true, "2026-12-14T12:00:00Z", "?tz=Mars/Base").await;
    assert_eq!(r.status, 400);
    assert!(s.requests().is_empty(), "nothing is read for a request that cannot be answered");
}

#[tokio::test]
async fn leap_day_entries_follow_the_feb_29_rule() {
    let s = stub().await;
    // Leap year, Feb 29: only the leap-day entry.
    let r = ask(&s, MEMBER, true, "2028-02-29T12:00:00Z", "?tz=UTC").await;
    assert_eq!(days(&r), ["2024-02-29"]);
    // Leap year, Feb 28: the 28ths only.
    let r = ask(&s, MEMBER, true, "2028-02-28T12:00:00Z", "?tz=UTC").await;
    assert_eq!(days(&r), ["2025-02-28", "2024-02-28"]);
    // Common year, Feb 28: the 28ths and the leap-day entry (there is no Feb 29 to show it on).
    let r = ask(&s, MEMBER, true, "2027-02-28T12:00:00Z", "?tz=UTC").await;
    assert_eq!(days(&r), ["2025-02-28", "2024-02-29", "2024-02-28"]);
    // Common year, Mar 1: no February month is read at all.
    let before = s.requests().len();
    let r = ask(&s, MEMBER, true, "2027-03-01T12:00:00Z", "?tz=UTC").await;
    assert_eq!(days(&r), Vec::<String>::new());
    assert!(s.requests()[before..].iter().all(|q| q.path() == "/api/months"));
    // A zone ahead of UTC reaches Feb 29 first: 2028-02-28T20:00Z is Feb 29 in Auckland.
    let r = ask(&s, MEMBER, true, "2028-02-28T20:00:00Z", "?tz=Pacific/Auckland").await;
    assert_eq!(days(&r), ["2024-02-29"]);
}

#[tokio::test]
async fn a_person_only_ever_gets_their_own_entries() {
    let s = stub().await;
    let mine = ask(&s, MEMBER, true, "2026-12-14T12:00:00Z", "?tz=UTC").await;
    let theirs = ask(&s, OTHER, true, "2026-12-14T12:00:00Z", "?tz=UTC").await;
    let ReplyBody::Json(mine_text) = &mine.body else { panic!() };
    let ReplyBody::Json(theirs_text) = &theirs.body else { panic!() };
    assert!(!mine_text.contains("OTHER-PERSON"), "no text of another account: {mine_text}");
    assert!(!theirs_text.contains("harbour"), "and not the other way round");
    assert_eq!(days(&theirs), ["2025-12-14", "2022-12-14"]);
    // A query that names another person changes nothing: the call goes out as the caller, and the query is not forwarded.
    let before = s.requests().len();
    let forged = ask(&s, MEMBER, true, "", &format!("?tz=UTC&user={OTHER}&user_id={OTHER}")).await;
    assert_eq!(forged.status, 200);
    let ReplyBody::Json(forged_text) = &forged.body else { panic!() };
    assert!(!forged_text.contains("OTHER-PERSON"));
    let fresh = &s.requests()[before..];
    assert!(!fresh.is_empty());
    assert!(fresh.iter().all(|q| q.header("x-cowork-user-id") == Some(MEMBER)));
    assert!(fresh.iter().all(|q| !q.query().contains("user")));
}

#[tokio::test]
async fn without_the_diary_add_on_it_is_a_404_and_reads_nothing() {
    let s = stub().await;
    let r = ask(&s, MEMBER, false, "", "?tz=UTC").await;
    assert_eq!(r.status, 404);
    assert!(s.requests().is_empty());
    let r = ask(&s, MEMBER, false, "2026-12-14T12:00:00Z", "?tz=UTC").await;
    assert_eq!(r.status, 404);
    assert!(s.requests().is_empty());
}

#[tokio::test]
async fn only_get_is_allowed() {
    let s = stub().await;
    let world = World::new(&[]);
    let d = diary(&s, TENANT_KEY);
    for method in ["POST", "PUT", "DELETE"] {
        let r = d
            .serve(
                Route::OnThisDay,
                world.ctx(MEMBER, true),
                Request { method: method.into(), target: "/api/diary/on-this-day".into(), content_length: None },
                Full::new(Bytes::new()),
            )
            .await;
        assert_eq!(r.status, 405, "{method}");
    }
    assert!(s.requests().is_empty());
}

#[tokio::test]
async fn a_diary_with_nothing_from_this_day_is_an_empty_list_not_an_error() {
    let s = Stub::start(|_, _| Out::json(200, r#"{"months":[]}"#)).await;
    let r = ask(&s, MEMBER, true, "2026-12-14T12:00:00Z", "?tz=UTC").await;
    assert_eq!(r.status, 200);
    assert_eq!(days(&r), Vec::<String>::new());
    // A sidecar with no months route yet is a Diary with no months.
    let s = Stub::start(|_, _| Out::json(404, r#"{"error":"nope"}"#)).await;
    let r = ask(&s, MEMBER, true, "2026-12-14T12:00:00Z", "?tz=UTC").await;
    assert_eq!(r.status, 200);
    assert_eq!(days(&r), Vec::<String>::new());
}

#[tokio::test]
async fn a_failing_diary_is_an_error_never_an_empty_list() {
    for (status, expect) in [(503u16, 503u16), (502, 503), (403, 403), (401, 401)] {
        let s = Stub::start(move |_, _| Out::json(status, r#"{"detail":"x"}"#)).await;
        let r = ask(&s, MEMBER, true, "2026-12-14T12:00:00Z", "?tz=UTC").await;
        assert_eq!(r.status, expect, "months {status}");
    }
    // A month that fails to read after the list answered is not skipped quietly.
    let s = Stub::start(|seen, _| {
        if seen.path() == "/api/months" {
            Out::json(200, r#"{"months":[{"id":"2025-12"}]}"#)
        } else {
            Out::json(500, r#"{"detail":"boom"}"#)
        }
    })
    .await;
    let r = ask(&s, MEMBER, true, "2026-12-14T12:00:00Z", "?tz=UTC").await;
    assert_eq!(r.status, 500);
    let ReplyBody::Json(text) = &r.body else { panic!() };
    assert!(!text.contains("boom"), "the sidecar's own words are not passed on");
}

#[tokio::test]
async fn excerpts_are_cut_and_the_answer_is_capped() {
    let long = "word ".repeat(200);
    let s = Stub::start(move |seen, _| match seen.path() {
        "/api/months" => {
            let ids: Vec<String> = (1990..2026).map(|y| format!(r#"{{"id":"{y}-12"}}"#)).collect();
            Out::json(200, &format!(r#"{{"months":[{}]}}"#, ids.join(",")))
        }
        _ => {
            let month = seen.query().strip_prefix("month=").unwrap().to_owned();
            Out::json(200, &format!(r##"{{"log":"# {month}-14\n\n{long}\n"}}"##))
        }
    })
    .await;
    let r = ask(&s, MEMBER, true, "2026-12-14T12:00:00Z", "?tz=UTC").await;
    let JValue::Arr(entries) = body(&r).get("entries").clone() else { panic!() };
    assert_eq!(entries.len(), 12, "at most twelve cards");
    assert_eq!(entries[0].get("year").as_num(), Some(2025.0), "newest first");
    let excerpt = entries[0].get("excerpt").as_str().unwrap();
    assert!(excerpt.ends_with('\u{2026}') && excerpt.chars().count() <= 201);
    assert!(s.requests().iter().filter(|q| q.path() == "/api/day").count() <= 40);
}
