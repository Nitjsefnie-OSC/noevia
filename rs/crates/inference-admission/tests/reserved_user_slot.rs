//! Phase 1 of #3909: per-model `total_slots` and asymmetric reserved user slot.
//! Model ids are synthetic route names.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use inference_admission::{
    Action, Admission, Arrival, ArrivalMeta, Config, Grant, Listing, ModelRow, Priority,
    QueuePolicy, Refusal, RowStatus, Scheduler, Ticket, WaitKind, WaiterKey,
};

const CODE: &str = "route-code";

fn cfg(owner_hold_ms: u64) -> Config {
    Config {
        exempt: std::collections::BTreeSet::new(),
        not_chat: Default::default(),
        pinned_model: None,
        max_waiters: 64,
        max_leases: 8,
        max_wait_ms: 100_000,
        fair_hold_ms: 1_000,
        residency_grace_ms: 200,
        lease_idle_ms: 500,
        lease_hard_ms: 5_000,
        unload_timeout_ms: 2_000,
        router_down_grace_ms: 300,
        session_hold_ms: 3_000,
        owner_hold_ms,
    }
}

fn loaded(owner_hold_ms: u64, policy: QueuePolicy, total_slots: Option<usize>) -> Scheduler {
    let mut s = Scheduler::new(cfg(owner_hold_ms));
    s.observe(Listing {
        rows: vec![ModelRow {
            id: CODE.to_owned(),
            status: RowStatus::Loaded,
            small: false,
            aliases: Vec::new(),
        }],
    });
    s.set_policy(policy);
    if let Some(n) = total_slots {
        s.set_model_total_slots(CODE, n);
    }
    s
}

fn arrive(s: &mut Scheduler, now: u64, class: Priority, ticket: &str) -> Arrival {
    s.arrive_meta(
        now,
        CODE,
        WaitKind::Request,
        None,
        50_000,
        None,
        ArrivalMeta {
            class,
            ticket: (!ticket.is_empty()).then(|| ticket.to_owned()),
            ..Default::default()
        },
    )
}

fn admitted(a: Arrival) -> Ticket {
    match a {
        Arrival::Admitted(Admission::Request(t)) => t,
        other => panic!("expected admitted request, got {other:?}"),
    }
}

fn queued(a: Arrival) -> WaiterKey {
    match a {
        Arrival::Queued { waiter, .. } => waiter,
        other => panic!("expected queued waiter, got {other:?}"),
    }
}

fn granted(actions: Vec<Action>) -> Vec<(WaiterKey, Ticket)> {
    actions
        .into_iter()
        .filter_map(|a| match a {
            Action::Granted {
                waiter,
                grant: Grant::Request(t),
                ..
            } => Some((waiter, t)),
            _ => None,
        })
        .collect()
}

#[test]
fn default_off_preserves_existing_unlimited_and_symmetric_slot_behavior() {
    let mut unlimited = loaded(
        0,
        QueuePolicy {
            slots: 0,
            max_background_wait_ms: 600_000,
            reserve_user_slot: false,
        },
        Some(2),
    );
    let _a1 = admitted(arrive(&mut unlimited, 0, Priority::Agent, "a1"));
    let _a2 = admitted(arrive(&mut unlimited, 1, Priority::Agent, "a2"));
    let _a3 = admitted(arrive(&mut unlimited, 2, Priority::Agent, "a3"));

    let mut symmetric = loaded(
        0,
        QueuePolicy {
            slots: 2,
            max_background_wait_ms: 600_000,
            reserve_user_slot: false,
        },
        Some(2),
    );
    let _s1 = admitted(arrive(&mut symmetric, 0, Priority::Agent, "s1"));
    let _s2 = admitted(arrive(&mut symmetric, 1, Priority::Agent, "s2"));
    let _u = queued(arrive(&mut symmetric, 2, Priority::User, "u1"));
}

#[test]
fn reserve_on_with_two_slots_reserves_second_slot_for_user() {
    let mut s = loaded(
        0,
        QueuePolicy {
            slots: 0,
            max_background_wait_ms: 600_000,
            reserve_user_slot: true,
        },
        Some(2),
    );
    let a1 = admitted(arrive(&mut s, 0, Priority::Agent, "a1"));
    let a2 = queued(arrive(&mut s, 1, Priority::Agent, "a2"));
    let _bg = queued(arrive(&mut s, 2, Priority::Background, "bg1"));
    let u1 = admitted(arrive(&mut s, 3, Priority::User, "u1"));

    // Agent 1 finishing while User 1 still occupies a slot leaves slot_use = 1 >= agent_cap (1).
    s.finish(10, &a1);
    assert!(granted(s.poll(10)).is_empty());

    // Once User 1 finishes, slot_use = 0 < agent_cap (1), so Agent 2 goes next (Background stays queued).
    s.finish(20, &u1);
    let g = granted(s.poll(20));
    assert_eq!(g.len(), 1);
    assert_eq!(g[0].0, a2);
    assert_eq!(s.waiting(), 1);
}

#[test]
fn reserve_on_with_two_slots_preserves_owner_hold() {
    let mut s = loaded(
        10_000,
        QueuePolicy {
            slots: 0,
            max_background_wait_ms: 600_000,
            reserve_user_slot: true,
        },
        Some(2),
    );
    let a1 = admitted(arrive(&mut s, 0, Priority::Agent, "a1"));
    let a2 = queued(arrive(&mut s, 1, Priority::Agent, "a2"));
    let u1 = admitted(arrive(&mut s, 2, Priority::User, "u1"));

    s.finish(10, &u1);
    s.finish(20, &a1);
    assert!(s.owner_hold_active(20));
    assert!(granted(s.poll(20)).is_empty());

    // User 2 still enters immediately during owner_hold.
    let u2 = admitted(arrive(&mut s, 30, Priority::User, "u2"));
    s.finish(40, &u2);
    assert!(granted(s.poll(10_039)).is_empty());

    let g = granted(s.poll(10_040));
    assert_eq!(g.len(), 1);
    assert_eq!(g[0].0, a2);
}

#[test]
fn reserve_on_with_one_slot_never_starves_agent_and_user_waits() {
    let mut s = loaded(
        0,
        QueuePolicy {
            slots: 0,
            max_background_wait_ms: 600_000,
            reserve_user_slot: true,
        },
        Some(1),
    );
    let a1 = admitted(arrive(&mut s, 0, Priority::Agent, "a1"));
    let u1 = queued(arrive(&mut s, 1, Priority::User, "u1"));
    let _a2 = queued(arrive(&mut s, 2, Priority::Agent, "a2"));

    s.finish(10, &a1);
    let g = granted(s.poll(10));
    assert_eq!(g.len(), 1);
    assert_eq!(g[0].0, u1);
    assert_eq!(s.waiting(), 1);
}

#[test]
fn reserve_on_with_three_slots_allows_two_agents_and_reserves_third() {
    let mut s = loaded(
        0,
        QueuePolicy {
            slots: 0,
            max_background_wait_ms: 600_000,
            reserve_user_slot: true,
        },
        Some(3),
    );
    let _a1 = admitted(arrive(&mut s, 0, Priority::Agent, "a1"));
    let _a2 = admitted(arrive(&mut s, 1, Priority::Agent, "a2"));
    let _a3 = queued(arrive(&mut s, 2, Priority::Agent, "a3"));
    let _u1 = admitted(arrive(&mut s, 3, Priority::User, "u1"));
}

#[test]
fn reserve_on_caps_by_explicit_policy_slots_when_lower() {
    let mut s = loaded(
        0,
        QueuePolicy {
            slots: 2,
            max_background_wait_ms: 600_000,
            reserve_user_slot: true,
        },
        Some(4),
    );
    let _a1 = admitted(arrive(&mut s, 0, Priority::Agent, "a1"));
    let _a2 = queued(arrive(&mut s, 1, Priority::Agent, "a2"));
    let _u1 = admitted(arrive(&mut s, 2, Priority::User, "u1"));

    let mut s1 = loaded(
        0,
        QueuePolicy {
            slots: 1,
            max_background_wait_ms: 600_000,
            reserve_user_slot: true,
        },
        Some(4),
    );
    let _a = admitted(arrive(&mut s1, 0, Priority::Agent, "a1"));
    let _u = queued(arrive(&mut s1, 1, Priority::User, "u1"));
}

#[test]
fn reserve_on_unobserved_model_defaults_to_one_slot() {
    let mut s = loaded(
        0,
        QueuePolicy {
            slots: 0,
            max_background_wait_ms: 600_000,
            reserve_user_slot: true,
        },
        None,
    );
    assert_eq!(s.model_total_slots(CODE), 1);
    let _a1 = admitted(arrive(&mut s, 0, Priority::Agent, "a1"));
    let _u1 = queued(arrive(&mut s, 1, Priority::User, "u1"));
}

#[test]
fn set_zero_clamps_to_one_and_clear_resets_to_one() {
    let mut s = loaded(0, QueuePolicy::default(), Some(0));
    assert_eq!(s.model_total_slots(CODE), 1);
    s.set_model_total_slots(CODE, 3);
    assert_eq!(s.model_total_slots(CODE), 3);
    s.clear_model_total_slots(CODE);
    assert_eq!(s.model_total_slots(CODE), 1);
}

#[test]
fn reserve_on_aged_background_does_not_take_reserved_user_slot() {
    let mut s = loaded(
        0,
        QueuePolicy {
            slots: 0,
            max_background_wait_ms: 100,
            reserve_user_slot: true,
        },
        Some(2),
    );
    let _a1 = admitted(arrive(&mut s, 0, Priority::Agent, "a1"));
    let _bg = queued(arrive(&mut s, 1, Priority::Background, "bg1"));

    // Long after starvation promotion kicks in, Background still cannot take the reserved user slot.
    assert!(granted(s.poll(1_000)).is_empty());

    // A real Priority::User still enters slot 2 immediately.
    let _u1 = admitted(arrive(&mut s, 1_001, Priority::User, "u1"));
}

#[test]
fn reserve_on_respects_agent_lease_and_autoload_false() {
    let mut s = loaded(
        0,
        QueuePolicy {
            slots: 0,
            max_background_wait_ms: 600_000,
            reserve_user_slot: true,
        },
        Some(2),
    );
    let lease = match s.arrive_meta(
        0,
        CODE,
        WaitKind::Lease,
        None,
        50_000,
        None,
        ArrivalMeta {
            class: Priority::Agent,
            ticket: None,
            ..Default::default()
        },
    ) {
        Arrival::Admitted(Admission::Lease(k)) => k,
        other => panic!("expected admitted agent lease, got {other:?}"),
    };
    let _a2 = queued(arrive(&mut s, 1, Priority::Agent, "a2"));
    let _u1 = admitted(arrive(&mut s, 2, Priority::User, "u1"));
    s.release_lease_at(3, lease);

    // autoload=false non-user refuses when agent slot is full, while user is admitted.
    let mut s2 = loaded(
        0,
        QueuePolicy {
            slots: 0,
            max_background_wait_ms: 600_000,
            reserve_user_slot: true,
        },
        Some(2),
    );
    let _a = admitted(arrive(&mut s2, 0, Priority::Agent, "a1"));
    assert_eq!(
        s2.arrive_without_autoload_meta(
            1,
            CODE,
            None,
            50_000,
            None,
            &ArrivalMeta {
                class: Priority::Background,
                ticket: None,
                ..Default::default()
            },
        ),
        Arrival::Refused(Refusal::EngineBusy)
    );
    let _u = admitted(s2.arrive_without_autoload_meta(
        2,
        CODE,
        None,
        50_000,
        None,
        &ArrivalMeta {
            class: Priority::User,
            ticket: None,
            ..Default::default()
        },
    ));
}

#[test]
fn shrinking_total_slots_drains_cleanly_and_aged_non_user_does_not_block_user() {
    let mut s = loaded(
        0,
        QueuePolicy {
            slots: 0,
            max_background_wait_ms: 600_000,
            reserve_user_slot: true,
        },
        Some(3),
    );
    let a1 = admitted(arrive(&mut s, 0, Priority::Agent, "a1"));
    let a2 = admitted(arrive(&mut s, 1, Priority::Agent, "a2"));

    // Shrink total_slots from 3 -> 1 while 2 agents are still in flight.
    s.set_model_total_slots(CODE, 1);
    let _a3 = queued(arrive(&mut s, 2, Priority::Agent, "a3"));
    let u1 = queued(arrive(&mut s, 3, Priority::User, "u1"));

    // Dropping from 2 -> 1 still meets/exceeds cap (1), so nothing is granted yet.
    s.finish(10, &a1);
    assert!(granted(s.poll(10)).is_empty());

    // Dropping to 0 grants the waiting User ahead of Agent 3.
    s.finish(20, &a2);
    let g = granted(s.poll(20));
    assert_eq!(g.len(), 1);
    assert_eq!(g[0].0, u1);
    assert_eq!(s.waiting(), 1);

    // Aged Background waiter must not head-of-line block a queued User from taking the reserved slot.
    let mut s2 = loaded(
        0,
        QueuePolicy {
            slots: 0,
            max_background_wait_ms: 100,
            reserve_user_slot: true,
        },
        Some(1),
    );
    let _running = admitted(arrive(&mut s2, 0, Priority::Agent, "r1"));
    let _bg = queued(arrive(&mut s2, 1, Priority::Background, "bg1"));
    let u2 = queued(arrive(&mut s2, 500, Priority::User, "u2"));
    // Grow total_slots from 1 -> 2 once both waiters are already queued.
    // At t = 500, bg1 has aged to User-effective priority and ranks before u2 in group_waiters,
    // yet grant_group must skip bg1 and admit u2 into slot 2 immediately.
    s2.set_model_total_slots(CODE, 2);
    let g2 = granted(s2.poll(500));
    assert_eq!(g2.len(), 1);
    assert_eq!(g2[0].0, u2);
    assert_eq!(s2.waiting(), 1);
}
