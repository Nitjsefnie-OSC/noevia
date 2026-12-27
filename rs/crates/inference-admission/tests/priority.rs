//! The priority queue of the scheduler: classes, per-model slots, the starvation guard, the queue
//! status. Model ids are synthetic route names.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use inference_admission::{
    Action, Admission, Arrival, ArrivalMeta, Config, Grant, Listing, ModelRow, Priority,
    QueuePolicy, Refusal, RowStatus, Scheduler, Ticket, UnloadOutcome, WaitKind, WaiterKey,
};

const CODE: &str = "route-code";
const SMART: &str = "route-smart";
const THIRD: &str = "route-third";

fn cfg() -> Config {
    Config {
        exempt: std::collections::BTreeSet::new(),
        not_chat: Default::default(),
        pinned_model: None,
        max_waiters: 64,
        max_leases: 4,
        max_wait_ms: 100_000,
        fair_hold_ms: 1_000,
        residency_grace_ms: 200,
        lease_idle_ms: 500,
        lease_hard_ms: 5_000,
        unload_timeout_ms: 2_000,
        router_down_grace_ms: 300,
        session_hold_ms: 3_000,
        owner_hold_ms: 0,
    }
}

fn listing(rows: &[(&str, RowStatus)]) -> Listing {
    Listing {
        rows: rows
            .iter()
            .map(|(id, status)| ModelRow {
                id: (*id).to_owned(),
                status: *status,
                small: false,
                aliases: Vec::new(),
            })
            .collect(),
    }
}

fn with_loaded(model: &str) -> Scheduler {
    let mut s = Scheduler::new(cfg());
    s.observe(listing(&[(model, RowStatus::Loaded)]));
    s
}

fn one_slot() -> Scheduler {
    let mut s = with_loaded(CODE);
    s.set_policy(QueuePolicy {
        slots: 1,
        max_background_wait_ms: 600_000,
        reserve_user_slot: false,
    });
    s
}

fn meta(class: Priority, ticket: &str) -> ArrivalMeta {
    ArrivalMeta {
        class,
        ticket: (!ticket.is_empty()).then(|| ticket.to_owned()),
        ..Default::default()
    }
}

fn arrive(s: &mut Scheduler, now: u64, model: &str, class: Priority, ticket: &str) -> Arrival {
    s.arrive_meta(
        now,
        model,
        WaitKind::Request,
        None,
        50_000,
        None,
        meta(class, ticket),
    )
}

fn admitted(arrival: Arrival) -> Ticket {
    match arrival {
        Arrival::Admitted(Admission::Request(ticket)) => ticket,
        other => panic!("expected an admitted request, got {other:?}"),
    }
}

fn queued(arrival: Arrival) -> WaiterKey {
    match arrival {
        Arrival::Queued { waiter, .. } => waiter,
        other => panic!("expected a queued waiter, got {other:?}"),
    }
}

fn granted(actions: &[Action]) -> Vec<(WaiterKey, Ticket)> {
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
fn a_user_request_is_served_next_behind_a_flood_of_background_work() {
    let mut s = one_slot();
    let running = admitted(arrive(&mut s, 0, CODE, Priority::Background, ""));
    let flood: Vec<WaiterKey> = (1..=20)
        .map(|i| queued(arrive(&mut s, i, CODE, Priority::Background, "")))
        .collect();
    let user = queued(arrive(&mut s, 30, CODE, Priority::User, ""));
    // The running generation is left alone: nothing is granted, unloaded or refused meanwhile.
    assert!(s.poll(40).is_empty());
    assert_eq!(s.in_flight(CODE), 1);
    s.finish(50, &running);
    let g = granted(&s.poll(51));
    assert_eq!(g.len(), 1, "one slot, one grant");
    assert_eq!(
        g[0].0, user,
        "the user request is next, not behind background"
    );
    // Then the flood, first come first served.
    s.finish(60, &g[0].1);
    let g = granted(&s.poll(61));
    assert_eq!(g[0].0, flood[0]);
}

#[test]
fn agent_beats_background_and_user_beats_agent() {
    let mut s = one_slot();
    let running = admitted(arrive(&mut s, 0, CODE, Priority::Background, ""));
    let bg = queued(arrive(&mut s, 1, CODE, Priority::Background, ""));
    let agent = queued(arrive(&mut s, 2, CODE, Priority::Agent, ""));
    let user = queued(arrive(&mut s, 3, CODE, Priority::User, ""));
    s.finish(10, &running);
    let mut order = Vec::new();
    let mut now = 11;
    loop {
        let g = granted(&s.poll(now));
        let Some((key, ticket)) = g.first().cloned() else {
            break;
        };
        order.push(key);
        s.finish(now + 1, &ticket);
        now += 2;
    }
    assert_eq!(order, vec![user, agent, bg]);
}

#[test]
fn first_come_first_served_within_a_class() {
    let mut s = one_slot();
    let running = admitted(arrive(&mut s, 0, CODE, Priority::Agent, ""));
    let first = queued(arrive(&mut s, 1, CODE, Priority::Agent, ""));
    let second = queued(arrive(&mut s, 2, CODE, Priority::Agent, ""));
    let third = queued(arrive(&mut s, 3, CODE, Priority::Agent, ""));
    s.finish(5, &running);
    let mut order = Vec::new();
    let mut now = 6;
    while let Some((key, ticket)) = granted(&s.poll(now)).first().cloned() {
        order.push(key);
        s.finish(now + 1, &ticket);
        now += 2;
    }
    assert_eq!(order, vec![first, second, third]);
}

#[test]
fn an_old_background_waiter_is_promoted_one_class() {
    let mut s = one_slot();
    s.set_policy(QueuePolicy {
        slots: 1,
        max_background_wait_ms: 1_000,
        reserve_user_slot: false,
    });
    let running = admitted(arrive(&mut s, 0, CODE, Priority::Agent, ""));
    let bg = queued(arrive(&mut s, 1, CODE, Priority::Background, ""));
    let agent = queued(arrive(&mut s, 800, CODE, Priority::Agent, ""));
    // Not yet old: the agent would go first.
    let mut young = s.clone();
    young.finish(900, &running);
    assert_eq!(granted(&young.poll(901))[0].0, agent);
    // Past the limit the background waiter counts as an agent request, and it came first.
    s.finish(1_200, &running);
    assert_eq!(granted(&s.poll(1_201))[0].0, bg);
}

#[test]
fn aging_is_bounded_so_background_is_served_under_sustained_user_arrivals() {
    let mut s = one_slot();
    s.set_policy(QueuePolicy {
        slots: 1,
        max_background_wait_ms: 1_000,
        reserve_user_slot: false,
    });
    let running = admitted(arrive(&mut s, 0, CODE, Priority::Agent, ""));
    let bg = queued(arrive(&mut s, 1, CODE, Priority::Background, ""));
    // One limit old: an agent request, still behind a newer user request.
    let user = queued(arrive(&mut s, 1_100, CODE, Priority::User, ""));
    let mut early = s.clone();
    early.finish(1_200, &running);
    assert_eq!(granted(&early.poll(1_201))[0].0, user);
    // Two limits old: it counts as a user request and came first.
    let late_user = queued(arrive(&mut s, 2_050, CODE, Priority::User, ""));
    s.finish(2_100, &running);
    let g = granted(&s.poll(2_101));
    assert_eq!(
        g[0].0, bg,
        "background is next once it waited twice the limit"
    );
    // The user requests follow, first come first served.
    s.finish(2_200, &g[0].1);
    let g = granted(&s.poll(2_201));
    assert_eq!(g[0].0, user);
    s.finish(2_300, &g[0].1);
    assert_eq!(granted(&s.poll(2_301))[0].0, late_user);
}

#[test]
fn a_sustained_user_backlog_cannot_starve_a_background_request() {
    let mut s = one_slot();
    s.set_policy(QueuePolicy {
        slots: 1,
        max_background_wait_ms: 1_000,
        reserve_user_slot: false,
    });
    let mut running = admitted(arrive(&mut s, 0, CODE, Priority::User, ""));
    let bg = queued(arrive(&mut s, 1, CODE, Priority::Background, ""));
    let mut now = 10;
    let mut served_bg_at = None;
    for _ in 0..40 {
        // A new user request arrives while the one running ends: always a user waiting.
        let _fresh = queued(arrive(&mut s, now, CODE, Priority::User, ""));
        now += 200;
        s.finish(now, &running);
        let g = granted(&s.poll(now + 1));
        let (key, ticket) = g[0].clone();
        if key == bg {
            served_bg_at = Some(now);
            break;
        }
        running = ticket;
        now += 1;
    }
    let at = served_bg_at.expect("background was served under a user backlog");
    assert!(
        at <= 1 + 2 * 1_000 + 400,
        "served within about twice the limit, at {at}"
    );
}

#[test]
fn the_oldest_request_of_a_class_goes_first_across_models() {
    // The group of the model that happens to sit first in the queue must not win a tie: the
    // older request does, whatever its model.
    let mut s = with_loaded(CODE);
    let running = admitted(arrive(&mut s, 0, CODE, Priority::Agent, ""));
    let smart = queued(arrive(&mut s, 10, SMART, Priority::Agent, ""));
    let third = queued(arrive(&mut s, 20, THIRD, Priority::Agent, ""));
    // A newer SMART request joins the first group; THIRD's group is still second.
    let _smart2 = queued(arrive(&mut s, 30, SMART, Priority::Agent, ""));
    assert_eq!(s.position(smart), Some(1));
    assert_eq!(s.position(third), Some(2));
    // Now THIRD gets an older request than SMART's best: it moves ahead.
    let mut s2 = with_loaded(CODE);
    let running2 = admitted(arrive(&mut s2, 0, CODE, Priority::Agent, ""));
    let smart_late = queued(arrive(&mut s2, 50, SMART, Priority::Agent, ""));
    let third_early = queued(arrive(&mut s2, 20, THIRD, Priority::Agent, ""));
    assert_eq!(s2.position(third_early), Some(1), "20 came before 50");
    assert_eq!(s2.position(smart_late), Some(2));
    let _ = (running, running2);
}

#[test]
fn with_one_slot_a_lease_runs_one_generation_at_a_time() {
    let mut s = one_slot();
    let lease = match s.arrive_meta(
        0,
        CODE,
        WaitKind::Lease,
        None,
        50_000,
        None,
        meta(Priority::User, ""),
    ) {
        Arrival::Admitted(Admission::Lease(key)) => key,
        other => panic!("expected a lease, got {other:?}"),
    };
    let first = match s.arrive_meta(
        1,
        CODE,
        WaitKind::Request,
        Some(lease),
        50_000,
        None,
        meta(Priority::User, ""),
    ) {
        Arrival::Admitted(Admission::Request(t)) => t,
        other => panic!("expected admitted, got {other:?}"),
    };
    // A second generation on the same lease is refused while the first runs.
    let second = s.arrive_meta(
        2,
        CODE,
        WaitKind::Request,
        Some(lease),
        50_000,
        None,
        meta(Priority::User, ""),
    );
    assert!(matches!(second, Arrival::Refused(_)), "{second:?}");
    s.finish(3, &first);
    let third = s.arrive_meta(
        4,
        CODE,
        WaitKind::Request,
        Some(lease),
        50_000,
        None,
        meta(Priority::User, ""),
    );
    assert!(matches!(third, Arrival::Admitted(_)), "{third:?}");
}

#[test]
fn with_one_slot_a_resident_no_autoload_request_cannot_exceed_the_limit() {
    let mut s = one_slot();
    let running = admitted(arrive(&mut s, 0, CODE, Priority::User, ""));
    let extra = s.arrive_without_autoload(1, CODE, None, 50_000);
    assert!(matches!(extra, Arrival::Refused(_)), "{extra:?}");
    s.finish(2, &running);
    let again = s.arrive_without_autoload(3, CODE, None, 50_000);
    assert!(matches!(again, Arrival::Admitted(_)), "{again:?}");
}

#[test]
fn a_running_generation_is_never_cancelled_by_better_work() {
    let mut s = one_slot();
    let running = admitted(arrive(&mut s, 0, CODE, Priority::Background, ""));
    queued(arrive(&mut s, 1, CODE, Priority::User, ""));
    queued(arrive(&mut s, 2, SMART, Priority::User, ""));
    for now in (10..5_000).step_by(100) {
        let actions = s.poll(now);
        assert!(unloads(&actions).is_empty(), "no unload while it runs");
        assert!(granted(&actions).is_empty());
        assert!(actions
            .iter()
            .all(|a| !matches!(a, Action::Rejected { .. })));
    }
    assert_eq!(s.in_flight(CODE), 1);
    assert_eq!(s.holder(), Some(CODE));
    let _ = running;
}

#[test]
fn the_best_class_picks_the_next_model_group() {
    // CODE runs. SMART's request came first (background); THIRD's came later (user).
    let mut s = with_loaded(CODE);
    let running = admitted(arrive(&mut s, 0, CODE, Priority::Background, ""));
    let smart = queued(arrive(&mut s, 10, SMART, Priority::Background, ""));
    let third = queued(arrive(&mut s, 20, THIRD, Priority::User, ""));
    assert_eq!(s.position(third), Some(1));
    assert_eq!(s.position(smart), Some(2));
    assert_eq!(s.queued_models(), vec![THIRD.to_owned(), SMART.to_owned()]);
    s.finish(100, &running);
    assert_eq!(unloads(&s.poll(400)), vec![CODE.to_owned()]);
    s.unload_result(401, CODE, UnloadOutcome::NotRunning);
    let g = granted(&s.poll(402));
    assert_eq!(g.len(), 1);
    assert_eq!(g[0].0, third);
    assert_eq!(s.holder(), Some(THIRD));
}

#[test]
fn a_whole_group_is_still_served_at_once_best_class_first() {
    let mut s = with_loaded(CODE);
    let running = admitted(arrive(&mut s, 0, CODE, Priority::Agent, ""));
    let a = queued(arrive(&mut s, 10, SMART, Priority::Background, ""));
    let b = queued(arrive(&mut s, 11, SMART, Priority::User, ""));
    let c = queued(arrive(&mut s, 12, SMART, Priority::Background, ""));
    s.finish(100, &running);
    assert_eq!(unloads(&s.poll(400)), vec![CODE.to_owned()]);
    s.unload_result(401, CODE, UnloadOutcome::NotRunning);
    let order: Vec<WaiterKey> = granted(&s.poll(402)).into_iter().map(|g| g.0).collect();
    assert_eq!(order, vec![b, a, c]);
}

/// The behaviour from before the priority queue, with every request in the default class and the
/// default policy (no slot limit): the old tests' expectations, unchanged.
#[test]
fn default_classes_and_policy_reproduce_the_first_come_order() {
    let mut s = with_loaded(CODE);
    assert_eq!(s.policy(), QueuePolicy::default());
    // The holder rides along while nothing else waits, however many requests (no slot limit).
    let a = admitted(arrive(&mut s, 0, CODE, Priority::Background, ""));
    admitted(arrive(&mut s, 1, CODE, Priority::Background, ""));
    admitted(arrive(&mut s, 2, CODE, Priority::Background, ""));
    assert_eq!(s.in_flight(CODE), 3);
    // Other models queue in first-come groups.
    let smart1 = queued(arrive(&mut s, 10, SMART, Priority::Background, ""));
    let third = queued(arrive(&mut s, 20, THIRD, Priority::Background, ""));
    let smart2 = queued(arrive(&mut s, 30, SMART, Priority::Background, ""));
    assert_eq!(s.position(smart1), Some(1));
    assert_eq!(s.position(third), Some(2));
    assert_eq!(s.position(smart2), Some(1));
    assert_eq!(s.queued_models(), vec![SMART.to_owned(), THIRD.to_owned()]);
    // Within the fair hold the busy holder still takes new work; after it, work queues behind.
    admitted(arrive(&mut s, 500, CODE, Priority::Background, ""));
    let late = queued(arrive(&mut s, 1_200, CODE, Priority::Background, ""));
    assert_eq!(s.position(late), Some(3));
    let _ = a;
}

#[test]
fn the_default_class_with_the_old_entry_point_is_the_same_as_an_explicit_background() {
    // `arrive_by` (the old call) and `arrive_meta` with the default meta behave the same.
    let run = |explicit: bool| {
        let mut s = with_loaded(CODE);
        let mut trace = Vec::new();
        for (i, model) in [CODE, SMART, CODE, THIRD, SMART].into_iter().enumerate() {
            let now = u64::try_from(i).unwrap() * 10;
            let arrival = if explicit {
                s.arrive_meta(
                    now,
                    model,
                    WaitKind::Request,
                    None,
                    50_000,
                    None,
                    ArrivalMeta::default(),
                )
            } else {
                s.arrive_by(now, model, WaitKind::Request, None, 50_000, None)
            };
            trace.push(format!("{arrival:?}"));
        }
        trace.push(format!("{:?}", s.queued_models()));
        trace.push(format!("{:?}", s.poll(100)));
        trace
    };
    assert_eq!(run(true), run(false));
}

#[test]
fn a_full_model_keeps_extra_requests_in_the_gate_queue() {
    let mut s = one_slot();
    let a = admitted(arrive(&mut s, 0, CODE, Priority::Agent, ""));
    // The second does not run at once even though the model is resident and nothing else waits.
    let b = queued(arrive(&mut s, 1, CODE, Priority::Agent, ""));
    assert_eq!(s.in_flight(CODE), 1);
    s.finish(5, &a);
    let g = granted(&s.poll(6));
    assert_eq!(g[0].0, b);
    // A request that arrives while one is queued waits behind it rather than jumping ahead.
    let c = queued(arrive(&mut s, 7, CODE, Priority::Agent, ""));
    assert_eq!(s.in_flight(CODE), 1);
    s.finish(8, &g[0].1);
    assert_eq!(granted(&s.poll(9))[0].0, c);
}

#[test]
fn two_slots_run_two_at_once() {
    let mut s = with_loaded(CODE);
    s.set_policy(QueuePolicy {
        slots: 2,
        max_background_wait_ms: 600_000,
        reserve_user_slot: false,
    });
    let a = admitted(arrive(&mut s, 0, CODE, Priority::Background, ""));
    let _b = admitted(arrive(&mut s, 1, CODE, Priority::Background, ""));
    let c = queued(arrive(&mut s, 2, CODE, Priority::User, ""));
    assert_eq!(s.in_flight(CODE), 2);
    s.finish(5, &a);
    assert_eq!(granted(&s.poll(6))[0].0, c);
}

#[test]
fn status_counts_every_lane_and_positions_follow_the_service_order() {
    let mut s = one_slot();
    let _running = admitted(arrive(&mut s, 0, CODE, Priority::Background, "run"));
    queued(arrive(&mut s, 1, CODE, Priority::Background, "bg1"));
    queued(arrive(&mut s, 2, CODE, Priority::Agent, "ag1"));
    queued(arrive(&mut s, 3, CODE, Priority::Background, "bg2"));
    queued(arrive(&mut s, 4, CODE, Priority::User, "us1"));
    let global = s.queue_status(10);
    assert_eq!(global.waiting, 4);
    assert_eq!(global.running, 1);
    assert!(!global.swapping);
    assert_eq!(global.eta_ms, None, "no completed request yet");
    for (ticket, position, lane) in [
        ("us1", 1, Priority::User),
        ("ag1", 2, Priority::Agent),
        ("bg1", 3, Priority::Background),
        ("bg2", 4, Priority::Background),
    ] {
        let w = s.waiter_status(10, ticket).unwrap();
        assert_eq!((w.position, w.lane, w.state), (position, lane, "queued"));
        assert_eq!(w.eta_ms, None);
    }
    // The running request has no waiter status; neither has an unknown ticket.
    assert!(s.waiter_status(10, "run").is_none());
    assert!(s.waiter_status(10, "nobody").is_none());
}

#[test]
fn eta_comes_from_recent_service_times_per_class() {
    let mut s = one_slot();
    let _running = admitted(arrive(&mut s, 0, CODE, Priority::Background, ""));
    queued(arrive(&mut s, 1, CODE, Priority::Background, "bg"));
    queued(arrive(&mut s, 2, CODE, Priority::Agent, "ag"));
    queued(arrive(&mut s, 3, CODE, Priority::User, "us"));
    s.record_service(Priority::User, 1_000);
    s.record_service(Priority::User, 3_000);
    s.record_service(Priority::Agent, 10_000);
    // user: the running request ends first (about an average one, 14000/3 ms), then it starts.
    let any = (1_000 + 3_000 + 10_000) / 3;
    assert_eq!(s.waiter_status(10, "us").unwrap().eta_ms, Some(any));
    // agent: the running request, then the user request ahead of it (average 2000).
    assert_eq!(s.waiter_status(10, "ag").unwrap().eta_ms, Some(any + 2_000));
    // background: running, user (2000), agent (10000); it has no data of its own but is not
    // ahead of anyone, so none is needed.
    assert_eq!(
        s.waiter_status(10, "bg").unwrap().eta_ms,
        Some(any + 2_000 + 10_000)
    );
    assert_eq!(s.queue_status(10).eta_ms, Some(any + 12_000));
    // Only the last 16 samples per class are kept.
    for _ in 0..40 {
        s.record_service(Priority::User, 500);
    }
    let any = (16 * 500 + 10_000) / 17;
    assert_eq!(s.waiter_status(10, "ag").unwrap().eta_ms, Some(any + 500));
}

#[test]
fn a_waiter_whose_model_is_being_swapped_in_is_switching() {
    let mut s = with_loaded(CODE);
    let running = admitted(arrive(&mut s, 0, CODE, Priority::Background, ""));
    queued(arrive(&mut s, 1, SMART, Priority::User, "us"));
    assert_eq!(s.waiter_status(2, "us").unwrap().state, "queued");
    s.finish(10, &running);
    assert_eq!(unloads(&s.poll(400)), vec![CODE.to_owned()]);
    assert!(s.queue_status(401).swapping);
    assert_eq!(s.waiter_status(401, "us").unwrap().state, "switching");
}

#[test]
fn a_switch_time_is_part_of_the_estimate_once_one_was_measured() {
    let mut s = with_loaded(CODE);
    let running = admitted(arrive(&mut s, 0, CODE, Priority::User, ""));
    s.record_service(Priority::User, 1_000);
    s.finish(10, &running);
    queued(arrive(&mut s, 11, SMART, Priority::User, "first"));
    assert_eq!(unloads(&s.poll(400)), vec![CODE.to_owned()]);
    s.unload_result(401, CODE, UnloadOutcome::Accepted);
    s.poll(1_900);
    s.observe(listing(&[(CODE, RowStatus::Unloaded)]));
    let g = granted(&s.poll(2_000));
    assert_eq!(g.len(), 1);
    // The next model change estimates a swap of the measured length (about 1.5 s).
    s.finish(2_100, &g[0].1);
    queued(arrive(&mut s, 2_200, THIRD, Priority::User, "next"));
    let eta = s.waiter_status(2_300, "next").unwrap().eta_ms.unwrap();
    assert!(eta >= 1_000, "{eta}");
}

#[test]
fn background_work_does_not_ride_along_while_a_person_waits() {
    // No slot limit: everything on the loaded model normally runs at once.
    let mut s = with_loaded(CODE);
    let running = admitted(arrive(&mut s, 0, CODE, Priority::Agent, ""));
    // A person waits for another model: user_waiting says so, trusted (class user only).
    let _person = queued(arrive(&mut s, 10, SMART, Priority::User, ""));
    assert_eq!(s.queue_status(11).user_waiting, 1);
    assert_eq!(s.queue_status(11).waiting, 1);
    // An agent request still rides along on the holder, as before.
    let _agent = admitted(arrive(&mut s, 20, CODE, Priority::Agent, ""));
    // A background generation takes its place in the queue behind the person instead.
    let bg = arrive(&mut s, 30, CODE, Priority::Background, "");
    assert!(matches!(bg, Arrival::Queued { .. }), "{bg:?}");
    assert_eq!(s.queue_status(31).waiting, 2);
    assert_eq!(
        s.queue_status(31).user_waiting,
        1,
        "background is not a person"
    );
    let _ = running;
}

#[test]
fn background_work_rides_along_when_no_person_waits() {
    let mut s = with_loaded(CODE);
    let _running = admitted(arrive(&mut s, 0, CODE, Priority::Agent, ""));
    let _other = queued(arrive(&mut s, 10, SMART, Priority::Agent, ""));
    assert_eq!(s.queue_status(11).user_waiting, 0);
    let _bg = admitted(arrive(&mut s, 30, CODE, Priority::Background, ""));
}

/// A lease with a generation running on it (slots = 1): returns the lease and the generation.
fn leased_generation(s: &mut Scheduler) -> (inference_admission::LeaseKey, Ticket) {
    let lease = match s.arrive_meta(
        0,
        CODE,
        WaitKind::Lease,
        None,
        50_000,
        None,
        meta(Priority::User, ""),
    ) {
        Arrival::Admitted(Admission::Lease(key)) => key,
        other => panic!("expected a lease, got {other:?}"),
    };
    let generation = match s.arrive_meta(
        1,
        CODE,
        WaitKind::Request,
        Some(lease),
        50_000,
        None,
        meta(Priority::User, ""),
    ) {
        Arrival::Admitted(Admission::Request(t)) => t,
        other => panic!("expected admitted, got {other:?}"),
    };
    (lease, generation)
}

#[test]
fn a_released_lease_does_not_free_the_slot_of_its_running_generation() {
    let mut s = one_slot();
    let (lease, generation) = leased_generation(&mut s);
    assert!(s.release_lease(lease));
    let second = arrive(&mut s, 5, CODE, Priority::User, "");
    assert!(
        matches!(second, Arrival::Queued { .. }),
        "must wait: {second:?}"
    );
    assert!(granted(&s.poll(6)).is_empty());
    s.finish(10, &generation);
    assert_eq!(
        granted(&s.poll(11)).len(),
        1,
        "served once the generation ended"
    );
}

#[test]
fn an_expired_lease_does_not_free_the_slot_of_its_running_generation() {
    let mut s = one_slot();
    let (_lease, generation) = leased_generation(&mut s);
    // Past the hard limit the lease ends while the generation still runs.
    let ended = s.poll(6_000);
    assert!(
        ended.iter().any(|a| matches!(a, Action::LeaseEnded { .. })),
        "{ended:?}"
    );
    let second = arrive(&mut s, 6_001, CODE, Priority::User, "");
    assert!(
        matches!(second, Arrival::Queued { .. }),
        "must wait: {second:?}"
    );
    assert!(granted(&s.poll(6_002)).is_empty());
    s.finish(6_100, &generation);
    assert_eq!(granted(&s.poll(6_101)).len(), 1);
}

#[test]
fn a_disconnect_mid_stream_keeps_the_slot_while_the_router_may_still_generate() {
    let mut s = one_slot();
    let running = admitted(arrive(&mut s, 0, CODE, Priority::User, ""));
    // The client leaves a resumable generation: the gate ends the request and holds the session.
    s.finish(10, &running);
    s.hold_session(10, "conv-1", CODE);
    let second = arrive(&mut s, 20, CODE, Priority::User, "");
    assert!(
        matches!(second, Arrival::Queued { .. }),
        "must wait: {second:?}"
    );
    assert!(granted(&s.poll(30)).is_empty());
    // The generation ends (an explicit stop or a lookup answer): the slot is free.
    assert!(s.release_session("conv-1"));
    assert_eq!(granted(&s.poll(40)).len(), 1);
}

#[test]
fn a_session_hold_that_runs_out_frees_its_slot() {
    let mut s = one_slot();
    let running = admitted(arrive(&mut s, 0, CODE, Priority::User, ""));
    s.finish(10, &running);
    s.hold_session(10, "conv-1", CODE);
    let second = arrive(&mut s, 20, CODE, Priority::User, "");
    assert!(matches!(second, Arrival::Queued { .. }));
    // session_hold_ms is 3_000 in this config.
    assert_eq!(granted(&s.poll(3_100)).len(), 1);
}

#[test]
fn background_leases_and_unleased_resident_reads_give_way_to_a_waiting_person() {
    let mut s = with_loaded(CODE);
    let lease = match s.arrive_meta(
        0,
        CODE,
        WaitKind::Lease,
        None,
        50_000,
        None,
        meta(Priority::Background, ""),
    ) {
        Arrival::Admitted(Admission::Lease(key)) => key,
        other => panic!("expected a lease, got {other:?}"),
    };
    let agent_lease = match s.arrive_meta(
        0,
        CODE,
        WaitKind::Lease,
        None,
        50_000,
        None,
        meta(Priority::Agent, ""),
    ) {
        Arrival::Admitted(Admission::Lease(key)) => key,
        other => panic!("expected a lease, got {other:?}"),
    };
    // Nobody waits: both run.
    let g = admitted_lease_request(&mut s, 1, lease);
    s.finish(2, &g);
    // A person waits for another model.
    let _person = queued(arrive(&mut s, 10, SMART, Priority::User, ""));
    let refused = s.arrive_meta(
        11,
        CODE,
        WaitKind::Request,
        Some(lease),
        50_000,
        None,
        meta(Priority::Background, ""),
    );
    assert!(
        matches!(refused, Arrival::Refused(_)),
        "background lease: {refused:?}"
    );
    // An agent lease is not background: unchanged.
    let _ = admitted_lease_request(&mut s, 12, agent_lease);
    // The unleased resident read of a background caller is refused as well; an agent is is not.
    let read = s.arrive_without_autoload_meta(
        13,
        CODE,
        None,
        50_000,
        None,
        &meta(Priority::Background, ""),
    );
    assert!(
        matches!(read, Arrival::Refused(_)),
        "background read: {read:?}"
    );
    let read =
        s.arrive_without_autoload_meta(14, CODE, None, 50_000, None, &meta(Priority::Agent, ""));
    assert!(matches!(read, Arrival::Admitted(_)), "agent read: {read:?}");
}

fn admitted_lease_request(
    s: &mut Scheduler,
    now: u64,
    lease: inference_admission::LeaseKey,
) -> Ticket {
    match s.arrive_meta(
        now,
        CODE,
        WaitKind::Request,
        Some(lease),
        50_000,
        None,
        meta(Priority::Agent, ""),
    ) {
        Arrival::Admitted(Admission::Request(t)) => t,
        other => panic!("expected admitted, got {other:?}"),
    }
}

#[test]
fn background_is_granted_before_its_own_wait_limit_when_aging_is_under_half_of_it() {
    // The request below waits at most 50 s; aging 10 s reaches the user class at 20 s. Fresh user
    // requests arrive all the time, so background is never first by class.
    let mut s = one_slot();
    s.set_policy(QueuePolicy {
        slots: 1,
        max_background_wait_ms: 10_000,
        reserve_user_slot: false,
    });
    let mut running = admitted(arrive(&mut s, 0, CODE, Priority::User, ""));
    let bg = queued(arrive(&mut s, 1, CODE, Priority::Background, ""));
    let mut now = 10;
    let mut served = None;
    while now < 49_000 {
        let _ = queued(arrive(&mut s, now, CODE, Priority::User, ""));
        now += 500;
        s.finish(now, &running);
        let actions = s.poll(now + 1);
        assert!(
            !actions
                .iter()
                .any(|a| matches!(a, Action::Rejected { waiter, .. } if *waiter == bg)),
            "background timed out at {now}"
        );
        let (key, ticket) = granted(&actions)[0].clone();
        if key == bg {
            served = Some(now);
            break;
        }
        running = ticket;
        now += 1;
    }
    let at = served.expect("background was granted");
    assert!(
        at <= 21_000,
        "granted soon after twice the aging limit, at {at}"
    );
}

#[test]
fn a_kept_lease_does_not_start_a_second_generation_while_a_detached_one_runs() {
    let mut s = one_slot();
    let (lease, generation) = leased_generation(&mut s);
    // The client leaves mid-stream: the gate ends the request but the lease is kept and the router
    // may go on generating for a resume.
    s.finish(10, &generation);
    s.hold_session(10, "conv-1", CODE);
    let second = s.arrive_meta(
        11,
        CODE,
        WaitKind::Request,
        Some(lease),
        50_000,
        None,
        meta(Priority::User, ""),
    );
    assert!(
        matches!(second, Arrival::Refused(r) if r == Refusal::EngineBusy && r.retryable()),
        "{second:?}"
    );
    // The detached generation ends: the lease may generate again.
    assert!(s.release_session("conv-1"));
    let third = s.arrive_meta(
        12,
        CODE,
        WaitKind::Request,
        Some(lease),
        50_000,
        None,
        meta(Priority::User, ""),
    );
    assert!(matches!(third, Arrival::Admitted(_)), "{third:?}");
}

fn lease_with_ticket(s: &mut Scheduler, ticket: &str) -> inference_admission::LeaseKey {
    match s.arrive_meta(
        0,
        CODE,
        WaitKind::Lease,
        None,
        50_000,
        None,
        meta(Priority::User, ticket),
    ) {
        Arrival::Admitted(Admission::Lease(key)) => key,
        other => panic!("expected a lease, got {other:?}"),
    }
}

fn request_under(
    s: &mut Scheduler,
    now: u64,
    lease: inference_admission::LeaseKey,
    ticket: &str,
) -> Ticket {
    match s.arrive_meta(
        now,
        CODE,
        WaitKind::Request,
        Some(lease),
        50_000,
        None,
        meta(Priority::User, ticket),
    ) {
        Arrival::Admitted(Admission::Request(t)) => t,
        other => panic!("expected admitted, got {other:?}"),
    }
}

#[test]
fn a_ticket_is_claimed_by_one_request_until_its_generation_ends() {
    let mut s = with_loaded(CODE);
    let lease = lease_with_ticket(&mut s, "t-a");
    // Only the lease's own ticket is kept for a generation under it.
    assert_eq!(request_under(&mut s, 1, lease, "t-other").claimed, None);
    let first = request_under(&mut s, 2, lease, "t-a");
    assert_eq!(first.claimed.as_deref(), Some("t-a"));
    // A second generation naming it while the first runs does not get it.
    assert_eq!(request_under(&mut s, 3, lease, "t-a").claimed, None);
    // A request without a lease cannot take a ticket in use (the lease holds it).
    assert_eq!(
        admitted(arrive(&mut s, 4, CODE, Priority::Agent, "t-a")).claimed,
        None
    );
    // Not until the first token: the claim lasts until the generation ends.
    s.finish(5, &first);
    assert_eq!(
        request_under(&mut s, 6, lease, "t-a").claimed.as_deref(),
        Some("t-a")
    );
}

#[test]
fn two_arrivals_with_one_ticket_cannot_both_get_it() {
    let mut s = with_loaded(CODE);
    let a = admitted(arrive(&mut s, 0, CODE, Priority::Agent, "t-x"));
    let b = admitted(arrive(&mut s, 0, CODE, Priority::Agent, "t-x"));
    assert_eq!(a.claimed.as_deref(), Some("t-x"));
    assert_eq!(b.claimed, None);
    s.finish(1, &a);
    let c = admitted(arrive(&mut s, 2, CODE, Priority::Agent, "t-x"));
    assert_eq!(
        c.claimed.as_deref(),
        Some("t-x"),
        "free again once the first ended"
    );
    // A waiting request holds its ticket too, and passes it to its generation when granted.
    let mut s = one_slot();
    let running = admitted(arrive(&mut s, 0, CODE, Priority::Agent, ""));
    let waiter = queued(arrive(&mut s, 1, CODE, Priority::Agent, "t-w"));
    let dup = admitted_or_queued_ticket(&mut s, 2, "t-w");
    assert_eq!(dup, None, "a waiting request's ticket is taken");
    s.finish(5, &running);
    let g = granted(&s.poll(6));
    assert_eq!(g[0].0, waiter);
    assert_eq!(g[0].1.claimed.as_deref(), Some("t-w"));
}

/// The ticket a new unleased request on the loaded model would get while `ticket` is in use.
fn admitted_or_queued_ticket(s: &mut Scheduler, now: u64, ticket: &str) -> Option<String> {
    match arrive(s, now, CODE, Priority::Agent, ticket) {
        Arrival::Admitted(Admission::Request(t)) => t.claimed,
        // Queued behind the slot: the waiter holds whatever it was allowed to keep.
        Arrival::Queued { waiter, .. } => {
            let _ = waiter;
            None
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn a_leased_no_autoload_generation_claims_its_ticket_and_yields_like_the_rest() {
    let mut s = with_loaded(CODE);
    let lease = lease_with_ticket(&mut s, "t-a");
    let t = match s.arrive_without_autoload_meta(
        1,
        CODE,
        Some(lease),
        50_000,
        None,
        &meta(Priority::User, "t-a"),
    ) {
        Arrival::Admitted(Admission::Request(t)) => t,
        other => panic!("expected admitted, got {other:?}"),
    };
    assert_eq!(
        t.claimed.as_deref(),
        Some("t-a"),
        "the metadata is not dropped"
    );
    // Under a background lease it gives way to a person who waits, as a normal leased request does.
    let bg = match s.arrive_meta(
        2,
        CODE,
        WaitKind::Lease,
        None,
        50_000,
        None,
        meta(Priority::Background, ""),
    ) {
        Arrival::Admitted(Admission::Lease(key)) => key,
        other => panic!("expected a lease, got {other:?}"),
    };
    let _person = queued(arrive(&mut s, 3, SMART, Priority::User, ""));
    let refused = s.arrive_without_autoload_meta(
        4,
        CODE,
        Some(bg),
        50_000,
        None,
        &meta(Priority::Background, ""),
    );
    assert!(
        matches!(refused, Arrival::Refused(r) if r == Refusal::EngineBusy && r.retryable()),
        "{refused:?}"
    );
}
