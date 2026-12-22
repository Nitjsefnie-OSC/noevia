//! Requests that do not wait for the owner hold ([`ArrivalMeta::hold_exempt`]): they go on during it, on
//! the loaded model only, and change nothing for anyone else.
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

const CHAT: &str = "route-chat";
const ALT: &str = "route-alt";
const SMALL: &str = "route-small";
const HOLD: u64 = 120_000;

fn exempt() -> ArrivalMeta {
    ArrivalMeta {
        class: Priority::Background,
        ticket: None,
        hold_exempt: true,
    }
}

fn held() -> ArrivalMeta {
    ArrivalMeta {
        hold_exempt: false,
        ..exempt()
    }
}

fn user() -> ArrivalMeta {
    ArrivalMeta {
        class: Priority::User,
        ..held()
    }
}

/// The chat model is loaded with this many slots, one kept for the owner when there are two.
fn loaded(slots: usize) -> Scheduler {
    let mut s = Scheduler::new(Config {
        owner_hold_ms: HOLD,
        ..Config::default()
    });
    s.set_policy(QueuePolicy {
        slots: 0,
        max_background_wait_ms: 150_000,
        reserve_user_slot: true,
    });
    s.set_model_total_slots(CHAT, slots);
    list(&mut s, RowStatus::Loaded);
    s
}

fn list(s: &mut Scheduler, chat: RowStatus) {
    s.observe(listing(chat));
}

fn listing(chat: RowStatus) -> Listing {
    Listing {
        rows: [
            (CHAT, chat),
            (ALT, RowStatus::Unloaded),
            (SMALL, RowStatus::Loaded),
        ]
        .map(|(id, status)| ModelRow {
            id: id.to_owned(),
            status,
            aliases: Vec::new(),
            small: id == SMALL,
        })
        .into(),
    }
}

fn arrive(s: &mut Scheduler, now: u64, model: &str, meta: ArrivalMeta) -> Arrival {
    s.arrive_meta(now, model, WaitKind::Request, None, 300_000, None, meta)
}

fn no_load(s: &mut Scheduler, now: u64, model: &str, meta: &ArrivalMeta) -> Arrival {
    s.arrive_without_autoload_meta(now, model, None, 300_000, None, meta)
}

fn admitted(arrival: Arrival) -> Ticket {
    match arrival {
        Arrival::Admitted(Admission::Request(t)) => t,
        other => panic!("expected an admitted request, got {other:?}"),
    }
}

fn queued(arrival: Arrival) -> WaiterKey {
    match arrival {
        Arrival::Queued { waiter, .. } => waiter,
        other => panic!("expected a queued request, got {other:?}"),
    }
}

fn granted(actions: Vec<Action>) -> Vec<(WaiterKey, Ticket)> {
    actions
        .into_iter()
        .map(|a| match a {
            Action::Granted {
                waiter,
                grant: Grant::Request(t),
                ..
            } => (waiter, t),
            other => panic!("only grants were expected, got {other:?}"),
        })
        .collect()
}

/// One user turn from 0 to 1,000 ms: the hold then runs to 121,000.
fn after_a_turn(slots: usize) -> Scheduler {
    let mut s = loaded(slots);
    let t = admitted(arrive(&mut s, 0, CHAT, user()));
    s.finish(1_000, &t);
    assert!(s.owner_hold_active(1_000));
    s
}

#[test]
fn an_exempt_request_goes_on_right_after_the_owners_reply() {
    let mut s = loaded(2);
    let turn = admitted(arrive(&mut s, 0, CHAT, user()));
    // during the reply the reserved slot counts it as the one that is in use, hold or not
    for meta in [held(), exempt()] {
        assert_eq!(
            no_load(&mut s, 10, CHAT, &meta),
            Arrival::Refused(Refusal::EngineBusy)
        );
    }
    let waits = queued(arrive(&mut s, 20, CHAT, exempt()));
    assert!(s.poll(20).is_empty());
    // the moment it ends
    s.finish(900, &turn);
    let served = granted(s.poll(900));
    assert_eq!(served.len(), 1);
    assert_eq!(served[0].0, waits);
    s.finish(950, &served[0].1);
    assert_eq!(
        no_load(&mut s, 1_010, CHAT, &held()),
        Arrival::Refused(Refusal::EngineBusy)
    );
    let beat = admitted(no_load(&mut s, 1_020, CHAT, &exempt()));
    // the hold is still there, and as long as before
    assert!(s.owner_hold_active(1_030));
    assert_eq!(s.owner_hold_remaining_ms(1_030), HOLD - 130);
    s.finish(1_040, &beat);
    assert_eq!(s.owner_hold_remaining_ms(1_040), HOLD - 140);
}

#[test]
fn the_reserved_slot_stays_the_owners() {
    let mut s = after_a_turn(2);
    let beat = admitted(no_load(&mut s, 1_010, CHAT, &exempt()));
    assert_eq!(
        no_load(&mut s, 1_020, CHAT, &exempt()),
        Arrival::Refused(Refusal::EngineBusy)
    );
    let waits = queued(arrive(&mut s, 1_030, CHAT, exempt()));
    assert!(s.poll(1_040).is_empty());
    let turn = admitted(arrive(&mut s, 1_050, CHAT, user()));
    s.finish(1_060, &beat);
    assert!(s.poll(1_060).is_empty());
    // the hold goes on after this reply too, and the exempt request that waits does not wait for it
    s.finish(1_070, &turn);
    assert!(s.owner_hold_active(1_070));
    assert!(!s.waits_for_owner_hold(1_070, waits));
    let served = granted(s.poll(1_070));
    assert_eq!(served.len(), 1);
    assert_eq!(served[0].0, waits);
}

#[test]
fn others_in_the_queue_keep_waiting() {
    let mut s = after_a_turn(2);
    let other = queued(arrive(&mut s, 1_010, CHAT, held()));
    assert!(s.waits_for_owner_hold(1_010, other));
    // an exempt request passes them
    let waiter = queued(arrive(&mut s, 1_020, CHAT, exempt()));
    let served = granted(s.poll(1_020));
    assert_eq!(served.len(), 1);
    assert_eq!(served[0].0, waiter);
    s.finish(2_000, &served[0].1);
    assert!(s.poll(2_000).is_empty());
    assert!(s.poll(120_999).is_empty());
    let served = granted(s.poll(121_000));
    assert_eq!(served.iter().map(|(w, _)| *w).collect::<Vec<_>>(), [other]);
}

#[test]
fn a_person_who_waits_goes_first() {
    let mut s = loaded(1);
    let turn = admitted(arrive(&mut s, 0, CHAT, user()));
    let person = queued(arrive(&mut s, 10, CHAT, user()));
    assert_eq!(
        no_load(&mut s, 20, CHAT, &exempt()),
        Arrival::Refused(Refusal::EngineBusy)
    );
    let beat = queued(arrive(&mut s, 30, CHAT, exempt()));
    s.finish(40, &turn);
    let served = granted(s.poll(40));
    assert_eq!(served.len(), 1);
    assert_eq!(served[0].0, person);
    s.finish(50, &served[0].1);
    let served = granted(s.poll(50));
    assert_eq!(served.iter().map(|(w, _)| *w).collect::<Vec<_>>(), [beat]);
}

#[test]
fn it_never_loads_or_switches_a_model() {
    let mut s = after_a_turn(2);
    // no other model during the hold: it waits like everyone and nothing is unloaded
    assert_eq!(no_load(&mut s, 1_010, ALT, &exempt()), Arrival::Pass);
    let waits = queued(arrive(&mut s, 1_020, ALT, exempt()));
    assert!(s.waits_for_owner_hold(1_020, waits));
    for now in [1_020, 30_000, 120_999] {
        assert!(s.poll(now).is_empty(), "at {now}");
    }
    // nothing loaded: the same
    let mut s = Scheduler::new(Config {
        owner_hold_ms: HOLD,
        ..Config::default()
    });
    s.set_owner_activity_unknown(true);
    let waits = queued(arrive(&mut s, 10, CHAT, exempt()));
    assert!(s.waits_for_owner_hold(10, waits));
    assert!(s.poll(20).is_empty());
}

/// A client that asks first gets the answer its request would get.
#[test]
fn the_answer_for_a_client_that_asks_is_the_rule_for_its_request() {
    for (name, mut s) in [("hold", after_a_turn(2)), ("no hold", loaded(2))] {
        for meta in [exempt(), held()] {
            let stops = s.owner_hold_stops(1_010, meta.hold_exempt);
            assert_eq!(stops, name == "hold" && !meta.hold_exempt, "{name}");
            // the holder is known once the model was used
            if name == "hold" {
                match no_load(&mut s, 1_010, CHAT, &meta) {
                    Arrival::Refused(Refusal::EngineBusy) => assert!(stops),
                    other => {
                        assert!(!stops);
                        let t = admitted(other);
                        s.finish(1_010, &t);
                    }
                }
            }
        }
    }
    // no model is loaded: an exempt request is held like the others, so the answer is yes
    let mut s = Scheduler::new(Config {
        owner_hold_ms: HOLD,
        ..Config::default()
    });
    s.set_owner_activity_unknown(true);
    assert!(s.owner_hold_stops(10, true));
}

#[test]
fn leases_are_always_held() {
    let mut s = after_a_turn(2);
    let lease = s.arrive_meta(1_010, CHAT, WaitKind::Lease, None, 300_000, None, exempt());
    let waiter = queued(lease);
    assert!(s.waits_for_owner_hold(1_010, waiter));
    assert!(s.poll(1_010).is_empty());
    assert_eq!(
        s.arrive_lease_no_load(1_020, CHAT, None, exempt()),
        Arrival::Refused(Refusal::EngineBusy)
    );
}

/// Within the residency grace the holder can be asleep or gone: a request would wake or load it.
#[test]
fn a_model_that_sleeps_or_went_away_is_not_woken_or_loaded() {
    for status in [RowStatus::Sleeping, RowStatus::Unloaded, RowStatus::Loading] {
        let mut s = after_a_turn(2);
        list(&mut s, status);
        assert_eq!(s.holder(), Some(CHAT));
        assert!(s.owner_hold_stops(1_010, true), "{status:?}");
        assert_eq!(
            no_load(&mut s, 1_010, CHAT, &exempt()),
            Arrival::Refused(Refusal::EngineBusy)
        );
        let waits = queued(arrive(&mut s, 1_020, CHAT, exempt()));
        assert!(s.poll(1_020).is_empty(), "{status:?}");
        // loaded again: it goes on
        list(&mut s, RowStatus::Loaded);
        let served = granted(s.poll(1_030));
        assert_eq!(served.iter().map(|(w, _)| *w).collect::<Vec<_>>(), [waits]);
    }
}

/// A failed listing says nothing about the model, and unknown activity counts as the owner's.
#[test]
fn it_waits_while_the_state_is_unknown() {
    let mut s = after_a_turn(2);
    s.listing_failed(1_010);
    assert!(s.owner_hold_stops(1_010, true));
    assert_eq!(
        no_load(&mut s, 1_010, CHAT, &exempt()),
        Arrival::Refused(Refusal::EngineBusy)
    );
    list(&mut s, RowStatus::Loaded);
    assert!(!s.owner_hold_stops(1_020, true));
}

/// A person waits for another model while there is a free slot: no exempt request of any class goes past,
/// so the switch comes when the running work has ended.
#[test]
fn no_class_passes_a_person_who_waits_for_another_model() {
    for class in [Priority::Background, Priority::Agent] {
        let meta = ArrivalMeta { class, ..exempt() };
        let mut s = after_a_turn(2);
        queued(arrive(&mut s, 2_000, ALT, user()));
        assert!(s.owner_hold_stops(2_010, true));
        assert_eq!(
            no_load(&mut s, 2_010, CHAT, &meta),
            Arrival::Refused(Refusal::EngineBusy),
            "{class:?}"
        );
        queued(arrive(&mut s, 2_020, CHAT, meta));
        let mut switched = false;
        for now in (2_020..60_000).step_by(1_000) {
            for action in s.poll(now) {
                match action {
                    Action::Unload { model } => switched = model == CHAT,
                    other => panic!("{class:?} at {now}: {other:?}"),
                }
            }
        }
        assert!(switched, "{class:?}");
    }
}

/// Background work that waited long enough counts as a person's age-wise; an exempt request does not use that
/// to go before one.
#[test]
fn a_long_wait_does_not_put_it_before_a_person() {
    let mut s = loaded(1);
    let turn = admitted(arrive(&mut s, 0, CHAT, user()));
    queued(arrive(&mut s, 10, CHAT, exempt()));
    let person = queued(arrive(&mut s, 250_000, CHAT, user()));
    s.finish(250_100, &turn);
    let served = granted(s.poll(250_100));
    assert_eq!(served.iter().map(|(w, _)| *w).collect::<Vec<_>>(), [person]);
}

/// A lease that waits for the hold is not turned away because an exempt request behind it is served.
#[test]
fn a_held_lease_keeps_its_place_when_the_lease_limit_is_reached() {
    let mut s = Scheduler::new(Config {
        owner_hold_ms: HOLD,
        max_leases: 1,
        ..Config::default()
    });
    list(&mut s, RowStatus::Loaded);
    s.set_model_total_slots(CHAT, 2);
    let t = admitted(arrive(&mut s, 0, CHAT, user()));
    s.finish(1_000, &t);
    let lease = s.arrive_meta(1_010, CHAT, WaitKind::Lease, None, 300_000, None, held());
    let lease = queued(lease);
    // a lease on a small model does not wait and does not count the ones in the queue
    let small = s.arrive_meta(1_020, SMALL, WaitKind::Lease, None, 300_000, None, held());
    assert!(matches!(small, Arrival::Admitted(Admission::Lease(_))));
    let beat = queued(arrive(&mut s, 1_030, CHAT, exempt()));
    let served = granted(s.poll(1_040));
    assert_eq!(served.iter().map(|(w, _)| *w).collect::<Vec<_>>(), [beat]);
    assert!(s.waits_for_owner_hold(1_050, lease));
}

/// The answer to a client that asks is about the hold only.
#[test]
fn a_request_under_a_lease_is_held_even_when_the_answer_is_go() {
    let mut s = loaded(2);
    let lease = match s.arrive_meta(0, CHAT, WaitKind::Lease, None, 1_000, None, exempt()) {
        Arrival::Admitted(Admission::Lease(key)) => key,
        other => panic!("{other:?}"),
    };
    let t = admitted(arrive(&mut s, 10, CHAT, user()));
    s.finish(20, &t);
    assert!(!s.owner_hold_stops(30, true));
    assert_eq!(
        s.arrive_meta(
            30,
            CHAT,
            WaitKind::Request,
            Some(lease),
            1_000,
            None,
            exempt()
        ),
        Arrival::Refused(Refusal::EngineBusy)
    );
}

/// A preset reload can restart any model: what was listed before it ended, or asked for before, says nothing.
#[test]
fn a_listing_from_before_a_preset_reload_does_not_count() {
    let mut s = after_a_turn(2);
    let key = s.begin_hold(1_010, 60_000, "preset").unwrap();
    s.begin_maintenance_by(1_020, false, Some(key)).unwrap();
    let asked_before = s.listing_requested();
    s.end_maintenance();
    s.end_hold(key);
    for late in [false, true] {
        if late {
            s.observe_at(asked_before, listing(RowStatus::Loaded));
        }
        assert!(s.owner_hold_stops(1_030, true), "late answer: {late}");
        assert_eq!(
            no_load(&mut s, 1_030, CHAT, &exempt()),
            Arrival::Refused(Refusal::EngineBusy)
        );
    }
    list(&mut s, RowStatus::Loaded);
    assert!(!s.owner_hold_stops(1_040, true));
}
