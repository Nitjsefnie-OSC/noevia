#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
use super::*;

const A: &str = "qa-user-a";
const B: &str = "qa-user-b";

fn store() -> (tempfile::TempDir, Store) {
    let d = tempfile::tempdir().unwrap();
    let s = Store::open(d.path()).unwrap();
    (d, s)
}

#[test]
fn user_b_never_reads_or_changes_user_as_rows() {
    let (_d, s) = store();
    let run = s
        .create_run(A, "brief", "manual", "brief", "QA brief", 1000)
        .unwrap()
        .unwrap();
    let item = s
        .add_feed(
            A,
            NewFeed {
                run_id: Some(&run),
                kind: "briefing",
                channel: "brief",
                title: "QA",
                body: &json!({"points":["x"]}),
            },
            1000,
        )
        .unwrap();
    s.audit(
        A,
        1000,
        &Audit {
            run_id: Some(&run),
            actor: "user",
            action: "run.start",
            target: None,
            outcome: "ok",
            detail_code: None,
        },
    )
    .unwrap();
    assert!(s.run(B, &run).unwrap().is_none());
    assert!(s.runs(B, None, None, 50).unwrap().is_empty());
    assert!(s.events(B, &run).unwrap().is_empty());
    assert!(s.feed(B, None, None, 50).unwrap().is_empty());
    assert!(s.audit_entries(B, None, 50).unwrap().is_empty());
    assert!(!s.mark_feed(B, &item, false, 2000).unwrap());
    assert!(!s.mark_feed(B, &item, true, 2000).unwrap());
    assert_eq!(s.archive(B, &run, true).unwrap(), None);
    assert!(!s.set_state(B, &run, "running", None, 2000).unwrap());
    assert!(!s.finish(B, &run, "cancelled", None, 2000).unwrap());
    assert!(s
        .states_of(B, std::slice::from_ref(&run))
        .unwrap()
        .is_empty());
    assert_eq!(s.counts(B).unwrap(), (0, 0, 0));
    // A's rows are untouched by B's attempts.
    assert_eq!(s.run(A, &run).unwrap().unwrap().state, "queued");
    assert_eq!(s.feed(A, None, None, 50).unwrap()[0].read_at, None);
}

#[test]
fn one_run_at_a_time_per_deployment_and_paused_refuses() {
    let (_d, s) = store();
    let r = s
        .create_run(A, "brief", "manual", "brief", "t", 1)
        .unwrap()
        .unwrap();
    assert_eq!(
        s.create_run(B, "brief", "manual", "brief", "t", 2).unwrap(),
        Err(Refusal::Busy)
    );
    assert_eq!(
        s.create_run(A, "brief", "manual", "brief", "t", 2).unwrap(),
        Err(Refusal::Busy)
    );
    assert!(s.finish(A, &r, "done", None, 3).unwrap());
    assert!(
        !s.finish(A, &r, "failed", Some("x"), 4).unwrap(),
        "an ended run stays ended"
    );
    let mut set = s.settings(B).unwrap();
    set.paused = true;
    s.put_settings(B, &set).unwrap();
    assert_eq!(
        s.create_run(B, "brief", "manual", "brief", "t", 5).unwrap(),
        Err(Refusal::Paused)
    );
    assert!(s
        .create_run(A, "brief", "manual", "brief", "t", 5)
        .unwrap()
        .is_ok());
}

#[test]
fn caps_refuse_new_runs_for_the_utc_day() {
    let (_d, s) = store();
    let now = 10 * 86_400_000 + 5_000;
    let r = s
        .create_run(A, "brief", "manual", "brief", "t", now)
        .unwrap()
        .unwrap();
    s.add_tokens(A, &r, 200_000, 100_000).unwrap();
    s.finish(A, &r, "done", None, now + 1).unwrap();
    assert_eq!(
        s.create_run(A, "brief", "manual", "brief", "t", now + 2)
            .unwrap(),
        Err(Refusal::Cap)
    );
    // The admin's deployment cap covers every user.
    assert_eq!(
        s.create_run(B, "brief", "manual", "brief", "t", now + 2)
            .unwrap(),
        Err(Refusal::Cap)
    );
    // The next UTC day starts again.
    assert!(s
        .create_run(A, "brief", "manual", "brief", "t", now + 86_400_000)
        .unwrap()
        .is_ok());
}

#[test]
fn restart_marks_queued_and_running_runs_interrupted() {
    let d = tempfile::tempdir().unwrap();
    let id = {
        let s = Store::open(d.path()).unwrap();
        let id = s
            .create_run(A, "brief", "manual", "brief", "t", 1)
            .unwrap()
            .unwrap();
        assert!(s.set_state(A, &id, "running", None, 2).unwrap());
        id
    };
    let s = Store::open(d.path()).unwrap();
    assert_eq!(s.recover(9).unwrap(), 1);
    let run = s.run(A, &id).unwrap().unwrap();
    assert_eq!(run.state, "interrupted");
    assert_eq!(run.error_code.as_deref(), Some("restart"));
    assert_eq!(run.ended_at, Some(9));
    assert_eq!(s.recover(10).unwrap(), 0);
}

#[test]
fn a_newer_schema_is_refused_unchanged() {
    let d = tempfile::tempdir().unwrap();
    {
        let c = Connection::open(d.path().join(FILE)).unwrap();
        c.pragma_update(None, "user_version", SCHEMA + 1).unwrap();
    }
    assert_eq!(Store::open(d.path()).err(), Some(Error::SchemaTooNew));
}

#[test]
fn archive_only_ended_runs_and_filter() {
    let (_d, s) = store();
    let r = s
        .create_run(A, "brief", "manual", "brief", "t", 1)
        .unwrap()
        .unwrap();
    assert_eq!(s.archive(A, &r, true).unwrap(), Some(false));
    s.finish(A, &r, "done", None, 2).unwrap();
    assert_eq!(s.archive(A, &r, true).unwrap(), Some(true));
    assert!(s.runs(A, None, Some(false), 50).unwrap().is_empty());
    assert_eq!(s.runs(A, None, Some(true), 50).unwrap().len(), 1);
    assert_eq!(s.runs(A, Some("done"), None, 50).unwrap().len(), 1);
}

#[test]
fn feed_read_dismiss_counts_and_cursor() {
    let (_d, s) = store();
    let a = s
        .add_feed(
            A,
            NewFeed {
                run_id: None,
                kind: "update",
                channel: "brief",
                title: "one",
                body: &json!({}),
            },
            100,
        )
        .unwrap();
    let b = s
        .add_feed(
            A,
            NewFeed {
                run_id: None,
                kind: "update",
                channel: "other",
                title: "two",
                body: &json!({}),
            },
            200,
        )
        .unwrap();
    assert_eq!(s.counts(A).unwrap().0, 2);
    assert!(s.mark_feed(A, &a, false, 300).unwrap());
    assert!(s.mark_feed(A, &a, false, 400).unwrap());
    assert_eq!(s.feed(A, None, None, 50).unwrap()[1].read_at, Some(300));
    assert!(s.mark_feed(A, &b, true, 500).unwrap());
    let left = s.feed(A, None, None, 50).unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].id, a);
    assert_eq!(s.counts(A).unwrap().0, 0);
    assert_eq!(s.feed(A, Some("other"), None, 50).unwrap().len(), 0);
    assert_eq!(s.feed(A, None, Some(100), 50).unwrap().len(), 0);
}

#[test]
fn prune_drops_old_feed_and_runs_beyond_the_newest_200() {
    let (_d, s) = store();
    for i in 0..205 {
        let r = s
            .create_run(A, "brief", "manual", "brief", "t", i)
            .unwrap()
            .unwrap();
        s.append_event(
            A,
            &r,
            i,
            NewEvent {
                event: "step.started",
                step: Some("x"),
                ..Default::default()
            },
        )
        .unwrap();
        s.finish(A, &r, "done", None, i).unwrap();
    }
    s.add_feed(
        A,
        NewFeed {
            run_id: None,
            kind: "update",
            channel: "brief",
            title: "old",
            body: &json!({}),
        },
        0,
    )
    .unwrap();
    s.prune(KEEP_FEED_MS + 10).unwrap();
    assert_eq!(s.runs(A, None, None, 1000).unwrap().len(), 200);
    assert!(s.feed(A, None, None, 50).unwrap().is_empty());
}

#[test]
fn admin_defaults_off_and_round_trips() {
    let (_d, s) = store();
    let a = s.admin().unwrap();
    assert!(!a.enabled && a.allowed_users.is_empty() && !a.allows(A));
    s.put_admin(&Admin {
        enabled: true,
        global_token_cap: 1000,
        allowed_users: vec![A.into()],
        task_tools_enabled: false,
    })
    .unwrap();
    let a = s.admin().unwrap();
    assert!(a.allows(A) && !a.allows(B));
    assert!(valid_allowed_users(&[A.into()]));
    assert!(!valid_allowed_users(&["a b".into()]));
    assert!(!valid_allowed_users(&[String::new()]));
}

#[test]
fn ids_are_32_hex() {
    let id = new_id();
    assert!(id_shaped(&id));
    assert!(!id_shaped("../etc"));
    assert_ne!(new_id(), id);
}

#[test]
fn finish_with_feed_posts_only_while_the_run_is_active() {
    let (_d, s) = store();
    s.put_admin(&Admin {
        enabled: true,
        allowed_users: vec!["a".to_owned()],
        ..Admin::default()
    })
    .unwrap();
    let id = s
        .create_run("a", "brief", "manual", "brief", "t", 1_000)
        .unwrap()
        .unwrap();
    let body = serde_json::json!({"body": "x"});
    let item = || NewFeed {
        run_id: Some(&id),
        kind: "briefing",
        channel: "brief",
        title: "t",
        body: &body,
    };
    assert!(s.finish_with_feed("a", &id, item(), 2_000).unwrap());
    assert_eq!(s.run("a", &id).unwrap().unwrap().state, "done");
    assert_eq!(s.feed("a", None, None, 10).unwrap().len(), 1);
    // Ended already: nothing more is posted.
    assert!(!s.finish_with_feed("a", &id, item(), 3_000).unwrap());
    assert_eq!(s.feed("a", None, None, 10).unwrap().len(), 1);
    // An interrupted run posts nothing.
    let other = s
        .create_run("a", "brief", "manual", "brief", "t", 4_000)
        .unwrap()
        .unwrap();
    s.recover(5_000).unwrap();
    let item2 = NewFeed {
        run_id: Some(&other),
        kind: "briefing",
        channel: "brief",
        title: "t",
        body: &body,
    };
    assert!(!s.finish_with_feed("a", &other, item2, 6_000).unwrap());
    assert_eq!(s.feed("a", None, None, 10).unwrap().len(), 1);
}

#[test]
fn supersede_ends_only_runs_waiting_for_a_model() {
    let (_d, s) = store();
    let waiting = s
        .create_run("a", "brief", "manual", "brief", "t", 1_000)
        .unwrap()
        .unwrap();
    assert!(s
        .set_state("a", &waiting, "queued", Some("no-model"), 1_100)
        .unwrap());
    let ended = s.supersede_waiting(2_000).unwrap();
    assert_eq!(ended, vec![("a".to_owned(), waiting.clone())]);
    let run = s.run("a", &waiting).unwrap().unwrap();
    assert_eq!(
        (run.state.as_str(), run.error_code.as_deref()),
        ("cancelled", Some("superseded"))
    );
    // Busy or running runs are not touched.
    let busy = s
        .create_run("b", "brief", "manual", "brief", "t", 3_000)
        .unwrap()
        .unwrap();
    assert!(s
        .set_state("b", &busy, "queued", Some("busy"), 3_100)
        .unwrap());
    assert!(s.supersede_waiting(4_000).unwrap().is_empty());
    assert_eq!(s.run("b", &busy).unwrap().unwrap().state, "queued");
}

#[test]
fn a_loading_run_is_replaced_only_once_its_warm_up_is_stale() {
    let (_d, s) = store();
    let id = s
        .create_run("a", "task", "manual", "tasks", "t", 100)
        .unwrap()
        .unwrap();
    let loading = |at: i64| {
        assert!(s
            .set_state("a", &id, "queued", Some("loading"), at)
            .unwrap());
    };
    let warm_up = |at: i64| {
        s.audit(
            "a",
            at,
            &Audit {
                run_id: Some(&id),
                actor: "system",
                action: WARM_UP_ACTION,
                target: None,
                outcome: "started",
                detail_code: None,
            },
        )
        .unwrap();
    };
    loading(1_000);
    // No warm-up on record: left for restart recovery.
    assert!(s
        .supersede_waiting(100 * STALE_LOADING_MS)
        .unwrap()
        .is_empty());
    warm_up(1_000);
    assert!(s
        .supersede_waiting(1_000 + STALE_LOADING_MS)
        .unwrap()
        .is_empty());
    // A later warm-up restarts the clock.
    warm_up(5_000);
    assert!(s
        .supersede_waiting(1_001 + STALE_LOADING_MS)
        .unwrap()
        .is_empty());
    // Any other reason is never aged out.
    assert!(s
        .set_state("a", &id, "queued", Some("busy"), 6_000)
        .unwrap());
    assert!(s
        .supersede_waiting(100 * STALE_LOADING_MS)
        .unwrap()
        .is_empty());
    loading(5_000);
    // The dead row no longer holds the run slot: a new run is admitted and ends it.
    let (_new, ended) = s
        .create_run_with(
            "b",
            "task",
            "manual",
            "tasks",
            "t",
            5_001 + STALE_LOADING_MS,
            true,
            false,
        )
        .unwrap()
        .unwrap();
    assert_eq!(ended, vec![("a".to_owned(), id.clone())]);
    let run = s.run("a", &id).unwrap().unwrap();
    assert_eq!(
        (run.state.as_str(), run.error_code.as_deref()),
        ("cancelled", Some("superseded"))
    );
}

#[test]
fn finish_with_feed_posts_nothing_for_an_account_no_longer_allowed_or_paused() {
    let (_d, s) = store();
    let allow = |on: bool, users: &[&str]| {
        s.put_admin(&Admin {
            enabled: on,
            allowed_users: users.iter().map(|u| (*u).to_owned()).collect(),
            ..Admin::default()
        })
        .unwrap();
    };
    allow(true, &["a"]);
    let id = s
        .create_run("a", "brief", "manual", "brief", "t", 1_000)
        .unwrap()
        .unwrap();
    let body = serde_json::json!({"body": "x"});
    let item = || NewFeed {
        run_id: Some(&id),
        kind: "briefing",
        channel: "brief",
        title: "t",
        body: &body,
    };
    for (on, users) in [(false, &["a"][..]), (true, &["b"][..])] {
        allow(on, users);
        assert!(!s.finish_with_feed("a", &id, item(), 2_000).unwrap());
    }
    allow(true, &["a"]);
    let mut st = s.settings("a").unwrap();
    st.paused = true;
    s.put_settings("a", &st).unwrap();
    assert!(!s.finish_with_feed("a", &id, item(), 2_000).unwrap());
    assert_eq!(
        s.run("a", &id).unwrap().unwrap().state,
        "queued",
        "the run itself is left to its worker"
    );
    assert!(s.feed("a", None, None, 10).unwrap().is_empty());
}

#[test]
fn a_refused_ask_never_supersedes_and_an_admitted_one_does_in_the_same_commit() {
    let (_d, s) = store();
    let waiting = s
        .create_run("a", "brief", "manual", "brief", "t", 1_000)
        .unwrap()
        .unwrap();
    assert!(s
        .set_state("a", &waiting, "queued", Some("no-model"), 1_100)
        .unwrap());
    // B is paused: refused, A's waiting run untouched.
    let mut st = s.settings("b").unwrap();
    st.paused = true;
    s.put_settings("b", &st).unwrap();
    assert_eq!(
        s.create_run_with("b", "brief", "manual", "brief", "t", 2_000, true, false)
            .unwrap(),
        Err(Refusal::Paused)
    );
    assert_eq!(s.run("a", &waiting).unwrap().unwrap().state, "queued");
    // C has used up its cap: refused as busy (a run is active), A's waiting run untouched.
    let mut st = s.settings("c").unwrap();
    st.daily_token_cap = 0;
    s.put_settings("c", &st).unwrap();
    assert_eq!(
        s.create_run_with("c", "brief", "manual", "brief", "t", 2_000, true, false)
            .unwrap(),
        Err(Refusal::Busy)
    );
    assert_eq!(s.run("a", &waiting).unwrap().unwrap().state, "queued");
    // Without the flag nothing is superseded either.
    assert_eq!(
        s.create_run("d", "brief", "manual", "brief", "t", 2_000)
            .unwrap(),
        Err(Refusal::Busy)
    );
    // An admitted ask ends it and takes the slot.
    let (id, ended) = s
        .create_run_with("d", "brief", "manual", "brief", "t", 3_000, true, false)
        .unwrap()
        .unwrap();
    assert_eq!(ended, vec![("a".to_owned(), waiting.clone())]);
    assert_eq!(
        s.run("a", &waiting).unwrap().unwrap().error_code.as_deref(),
        Some("superseded")
    );
    assert_eq!(s.run("d", &id).unwrap().unwrap().state, "queued");
}

#[test]
fn the_admin_stop_is_one_commit_and_a_later_cap_change_does_not_undo_it() {
    let (_d, s) = store();
    s.put_admin(&Admin {
        enabled: true,
        allowed_users: vec!["a".to_owned()],
        ..Admin::default()
    })
    .unwrap();
    let id = s
        .create_run("a", "brief", "manual", "brief", "t", 1_000)
        .unwrap()
        .unwrap();
    let ended = s.stop_all(2_000).unwrap();
    assert_eq!(ended, vec![("a".to_owned(), id.clone())]);
    let run = s.run("a", &id).unwrap().unwrap();
    assert_eq!(
        (run.state.as_str(), run.error_code.as_deref()),
        ("cancelled", Some("stop"))
    );
    assert!(!s.admin().unwrap().enabled);
    // A settings change that only names the cap reads the stopped state, so it stays stopped.
    let a = s.update_admin(|a| a.global_token_cap = 5_000).unwrap();
    assert!(!a.enabled);
    assert_eq!(a.global_token_cap, 5_000);
    assert_eq!(a.allowed_users, vec!["a".to_owned()]);
}

#[test]
fn the_waiting_notice_posts_only_while_the_run_waits_for_a_model() {
    let (_d, s) = store();
    s.put_admin(&Admin {
        enabled: true,
        allowed_users: vec!["a".to_owned()],
        ..Admin::default()
    })
    .unwrap();
    let id = s
        .create_run("a", "brief", "manual", "brief", "t", 1_000)
        .unwrap()
        .unwrap();
    let body = serde_json::json!({"body": "x"});
    let item = || NewFeed {
        run_id: Some(&id),
        kind: "update",
        channel: "brief",
        title: "n",
        body: &body,
    };
    assert!(
        !s.add_feed_if_waiting("a", &id, item(), 1_500).unwrap(),
        "not waiting yet"
    );
    assert!(s
        .set_state("a", &id, "queued", Some("no-model"), 1_600)
        .unwrap());
    assert!(s.add_feed_if_waiting("a", &id, item(), 2_000).unwrap());
    s.supersede_waiting(3_000).unwrap();
    assert!(
        !s.add_feed_if_waiting("a", &id, item(), 4_000).unwrap(),
        "superseded: no stale notice"
    );
    assert_eq!(s.feed("a", None, None, 10).unwrap().len(), 1);
}

#[test]
fn an_account_taken_off_the_list_is_refused_inside_admission_and_supersedes_nobody() {
    let (_d, s) = store();
    let waiting = s
        .create_run("a", "brief", "manual", "brief", "t", 1_000)
        .unwrap()
        .unwrap();
    assert!(s
        .set_state("a", &waiting, "queued", Some("no-model"), 1_100)
        .unwrap());
    s.put_admin(&Admin {
        enabled: true,
        allowed_users: vec!["a".to_owned()],
        ..Admin::default()
    })
    .unwrap();
    // B is not on the list (a removal committed while its request was in flight).
    assert_eq!(
        s.create_run_with("b", "brief", "manual", "brief", "t", 2_000, true, true)
            .unwrap(),
        Err(Refusal::NotAllowed)
    );
    assert_eq!(s.run("a", &waiting).unwrap().unwrap().state, "queued");
    // Agents turned off: nobody is admitted.
    s.stop_all(3_000).unwrap();
    assert_eq!(
        s.create_run_with("a", "brief", "manual", "brief", "t", 4_000, true, true)
            .unwrap(),
        Err(Refusal::NotAllowed)
    );
}

#[test]
fn the_waiting_notice_posts_nothing_for_a_paused_or_removed_account() {
    let (_d, s) = store();
    s.put_admin(&Admin {
        enabled: true,
        allowed_users: vec!["a".to_owned()],
        ..Admin::default()
    })
    .unwrap();
    let id = s
        .create_run("a", "brief", "manual", "brief", "t", 1_000)
        .unwrap()
        .unwrap();
    assert!(s
        .set_state("a", &id, "queued", Some("no-model"), 1_100)
        .unwrap());
    let body = serde_json::json!({"body": "x"});
    let item = || NewFeed {
        run_id: Some(&id),
        kind: "update",
        channel: "brief",
        title: "n",
        body: &body,
    };
    let mut st = s.settings("a").unwrap();
    st.paused = true;
    s.put_settings("a", &st).unwrap();
    assert!(!s.add_feed_if_waiting("a", &id, item(), 2_000).unwrap());
    st.paused = false;
    s.put_settings("a", &st).unwrap();
    s.put_admin(&Admin {
        enabled: true,
        allowed_users: vec![],
        ..Admin::default()
    })
    .unwrap();
    assert!(!s.add_feed_if_waiting("a", &id, item(), 2_000).unwrap());
    assert!(s.feed("a", None, None, 10).unwrap().is_empty());
}

#[test]
fn a_failure_notice_is_posted_only_for_an_allowed_unpaused_account_and_once() {
    let (_d, s) = store();
    s.put_admin(&Admin {
        enabled: true,
        allowed_users: vec!["a".to_owned()],
        ..Admin::default()
    })
    .unwrap();
    let body = serde_json::json!({"body": "x"});
    fn item<'a>(id: &'a str, body: &'a serde_json::Value) -> NewFeed<'a> {
        NewFeed {
            run_id: Some(id),
            kind: "update",
            channel: "brief",
            title: "n",
            body,
        }
    }
    let one = s
        .create_run("a", "brief", "manual", "brief", "t", 1_000)
        .unwrap()
        .unwrap();
    assert!(s
        .fail_with_notice("a", &one, "cap", item(&one, &body), 2_000)
        .unwrap());
    assert_eq!(
        s.run("a", &one).unwrap().unwrap().error_code.as_deref(),
        Some("cap")
    );
    assert_eq!(s.feed("a", None, None, 10).unwrap().len(), 1);
    assert!(
        !s.fail_with_notice("a", &one, "cap", item(&one, &body), 3_000)
            .unwrap(),
        "already ended"
    );
    assert_eq!(s.feed("a", None, None, 10).unwrap().len(), 1);
    // Account removed from the list meanwhile: the run still ends failed, no notice.
    let two = s
        .create_run("a", "brief", "manual", "brief", "t", 4_000)
        .unwrap()
        .unwrap();
    s.put_admin(&Admin {
        enabled: true,
        allowed_users: vec![],
        ..Admin::default()
    })
    .unwrap();
    assert!(s
        .fail_with_notice("a", &two, "time", item(&two, &body), 5_000)
        .unwrap());
    assert_eq!(s.run("a", &two).unwrap().unwrap().state, "failed");
    assert_eq!(s.feed("a", None, None, 10).unwrap().len(), 1);
}

#[test]
fn restart_marks_run_with_tool_activity_as_needs_reconcile_and_audits_held() {
    let d = tempfile::tempdir().unwrap();
    let (tool_run, done_run) = {
        let s = Store::open(d.path()).unwrap();
        let done_run = s
            .create_run(A, "brief", "manual", "brief", "completed", 1)
            .unwrap()
            .unwrap();
        assert!(s.finish(A, &done_run, "done", None, 2).unwrap());

        let tool_run = s
            .create_run(A, "brief", "manual", "brief", "sent-effect", 3)
            .unwrap()
            .unwrap();
        assert!(s.set_state(A, &tool_run, "running", None, 4).unwrap());
        s.append_event(
            A,
            &tool_run,
            5,
            NewEvent {
                event: "tool.started",
                step: Some("act"),
                tool: Some("external_send"),
                arg: Some("idem-1"),
                ok: None,
            },
        )
        .unwrap();
        s.append_event(
            A,
            &tool_run,
            6,
            NewEvent {
                event: "tool.completed",
                step: Some("act"),
                tool: Some("external_send"),
                arg: Some("idem-1"),
                ok: Some(true),
            },
        )
        .unwrap();

        (tool_run, done_run)
    };

    let s = Store::open(d.path()).unwrap();
    assert_eq!(s.recover(100).unwrap(), 1);

    let r_tool = s.run(A, &tool_run).unwrap().unwrap();
    assert_eq!(r_tool.state, "interrupted");
    assert_eq!(r_tool.error_code.as_deref(), Some("restart"));
    assert_eq!(r_tool.reason.as_deref(), Some("needs_reconcile"));
    assert_eq!(r_tool.ended_at, Some(100));

    // A queued run without tool activity still recovers with reason=None.
    let plain_run = s
        .create_run(B, "brief", "manual", "brief", "queued-only", 101)
        .unwrap()
        .unwrap();
    assert_eq!(s.recover(102).unwrap(), 1);
    let r_plain = s.run(B, &plain_run).unwrap().unwrap();
    assert_eq!(r_plain.state, "interrupted");
    assert_eq!(r_plain.error_code.as_deref(), Some("restart"));
    assert_eq!(r_plain.reason, None);

    let r_done = s.run(A, &done_run).unwrap().unwrap();
    assert_eq!(r_done.state, "done");
    assert_eq!(r_done.ended_at, Some(2));

    let audit_a = s.audit_entries(A, None, 10).unwrap();
    assert_eq!(audit_a.len(), 1);
    assert_eq!(audit_a[0].run_id.as_deref(), Some(tool_run.as_str()));
    assert_eq!(audit_a[0].action, "reconcile");
    assert_eq!(audit_a[0].outcome, "held");
    assert_eq!(audit_a[0].detail_code.as_deref(), Some("needs_reconcile"));

    assert_eq!(s.recover(103).unwrap(), 0);
}

#[test]
fn recover_flags_needs_reconcile_on_events_without_counter_and_counter_without_events() {
    let d = tempfile::tempdir().unwrap();
    let s = Store::open(d.path()).unwrap();

    // Case 1 (kills M1): tool.completed event in run_events while runs.tool_calls stays 0.
    let ev_only = s
        .create_run(A, "brief", "manual", "brief", "event-only", 1)
        .unwrap()
        .unwrap();
    assert!(s.set_state(A, &ev_only, "running", None, 2).unwrap());
    s.append_event(
        A,
        &ev_only,
        3,
        NewEvent {
            event: "tool.completed",
            step: Some("act"),
            tool: Some("external_send"),
            arg: Some("idem-ev"),
            ok: Some(true),
        },
    )
    .unwrap();
    assert_eq!(s.run(A, &ev_only).unwrap().unwrap().tool_calls, 0);
    assert_eq!(s.recover(10).unwrap(), 1);
    let r_ev = s.run(A, &ev_only).unwrap().unwrap();
    assert_eq!(r_ev.state, "interrupted");
    assert_eq!(r_ev.reason.as_deref(), Some("needs_reconcile"));
    assert_eq!(
        r_ev.summary_json(11).get("reason").and_then(|v| v.as_str()),
        Some("needs_reconcile")
    );
    assert_eq!(
        s.audit_entries(A, None, 10).unwrap()[0]
            .detail_code
            .as_deref(),
        Some("needs_reconcile")
    );

    // Case 2 (kills M2): runs.tool_calls > 0 with zero rows in run_events.
    let counter_only = s
        .create_run(B, "brief", "manual", "brief", "counter-only", 20)
        .unwrap()
        .unwrap();
    assert!(s.set_state(B, &counter_only, "running", None, 21).unwrap());
    s.with(|c| {
        c.execute(
            "UPDATE runs SET tool_calls=2 WHERE user_id=?1 AND id=?2",
            params![B, &counter_only],
        )?;
        Ok(())
    })
    .unwrap();
    assert!(s.events(B, &counter_only).unwrap().is_empty());
    assert_eq!(s.recover(30).unwrap(), 1);
    let r_cnt = s.run(B, &counter_only).unwrap().unwrap();
    assert_eq!(r_cnt.state, "interrupted");
    assert_eq!(r_cnt.reason.as_deref(), Some("needs_reconcile"));
    assert_eq!(
        r_cnt
            .summary_json(31)
            .get("reason")
            .and_then(|v| v.as_str()),
        Some("needs_reconcile")
    );
    assert_eq!(
        s.audit_entries(B, None, 10).unwrap()[0]
            .detail_code
            .as_deref(),
        Some("needs_reconcile")
    );

    // Case 3: tool.started alone (no tool.completed).
    let started_only = s
        .create_run("c", "brief", "manual", "brief", "started-only", 40)
        .unwrap()
        .unwrap();
    assert!(s
        .set_state("c", &started_only, "running", None, 41)
        .unwrap());
    s.append_event(
        "c",
        &started_only,
        42,
        NewEvent {
            event: "tool.started",
            step: Some("act"),
            tool: Some("external_send"),
            arg: Some("idem-start"),
            ok: None,
        },
    )
    .unwrap();
    assert_eq!(s.recover(50).unwrap(), 1);
    let r_start = s.run("c", &started_only).unwrap().unwrap();
    assert_eq!(r_start.state, "interrupted");
    assert_eq!(r_start.reason.as_deref(), Some("needs_reconcile"));
    assert_eq!(
        r_start
            .summary_json(51)
            .get("reason")
            .and_then(|v| v.as_str()),
        Some("needs_reconcile")
    );
    assert_eq!(
        s.audit_entries("c", None, 10).unwrap()[0]
            .detail_code
            .as_deref(),
        Some("needs_reconcile")
    );

    // A plain run with reason=None omits "reason" from summary_json.
    let plain = s
        .create_run("d", "brief", "manual", "brief", "plain", 61)
        .unwrap()
        .unwrap();
    assert_eq!(s.recover(62).unwrap(), 1);
    let r_plain = s.run("d", &plain).unwrap().unwrap();
    assert_eq!(r_plain.reason, None);
    assert!(r_plain.summary_json(63).get("reason").is_none());
}

#[test]
fn recover_resuming_keeps_a_waiting_run_and_interrupts_a_started_one() {
    let d = tempfile::tempdir().unwrap();
    // One live run at a time: first a run that was only waiting for a model.
    {
        let s = Store::open(d.path()).unwrap();
        let w = s.create_run(A, "brief", "manual", "brief", "waiting", 1).unwrap().unwrap();
        let (n, kept) = s.recover_resuming(100).unwrap();
        assert_eq!((n, kept), (0, vec![(A.to_owned(), w.clone())]));
        assert_eq!(s.run(A, &w).unwrap().unwrap().state, "queued", "the waiting run survives the restart");
        // The plain recovery (a front that found orphans) is unchanged: it interrupts it.
        assert_eq!(s.recover(101).unwrap(), 1);
        assert_eq!(s.run(A, &w).unwrap().unwrap().state, "interrupted");
    }
    // Then a run that had started: interrupted, never resumed.
    let s = Store::open(d.path()).unwrap();
    let r = s.create_run(B, "brief", "manual", "brief", "started", 200).unwrap().unwrap();
    assert!(s.set_state(B, &r, "running", None, 201).unwrap());
    let (n, kept) = s.recover_resuming(300).unwrap();
    assert_eq!((n, kept), (1, Vec::new()));
    assert_eq!(s.run(B, &r).unwrap().unwrap().state, "interrupted");
}

#[test]
fn recover_resuming_never_resumes_a_run_that_used_a_tool() {
    let d = tempfile::tempdir().unwrap();
    let s = Store::open(d.path()).unwrap();
    let id = s.create_run(A, "brief", "manual", "brief", "t", 1).unwrap().unwrap();
    s.append_event(
        A,
        &id,
        2,
        NewEvent { event: "tool.started", step: Some("act"), tool: Some("external_send"), arg: Some("k"), ok: None },
    )
    .unwrap();
    let (n, kept) = s.recover_resuming(10).unwrap();
    assert_eq!(
        (n, kept),
        (1, Vec::new()),
        "a run with tool activity is held for reconciliation, never resumed"
    );
    assert_eq!(s.run(A, &id).unwrap().unwrap().reason.as_deref(), Some("needs_reconcile"));
}

#[test]
fn recover_resuming_interrupts_stale_queued_run_with_stale_backup_reason() {
    let (_d, s) = store();
    let created = 1_766_000_000_000_i64;
    let id = s
        .create_run(A, "brief", "manual", "brief", "stale queued", created)
        .unwrap()
        .unwrap();
    let now = created + STALE_RESUME_MAX_AGE_MS + 60_000;
    let (n, kept) = s.recover_resuming(now).unwrap();
    assert_eq!((n, kept), (1, Vec::new()));
    let row = s.run(A, &id).unwrap().unwrap();
    assert_eq!(row.state, "interrupted");
    assert_eq!(row.error_code.as_deref(), Some("restart"));
    assert_eq!(row.reason.as_deref(), Some(STALE_BACKUP_REASON));
    assert_eq!(
        row.summary_json(now).get("reason").and_then(|v| v.as_str()),
        Some(STALE_BACKUP_REASON)
    );
    assert_eq!(
        s.audit_entries(A, None, 10).unwrap()[0]
            .detail_code
            .as_deref(),
        Some(STALE_BACKUP_REASON)
    );
}

#[test]
fn recover_resuming_keeps_fresh_queued_run_and_holds_stale_sibling() {
    let (_d, s) = store();
    let now = 1_766_100_000_000_i64;
    let stale_id = s
        .create_run(
            A,
            "brief",
            "manual",
            "brief",
            "stale sibling",
            now - STALE_RESUME_MAX_AGE_MS - 1_000,
        )
        .unwrap()
        .unwrap();
    let fresh_id = new_id();
    s.with(|c| {
        c.execute(
            "INSERT INTO runs(id,user_id,agent_id,trig,kind,state,channel,title,created_at) \
             VALUES(?1,?2,'default','manual','brief','queued','brief','fresh sibling',?3)",
            params![fresh_id, B, now - 5_000],
        )
    })
    .unwrap();

    let (n, kept) = s.recover_resuming(now).unwrap();
    assert_eq!((n, kept), (1, vec![(B.to_owned(), fresh_id.clone())]));

    let stale = s.run(A, &stale_id).unwrap().unwrap();
    assert_eq!(stale.state, "interrupted");
    assert_eq!(stale.reason.as_deref(), Some(STALE_BACKUP_REASON));

    let fresh = s.run(B, &fresh_id).unwrap().unwrap();
    assert_eq!(fresh.state, "queued");
    assert_eq!(fresh.reason, None);
}

#[test]
fn recover_resuming_exact_24h_boundary_and_custom_max_age() {
    let (_d, s) = store();
    let created = 1_766_000_000_000_i64;
    let id = s
        .create_run(A, "brief", "manual", "brief", "boundary", created)
        .unwrap()
        .unwrap();

    // 1 ms under 24h: still fresh, auto-resumes.
    let just_under = created + STALE_RESUME_MAX_AGE_MS - 1;
    let (n, kept) = s.recover_resuming(just_under).unwrap();
    assert_eq!((n, kept), (0, vec![(A.to_owned(), id.clone())]));
    assert_eq!(s.run(A, &id).unwrap().unwrap().state, "queued");

    // Custom shorter max_age_ms holds the run with stale_backup.
    let (n, kept) = s
        .recover_resuming_with_max_age(created + 10_000, 10_000)
        .unwrap();
    assert_eq!((n, kept), (1, Vec::new()));
    let row = s.run(A, &id).unwrap().unwrap();
    assert_eq!(row.state, "interrupted");
    assert_eq!(row.reason.as_deref(), Some(STALE_BACKUP_REASON));

    // Exact 24h boundary via default recover_resuming: interrupted with stale_backup.
    let id2 = s
        .create_run(B, "brief", "manual", "brief", "exact-24h", created)
        .unwrap()
        .unwrap();
    let exact = created + STALE_RESUME_MAX_AGE_MS;
    let (n2, kept2) = s.recover_resuming(exact).unwrap();
    assert_eq!((n2, kept2), (1, Vec::new()));
    let row2 = s.run(B, &id2).unwrap().unwrap();
    assert_eq!(row2.state, "interrupted");
    assert_eq!(row2.reason.as_deref(), Some(STALE_BACKUP_REASON));
}

#[test]
fn recover_resuming_handles_future_timestamps_and_extreme_clock_skew() {
    let (_d, s) = store();
    let now = 1_766_000_000_000_i64;
    // Run timestamp slightly in the future (clock moved backwards).
    let future_id = s
        .create_run(A, "brief", "manual", "brief", "future", now + 60_000)
        .unwrap()
        .unwrap();
    let (n, kept) = s.recover_resuming(now).unwrap();
    assert_eq!((n, kept), (0, vec![(A.to_owned(), future_id.clone())]));
    assert_eq!(s.run(A, &future_id).unwrap().unwrap().state, "queued");

    // Extreme i64 values must never panic or underflow/overflow.
    assert!(!is_stale_for_resume(
        i64::MAX,
        i64::MIN,
        STALE_RESUME_MAX_AGE_MS
    ));
    assert!(!is_stale_for_resume(i64::MAX, 0, STALE_RESUME_MAX_AGE_MS));
    assert!(is_stale_for_resume(
        i64::MIN,
        i64::MAX,
        STALE_RESUME_MAX_AGE_MS
    ));
    assert!(is_stale_for_resume(0, 0, 0));
    assert!(!is_stale_for_resume(1, 0, -5));
    assert!(is_stale_for_resume(0, 0, -5));
}

#[test]
fn recover_resuming_stale_started_and_tool_used_runs_keep_existing_reasons() {
    let (_d, s) = store();
    let created = 1_766_000_000_000_i64;
    let now = created + STALE_RESUME_MAX_AGE_MS * 3;

    // Stale queued run that already used a tool -> needs_reconcile takes precedence over stale_backup.
    let tool_id = s
        .create_run(A, "brief", "manual", "brief", "stale-tool", created)
        .unwrap()
        .unwrap();
    s.append_event(
        A,
        &tool_id,
        created + 1,
        NewEvent {
            event: "tool.started",
            step: Some("act"),
            tool: Some("external_send"),
            arg: Some("k"),
            ok: None,
        },
    )
    .unwrap();

    // Stale run that already started (no tool activity) -> interrupted with reason None / detail "restart".
    let started_id = new_id();
    s.with(|c| {
        c.execute(
            "INSERT INTO runs(id,user_id,agent_id,trig,kind,state,channel,title,created_at,started_at) \
             VALUES(?1,?2,'default','manual','brief','running','brief','stale-started',?3,?4)",
            params![started_id, B, created, created + 1],
        )
    })
    .unwrap();

    let (n, kept) = s.recover_resuming(now).unwrap();
    assert_eq!((n, kept), (2, Vec::new()));

    let tool_row = s.run(A, &tool_id).unwrap().unwrap();
    assert_eq!(tool_row.state, "interrupted");
    assert_eq!(tool_row.reason.as_deref(), Some("needs_reconcile"));
    assert_eq!(
        s.audit_entries(A, None, 10).unwrap()[0]
            .detail_code
            .as_deref(),
        Some("needs_reconcile")
    );

    let started_row = s.run(B, &started_id).unwrap().unwrap();
    assert_eq!(started_row.state, "interrupted");
    assert_eq!(started_row.reason, None);
    assert_eq!(
        s.audit_entries(B, None, 10).unwrap()[0]
            .detail_code
            .as_deref(),
        Some("restart")
    );
}

#[test]
fn recover_resuming_keeps_all_fresh_queued_runs_across_users_in_fifo_order() {
    let (_d, s) = store();
    let now = 1_766_200_000_000_i64;
    let first_id = s
        .create_run(A, "brief", "manual", "brief", "user-a-first", now - 20_000)
        .unwrap()
        .unwrap();
    let second_id = "0000000000000000000000000000000a".to_owned();
    let third_id = "0000000000000000000000000000000b".to_owned();
    s.with(|c| {
        // Insert out of order (newer first, tie-break reverse) to verify deterministic FIFO sort.
        c.execute(
            "INSERT INTO runs(id,user_id,agent_id,trig,kind,state,channel,title,created_at) \
             VALUES(?1,?2,'default','manual','brief','queued','brief','user-b-tie-b',?3)",
            params![third_id, B, now - 10_000],
        )?;
        c.execute(
            "INSERT INTO runs(id,user_id,agent_id,trig,kind,state,channel,title,created_at) \
             VALUES(?1,?2,'default','manual','brief','queued','brief','user-b-tie-a',?3)",
            params![second_id, B, now - 10_000],
        )
    })
    .unwrap();

    let (n, kept) = s.recover_resuming(now).unwrap();
    assert_eq!(n, 0, "no fresh waiting run should be interrupted");
    assert_eq!(
        kept,
        vec![
            (A.to_owned(), first_id.clone()),
            (B.to_owned(), second_id.clone()),
            (B.to_owned(), third_id.clone()),
        ],
        "fresh queued runs must be preserved in deterministic FIFO (created_at, id) order"
    );
    for (user, id) in [(A, &first_id), (B, &second_id), (B, &third_id)] {
        let row = s.run(user, id).unwrap().unwrap();
        assert_eq!(row.state, "queued");
        assert_eq!(row.reason, None);
    }
}

#[test]
fn recover_resuming_keeps_two_fresh_users_and_holds_stale_run() {
    let (_d, s) = store();
    let now = 1_766_300_000_000_i64;
    let stale_id = s
        .create_run(
            A,
            "brief",
            "manual",
            "brief",
            "stale-queued",
            now - STALE_RESUME_MAX_AGE_MS - 1_000,
        )
        .unwrap()
        .unwrap();
    let fresh_a = new_id();
    let fresh_b = new_id();
    let tick_id = new_id();
    s.with(|c| {
        c.execute(
            "INSERT INTO runs(id,user_id,agent_id,trig,kind,state,channel,title,created_at) \
             VALUES(?1,?2,'default','manual','brief','queued','brief','fresh-a',?3)",
            params![fresh_a, A, now - 15_000],
        )?;
        c.execute(
            "INSERT INTO runs(id,user_id,agent_id,trig,kind,state,channel,title,created_at) \
             VALUES(?1,?2,'default','manual','brief','queued','brief','fresh-b',?3)",
            params![fresh_b, B, now - 5_000],
        )?;
        c.execute(
            "INSERT INTO runs(id,user_id,agent_id,trig,kind,state,channel,title,created_at) \
             VALUES(?1,?2,'default','rhythm_tick','task','queued','tasks','staged-tick',?3)",
            params![tick_id, B, now - 1_000],
        )
    })
    .unwrap();

    let (n, kept) = s.recover_resuming(now).unwrap();
    assert_eq!(n, 2, "only stale queued run and rhythm_tick row should end");
    assert_eq!(
        kept,
        vec![
            (A.to_owned(), fresh_a.clone()),
            (B.to_owned(), fresh_b.clone())
        ]
    );

    let stale_row = s.run(A, &stale_id).unwrap().unwrap();
    assert_eq!(stale_row.state, "interrupted");
    assert_eq!(stale_row.reason.as_deref(), Some(STALE_BACKUP_REASON));

    let tick_row = s.run(B, &tick_id).unwrap().unwrap();
    assert_eq!(tick_row.state, "cancelled");
    assert_eq!(tick_row.error_code.as_deref(), Some("restart"));

    let row_a = s.run(A, &fresh_a).unwrap().unwrap();
    assert_eq!(row_a.state, "queued");
    assert_eq!(row_a.reason, None);

    let row_b = s.run(B, &fresh_b).unwrap().unwrap();
    assert_eq!(row_b.state, "queued");
    assert_eq!(row_b.reason, None);
}

#[test]
fn an_archived_run_takes_its_feed_items_with_it() {
    let (_d, s) = store();
    let run = s
        .create_run(A, "brief", "manual", "brief", "t", 1)
        .unwrap()
        .unwrap();
    let body = json!({});
    let add = |run_id: Option<&str>, at: i64| {
        let item = NewFeed {
            run_id,
            kind: "update",
            channel: "brief",
            title: "t",
            body: &body,
        };
        s.add_feed(A, item, at).unwrap()
    };
    let linked = add(Some(&run), 100);
    let free = add(None, 200);
    s.finish(A, &run, "done", None, 300).unwrap();
    let ids = |items: Vec<FeedItem>| items.into_iter().map(|i| i.id).collect::<Vec<_>>();
    assert_eq!(s.archive(A, &run, true).unwrap(), Some(true));
    assert_eq!(ids(s.feed(A, None, None, 50).unwrap()), std::slice::from_ref(&free));
    assert_eq!(ids(s.feed_since(A, 0).unwrap()), std::slice::from_ref(&free));
    assert_eq!(s.counts(A).unwrap().0, 1);
    s.archive(A, &run, false).unwrap();
    assert_eq!(ids(s.feed(A, None, None, 50).unwrap()), [free, linked]);
    assert_eq!(s.counts(A).unwrap().0, 2);
}

/// An active (or ended) run row, written straight in: several at once, which admission never allows.
fn row(s: &Store, user: &str, id: &str, channel: &str, state: &str) {
    s.with(|c| {
        c.execute(
            "INSERT INTO runs(id,user_id,agent_id,trig,kind,state,channel,title,created_at) \
             VALUES(?1,?2,?3,'manual','task',?4,?5,'QA',1)",
            params![id, user, AGENT_ID, state, channel],
        )
    })
    .unwrap();
}

fn run_state(s: &Store, user: &str, id: &str) -> (String, Option<String>) {
    let run = s.run(user, id).unwrap().unwrap();
    (run.state, run.error_code)
}

#[test]
fn deleting_a_channel_ends_only_its_own_runs() {
    let (_d, s) = store();
    let ops = s.create_channel_with(A, "ops", "Ops", 1).unwrap();
    s.create_channel_with(A, "finance", "Money", 2).unwrap();
    s.create_channel_with(B, "ops", "Ops", 3).unwrap();
    row(&s, A, "a-ops-queued", "ops", "queued");
    row(&s, A, "a-ops-running", "OPS", "running");
    row(&s, A, "a-ops-done", "ops", "done");
    row(&s, A, "a-finance", "finance", "running");
    row(&s, A, "a-tasks", "tasks", "queued");
    row(&s, B, "b-ops", "ops", "running");
    let (name, mut ended) = s
        .delete_channel_returning_name(A, &ops.id, 10)
        .unwrap()
        .unwrap();
    ended.sort();
    assert_eq!(name, "ops");
    assert_eq!(ended, ["a-ops-queued", "a-ops-running"]);
    for id in ["a-ops-queued", "a-ops-running"] {
        assert_eq!(
            run_state(&s, A, id),
            ("cancelled".into(), Some("channel-deleted".into()))
        );
    }
    assert_eq!(run_state(&s, A, "a-ops-done").0, "done");
    assert_eq!(run_state(&s, A, "a-finance").0, "running");
    assert_eq!(run_state(&s, A, "a-tasks").0, "queued");
    assert_eq!(run_state(&s, B, "b-ops").0, "running");
}

#[test]
fn a_run_is_admitted_only_into_a_channel_that_exists() {
    let (_d, s) = store();
    s.create_channel_with(B, "ops", "Ops", 1).unwrap();
    let waiting = s
        .create_run(A, "brief", "manual", "brief", "t", 2)
        .unwrap()
        .unwrap();
    s.set_state(A, &waiting, "queued", Some("no-model"), 3)
        .unwrap();
    // Another account's channel of the same name does not count, and the refused ask ends nobody's run.
    let refused = s
        .create_run_with(A, "task", "manual", "ops", "t", 4, true, false)
        .unwrap();
    assert_eq!(refused, Err(Refusal::ChannelGone));
    assert_eq!(run_state(&s, A, &waiting).0, "queued");
    s.create_channel_with(A, "ops", "Ops", 5).unwrap();
    assert!(s
        .create_run_with(A, "task", "manual", "ops", "t", 6, true, false)
        .unwrap()
        .is_ok());
}

#[test]
fn recovery_cancels_the_runs_of_a_channel_that_is_gone() {
    let (_d, s) = store();
    s.create_channel_with(A, "finance", "Money", 1).unwrap();
    s.create_channel_with(B, "ops", "Ops", 2).unwrap();
    row(&s, A, "a-gone", "ops", "queued");
    row(&s, A, "a-gone-done", "ops", "done");
    row(&s, B, "b-kept", "ops", "queued");
    let (ended, kept) = s.recover_resuming(10).unwrap();
    assert_eq!(ended, 1);
    assert_eq!(kept, vec![(B.to_owned(), "b-kept".to_owned())]);
    assert_eq!(
        run_state(&s, A, "a-gone"),
        ("cancelled".into(), Some("channel-deleted".into()))
    );
    assert_eq!(run_state(&s, A, "a-gone-done").0, "done");
    assert_eq!(run_state(&s, B, "b-kept").0, "queued");
}


#[test]
fn admin_task_tools_enabled_defaults_on_toggles_off_and_migrates_legacy_table() {
    let (_d, s) = store();
    let a = s.admin().unwrap();
    assert!(a.task_tools_enabled, "taskToolsEnabled defaults ON");
    assert_eq!(a.json()["taskToolsEnabled"], json!(true));

    let updated = s
        .update_admin(|adm| {
            adm.enabled = true;
            adm.task_tools_enabled = false;
            adm.allowed_users = vec![A.into()];
        })
        .unwrap();
    assert!(!updated.task_tools_enabled);
    assert_eq!(updated.json()["taskToolsEnabled"], json!(false));
    assert!(!s.admin().unwrap().task_tools_enabled);

    // Simulate a pre-4238 v4 database whose agent_admin table lacks task_tools_enabled.
    let legacy_dir = tempfile::tempdir().unwrap();
    let db_path = legacy_dir.path().join(FILE);
    {
        let c = rusqlite::Connection::open(&db_path).unwrap();
        c.execute_batch(
            "CREATE TABLE agent_admin(id INTEGER PRIMARY KEY CHECK(id = 1), enabled INTEGER NOT NULL, global_token_cap INTEGER NOT NULL, allowed_users TEXT NOT NULL);
             INSERT INTO agent_admin(id, enabled, global_token_cap, allowed_users) VALUES(1, 1, 300000, '[\"u1\"]');
             PRAGMA user_version = 4;",
        )
        .unwrap();
    }
    let migrated = Store::open(legacy_dir.path()).unwrap();
    let m = migrated.admin().unwrap();
    assert!(m.enabled);
    assert!(m.task_tools_enabled, "migrated legacy row defaults ON per owner decision");
    assert_eq!(m.allowed_users, vec!["u1".to_owned()]);
}

#[test]
fn restart_recovery_expires_open_approval_cards_for_ended_runs() {
    let (_d, s) = store();
    let run_id = s
        .create_run(A, "task", "manual", "tasks", "Waiting task", 1)
        .unwrap()
        .unwrap();
    assert!(s.set_state(A, &run_id, "needs-input", Some("approval"), 2).unwrap());
    let aid = new_id();
    let body = json!({
        "agent": AGENT_NAME,
        "action": "tavily_search",
        "detail": "query",
        "approval": { "id": aid, "state": "open" },
        "links": [{ "id": run_id, "title": "Waiting task" }],
    });
    let _ = s
        .add_approval_feed(
            A,
            NewFeed {
                run_id: Some(&run_id),
                kind: "approval",
                channel: "tasks",
                title: "Approval needed",
                body: &body,
            },
            &aid,
            3,
        )
        .unwrap();

    let (ended, kept) = s.recover_resuming(10).unwrap();
    assert_eq!(ended, 1);
    assert_eq!(kept, Vec::<(String, String)>::new());
    assert_eq!(s.run(A, &run_id).unwrap().unwrap().state, "interrupted");
    let feed = s.feed(A, None, None, 10).unwrap();
    let card = feed.iter().find(|f| f.body["approval"]["id"] == aid).unwrap();
    assert_eq!(
        card.body["approval"]["state"], "expired",
        "restart recovery must expire open approval cards of ended runs"
    );
}

#[test]
fn approval_feed_card_round_trip_owner_scoped_and_expires() {
    let (_d, s) = store();
    let run_id = s
        .create_run(A, "task", "manual", "tasks", "t", 1)
        .unwrap()
        .unwrap();
    let aid = new_id();
    let body = json!({
        "agent": AGENT_NAME,
        "action": "tavily_search",
        "detail": "query: rust",
        "approval": { "id": aid, "state": "open" },
        "links": [{ "id": run_id, "title": "t" }],
    });
    let _fid = s
        .add_approval_feed(
            A,
            NewFeed {
                run_id: Some(&run_id),
                kind: "approval",
                channel: "tasks",
                title: "Approval needed: tavily_search",
                body: &body,
            },
            &aid,
            2,
        )
        .unwrap();

    // Another user cannot mutate A's approval card.
    assert!(!s.set_feed_approval_state(B, &aid, "approved").unwrap());
    let feed_a = s.feed(A, None, None, 10).unwrap();
    assert_eq!(feed_a[0].body["approval"]["state"], "open");

    // Owner update persists.
    assert!(s.set_feed_approval_state(A, &aid, "approved").unwrap());
    let feed_a = s.feed(A, None, None, 10).unwrap();
    assert_eq!(feed_a[0].body["approval"]["state"], "approved");

    // Second open card expires on expire_run_approvals.
    let aid2 = new_id();
    let body2 = json!({
        "approval": { "id": aid2, "state": "open" },
    });
    let _ = s
        .add_approval_feed(
            A,
            NewFeed {
                run_id: Some(&run_id),
                kind: "approval",
                channel: "tasks",
                title: "Approval 2",
                body: &body2,
            },
            &aid2,
            3,
        )
        .unwrap();
    assert_eq!(s.expire_run_approvals(A, &run_id).unwrap(), 1);
    let feed_a = s.feed(A, None, None, 10).unwrap();
    let card2 = feed_a
        .iter()
        .find(|f| f.body["approval"]["id"] == aid2)
        .unwrap();
    assert_eq!(card2.body["approval"]["state"], "expired");
}

#[test]
fn recover_resuming_cancels_rhythm_tick_rows_and_preserves_older_manual_waiting_run() {
    let (_d, s) = store();
    let (manual_id, _) = s
        .create_run_with(A, "task", "manual", "tasks", "waiting manual", 100, false, false)
        .unwrap()
        .unwrap();
    // Insert a NEWER queued rhythm_tick row alongside the older manual waiting run.
    let tick_id = new_id();
    s.with(|c| {
        c.execute(
            "INSERT INTO runs(id,user_id,agent_id,trig,kind,state,channel,title,created_at)              VALUES(?1,?2,'default','rhythm_tick','task','queued','tasks','staged tick',200)",
            params![tick_id, A],
        )
    })
    .unwrap();

    let (count, kept) = s.recover_resuming(300).unwrap();
    assert_eq!(count, 1, "only the rhythm_tick row should be ended");
    assert_eq!(
        kept,
        vec![(A.to_owned(), manual_id.clone())],
        "older waiting manual run must be kept and NOT evicted by newer rhythm_tick row"
    );
    let tick_row = s.run(A, &tick_id).unwrap().unwrap();
    assert_eq!(tick_row.state, "cancelled");
    assert_eq!(tick_row.error_code.as_deref(), Some("restart"));

    let manual_row = s.run(A, &manual_id).unwrap().unwrap();
    assert_eq!(manual_row.state, "queued");
}

#[test]
fn decide_speak_ledger_and_repetition_ring_enforce_isolation_caps_ttl_and_tiebreak() {
    let (d, s) = store();
    let limits = DecideSpeakRetentionLimits::default();
    let t0: i64 = 1_766_000_000_000;

    // L3: Opening Store executes ZERO Decide-Then-Speak DDL until the first write.
    {
        let raw = rusqlite::Connection::open(d.path().join("agents.db")).unwrap();
        let tables: i64 = raw
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table'                  AND name IN ('agent_decision_events', 'agent_repetition_ring')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tables, 0, "L3: Store::open must not create Decide-Then-Speak tables eagerly");
    }
    // Reads before first write return empty with zero DDL.
    assert!(s.decision_events(A, None, t0, limits, 20).unwrap().is_empty());
    assert!(s.load_repetition_ring(A, "tasks", t0, limits).unwrap().is_empty());
    {
        let raw = rusqlite::Connection::open(d.path().join("agents.db")).unwrap();
        let tables: i64 = raw
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table'                  AND name IN ('agent_decision_events', 'agent_repetition_ring')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tables, 0, "L3: reads must not execute DDL");
    }

    // R91 LOW #1: tick_dispatch_family breaks equal `at` ties deterministically by id DESC.
    let (run_id, _) = s
        .create_run_with(A, "task", "rhythm_tick", "tasks", "t", t0, false, false)
        .unwrap()
        .unwrap();
    s.audit(
        A,
        t0,
        &Audit {
            run_id: Some(&run_id),
            actor: "rhythm_tick",
            action: "tick.dispatch",
            target: Some("health_check"),
            outcome: "accepted",
            detail_code: Some("ask"),
        },
    )
    .unwrap();
    s.audit(
        A,
        t0,
        &Audit {
            run_id: Some(&run_id),
            actor: "rhythm_tick",
            action: "tick.dispatch",
            target: Some("passion_explore"),
            outcome: "accepted",
            detail_code: Some("ask"),
        },
    )
    .unwrap();
    assert_eq!(
        s.tick_dispatch_family(A, &run_id).unwrap().as_deref(),
        Some("passion_explore")
    );

    // Decision ledger: user A isolated from user B, 30-day TTL pruned on write AND filtered on read (L4).
    s.record_decision_event(
        &NewDecisionEvent {
            user_id: A,
            channel: "tasks",
            run_id: Some(&run_id),
            at: t0 - 3_000_000_000, // older than 30d
            tier: 0,
            decision: "silent",
            reason_code: "unchanged_state",
            world_state_hash: &"a".repeat(64),
            latency_ms: 1,
            tokens_out: 0,
            suppressed_by: Some("unchanged_state"),
        },
        limits,
    )
    .unwrap();
    s.record_decision_event(
        &NewDecisionEvent {
            user_id: A,
            channel: "tasks",
            run_id: Some(&run_id),
            at: t0,
            tier: 1,
            decision: "notify_owner",
            reason_code: "new_failure",
            world_state_hash: &"b".repeat(64),
            latency_ms: 42,
            tokens_out: 64,
            suppressed_by: None,
        },
        limits,
    )
    .unwrap();
    let a_events = s.decision_events(A, Some("tasks"), t0, limits, 20).unwrap();
    assert_eq!(a_events.len(), 1, "expired >30d event must be pruned");
    assert_eq!(a_events[0].decision, "notify_owner");
    assert!(
        s.decision_events(B, None, t0, limits, 20).unwrap().is_empty(),
        "user B must never see user A's decision events"
    );
    // L4: Reading past 30-day TTL returns empty even without a subsequent write.
    assert!(
        s.decision_events(A, Some("tasks"), t0 + limits.ledger_ttl_ms + 1, limits, 20)
            .unwrap()
            .is_empty(),
        "L4: decision_events must enforce 30-day TTL on read"
    );

    // M3: User B writing beyond ledger_max_rows (or with a newer timestamp) must NEVER prune User A!
    let small_limits = DecideSpeakRetentionLimits {
        ledger_max_rows: 3,
        ..limits
    };
    for i in 0..5_i64 {
        s.record_decision_event(
            &NewDecisionEvent {
                user_id: B,
                channel: "tasks",
                run_id: None,
                at: t0 + 10_000_000_000 + i * 1_000, // far in the future relative to A!
                tier: 0,
                decision: "silent",
                reason_code: "unchanged_state",
                world_state_hash: &"c".repeat(64),
                latency_ms: 1,
                tokens_out: 0,
                suppressed_by: Some("unchanged_state"),
            },
            small_limits,
        )
        .unwrap();
    }
    let a_after_b = s.decision_events(A, Some("tasks"), t0, small_limits, 20).unwrap();
    assert_eq!(
        a_after_b.len(),
        1,
        "M3: user B writes/pruning must never delete user A's decision events"
    );
    let b_after = s
        .decision_events(B, Some("tasks"), t0 + 10_000_005_000, small_limits, 20)
        .unwrap();
    assert_eq!(b_after.len(), 3, "M3: per-user ledger_max_rows cap must hold for user B");

    // Repetition ring: capped at 64 entries per (user, channel), 14-day TTL, user AND channel isolated (M7).
    for i in 0..70_i64 {
        s.record_repetition_entry(
            &NewRepetitionRingEntry {
                user_id: A,
                channel: "tasks",
                family: "wiki_garden",
                target_id: "ws",
                signature: "",
                world_state_hash: &format!("{i:064x}"),
                rationale_hash: &format!("{i:064x}"),
                ngram_fp: &[i as u64 + 1, i as u64 + 2],
                count: 1,
                last_at: t0 + i * 1_000,
            },
            limits,
        )
        .unwrap();
    }
    s.record_repetition_entry(
        &NewRepetitionRingEntry {
            user_id: A,
            channel: "owner_dm",
            family: "health_check",
            target_id: "host",
            signature: "sig-1",
            world_state_hash: &"d".repeat(64),
            rationale_hash: &"e".repeat(64),
            ngram_fp: &[99],
            count: 1,
            last_at: t0 + 70_000,
        },
        limits,
    )
    .unwrap();
    let ring_a = s.load_repetition_ring(A, "tasks", t0 + 70_000, limits).unwrap();
    assert_eq!(ring_a.len(), 64, "ring must cap at 64 entries per channel");
    assert_eq!(ring_a[0].last_at, t0 + 69_000);
    let ring_dm = s.load_repetition_ring(A, "owner_dm", t0 + 70_000, limits).unwrap();
    assert_eq!(ring_dm.len(), 1, "M7: channel isolation in repetition ring");
    assert_eq!(ring_dm[0].family, "health_check");
    assert!(
        s.load_repetition_ring(B, "tasks", t0 + 70_000, limits)
            .unwrap()
            .is_empty(),
        "user B must never see user A's repetition ring"
    );
    // Past 14-day TTL returns empty
    assert!(
        s.load_repetition_ring(A, "tasks", t0 + 1_300_000_000, limits)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn commit_decide_speak_emission_is_atomic_and_rolls_back_all_tables_on_failure() {
    let (d, s) = store();
    let limits = DecideSpeakRetentionLimits::default();
    let t0: i64 = 1_766_100_000_000;

    // Happy path: commits ring + feed + decision_event in ONE transaction.
    let res = s
        .commit_decide_speak_emission(
            &NewRepetitionRingEntry {
                user_id: A,
                channel: "tasks",
                family: "health_check",
                target_id: "ws",
                signature: "sig-ok",
                world_state_hash: &"a".repeat(64),
                rationale_hash: &"b".repeat(64),
                ngram_fp: &[1, 2, 3],
                count: 1,
                last_at: t0,
            },
            Some((
                A,
                NewFeed {
                    run_id: None,
                    kind: "decide.speak",
                    channel: "tasks",
                    title: "health_check",
                    body: &serde_json::json!({"text": "checked"}),
                },
                t0,
            )),
            &NewDecisionEvent {
                user_id: A,
                channel: "tasks",
                run_id: None,
                at: t0,
                tier: 1,
                decision: "notify_owner",
                reason_code: "ok",
                world_state_hash: &"a".repeat(64),
                latency_ms: 5,
                tokens_out: 10,
                suppressed_by: None,
            },
            limits,
        )
        .unwrap();
    assert!(res.feed_id.is_some());
    assert_eq!(s.load_repetition_ring(A, "tasks", t0, limits).unwrap().len(), 1);
    assert_eq!(s.feed(A, None, None, 10).unwrap().len(), 1);
    assert_eq!(s.decision_events(A, Some("tasks"), t0, limits, 10).unwrap().len(), 1);

    // Fault injection: abort any subsequent INSERT into agent_decision_events.
    // Neither agent_repetition_ring nor feed_items may gain a partial row!
    {
        let raw = rusqlite::Connection::open(d.path().join("agents.db")).unwrap();
        raw.execute_batch(
            "CREATE TRIGGER fail_decision_event_insert              BEFORE INSERT ON agent_decision_events              BEGIN SELECT RAISE(ABORT, 'injected failure'); END;",
        )
        .unwrap();
    }
    let err = s.commit_decide_speak_emission(
        &NewRepetitionRingEntry {
            user_id: A,
            channel: "tasks",
            family: "health_check",
            target_id: "ws2",
            signature: "sig-fail",
            world_state_hash: &"c".repeat(64),
            rationale_hash: &"d".repeat(64),
            ngram_fp: &[4, 5],
            count: 1,
            last_at: t0 + 1_000,
        },
        Some((
            A,
            NewFeed {
                run_id: None,
                kind: "decide.speak",
                channel: "tasks",
                title: "should_rollback",
                body: &serde_json::json!({"text": "rollback"}),
            },
            t0 + 1_000,
        )),
        &NewDecisionEvent {
            user_id: A,
            channel: "tasks",
            run_id: None,
            at: t0 + 1_000,
            tier: 1,
            decision: "notify_owner",
            reason_code: "fail",
            world_state_hash: &"c".repeat(64),
            latency_ms: 5,
            tokens_out: 10,
            suppressed_by: None,
        },
        limits,
    );
    assert!(err.is_err(), "H5: failed ledger insert must fail atomic commit");
    assert_eq!(
        s.load_repetition_ring(A, "tasks", t0 + 1_000, limits).unwrap().len(),
        1,
        "H5: repetition ring write must roll back with failed ledger insert"
    );
    assert_eq!(
        s.feed(A, None, None, 10).unwrap().len(),
        1,
        "H5: feed_items write must roll back with failed ledger insert"
    );
}


#[test]
fn needs_input_busy_is_user_scoped_and_owner_quiet_hours_persist_lazily() {
    let (_d, s) = store();
    s.update_admin(|a| {
        a.enabled = true;
        a.task_tools_enabled = true;
        a.allowed_users = vec![A.to_owned(), B.to_owned()];
    })
    .unwrap();
    let t0 = 1_766_200_000_000_i64;

    // r2-HIGH-1: User A opens a needs-input approval run -> User A gets Busy, User B IS admitted!
    let r_a = s
        .create_decide_approval_run(A, "rhythm_tick", "tasks", "Approval A", t0)
        .unwrap()
        .unwrap();
    assert!(s.set_state(A, &r_a, "needs-input", Some("approval"), t0).unwrap());
    assert_eq!(
        s.create_decide_approval_run(A, "rhythm_tick", "tasks", "Second A", t0 + 1)
            .unwrap(),
        Err(Refusal::Busy)
    );
    assert_eq!(
        s.check_run_admission(A, t0 + 1, true, true).unwrap(),
        Err(Refusal::Busy)
    );
    assert_eq!(
        s.check_run_admission(B, t0 + 1, true, true).unwrap(),
        Ok(()),
        "r2-HIGH-1: User A's needs-input approval run must NEVER block User B"
    );
    let r_b = s
        .create_decide_approval_run(B, "rhythm_tick", "tasks", "Approval B", t0 + 2)
        .unwrap()
        .unwrap();
    assert!(s.finish(A, &r_a, "done", None, t0 + 3).unwrap());
    assert!(s.finish(B, &r_b, "cancelled", Some("approval_rejected"), t0 + 4).unwrap());
    assert_eq!(s.check_run_admission(A, t0 + 5, true, true).unwrap(), Ok(()));

    // r2-LOW-4: Owner quiet-hours settings default to [22, 7), persist cleanly, and honor custom windows.
    let def = s.settings(A).unwrap();
    assert_eq!(def.quiet_start_hour, 22);
    assert_eq!(def.quiet_end_hour, 7);
    assert!(def.is_quiet_hour(22));
    assert!(def.is_quiet_hour(6));
    assert!(!def.is_quiet_hour(7));

    let mut custom = def;
    custom.quiet_start_hour = 23;
    custom.quiet_end_hour = 6;
    s.put_settings(A, &custom).unwrap();
    let loaded = s.settings(A).unwrap();
    assert_eq!(loaded.quiet_start_hour, 23);
    assert_eq!(loaded.quiet_end_hour, 6);
    assert!(!loaded.is_quiet_hour(6), "06:30 must NOT be quiet when owner sets 23..6");
    assert!(loaded.is_quiet_hour(23));

    // Equal start/end disables quiet hours completely.
    let mut disabled = loaded;
    disabled.quiet_start_hour = 0;
    disabled.quiet_end_hour = 0;
    s.put_settings(A, &disabled).unwrap();
    assert!(!s.settings(A).unwrap().is_quiet_hour(23));
    assert!(!s.settings(A).unwrap().is_quiet_hour(3));
}

#[test]
fn put_settings_performs_zero_ddl_when_flag_off_or_default_quiet_hours() {
    let dir = tempfile::tempdir().unwrap();
    let s = Store::open(dir.path()).unwrap();
    assert!(
        !s.has_quiet_hour_columns().unwrap(),
        "fresh store must not have quiet-hours columns before flag-ON write"
    );

    // Default quiet hours (22..7) with paused/cap change: ZERO ALTER TABLE DDL!
    let mut base = s.settings(A).unwrap();
    base.paused = true;
    base.daily_token_cap = 5_000;
    s.put_settings(A, &base).unwrap();
    assert!(
        !s.has_quiet_hour_columns().unwrap(),
        "r3-MED-2: put_settings with default quiet hours must run ZERO ALTER TABLE DDL"
    );
    let after_base = s.settings(A).unwrap();
    assert!(after_base.paused);
    assert_eq!(after_base.daily_token_cap, 5_000);
    assert_eq!(after_base.quiet_start_hour, DEFAULT_QUIET_START_HOUR);
    assert_eq!(after_base.quiet_end_hour, DEFAULT_QUIET_END_HOUR);

    // Flag OFF (`allow_quiet_ddl = false`) even if quiet hours differ: ZERO ALTER TABLE DDL!
    let mut flag_off_custom = after_base;
    flag_off_custom.paused = false;
    flag_off_custom.quiet_start_hour = 23;
    flag_off_custom.quiet_end_hour = 6;
    s.put_settings_with_quiet(A, &flag_off_custom, false).unwrap();
    assert!(
        !s.has_quiet_hour_columns().unwrap(),
        "r3-MED-2: put_settings_with_quiet(false) must run ZERO ALTER TABLE DDL when flag is OFF"
    );
    let after_off = s.settings(A).unwrap();
    assert!(!after_off.paused);
    assert_eq!(after_off.quiet_start_hour, DEFAULT_QUIET_START_HOUR);
    assert_eq!(after_off.quiet_end_hour, DEFAULT_QUIET_END_HOUR);

    // Flag ON (`allow_quiet_ddl = true`) with custom quiet hours: runs additive DDL and persists!
    s.put_settings_with_quiet(A, &flag_off_custom, true).unwrap();
    assert!(
        s.has_quiet_hour_columns().unwrap(),
        "flag-ON custom quiet-hours save must add and persist quiet columns"
    );
    let after_on = s.settings(A).unwrap();
    assert_eq!(after_on.quiet_start_hour, 23);
    assert_eq!(after_on.quiet_end_hour, 6);
}

#[test]
fn waiting_room_zero_ddl_when_flag_off_cap64_atomic_transitions_and_72h_fade() {
    use crate::waiting_room::{NewWaitingRoomItem, WaitingRoomTransition, DAY_MS, HOUR_MS};

    let dir = tempfile::tempdir().unwrap();
    let s = Store::open(dir.path()).unwrap();

    // Flag OFF: ZERO DDL on open, read, or settings save with allow_attention_ddl = false!
    assert!(!s.has_waiting_room_tables().unwrap());
    assert!(!s.has_attention_budget_columns().unwrap());
    assert_eq!(s.proactive_budget_snapshot(A, 1_000).unwrap().used_in_last_24h, 0);
    assert!(s.list_waiting_room(A, "waiting", 64).unwrap().is_empty());
    assert_eq!(s.active_mind_summary(A).unwrap().waiting_count, 0);
    assert_eq!(s.fade_expired_waiting_room(Some(A), 1_000).unwrap().faded_count, 0);

    let mut cfg = s.settings(A).unwrap();
    cfg.max_proactive_per_day = 5;
    cfg.quiet_start_min = 1_320;
    s.put_settings_with_flags(A, &cfg, false, false).unwrap();
    assert!(
        !s.has_attention_budget_columns().unwrap(),
        "flag OFF must perform ZERO attention-budget ALTER TABLE DDL"
    );
    assert!(!s.has_waiting_room_tables().unwrap());

    // Flag ON: attention-budget columns persist cleanly.
    s.put_settings_with_flags(A, &cfg, false, true).unwrap();
    assert!(s.has_attention_budget_columns().unwrap());
    let loaded = s.settings(A).unwrap();
    assert_eq!(loaded.max_proactive_per_day, 5);
    assert_eq!(loaded.quiet_start_min, 1_320);

    // Waiting Room 64-item cap: insert 65 items -> lowest-priority oldest evicted, 64 remain!
    let t0 = 1_766_500_000_000_i64;
    let first_id = s
        .insert_waiting_room_item(&NewWaitingRoomItem {
            user_id: A,
            channel: "tasks",
            kind: "want",
            family: "wiki_garden",
            target_id: "low-oldest",
            signature: "sig-0",
            title: "Lowest priority oldest",
            summary: "Should be evicted at 65th insert.",
            load_weight_milli: 400,
            priority: 1,
            status: "waiting",
            deferred_reason: Some("interruption_budget"),
            source_run_id: None,
            approval_id: None,
            action_payload_json: None,
            created_at: t0,
            expires_at: t0 + 72 * HOUR_MS,
        })
        .unwrap();
    for i in 1..65_u8 {
        s.insert_waiting_room_item(&NewWaitingRoomItem {
            user_id: A,
            channel: "tasks",
            kind: "want",
            family: "wiki_garden",
            target_id: &format!("item-{i}"),
            signature: &format!("sig-{i}"),
            title: &format!("Synthetic item {i}"),
            summary: "Queued synthetic item.",
            load_weight_milli: 400,
            priority: 50,
            status: "waiting",
            deferred_reason: Some("quiet_hours"),
            source_run_id: None,
            approval_id: None,
            action_payload_json: None,
            created_at: t0 + i64::from(i) * 1_000,
            expires_at: t0 + 72 * HOUR_MS + i64::from(i) * 1_000,
        })
        .unwrap();
    }
    let waiting = s.list_waiting_room(A, "waiting", 128).unwrap();
    assert_eq!(waiting.len(), 64, "Waiting Room must cap at 64 items per user");
    assert!(
        !waiting.iter().any(|w| w.id == first_id),
        "lowest-priority oldest waiting item must be evicted on 65th insert"
    );
    // Waiting items contribute 0 to active_load_milli!
    let summary = s.active_mind_summary(A).unwrap();
    assert_eq!(summary.active_load_milli, 0);
    assert_eq!(summary.waiting_count, 64);

    // Cross-user isolation: B cannot see or transition A's item!
    let target_id = waiting[0].id.clone();
    assert!(s.list_waiting_room(B, "waiting", 64).unwrap().is_empty());
    assert_eq!(
        s.transition_waiting_room_item(B, &target_id, "promoted", t0 + 100_000).unwrap(),
        WaitingRoomTransition::NotFound
    );
    assert_eq!(
        s.defer_waiting_room_item(B, &target_id, 72, t0 + 100_000).unwrap(),
        WaitingRoomTransition::NotFound
    );

    // Single-winner atomic CAS on promote: first wins, second returns AlreadyDecided("promoted")!
    assert!(matches!(
        s.transition_waiting_room_item(A, &target_id, "promoted", t0 + 100_000).unwrap(),
        WaitingRoomTransition::Transitioned(_)
    ));
    assert_eq!(
        s.transition_waiting_room_item(A, &target_id, "promoted", t0 + 100_001).unwrap(),
        WaitingRoomTransition::AlreadyDecided("promoted".to_owned())
    );

    // MED-1: list_waiting_room_at filters out expired items EVEN BEFORE fade pass runs!
    assert_eq!(
        s.list_waiting_room_at(A, "waiting", 128, Some(t0 + 71 * HOUR_MS + 59 * 60_000))
            .unwrap()
            .len(),
        63
    );
    assert!(
        s.list_waiting_room_at(A, "waiting", 128, Some(t0 + 72 * HOUR_MS + 120_000))
            .unwrap()
            .is_empty(),
        "MED-1: list_waiting_room_at must hide expired items even before fade pass runs"
    );

    // 72h natural fading: at 71h59m -> 0 faded; at 72h02m -> all remaining 63 waiting items fade!
    assert_eq!(
        s.fade_expired_waiting_room(Some(A), t0 + 71 * HOUR_MS + 59 * 60_000)
            .unwrap()
            .faded_count,
        0
    );
    let faded = s
        .fade_expired_waiting_room(Some(A), t0 + 72 * HOUR_MS + 120_000)
        .unwrap();
    assert_eq!(faded.faded_count, 63);
    assert!(s.list_waiting_room(A, "waiting", 64).unwrap().is_empty());

    // 30-day archive prune cleans old faded/promoted rows.
    let pruned = s
        .fade_expired_waiting_room(Some(A), t0 + 35 * DAY_MS)
        .unwrap();
    assert!(pruned.pruned_count >= 64);
}


#[test]
fn memory_identity_zero_ddl_immutability_cross_user_and_trait_cas() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    // 1. Zero DDL when untouched (flag OFF): reads succeed with empty defaults and 0 tables.
    assert!(!store.has_memory_identity_tables().unwrap());
    let empty_snap = store.load_memory_identity_snapshot("alice").unwrap();
    assert!(empty_snap.short.is_empty());
    assert!(empty_snap.liminal.is_empty());
    assert!(!store.has_memory_identity_tables().unwrap());
    assert_eq!(
        store
            .decide_learned_trait_proposal("alice", "missing", true, "alice", 16, 1_000)
            .unwrap(),
        TraitDecisionOutcome::NotFound
    );
    assert!(!store.has_memory_identity_tables().unwrap());

    // 2. Atomic night consolidation commit writes short, long, liminal, belief, and 1 pending trait.
    let t0 = 1_766_500_000_000_i64;
    let commit1 = NightConsolidationCommit {
        short: vec![StoredMemoryTierRow {
            tier: "short".to_owned(),
            id: "s-1".to_owned(),
            text: "Synthetic short note".to_owned(),
            kind: "fact".to_owned(),
            strength: 3.0,
            recalled: 1,
            distinct_recall_days: 1,
            recall_days: vec!["2026-12-17".to_owned()],
            since_ms: t0,
            last_recalled_ms: t0,
            provenance: "local".to_owned(),
        }],
        long: vec![],
        liminal: vec![StoredLiminalRow {
            id: "lim-1".to_owned(),
            sentence: "Calm morning briefs keep focus steady.".to_owned(),
            sentence_sha256: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                .to_owned(),
            kind: "moment".to_owned(),
            origin_since_ms: t0 - 86_400_000,
            distilled_at_ms: t0,
            resurfaced_count: 0,
            last_resurfaced_ms: None,
            provenance: "local".to_owned(),
        }],
        beliefs: vec![StoredSelfBeliefRow {
            id: "b-1".to_owned(),
            text: "Checking build queue early avoids stalls.".to_owned(),
            success_evidence: 10,
            failure_evidence: 0,
            wilson_lower: 0.72,
            distinct_nights: 4,
            provenance: "local".to_owned(),
            updated_at_ms: t0,
        }],
        new_trait_proposal: Some(StoredLearnedTraitRow {
            id: "tr-1".to_owned(),
            text: "Keep morning summaries brief.".to_owned(),
            evidence_nights: 4,
            source_dates: vec![
                "2026-12-15".to_owned(),
                "2026-12-16".to_owned(),
                "2026-12-17".to_owned(),
            ],
            provenance: "local".to_owned(),
            status: "pending".to_owned(),
            added_at_ms: t0,
            decided_at_ms: None,
            approved_by: None,
        }),
        cursor_journal_date: Some("2026-12-18".to_owned()),
        evicted_total: 1,
        tos_provenance_blocked: 0,
        diff_md: "## Night Consolidation\n".to_owned(),
        locked_core_sha256: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
            .to_owned(),
        now_ms: t0,
    };
    store.commit_night_consolidation_tx("alice", &commit1).unwrap();
    assert!(store.has_memory_identity_tables().unwrap());

    // 3. Cross-user isolation: bob sees ZERO of alice's rows and cannot approve alice's trait!
    let bob_snap = store.load_memory_identity_snapshot("bob").unwrap();
    assert!(bob_snap.short.is_empty());
    assert!(bob_snap.liminal.is_empty());
    assert!(bob_snap.traits.is_empty());
    assert_eq!(
        store
            .decide_learned_trait_proposal("bob", "tr-1", true, "bob", 16, t0 + 1_000)
            .unwrap(),
        TraitDecisionOutcome::NotFound
    );

    // 4. DB-level Liminal write-once immutability: mutating sentence rolls back the ENTIRE tx!
    let mut commit_bad = commit1.clone();
    commit_bad.short[0].text = "Should be rolled back".to_owned();
    commit_bad.liminal[0].sentence = "Tampered sentence.".to_owned();
    assert!(matches!(
        store.commit_night_consolidation_tx("alice", &commit_bad),
        Err(MemoryStoreError::LiminalImmutableViolation)
    ));
    let after_bad = store.load_memory_identity_snapshot("alice").unwrap();
    assert_eq!(after_bad.short[0].text, "Synthetic short note");
    assert_eq!(
        after_bad.liminal[0].sentence,
        "Calm morning briefs keep focus steady."
    );

    // 5. Resurface increments counter without changing sentence or sha256!
    assert_eq!(
        store
            .record_liminal_resurface("alice", &["lim-1".to_owned()], t0 + 5_000)
            .unwrap(),
        1
    );
    let after_resurf = store.load_memory_identity_snapshot("alice").unwrap();
    assert_eq!(after_resurf.liminal[0].resurfaced_count, 1);
    assert_eq!(
        after_resurf.liminal[0].sentence_sha256,
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
    );

    // 6. Single-winner CAS trait approval + duplicate approval refused!
    let approved = store
        .decide_learned_trait_proposal("alice", "tr-1", true, "alice", 16, t0 + 6_000)
        .unwrap();
    assert!(matches!(approved, TraitDecisionOutcome::Updated(ref r) if r.status == "approved"));
    assert_eq!(
        store
            .decide_learned_trait_proposal("alice", "tr-1", true, "alice", 16, t0 + 7_000)
            .unwrap(),
        TraitDecisionOutcome::AlreadyDecided("approved".to_owned())
    );

    // 7. Integrity alert records alert ONLY without altering memory tiers or traits!
    store
        .record_locked_core_integrity_alert("alice", "Locked core SHA-256 mismatch", t0 + 8_000)
        .unwrap();
    let after_alert = store.load_memory_identity_snapshot("alice").unwrap();
    assert_eq!(
        after_alert.meta.integrity_alert_text.as_deref(),
        Some("Locked core SHA-256 mismatch")
    );
    assert_eq!(after_alert.short.len(), 1);
    assert_eq!(after_alert.traits.len(), 1);
}

#[test]
fn memory_identity_r2_provenance_check_pending_hardcode_cap16_reject_and_alert_block() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let t0 = 1_766_500_000_000_i64;

    // 1. MED-1: SQLite CHECK constraint MUST reject cloud_diagnostic on commit!
    let bad_prov = NightConsolidationCommit {
        short: vec![StoredMemoryTierRow {
            tier: "short".to_owned(),
            id: "s-cloud".to_owned(),
            text: "Cloud row".to_owned(),
            kind: "fact".to_owned(),
            strength: 5.0,
            recalled: 1,
            distinct_recall_days: 1,
            recall_days: vec!["2026-12-18".to_owned()],
            since_ms: t0,
            last_recalled_ms: t0,
            provenance: "cloud_diagnostic".to_owned(),
        }],
        long: vec![],
        liminal: vec![],
        beliefs: vec![],
        new_trait_proposal: None,
        cursor_journal_date: Some("2026-12-18".to_owned()),
        evicted_total: 0,
        tos_provenance_blocked: 0,
        diff_md: String::new(),
        locked_core_sha256: "a".repeat(64),
        now_ms: t0,
    };
    assert!(matches!(
        store.commit_night_consolidation_tx("alice", &bad_prov),
        Err(MemoryStoreError::Store(_))
    ));

    // 2. MED-1: Even if caller passes status="approved" + approved_by=Some("bot"), SQLite MUST
    //    hardcode 'pending' and NULL so consolidation can NEVER self-approve!
    let spoofed_trait = NightConsolidationCommit {
        short: vec![],
        long: vec![],
        liminal: vec![],
        beliefs: vec![],
        new_trait_proposal: Some(StoredLearnedTraitRow {
            id: "11111111111111111111111111111111".to_owned(),
            text: "Keep summaries concise.".to_owned(),
            evidence_nights: 4,
            source_dates: vec!["2026-12-18".to_owned()],
            provenance: "local".to_owned(),
            status: "approved".to_owned(),
            added_at_ms: t0,
            decided_at_ms: Some(t0),
            approved_by: Some("bot".to_owned()),
        }),
        cursor_journal_date: Some("2026-12-18".to_owned()),
        evicted_total: 0,
        tos_provenance_blocked: 0,
        diff_md: String::new(),
        locked_core_sha256: "a".repeat(64),
        now_ms: t0,
    };
    store.commit_night_consolidation_tx("alice", &spoofed_trait).unwrap();
    let snap = store.load_memory_identity_snapshot("alice").unwrap();
    assert_eq!(snap.traits[0].status, "pending");
    assert!(snap.traits[0].decided_at_ms.is_none());
    assert!(snap.traits[0].approved_by.is_none());

    // 3. MED-4: Trait reject (approve=false) sets status="rejected", approved_by=None, duplicate fails!
    let rej = store
        .decide_learned_trait_proposal(
            "alice",
            "11111111111111111111111111111111",
            false,
            "alice",
            16,
            t0 + 1_000,
        )
        .unwrap();
    assert!(matches!(rej, TraitDecisionOutcome::Updated(ref r) if r.status == "rejected" && r.approved_by.is_none()));
    assert_eq!(
        store
            .decide_learned_trait_proposal(
                "alice",
                "11111111111111111111111111111111",
                true,
                "alice",
                16,
                t0 + 2_000,
            )
            .unwrap(),
        TraitDecisionOutcome::AlreadyDecided("rejected".to_owned())
    );

    // 4. MED-4: Trait cap of 16 -> 16 approvals succeed, 17th returns CapReached!
    for i in 0..17_usize {
        let tid = format!("{i:032x}");
        let mut c = spoofed_trait.clone();
        c.new_trait_proposal = Some(StoredLearnedTraitRow {
            id: tid.clone(),
            text: format!("Approved behavioral trait number {i}."),
            evidence_nights: 4,
            source_dates: vec!["2026-12-18".to_owned()],
            provenance: "local".to_owned(),
            status: "pending".to_owned(),
            added_at_ms: t0 + (i as i64) * 10,
            decided_at_ms: None,
            approved_by: None,
        });
        store.commit_night_consolidation_tx("alice", &c).unwrap();
        let dec = store
            .decide_learned_trait_proposal("alice", &tid, true, "alice", 16, t0 + 10_000 + (i as i64))
            .unwrap();
        if i < 16 {
            assert!(matches!(dec, TraitDecisionOutcome::Updated(_)), "trait {i} must approve");
        } else {
            assert_eq!(dec, TraitDecisionOutcome::CapReached, "17th trait must hit cap 16");
        }
    }

    // 5. HIGH-2: Active integrity_alert_text fails closed on trait decisions with LockedCoreTampered!
    let tid17 = format!("{:032x}", 16_usize);
    store
        .record_locked_core_integrity_alert("alice", "Tamper detected", t0 + 20_000)
        .unwrap();
    assert_eq!(
        store
            .decide_learned_trait_proposal("alice", &tid17, false, "alice", 16, t0 + 21_000)
            .unwrap(),
        TraitDecisionOutcome::LockedCoreTampered
    );
}

#[test]
fn constitution_sha256_migrates_existing_v4_runs_table_and_persists() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join(FILE);
    {
        // Seed a legacy v4 DB without `runs.constitution_sha256`.
        let c = rusqlite::Connection::open(&db_path).unwrap();
        c.execute_batch(
            "CREATE TABLE runs(
               id TEXT PRIMARY KEY, user_id TEXT NOT NULL, agent_id TEXT NOT NULL, routine_id TEXT,
               trig TEXT NOT NULL, kind TEXT NOT NULL, state TEXT NOT NULL, channel TEXT NOT NULL, title TEXT NOT NULL,
               created_at INTEGER NOT NULL, started_at INTEGER, ended_at INTEGER, model TEXT,
               tokens_in INTEGER NOT NULL DEFAULT 0, tokens_out INTEGER NOT NULL DEFAULT 0,
               tool_calls INTEGER NOT NULL DEFAULT 0, error_code TEXT, reason TEXT,
               archived INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE run_events(
               run_id TEXT NOT NULL, user_id TEXT NOT NULL, seq INTEGER NOT NULL, at INTEGER NOT NULL,
               event TEXT NOT NULL, step TEXT, tool TEXT, arg TEXT, ok INTEGER, PRIMARY KEY(run_id, seq));
             CREATE TABLE feed_items(
               id TEXT PRIMARY KEY, user_id TEXT NOT NULL, run_id TEXT, kind TEXT NOT NULL, channel TEXT NOT NULL,
               created_at INTEGER NOT NULL, title TEXT NOT NULL, body_json TEXT NOT NULL,
               read_at INTEGER, dismissed_at INTEGER, approval_id TEXT);
             CREATE TABLE audit(
               id INTEGER PRIMARY KEY AUTOINCREMENT, user_id TEXT NOT NULL, at INTEGER NOT NULL, run_id TEXT,
               actor TEXT NOT NULL, action TEXT NOT NULL, target TEXT, outcome TEXT NOT NULL, detail_code TEXT);
             CREATE TABLE agent_settings(
               user_id TEXT PRIMARY KEY, paused INTEGER NOT NULL DEFAULT 0, full_auto INTEGER NOT NULL DEFAULT 0,
               full_auto_since INTEGER, daily_token_cap INTEGER NOT NULL, max_run_secs INTEGER NOT NULL);
             CREATE TABLE agent_admin(
               id INTEGER PRIMARY KEY CHECK(id = 1), enabled INTEGER NOT NULL, global_token_cap INTEGER NOT NULL,
               allowed_users TEXT NOT NULL);
             INSERT INTO runs(id,user_id,agent_id,trig,kind,state,channel,title,created_at)
               VALUES('run-legacy','alice','novie','manual','task','done','tasks','Legacy run',100);
             PRAGMA user_version = 4;",
        )
        .unwrap();
    }

    let store = Store::open(dir.path()).unwrap();
    // Pre-existing row loads cleanly with constitution_sha256 = None.
    let legacy = store.run("alice", "run-legacy").unwrap().unwrap();
    assert_eq!(legacy.constitution_sha256, None);
    assert!(legacy.detail_json(200)["constitutionSha256"].is_null());

    // Persisting a SHA-256 round-trips through Run and detail_json().
    let sha = "a".repeat(64);
    store
        .set_constitution_sha256("alice", "run-legacy", Some(&sha))
        .unwrap();
    let updated = store.run("alice", "run-legacy").unwrap().unwrap();
    assert_eq!(updated.constitution_sha256.as_deref(), Some(sha.as_str()));
    assert_eq!(updated.detail_json(200)["constitutionSha256"], sha);

    // Schema version stays 4 for backwards compatibility.
    let uv: i64 = store
        .with(|c| c.query_row("PRAGMA user_version", [], |r| r.get(0)))
        .unwrap();
    assert_eq!(uv, SCHEMA);
}

#[test]
fn step_wait_arg_round_trips_and_rejects_non_allowlisted_text() {
    assert_eq!(
        format_step_wait_arg(YIELD_REASON_USER_WAITING, None),
        "user_waiting"
    );
    assert_eq!(
        format_step_wait_arg(YIELD_REASON_USER_WAITING, Some(142)),
        "user_waiting:142"
    );
    assert_eq!(
        parse_step_wait_arg(Some("user_waiting")),
        (Some(YIELD_REASON_USER_WAITING), None)
    );
    assert_eq!(
        parse_step_wait_arg(Some("user_waiting:142")),
        (Some(YIELD_REASON_USER_WAITING), Some(142))
    );
    assert_eq!(
        parse_step_wait_arg(Some("user_waiting:not-a-number")),
        (Some(YIELD_REASON_USER_WAITING), None)
    );
    assert_eq!(parse_step_wait_arg(None), (None, None));
    assert_eq!(
        parse_step_wait_arg(Some("secret prompt text")),
        (None, None)
    );
    assert_eq!(
        parse_step_wait_arg(Some("/var/lib/noevia-diary/entry:5")),
        (None, None)
    );
}
