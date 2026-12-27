//! Regression tests for sticky owner-session hold edge cases (PR #3790).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use inference_admission::{
    Action, Admission, Arrival, ArrivalMeta, Config, Grant, LeaseKey, Listing, ModelRow, Priority,
    QueuePolicy, RowStatus, Scheduler, Ticket, UnloadOutcome, WaitKind,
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

fn ticket_of(a: Arrival) -> Ticket {
    match a {
        Arrival::Admitted(Admission::Request(t)) => t,
        other => panic!("expected request admission, got {other:?}"),
    }
}

fn lease_of(a: Arrival) -> LeaseKey {
    match a {
        Arrival::Admitted(Admission::Lease(k)) => k,
        other => panic!("expected lease admission, got {other:?}"),
    }
}

/// Proof of Bug #1a: advance_front() clears self.owner_hold = None when starting an unload for
/// an owner model switch. Once unload completes, owner_hold_active() is FALSE, so an aged
/// background waiter on CHAT steals the slot back and leaves the owner queued behind it.
#[test]
fn owner_model_switch_does_not_lose_slot_to_aged_background() {
    let mut s = Scheduler::new(cfg(120_000));
    s.set_policy(QueuePolicy {
        slots: 1,
        max_background_wait_ms: 10_000,
        reserve_user_slot: false,
    });
    s.observe(listing(&[
        (CHAT, RowStatus::Loaded),
        (ALT, RowStatus::Unloaded),
    ]));

    // Owner finishes turn on CHAT at t=100 -> hold until 120_100, grace until 20_100.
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

    // Background waiter queues for CHAT at t=200.
    let bg_waiter = match s.arrive_meta(
        200,
        CHAT,
        WaitKind::Lease,
        None,
        300_000,
        None,
        meta(Priority::Background),
    ) {
        Arrival::Queued { waiter, .. } => waiter,
        other => panic!("expected bg queued, got {other:?}"),
    };

    // At t=25_000 (past 2*max_background_wait_ms=20_000 and residency_grace=20_000),
    // owner switches to ALT.
    let owner_waiter = match s.arrive_meta(
        25_000,
        ALT,
        WaitKind::Request,
        None,
        60_000,
        None,
        meta(Priority::User),
    ) {
        Arrival::Queued { waiter, .. } => waiter,
        other => panic!("expected owner queued for switch, got {other:?}"),
    };

    // Unload of CHAT starts.
    let actions = s.poll(25_000);
    assert_eq!(
        actions,
        vec![Action::Unload {
            model: CHAT.to_owned()
        }]
    );

    // Router confirms CHAT is unloaded at t=25_100.
    s.observe(listing(&[
        (CHAT, RowStatus::Unloaded),
        (ALT, RowStatus::Unloaded),
    ]));
    let actions = s.poll(25_100);

    // EXPECTED: owner_waiter (ALT) must be granted, NOT bg_waiter (CHAT)!
    assert!(
        matches!(
            actions.as_slice(),
            [Action::Granted { waiter, .. }] if *waiter == owner_waiter
        ),
        "BUG: owner switch to ALT lost slot to background waiter ({bg_waiter:?}); actions={actions:?}"
    );
}

/// Proof of Bug #1b (NO AGING, default INFERENCE_GATE_SLOTS=0):
/// When owner switches from CHAT to ALT while a non-aged background waiter is queued for ALT,
/// advance_front clears owner_hold=None, so when unload finishes, grant_group sees hold=false
/// and slots=0 (free=usize::MAX) and admits BOTH owner AND background simultaneously on ALT!
#[test]
fn owner_model_switch_with_default_slots_0_does_not_admit_background_concurrently() {
    let mut s = Scheduler::new(cfg(120_000));
    // Default production QueuePolicy has slots: 0!
    s.set_policy(QueuePolicy {
        slots: 0,
        max_background_wait_ms: 150_000,
        reserve_user_slot: false,
    });
    s.observe(listing(&[
        (CHAT, RowStatus::Loaded),
        (ALT, RowStatus::Unloaded),
    ]));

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

    // Background waiter queues for ALT at t=200 (nowhere near aging!).
    let bg_waiter = match s.arrive_meta(
        200,
        ALT,
        WaitKind::Request,
        None,
        300_000,
        None,
        meta(Priority::Background),
    ) {
        Arrival::Queued { waiter, .. } => waiter,
        other => panic!("expected bg queued, got {other:?}"),
    };

    // Owner switches to ALT at t=25_000.
    let owner_waiter = match s.arrive_meta(
        25_000,
        ALT,
        WaitKind::Request,
        None,
        60_000,
        None,
        meta(Priority::User),
    ) {
        Arrival::Queued { waiter, .. } => waiter,
        other => panic!("expected owner queued, got {other:?}"),
    };

    assert_eq!(
        s.poll(25_000),
        vec![Action::Unload {
            model: CHAT.to_owned()
        }]
    );

    s.observe(listing(&[
        (CHAT, RowStatus::Unloaded),
        (ALT, RowStatus::Unloaded),
    ]));
    let actions = s.poll(25_100);

    // EXPECTED: ONLY owner_waiter should be granted; bg_waiter must remain queued!
    assert_eq!(
        actions.len(),
        1,
        "BUG: bg_waiter ({bg_waiter:?}) was admitted concurrently with owner ({owner_waiter:?}) on ALT! actions={actions:?}"
    );
}

/// Proof of Bug #1c: If unload of CHAT for an owner switch to ALT is REFUSED by the router,
/// owner_hold was already cleared to None, so queued background work on CHAT is IMMEDIATELY
/// admitted during the remaining hold!
#[test]
fn refused_unload_during_owner_switch_preserves_hold_on_chat() {
    let mut s = Scheduler::new(cfg(120_000));
    s.set_policy(QueuePolicy {
        slots: 1,
        max_background_wait_ms: 150_000,
        reserve_user_slot: false,
    });
    s.observe(listing(&[
        (CHAT, RowStatus::Loaded),
        (ALT, RowStatus::Unloaded),
    ]));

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

    // Background queues for CHAT.
    let bg_chat = match s.arrive_meta(
        200,
        CHAT,
        WaitKind::Request,
        None,
        300_000,
        None,
        meta(Priority::Background),
    ) {
        Arrival::Queued { waiter, .. } => waiter,
        other => panic!("expected bg queued, got {other:?}"),
    };

    // Owner requests ALT at t=25_000.
    let _owner_alt = match s.arrive_meta(
        25_000,
        ALT,
        WaitKind::Request,
        None,
        60_000,
        None,
        meta(Priority::User),
    ) {
        Arrival::Queued { waiter, .. } => waiter,
        other => panic!("expected owner queued, got {other:?}"),
    };
    assert_eq!(
        s.poll(25_000),
        vec![Action::Unload {
            model: CHAT.to_owned()
        }]
    );

    // Owner cancels ALT or router refuses unload at t=25_050 -> switch returns to Idle, holder is still CHAT.
    s.cancel(_owner_alt);
    s.unload_result(25_050, CHAT, UnloadOutcome::Refused);
    let actions = s.poll(25_050);

    // Owner hold had 95s left; background on CHAT must NOT be admitted!
    assert!(
        !actions
            .iter()
            .any(|a| matches!(a, Action::Granted { waiter, .. } if *waiter == bg_chat)),
        "BUG: refused unload wiped owner_hold and admitted background on CHAT! actions={actions:?}"
    );
}

/// Proof of Bug #2: arrive_without_autoload_meta() calls admit_request() before setting
/// ticket.read_only = true, so a user read_only (autoload=false) poll triggers owner_hold
/// for 120s despite finish() explicitly guarding `if !ticket.read_only`.
#[test]
fn user_read_only_ticket_does_not_activate_or_refresh_owner_hold() {
    let mut s = Scheduler::new(cfg(120_000));
    s.set_policy(QueuePolicy {
        slots: 1,
        max_background_wait_ms: 10_000,
        reserve_user_slot: false,
    });
    s.observe(listing(&[(CHAT, RowStatus::Loaded)]));

    let ro = ticket_of(s.arrive_without_autoload_meta(
        1_000,
        CHAT,
        None,
        5_000,
        None,
        &meta(Priority::User),
    ));
    assert!(ro.read_only);
    s.finish(1_010, &ro);

    // A read_only (autoload=false) probe must NOT hold the slot for 120s after finishing!
    assert!(
        !s.owner_hold_active(1_010),
        "BUG: read_only user request activated owner_hold for {} ms!",
        s.owner_hold_remaining_ms(1_010)
    );
}

/// Proof of Bug #3: During an active owner_hold, next_eligible_group uses group_order(now)
/// which includes aged (ineligible) background waiters, inverting priority between two user
/// waiters on different models.
#[test]
fn aged_background_does_not_invert_user_group_order_during_hold() {
    let mut s = Scheduler::new(cfg(120_000));
    s.set_policy(QueuePolicy {
        slots: 1,
        max_background_wait_ms: 10_000,
        reserve_user_slot: false,
    });
    s.observe(listing(&[
        (CHAT, RowStatus::Loaded),
        (ALT, RowStatus::Unloaded),
    ]));

    // User U1 running on CHAT at t=0.
    let u1 = ticket_of(s.arrive_meta(
        0,
        CHAT,
        WaitKind::Request,
        None,
        5_000,
        None,
        meta(Priority::User),
    ));
    // Background queues on ALT at t=100 (will age to User by t=20_100).
    let _bg_alt = s.arrive_meta(
        100,
        ALT,
        WaitKind::Request,
        None,
        300_000,
        None,
        meta(Priority::Background),
    );
    // Older User U2 queues on CHAT at t=24_000.
    let u2 = match s.arrive_meta(
        24_000,
        CHAT,
        WaitKind::Request,
        None,
        60_000,
        None,
        meta(Priority::User),
    ) {
        Arrival::Queued { waiter, .. } => waiter,
        other => panic!("expected U2 queued, got {other:?}"),
    };
    // Younger User U3 queues on ALT at t=25_000.
    let _u3 = match s.arrive_meta(
        25_000,
        ALT,
        WaitKind::Request,
        None,
        60_000,
        None,
        meta(Priority::User),
    ) {
        Arrival::Queued { waiter, .. } => waiter,
        other => panic!("expected U3 queued, got {other:?}"),
    };

    // U1 finishes at t=25_100. U2 (arrived 24_000, already resident on CHAT) should beat U3 (arrived 25_000, ALT)!
    s.finish(25_100, &u1);
    let actions = s.poll(25_100);
    assert!(
        matches!(actions.as_slice(), [Action::Granted { waiter, .. }] if *waiter == u2),
        "BUG: aged bg on ALT boosted younger U3 ahead of older resident U2! actions={actions:?}"
    );
}

/// Check Item 4: user_in_flight symmetry across direct grant, waiter grant, cancel_lease,
/// forced unload, and forged finish. Must NOT leak user_in_flight or wedge owner_hold!
#[test]
fn user_in_flight_symmetry_has_no_leak() {
    let mut s = Scheduler::new(cfg(5_000));
    s.set_policy(QueuePolicy {
        slots: 1,
        max_background_wait_ms: 10_000,
        reserve_user_slot: false,
    });
    s.observe(listing(&[(CHAT, RowStatus::Loaded)]));

    // 1. Direct request + queued waiter request.
    let t1 = ticket_of(s.arrive_meta(
        0,
        CHAT,
        WaitKind::Request,
        None,
        5_000,
        None,
        meta(Priority::User),
    ));
    let w2 = match s.arrive_meta(
        10,
        CHAT,
        WaitKind::Request,
        None,
        5_000,
        None,
        meta(Priority::User),
    ) {
        Arrival::Queued { waiter, .. } => waiter,
        other => panic!("expected queued, got {other:?}"),
    };
    s.finish(20, &t1);
    let actions = s.poll(20);
    let t2 = match actions.as_slice() {
        [Action::Granted {
            waiter,
            grant: Grant::Request(t),
            ..
        }] if *waiter == w2 => t.clone(),
        other => panic!("expected w2 grant, got {other:?}"),
    };
    s.finish(30, &t2);
    // Forged duplicate finish must not panic/underflow.
    s.finish(31, &t2);

    // 2. User lease + leased request + forced unload + finish in-flight request.
    let l1 = lease_of(s.arrive_meta(
        40,
        CHAT,
        WaitKind::Lease,
        None,
        5_000,
        None,
        meta(Priority::User),
    ));
    let t3 = ticket_of(s.arrive_meta(
        50,
        CHAT,
        WaitKind::Request,
        Some(l1),
        5_000,
        None,
        meta(Priority::Background),
    ));
    // Held lease is User, so t3 inherits Priority::User.
    assert_eq!(t3.class, Priority::User);
    assert!(s.admin_unload(60, CHAT, true).is_ok());
    s.unload_result(65, CHAT, UnloadOutcome::NotRunning);
    s.finish(70, &t3);

    // 3. Cancelled user lease.
    let l2 = lease_of(s.arrive_meta(
        80,
        CHAT,
        WaitKind::Lease,
        None,
        5_000,
        None,
        meta(Priority::User),
    ));
    assert!(s.cancel_lease(l2));

    // After 80 + 5_000 = 5_080, hold MUST expire (no leaked user_in_flight or lease!).
    let _ = s.poll(80);
    assert!(s.poll(5_080).is_empty());
    assert!(!s.owner_hold_active(5_080), "user_in_flight leaked!");
}

/// Check Item 5: owner_hold_ms = 0 gives exact old behaviour (no hold, no fail-closed on listing_failed).
#[test]
fn zero_owner_hold_disables_hold_and_fail_closed() {
    let mut s = Scheduler::new(cfg(0));
    s.set_policy(QueuePolicy {
        slots: 1,
        max_background_wait_ms: 10_000,
        reserve_user_slot: false,
    });
    s.observe(listing(&[(CHAT, RowStatus::Loaded)]));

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
    assert!(!s.owner_hold_active(100));
    assert_eq!(s.owner_hold_remaining_ms(100), 0);

    // Single listing failure does NOT hold background when owner_hold_ms == 0.
    s.listing_failed(110);
    assert!(!s.owner_activity_unknown());
    assert!(!s.owner_hold_active(110));

    // Background is admitted immediately!
    let bg = s.arrive_meta(
        120,
        CHAT,
        WaitKind::Request,
        None,
        5_000,
        None,
        meta(Priority::Background),
    );
    assert!(
        matches!(bg, Arrival::Admitted(Admission::Request(_))),
        "{bg:?}"
    );
}

#[test]
fn user_read_only_ticket_does_not_activate_while_in_flight_or_extend_existing_hold() {
    let mut s = Scheduler::new(cfg(120_000));
    s.set_policy(QueuePolicy {
        slots: 2,
        max_background_wait_ms: 10_000,
        reserve_user_slot: false,
    });
    s.observe(listing(&[(CHAT, RowStatus::Loaded)]));

    // Cold read_only user request must not activate owner_hold even while in flight.
    let ro = ticket_of(s.arrive_without_autoload_meta(
        1_000,
        CHAT,
        None,
        5_000,
        None,
        &meta(Priority::User),
    ));
    assert!(ro.read_only);
    assert!(!s.owner_hold_active(1_000));
    s.finish(1_010, &ro);
    assert!(!s.owner_hold_active(1_010));

    // An existing owner hold must not be extended by a later read_only user request.
    let ut = ticket_of(s.arrive_meta(
        2_000,
        CHAT,
        WaitKind::Request,
        None,
        5_000,
        None,
        meta(Priority::User),
    ));
    s.finish(2_100, &ut);
    assert_eq!(s.owner_hold_remaining_ms(2_100), 120_000);

    let ro2 = ticket_of(s.arrive_without_autoload_meta(
        50_000,
        CHAT,
        None,
        5_000,
        None,
        &meta(Priority::User),
    ));
    s.finish(50_010, &ro2);
    assert_eq!(s.owner_hold_remaining_ms(50_010), 122_100 - 50_010);
}

#[test]
fn queued_user_waiter_keeps_owner_hold_active_until_granted_or_cancelled() {
    let mut s = Scheduler::new(cfg(120_000));
    s.set_policy(QueuePolicy {
        slots: 1,
        max_background_wait_ms: 10_000,
        reserve_user_slot: false,
    });
    s.observe(listing(&[
        (CHAT, RowStatus::Loaded),
        (ALT, RowStatus::Unloaded),
    ]));

    // Background runs on CHAT; no owner hold yet.
    let bg = ticket_of(s.arrive_meta(
        0,
        CHAT,
        WaitKind::Request,
        None,
        5_000,
        None,
        meta(Priority::Background),
    ));
    assert!(!s.owner_hold_active(0));

    // User queues for ALT: queued user waiter immediately activates owner_hold.
    let uw = match s.arrive_meta(
        10,
        ALT,
        WaitKind::Request,
        None,
        60_000,
        None,
        meta(Priority::User),
    ) {
        Arrival::Queued { waiter, .. } => waiter,
        other => panic!("expected user queued, got {other:?}"),
    };
    assert!(s.owner_hold_active(10));
    assert_eq!(s.owner_hold_remaining_ms(10), 120_000);

    // Cancelling the only queued user waiter clears owner_hold when no timed hold existed.
    s.cancel(uw);
    assert!(!s.owner_hold_active(20));
    s.finish(30, &bg);
}

#[test]
fn non_forced_admin_unload_and_maintenance_respect_owner_hold_active() {
    let mut s = Scheduler::new(cfg(120_000));
    s.set_policy(QueuePolicy {
        slots: 1,
        max_background_wait_ms: 10_000,
        reserve_user_slot: false,
    });
    s.observe(listing(&[
        (CHAT, RowStatus::Loaded),
        (EMBED, RowStatus::Loaded),
    ]));

    // Unknown owner activity blocks non-forced unload of CHAT and non-forced maintenance,
    // while exempt model unload still succeeds.
    s.listing_failed(100);
    assert!(s.owner_activity_unknown());
    assert_eq!(
        s.admin_unload(100, CHAT, false),
        Err(inference_admission::Refusal::ModelInUse)
    );
    assert_eq!(
        s.begin_maintenance(100, false),
        Err(inference_admission::Refusal::EngineBusy)
    );
    assert_eq!(s.admin_unload(100, EMBED, false), Ok(()));

    // Recover listing -> non-forced maintenance is allowed when idle.
    s.observe(listing(&[
        (CHAT, RowStatus::Loaded),
        (EMBED, RowStatus::Loaded),
    ]));
    assert!(!s.owner_hold_active(200));
    assert_eq!(s.begin_maintenance(200, false), Ok(()));
    s.end_maintenance();

    // Active timed owner hold blocks non-forced maintenance, but forced maintenance overrides it.
    let ut = ticket_of(s.arrive_meta(
        300,
        CHAT,
        WaitKind::Request,
        None,
        5_000,
        None,
        meta(Priority::User),
    ));
    s.finish(400, &ut);
    assert_eq!(
        s.begin_maintenance(500, false),
        Err(inference_admission::Refusal::EngineBusy)
    );
    assert_eq!(s.begin_maintenance(500, true), Ok(()));
    assert!(!s.owner_hold_active(500));
    s.end_maintenance();
}
