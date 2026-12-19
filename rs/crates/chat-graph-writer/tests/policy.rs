#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
//! The memory policy gate and its audit ring (Brain v2, PR 2a). Synthetic ids only.

use chat_graph_writer::audit::{AuditLog, Outcome, CAPACITY};
use chat_graph_writer::scope::{
    Action, Caller, Decision, PolicyGate, Reason, Settings, Surface, Target,
};

const ALICE: &str = "11111111-1111-1111-1111-111111111111";

fn deny(r: Reason) -> Decision {
    Decision::Deny(r)
}

fn check(c: &Caller, s: Option<&Settings>, a: Action, t: &Target) -> Decision {
    PolicyGate::check(c, s, a, t)
}

fn own_chat(c: &Caller) -> Target {
    Target::Chat(c.chat.clone().unwrap())
}

#[test]
fn missing_or_unreadable_settings_and_the_shipped_default_deny_everything() {
    let c = Caller::free_chat("c1");
    for a in [Action::Read, Action::Write] {
        assert_eq!(
            check(&c, None, a, &Target::Global),
            deny(Reason::NoSettings)
        );
        assert_eq!(
            check(&c, Some(&Settings::OFF), a, &Target::Global),
            deny(Reason::MasterOff)
        );
    }
    assert!(check(&c, Some(&Settings::ON), Action::Read, &Target::Global).allowed());
}

#[test]
fn the_diary_is_sealed_in_every_spelling() {
    let s = Settings::ON;
    let sealed = Caller {
        surface: Surface::DiaryCompanion,
        ..Caller::free_chat("c1")
    };
    assert_eq!(
        check(&sealed, Some(&s), Action::Read, &Target::Global),
        deny(Reason::DiaryCaller)
    );
    for space in [
        "diary",
        "Diary",
        "DIARY",
        "Diary-notes",
        "DIARY-extras",
        "  diary-extras",
        "  Diary-notes  ",
        "\tDIARY\n",
        "\u{FEFF}Diary",
        "D\u{0130}ARY",
        "diary_journal",
    ] {
        let mut c = Caller::free_chat("c1");
        c.space_id = Some(space.to_owned());
        for a in [Action::Read, Action::Write] {
            assert_eq!(
                check(&c, Some(&s), a, &own_chat(&c)),
                deny(Reason::DiarySpace),
                "{space}"
            );
        }
    }
    for project in ["cowork-diary-extras", "COWORK-Diary-Extras"] {
        let c = Caller::project_chat(project, "c1");
        assert_eq!(
            check(
                &c,
                Some(&s),
                Action::Write,
                &Target::Project(project.to_owned())
            ),
            deny(Reason::DiarySpace),
            "{project}"
        );
    }
    let mut j = Caller::free_chat("c1");
    j.diary_journal = true;
    assert_eq!(
        check(&j, Some(&s), Action::Read, &Target::Global),
        deny(Reason::DiarySpace)
    );
    // A space that merely contains the word is not the Diary.
    let mut other = Caller::free_chat("c1");
    other.space_id = Some("my-diary-notes".to_owned());
    assert!(check(&other, Some(&s), Action::Read, &Target::Global).allowed());
}

#[test]
fn a_tainted_chat_is_blocked_on_every_provider_and_a_temporary_chat_touches_nothing() {
    let s = Settings::ON;
    for local in [true, false] {
        let mut c = Caller::free_chat("c1");
        c.tainted = true;
        c.local_model = local;
        for a in [Action::Read, Action::Write] {
            assert_eq!(
                check(&c, Some(&s), a, &Target::Global),
                deny(Reason::Tainted)
            );
        }
    }
    let mut t = Caller::free_chat("c1");
    t.temporary = true;
    for a in [Action::Read, Action::Write] {
        assert_eq!(
            check(&t, Some(&s), a, &Target::Global),
            deny(Reason::Temporary)
        );
        assert_eq!(
            check(&t, Some(&s), a, &own_chat(&t)),
            deny(Reason::Temporary)
        );
    }
    // The taint outranks the switches: the reason is the sealed one even with the master off.
    let mut both = Caller::free_chat("c1");
    both.tainted = true;
    assert_eq!(
        check(&both, Some(&Settings::OFF), Action::Read, &Target::Global),
        deny(Reason::Tainted)
    );
}

#[test]
fn the_switches_and_the_cloud_rule() {
    let c = Caller::free_chat("c1");
    let mut s = Settings::ON;
    s.paused = true;
    assert_eq!(
        check(&c, Some(&s), Action::Read, &Target::Global),
        deny(Reason::Paused)
    );
    let mut s = Settings::ON;
    s.chats = false;
    assert_eq!(
        check(&c, Some(&s), Action::Write, &Target::Global),
        deny(Reason::SurfaceOff)
    );
    // Agents are off by default.
    let agent = Caller {
        surface: Surface::Agent,
        chat: None,
        ..Caller::free_chat("x")
    };
    assert_eq!(
        check(
            &agent,
            Some(&Settings {
                master: true,
                ..Settings::OFF
            }),
            Action::Read,
            &Target::Global
        ),
        deny(Reason::SurfaceOff)
    );
    assert!(check(&agent, Some(&Settings::ON), Action::Read, &Target::Global).allowed());
    // Cloud: a read on an external model needs the setting; a write does not (it stays on this machine).
    let mut ext = Caller::free_chat("c1");
    ext.local_model = false;
    let mut s = Settings::ON;
    s.cloud_ok = false;
    assert_eq!(
        check(&ext, Some(&s), Action::Read, &Target::Global),
        deny(Reason::CloudOff)
    );
    assert!(check(&ext, Some(&s), Action::Write, &Target::Global).allowed());
    assert!(check(&ext, Some(&Settings::ON), Action::Read, &Target::Global).allowed());
}

#[test]
fn scopes_stay_apart() {
    let s = Settings::ON;
    let a = Caller::project_chat("proj-a", "c1");
    let p = |id: &str| Target::Project(id.to_owned());
    assert!(check(&a, Some(&s), Action::Read, &p("proj-a")).allowed());
    assert!(check(&a, Some(&s), Action::Write, &p("proj-a")).allowed());
    assert_eq!(
        check(&a, Some(&s), Action::Read, &p("proj-b")),
        deny(Reason::CrossProject)
    );
    assert_eq!(
        check(&a, Some(&s), Action::Write, &p("proj-b")),
        deny(Reason::CrossProject)
    );
    assert_eq!(
        check(
            &Caller::free_chat("c1"),
            Some(&s),
            Action::Read,
            &p("proj-a")
        ),
        deny(Reason::CrossProject)
    );
    assert_eq!(
        check(&a, Some(&s), Action::Read, &Target::Chat("c2".into())),
        deny(Reason::CrossChat)
    );
    assert!(check(&a, Some(&s), Action::Read, &Target::Chat("c1".into())).allowed());
    // The global scope: read from a project chat only while included, never written from one.
    assert!(check(&a, Some(&s), Action::Read, &Target::Global).allowed());
    assert_eq!(
        check(&a, Some(&s), Action::Write, &Target::Global),
        deny(Reason::GlobalNotWritable)
    );
    let mut strict = Settings::ON;
    strict.include_global = false;
    assert_eq!(
        check(&a, Some(&strict), Action::Read, &Target::Global),
        deny(Reason::GlobalExcluded)
    );
    assert!(check(&a, Some(&strict), Action::Read, &p("proj-a")).allowed());
    // A project whose memory is off.
    let mut off = Settings::ON;
    off.project_on = false;
    assert_eq!(
        check(&a, Some(&off), Action::Read, &p("proj-a")),
        deny(Reason::ProjectOff)
    );
    // A free chat writes its own global scope.
    assert!(check(
        &Caller::free_chat("c1"),
        Some(&s),
        Action::Write,
        &Target::Global
    )
    .allowed());
}

#[test]
fn a_caller_whose_surface_and_project_disagree_is_denied_and_the_diary_outranks_missing_settings() {
    let s = Settings::ON;
    let mut project_chat_no_project = Caller::free_chat("c1");
    project_chat_no_project.surface = Surface::ProjectChat;
    let mut free_chat_with_project = Caller::free_chat("c1");
    free_chat_with_project.project = Some("proj-a".to_owned());
    for c in [&project_chat_no_project, &free_chat_with_project] {
        for t in [
            Target::Global,
            Target::Project("proj-a".to_owned()),
            Target::Chat("c1".to_owned()),
        ] {
            for a in [Action::Read, Action::Write] {
                assert_eq!(check(c, Some(&s), a, &t), deny(Reason::BadCaller));
            }
        }
    }
    let sealed = Caller {
        surface: Surface::DiaryCompanion,
        ..Caller::free_chat("c1")
    };
    assert_eq!(
        check(&sealed, None, Action::Read, &Target::Global),
        deny(Reason::DiaryCaller)
    );
    let mut space = Caller::free_chat("c1");
    space.space_id = Some("Diary".to_owned());
    assert_eq!(
        check(&space, None, Action::Write, &Target::Global),
        deny(Reason::DiarySpace)
    );
}

#[test]
fn the_audit_ring_keeps_denials_and_grants_only_and_never_text() {
    let log = AuditLog::new();
    let c = Caller::project_chat("proj-secret-title", "chat-secret-id");
    let s = Settings::ON;
    // Allowed: nothing recorded.
    assert!(log
        .check(ALICE, &c, Some(&s), Action::Read, &Target::Global, 1)
        .allowed());
    assert!(log.events(ALICE).is_empty());
    // Denied: one event of kinds only.
    let d = log.check(
        ALICE,
        &c,
        Some(&s),
        Action::Read,
        &Target::Project("proj-other".into()),
        2,
    );
    assert_eq!(d, deny(Reason::CrossProject));
    log.record_diary_grant(ALICE, &c, Action::Read, &Target::Global, 120, 3);
    let ev = log.events(ALICE);
    assert_eq!(ev.len(), 2);
    assert_eq!(ev[0].outcome, Outcome::Denied(Reason::CrossProject));
    assert_eq!(
        (ev[0].surface, ev[0].action, ev[0].target, ev[0].chars),
        ("project-chat", "read", "project", 0)
    );
    assert_eq!(ev[1].outcome, Outcome::DiaryGrant);
    assert_eq!(ev[1].chars, 120);
    let dump = format!("{ev:?}");
    for text in ["proj-secret-title", "chat-secret-id", "proj-other"] {
        assert!(!dump.contains(text), "{text} leaked into the audit ring");
    }
    // Per account.
    assert!(log.events("someone-else").is_empty());
}

#[test]
fn the_ring_is_bounded_and_drops_the_oldest() {
    let log = AuditLog::new();
    let c = Caller::free_chat("c1");
    for i in 0..(CAPACITY as i64 + 25) {
        log.check(ALICE, &c, None, Action::Read, &Target::Global, i);
    }
    let ev = log.events(ALICE);
    assert_eq!(ev.len(), CAPACITY);
    assert_eq!(ev[0].at_ms, 25);
    assert_eq!(ev[CAPACITY - 1].at_ms, CAPACITY as i64 + 24);
}
