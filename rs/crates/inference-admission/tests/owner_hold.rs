//! Unit tests for the sticky owner-session hold (sbstndalton/noevia#3785):
//! hold activation, hold expiry, hold reset, class priority, and fail-closed unknown owner state.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use inference_admission::{
    Action, Admission, Arrival, ArrivalMeta, Config, Grant, LeaseKey, Listing, ModelRow, Priority,
    QueuePolicy, Refusal, RowStatus, Scheduler, Ticket, WaitKind,
};

const CHAT: &str = "route-chat";
const ALT: &str = "route-alt";
const EMBED: &str = "embed";

fn cfg(owner_hold_ms: u64) -> Config {
    Config {
        exempt: [EMBED.to_owned()].into_iter().collect(),
        not_chat: Default::default(),
        pinned_model: None,
        max_waiters: 32,
        max_leases: 16,
        max_wait_ms: 600_000,
        fair_hold_ms: 60_000,
        residency_grace_ms: 20_000,
        lease_idle_ms: 30_000,
        lease_hard_ms: 1_800_000,
        unload_timeout_ms: 45_000,
        router_down_grace_ms: 30_000,
        session_hold_ms: 120_000,
        owner_hold_ms,
    }
}

fn listing(rows: &[(&str, RowStatus)]) -> Listing {
    Listing {
        rows: rows
            .iter()
            .map(|(id, status)| ModelRow {
                id: (*id).to_owned(),
                status: *status,
                aliases: Vec::new(),
                small: false,
            })
            .collect(),
    }
}

fn meta(class: Priority) -> ArrivalMeta {
    ArrivalMeta {
        class,
        ticket: None,
        ..Default::default()
    }
}

fn lease_of(arrival: Arrival) -> LeaseKey {
    match arrival {
        Arrival::Admitted(Admission::Lease(k)) => k,
        other => panic!("expected lease admission, got {other:?}"),
    }
}

fn ticket_of(arrival: Arrival) -> Ticket {
    match arrival {
        Arrival::Admitted(Admission::Request(t)) => t,
        other => panic!("expected request admission, got {other:?}"),
    }
}

fn with_loaded(owner_hold_ms: u64) -> Scheduler {
    let mut s = Scheduler::new(cfg(owner_hold_ms));
    s.set_policy(QueuePolicy {
        slots: 1,
        max_background_wait_ms: 10_000,
        reserve_user_slot: false,
    });
    s.observe(listing(&[
        (CHAT, RowStatus::Loaded),
        (ALT, RowStatus::Unloaded),
    ]));
    s
}

#[test]
fn owner_hold_blocks_agent_and_background_leases_until_expiry() {
    let mut s = with_loaded(120_000);

    // Owner takes a user-class lease, runs a turn, and releases at t=100.
    let ul = lease_of(s.arrive_meta(
        0,
        CHAT,
        WaitKind::Lease,
        None,
        5_000,
        None,
        meta(Priority::User),
    ));
    assert_eq!(s.lease_class(ul), Some(Priority::User));
    let ut = ticket_of(s.arrive_meta(
        10,
        CHAT,
        WaitKind::Request,
        Some(ul),
        5_000,
        None,
        meta(Priority::User),
    ));
    s.finish(90, &ut);
    assert!(s.release_lease_at(100, ul));

    assert!(s.owner_hold_active(100));
    assert_eq!(s.owner_hold_remaining_ms(100), 120_000);
    assert!(s.status(100).owner_hold);
    assert!(s.queue_status(100).owner_hold);

    // Agent and background leases arrive during the hold: all must WAIT.
    let a_waiter = match s.arrive_meta(
        200,
        CHAT,
        WaitKind::Lease,
        None,
        300_000,
        None,
        meta(Priority::Agent),
    ) {
        Arrival::Queued { waiter, .. } => waiter,
        other => panic!("agent lease must wait during owner hold, got {other:?}"),
    };
    let bg_waiter = match s.arrive_meta(
        300,
        CHAT,
        WaitKind::Lease,
        None,
        300_000,
        None,
        meta(Priority::Background),
    ) {
        Arrival::Queued { waiter, .. } => waiter,
        other => panic!("background lease must wait during owner hold, got {other:?}"),
    };

    // Even past aging (2 * max_background_wait_ms = 20s) and right up to 1 ms before expiry,
    // neither agent nor background is admitted.
    for t in [1_000, 30_000, 90_000, 120_099] {
        let actions = s.poll(t);
        assert!(
            actions.is_empty(),
            "no grant expected during owner hold at t={t}: {actions:?}"
        );
        assert!(s.owner_hold_active(t));
    }

    // At exact expiry (t = 100 + 120_000 = 120_100), the hold clears and agent goes first.
    let actions = s.poll(120_100);
    assert!(!s.owner_hold_active(120_100));
    assert_eq!(s.owner_hold_remaining_ms(120_100), 0);
    assert_eq!(actions.len(), 1, "{actions:?}");
    let agent_lease = match &actions[0] {
        Action::Granted {
            waiter,
            grant: Grant::Lease(k),
            ..
        } => {
            assert_eq!(*waiter, a_waiter, "agent beats background after hold ends");
            *k
        }
        other => panic!("expected agent lease grant, got {other:?}"),
    };
    assert!(s.release_lease_at(120_200, agent_lease));

    // Background lease is granted once the agent lease finishes.
    let actions = s.poll(120_200);
    assert!(
        matches!(
            actions.as_slice(),
            [Action::Granted {
                waiter,
                grant: Grant::Lease(_),
                ..
            }] if *waiter == bg_waiter
        ),
        "{actions:?}"
    );
}

#[test]
fn new_owner_turn_resets_hold_and_bypasses_queued_background_leases() {
    let mut s = with_loaded(120_000);

    let ul1 = lease_of(s.arrive_meta(
        0,
        CHAT,
        WaitKind::Lease,
        None,
        5_000,
        None,
        meta(Priority::User),
    ));
    let ut1 = ticket_of(s.arrive_meta(
        10,
        CHAT,
        WaitKind::Request,
        Some(ul1),
        5_000,
        None,
        meta(Priority::User),
    ));
    s.finish(50, &ut1);
    assert!(s.release_lease_at(100, ul1));
    // Hold expires at 120_100.

    // Queue 3 background leases during the hold.
    for i in 0..3u64 {
        let a = s.arrive_meta(
            1_000 + i * 100,
            CHAT,
            WaitKind::Lease,
            None,
            400_000,
            None,
            meta(Priority::Background),
        );
        assert!(matches!(a, Arrival::Queued { .. }), "bg {i}: {a:?}");
    }

    // At t = 80_000, owner sends a follow-up: admitted IMMEDIATELY (bypasses queued background).
    let ul2 = lease_of(s.arrive_meta(
        80_000,
        CHAT,
        WaitKind::Lease,
        None,
        5_000,
        None,
        meta(Priority::User),
    ));
    let ut2 = ticket_of(s.arrive_meta(
        80_100,
        CHAT,
        WaitKind::Request,
        Some(ul2),
        5_000,
        None,
        meta(Priority::User),
    ));
    s.finish(80_900, &ut2);
    assert!(s.release_lease_at(81_000, ul2));
    // Hold is now reset to 81_000 + 120_000 = 201_000.

    // Past the original 120_100 deadline, background must STILL wait because the hold reset!
    for t in [120_100, 150_000, 200_999] {
        let actions = s.poll(t);
        assert!(
            actions.is_empty(),
            "hold should still be active at t={t}: {actions:?}"
        );
        assert!(s.owner_hold_active(t));
    }

    // At t = 201_000, the reset hold expires and background is finally admitted.
    let actions = s.poll(201_000);
    assert!(!s.owner_hold_active(201_000));
    assert!(
        matches!(
            actions.as_slice(),
            [Action::Granted {
                grant: Grant::Lease(_),
                ..
            }]
        ),
        "{actions:?}"
    );
}

#[test]
fn unleased_user_turn_triggers_and_resets_owner_hold() {
    let mut s = with_loaded(60_000);

    let ut1 = ticket_of(s.arrive_meta(
        0,
        CHAT,
        WaitKind::Request,
        None,
        5_000,
        None,
        meta(Priority::User),
    ));
    s.finish(1_000, &ut1);
    assert!(s.owner_hold_active(1_000));
    assert_eq!(s.owner_hold_remaining_ms(1_000), 60_000);

    // Agent request waits during hold.
    assert!(matches!(
        s.arrive_meta(
            5_000,
            CHAT,
            WaitKind::Request,
            None,
            200_000,
            None,
            meta(Priority::Agent),
        ),
        Arrival::Queued { .. }
    ));
    assert!(s.poll(50_000).is_empty());

    // New unleased user turn resets hold to 55_000 + 60_000 = 115_000.
    let ut2 = ticket_of(s.arrive_meta(
        54_000,
        CHAT,
        WaitKind::Request,
        None,
        5_000,
        None,
        meta(Priority::User),
    ));
    s.finish(55_000, &ut2);
    assert!(s.poll(61_000).is_empty());
    assert!(s.poll(114_999).is_empty());
    let actions = s.poll(115_000);
    assert!(matches!(
        actions.as_slice(),
        [Action::Granted {
            grant: Grant::Request(_),
            ..
        }]
    ));
}

#[test]
fn fail_closed_when_owner_activity_is_unknown() {
    let mut s = with_loaded(120_000);
    assert!(!s.owner_hold_active(0));

    // 1. Explicit unknown owner activity: fail closed (treat owner as active).
    s.set_owner_activity_unknown(true);
    assert!(s.owner_activity_unknown());
    assert!(s.owner_hold_active(0));
    assert!(s.status(0).owner_hold);
    assert!(s.queue_status(0).owner_hold);

    // Agent & background leases wait while unknown.
    assert!(matches!(
        s.arrive_meta(
            10,
            CHAT,
            WaitKind::Lease,
            None,
            30_000,
            None,
            meta(Priority::Agent),
        ),
        Arrival::Queued { .. }
    ));
    assert!(s.poll(1_000).is_empty());

    // User-class turn is still admitted while unknown (never locks out the owner).
    let ul = lease_of(s.arrive_meta(
        1_100,
        CHAT,
        WaitKind::Lease,
        None,
        5_000,
        None,
        meta(Priority::User),
    ));
    assert!(s.cancel_lease(ul));

    // Clearing unknown state lets the hold expire normally and admits the waiting agent lease.
    s.set_owner_activity_unknown(false);
    // Cancel_lease did not extend a timed hold, only create_lease set it at 1_100 + 120_000.
    assert!(s.poll(121_100).len() == 1);

    // 2. Router listing probe failure also triggers fail-closed unknown state.
    let mut s2 = with_loaded(120_000);
    s2.listing_failed(100);
    assert!(!s2.router_down(), "one failure does not mark router down");
    assert!(
        s2.owner_activity_unknown(),
        "listing failure makes owner activity unknown (fail-closed)"
    );
    assert!(s2.owner_hold_active(100));
    assert!(matches!(
        s2.arrive_meta(
            110,
            CHAT,
            WaitKind::Lease,
            None,
            30_000,
            None,
            meta(Priority::Background),
        ),
        Arrival::Queued { .. }
    ));
    assert!(s2.poll(500).is_empty());

    // Once a fresh listing succeeds, owner activity is known again and background proceeds.
    s2.observe(listing(&[(CHAT, RowStatus::Loaded)]));
    assert!(!s2.owner_activity_unknown());
    assert!(!s2.owner_hold_active(600));
    let actions = s2.poll(600);
    assert!(matches!(
        actions.as_slice(),
        [Action::Granted {
            grant: Grant::Lease(_),
            ..
        }]
    ));
}

#[test]
fn owner_hold_blocks_background_model_switch_and_non_forced_unload_but_allows_user_switch() {
    let mut s = with_loaded(120_000);

    let ut = ticket_of(s.arrive_meta(
        0,
        CHAT,
        WaitKind::Request,
        None,
        5_000,
        None,
        meta(Priority::User),
    ));
    s.finish(100, &ut);

    // Non-forced unload of the owner-held model is refused.
    assert_eq!(s.admin_unload(200, CHAT, false), Err(Refusal::ModelInUse));

    // Background lease for ALT must NOT unload CHAT during the owner hold.
    assert!(matches!(
        s.arrive_meta(
            300,
            ALT,
            WaitKind::Lease,
            None,
            300_000,
            None,
            meta(Priority::Background),
        ),
        Arrival::Queued { .. }
    ));
    assert!(s.poll(30_000).is_empty());

    // Exempt model (embed) is never blocked by the owner hold.
    let _embed = ticket_of(s.arrive_meta(
        30_100,
        EMBED,
        WaitKind::Request,
        None,
        5_000,
        None,
        meta(Priority::Background),
    ));

    // A User request for ALT IS allowed to switch away from CHAT (after plain residency grace).
    assert!(matches!(
        s.arrive_meta(
            30_200,
            ALT,
            WaitKind::Request,
            None,
            30_000,
            None,
            meta(Priority::User),
        ),
        Arrival::Queued { .. }
    ));
    let actions = s.poll(30_200);
    assert_eq!(
        actions,
        vec![Action::Unload {
            model: CHAT.to_owned()
        }]
    );
}
