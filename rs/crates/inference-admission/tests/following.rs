//! [`Scheduler::arrive_following`]: a person's request for "the loaded chat model".
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use inference_admission::{
    parse_listing, Action, Admission, Arrival, ArrivalMeta, Config, Grant, Priority, QueuePolicy,
    Refusal, Scheduler, Ticket, UnloadOutcome, WaitKind, WaiterKey,
};

const WAIT: u64 = 60_000;

fn list(s: &mut Scheduler, rows: &[(&str, &str)]) {
    let data: Vec<_> = rows
        .iter()
        .map(|(id, status)| serde_json::json!({ "id": id, "status": { "value": status } }))
        .collect();
    let body = serde_json::json!({ "data": data }).to_string();
    s.observe(parse_listing(body.as_bytes()).unwrap());
}

fn scheduler(owner_hold_ms: u64, rows: &[(&str, &str)]) -> Scheduler {
    let mut s = Scheduler::new(Config {
        owner_hold_ms,
        residency_grace_ms: 0,
        not_chat: ["embed".to_owned()].into(),
        ..Config::default()
    });
    s.set_policy(QueuePolicy {
        slots: 1,
        ..s.policy()
    });
    list(&mut s, rows);
    s
}

fn follow(s: &mut Scheduler, now: u64, may_wake: bool) -> Arrival {
    s.arrive_following(now, may_wake, WAIT, None, None)
}

fn named(s: &mut Scheduler, now: u64, model: &str, class: Priority) -> Arrival {
    let meta = ArrivalMeta {
        class,
        ticket: None,
        ..Default::default()
    };
    s.arrive_meta(now, model, WaitKind::Request, None, WAIT, None, meta)
}

fn admitted(arrival: Arrival) -> Ticket {
    match arrival {
        Arrival::Admitted(Admission::Request(ticket)) => ticket,
        other => panic!("not admitted: {other:?}"),
    }
}

fn queued(arrival: Arrival) -> WaiterKey {
    match arrival {
        Arrival::Queued { waiter, .. } => waiter,
        other => panic!("not queued: {other:?}"),
    }
}

/// Who was granted, on which model.
fn grants(actions: &[Action]) -> Vec<(WaiterKey, Ticket)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::Granted {
                waiter,
                grant: Grant::Request(ticket),
                ..
            } => Some((*waiter, ticket.clone())),
            _ => None,
        })
        .collect()
}

fn unloads(actions: &[Action]) -> Vec<String> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::Unload { model } => Some(model.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn it_runs_on_the_loaded_model_and_waits_for_its_slot() {
    let mut s = scheduler(0, &[("a", "loaded")]);
    let first = admitted(follow(&mut s, 0, false));
    assert_eq!((first.model.as_str(), first.class), ("a", Priority::User));
    let waiting = queued(follow(&mut s, 1, false));
    assert_eq!(s.user_waiting(), 1);
    assert_eq!(s.status(1).queue[0].model, "a");
    assert!(grants(&s.poll(2)).is_empty());
    s.finish(3, &first);
    let granted = grants(&s.poll(3));
    assert_eq!(granted.len(), 1);
    assert_eq!((granted[0].0, granted[0].1.model.as_str()), (waiting, "a"));
    assert_eq!(s.waiting(), 0);
}

#[test]
fn people_are_served_in_arrival_order_and_before_background() {
    let mut s = scheduler(0, &[("a", "loaded")]);
    let running = admitted(named(&mut s, 0, "a", Priority::User));
    let background = queued(named(&mut s, 1, "a", Priority::Background));
    let by_name = queued(named(&mut s, 2, "a", Priority::User));
    let by_alias = queued(follow(&mut s, 3, false));
    let late = queued(named(&mut s, 4, "a", Priority::User));
    let mut order = Vec::new();
    let mut last = running;
    for now in 5..9 {
        s.finish(now, &last);
        let granted = grants(&s.poll(now));
        assert_eq!(granted.len(), 1);
        order.push(granted[0].0);
        last = granted[0].1.clone();
    }
    assert_eq!(order, vec![by_name, by_alias, late, background]);
}

#[test]
fn it_goes_along_with_a_switch_and_never_back() {
    let rows = |a, b| [("a", a), ("b", b)];
    let mut s = scheduler(0, &rows("loaded", "unloaded"));
    let running = admitted(follow(&mut s, 0, false));
    let to_b = queued(named(&mut s, 1, "b", Priority::User));
    let waiting = queued(follow(&mut s, 2, false));
    s.finish(3, &running);
    let actions = s.poll(3);
    assert!(grants(&actions).is_empty());
    assert_eq!(unloads(&actions), ["a"]);
    // One that arrives during the switch waits as well.
    let during = queued(follow(&mut s, 4, false));
    s.unload_result(5, "a", UnloadOutcome::Accepted);
    list(&mut s, &rows("unloaded", "unloaded"));
    let granted = grants(&s.poll(6));
    assert_eq!(granted.len(), 1, "only the request that names it loads b");
    assert_eq!(granted[0].0, to_b);
    // It ended before a listing showed b loaded: that is not "nothing loaded".
    s.finish(7, &granted[0].1);
    assert!(s.poll(7).is_empty());
    list(&mut s, &rows("unloaded", "loaded"));
    let granted = grants(&s.poll(8));
    assert_eq!((granted[0].0, granted[0].1.model.as_str()), (waiting, "b"));
    s.finish(9, &granted[0].1);
    let granted = grants(&s.poll(9));
    assert_eq!((granted[0].0, granted[0].1.model.as_str()), (during, "b"));
    assert_eq!(s.status(9).counters.switches, 1);
}

#[test]
fn an_idle_loaded_model_serves_it_although_background_waits_for_another() {
    for owner_hold_ms in [0, 120_000] {
        let mut s = scheduler(owner_hold_ms, &[("a", "loaded"), ("b", "unloaded")]);
        let running = admitted(named(&mut s, 0, "a", Priority::User));
        queued(named(&mut s, 1, "b", Priority::Agent));
        let waiting = queued(follow(&mut s, 2, false));
        s.finish(3, &running);
        let actions = s.poll(3);
        assert_eq!(unloads(&actions), Vec::<String>::new());
        assert_eq!(grants(&actions)[0].0, waiting);
    }
}

#[test]
fn nothing_loaded_or_only_a_sleeping_or_embedding_model() {
    for rows in [[("a", "unloaded")], [("embed", "loaded")]] {
        let mut s = scheduler(0, &rows);
        assert_eq!(
            follow(&mut s, 0, true),
            Arrival::Refused(Refusal::AutomatedLoadDenied)
        );
        assert!(s.poll(1).is_empty());
    }
    let mut s = scheduler(0, &[("a", "sleeping")]);
    assert_eq!(
        follow(&mut s, 0, false),
        Arrival::Refused(Refusal::AutomatedLoadDenied)
    );
    assert_eq!(admitted(follow(&mut s, 0, true)).model, "a");
}

#[test]
fn it_is_refused_when_the_model_goes_away_and_forgotten_when_its_client_does() {
    let mut s = scheduler(0, &[("a", "loaded")]);
    let running = admitted(follow(&mut s, 0, true));
    let waiting = queued(follow(&mut s, 1, true));
    let gone = queued(follow(&mut s, 2, true));
    s.cancel(gone);
    assert_eq!(s.waiting(), 1);
    s.finish(3, &running);
    list(&mut s, &[("a", "unloaded")]);
    // The slot is free, but nothing is loaded any more.
    let actions = s.poll(4);
    assert!(grants(&actions).is_empty());
    assert!(matches!(
        actions[..],
        [Action::Rejected { waiter, refusal: Refusal::AutomatedLoadDenied, .. }] if waiter == waiting
    ));
    assert_eq!((s.waiting(), s.status(5).queue.len()), (0, 0));
}

#[test]
fn one_whose_client_left_is_not_in_the_way_of_the_next() {
    let mut s = scheduler(0, &[("a", "loaded")]);
    let running = admitted(follow(&mut s, 0, true));
    let gone = queued(follow(&mut s, 1, true));
    s.cancel(gone);
    s.finish(2, &running);
    assert_eq!(admitted(follow(&mut s, 3, true)).model, "a");
}

#[test]
fn it_waits_no_longer_than_its_limit() {
    let mut s = scheduler(0, &[("a", "loaded")]);
    let _running = admitted(follow(&mut s, 0, false));
    let waiting = queued(follow(&mut s, 1, false));
    let actions = s.poll(1 + WAIT);
    assert!(matches!(
        actions[..],
        [Action::Rejected { waiter, refusal: Refusal::QueueTimeout, .. }] if waiter == waiting
    ));
}
