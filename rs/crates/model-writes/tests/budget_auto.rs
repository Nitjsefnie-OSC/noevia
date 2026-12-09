//! The automatic memory budget (`budget_auto`): the formula, the switch (off / shadow / on), the
//! administrator's number winning over Auto, the Automatic row and the `{"mode":"auto"}` PUT.
//! Fail before: the module does not exist.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use js_json::{wtf16, JValue};
use model_writes::budget::{self, Stored};
use model_writes::budget_auto::{
    self, audit_detail_auto, auto, choose, extend, gpu_reserve_gib, is_auto_request, parse_switch,
    reserve_gib, row_auto, row_is_auto, stored_is_auto, AutoFigure, EngineHost, HostGpu, Switch,
    MODE_ADMIN, MODE_AUTO, MODE_DEPLOYMENT,
};

fn gpu(id: &str, mib: f64) -> HostGpu {
    HostGpu {
        id: id.into(),
        vram_gib: mib / 1024.0,
        source: "env".into(),
    }
}

/// MODELHOST as measured 2026-12-01: two B50s of 16303 MiB, 61.5 GiB RAM, the engine container limited
/// to 40 GiB, the other services using 10.5 GiB.
fn modelhost() -> EngineHost {
    EngineHost {
        gpus: Some(vec![gpu("card0", 16303.0), gpu("card1", 16303.0)]),
        ram_total_gib: Some(61.5),
        ram_available_gib: Some(44.0),
        docker_read: true,
        engine_limit_gib: Some(40.0),
        other_services_gib: Some(10.5),
    }
}

fn figure(host: &EngineHost) -> Option<AutoFigure> {
    auto(host, 8.0, 1.0, "local", 1_000.0)
}

#[test]
fn ms02_is_69_8_gib() {
    let a = figure(&modelhost()).unwrap();
    assert_eq!(a.gib, 69.8);
    assert_eq!(
        (a.vram_gib, a.ram_total_gib, a.reserve_gib),
        (29.8, 61.5, 8.0)
    );
    assert_eq!((a.vram_total_gib, a.gpu_reserve_gib), (31.8, 1.0));
    assert_eq!(
        (a.other_services_gib, a.engine_limit_gib),
        (Some(10.5), Some(40.0))
    );
    assert_eq!(a.gpus.len(), 2);
    assert_eq!((a.gpus[0].vram_gib, a.machine.as_str()), (15.9, "local"));
}

#[test]
fn the_engine_limit_and_the_free_machine_each_cap_the_ram_part() {
    // The limit (40) is below RAM - 8 - others (43): the limit binds.
    assert_eq!(figure(&modelhost()).unwrap().gib, 69.8);
    // No limit: the machine's 43 binds.
    let mut host = modelhost();
    host.engine_limit_gib = None;
    assert_eq!(figure(&host).unwrap().gib, 72.8);
    // A limit above the machine's share does not add memory that is not there.
    host.engine_limit_gib = Some(100.0);
    assert_eq!(figure(&host).unwrap().gib, 72.8);
    // Other services unknown is unknown, never 0 (85.3 would be 13.5 GiB more than the engine's
    // 40 GiB container can hold): no figure.
    let mut host = modelhost();
    host.other_services_gib = None;
    assert!(figure(&host).is_none());
    host.engine_limit_gib = None;
    assert!(figure(&host).is_none());
    // More services than the machine can hold leave only the VRAM, never less.
    let mut host = modelhost();
    host.other_services_gib = Some(90.0);
    assert_eq!(figure(&host).unwrap().gib, 29.8);
    // The reserve is a setting.
    assert_eq!(auto(&modelhost(), 20.0, 1.0, "local", 0.0).unwrap().gib, 60.8);
    assert_eq!(auto(&modelhost(), 30.0, 1.0, "local", 0.0).unwrap().gib, 50.8);
}

#[test]
fn a_ram_only_box_is_its_ram_and_an_unknown_box_is_none() {
    // Reported and empty: no GPU, only RAM.
    let ram_only = EngineHost {
        gpus: Some(Vec::new()),
        ram_total_gib: Some(61.5),
        ram_available_gib: None,
        docker_read: true,
        engine_limit_gib: None,
        other_services_gib: Some(10.5),
    };
    assert_eq!(figure(&ram_only).unwrap().gib, 43.0);
    // Docker not read (GPUs and RAM known): the limit and the sum of other services are unknown,
    // not "no limit" and 0 (the 85.3 of a machine whose Docker could not be read): no figure.
    let mut host = modelhost();
    host.docker_read = false;
    assert!(figure(&host).is_none());
    // The GPU list not reported, the RAM total not reported, or nothing: no figure.
    let mut host = modelhost();
    host.gpus = None;
    assert!(figure(&host).is_none());
    let mut host = modelhost();
    host.ram_total_gib = None;
    assert!(figure(&host).is_none());
    assert!(figure(&EngineHost::default()).is_none());
    // A nonsense reading is no reading.
    let mut host = modelhost();
    host.ram_total_gib = Some(f64::NAN);
    assert!(figure(&host).is_none());
    assert!(auto(&modelhost(), f64::NAN, 1.0, "local", 0.0).is_none());
    assert!(auto(&modelhost(), -1.0, 1.0, "local", 0.0).is_none());
    assert!(auto(&modelhost(), 8.0, f64::NAN, "local", 0.0).is_none());
    assert!(auto(&modelhost(), 8.0, -1.0, "local", 0.0).is_none());
}

#[test]
fn the_auto_object_has_the_planned_shape() {
    let json = figure(&modelhost()).unwrap().to_json();
    let text = wtf16::stringify(&json).unwrap();
    assert_eq!(
        text,
        r#"{"gib":69.8,"vramGib":29.8,"vramTotalGib":31.8,"gpuReserveGib":1,"ramTotalGib":61.5,"reserveGib":8,"otherServicesGib":10.5,"engineLimitGib":40,"gpus":[{"id":"card0","vramGib":15.9,"source":"env"},{"id":"card1","vramGib":15.9,"source":"env"}],"machine":"local","measuredAt":1000}"#
    );
    // Read, and the engine has no limit: the limit is null in the answer.
    let mut host = modelhost();
    host.engine_limit_gib = None;
    let json = figure(&host).unwrap().to_json();
    assert!(matches!(json.get("engineLimitGib"), JValue::Null));
    assert_eq!(json.get("otherServicesGib").as_num(), Some(10.5));
}

#[test]
fn the_switch_is_strict() {
    assert_eq!(parse_switch(None), Ok(Switch::Off));
    assert_eq!(parse_switch(Some("")), Ok(Switch::Off));
    assert_eq!(parse_switch(Some("0")), Ok(Switch::Off));
    assert_eq!(parse_switch(Some("off")), Ok(Switch::Off));
    assert_eq!(parse_switch(Some("shadow")), Ok(Switch::Shadow));
    assert_eq!(parse_switch(Some("1")), Ok(Switch::On));
    for bad in ["on", "true", "Shadow", " 1", "1 ", "2", "secret-value"] {
        let err = parse_switch(Some(bad)).unwrap_err();
        assert!(err.contains(budget_auto::SWITCH), "{bad:?}: {err}");
        assert!(!err.contains("secret-value"), "the value is never echoed");
    }
}

#[test]
fn the_reserve_is_8_unless_set_to_a_number() {
    assert_eq!(reserve_gib(None), 8.0);
    assert_eq!(reserve_gib(Some("")), 8.0);
    assert_eq!(reserve_gib(Some("  ")), 8.0);
    assert_eq!(reserve_gib(Some("12")), 12.0);
    assert_eq!(reserve_gib(Some("0")), 0.0);
    assert_eq!(reserve_gib(Some("4.5")), 4.5);
    assert_eq!(reserve_gib(Some("-3")), 8.0);
    assert_eq!(reserve_gib(Some("x")), 8.0);
}

/// What is enforced, per switch state and per saved row.
#[test]
fn switch_on_enforces_auto_and_an_admin_number_wins() {
    let a = figure(&modelhost()).unwrap();
    // ON, no row: Auto.
    let c = choose(Switch::On, None, false, Some(&a), 16.0);
    assert_eq!((c.gib, c.mode), (69.8, MODE_AUTO));
    // ON, an admin number: the number wins, above or below Auto.
    let c = choose(Switch::On, Some(24.0), false, Some(&a), 16.0);
    assert_eq!((c.gib, c.mode), (24.0, MODE_ADMIN));
    let c = choose(Switch::On, Some(120.0), false, Some(&a), 16.0);
    assert_eq!((c.gib, c.mode), (120.0, MODE_ADMIN));
    // ON, an Automatic row: Auto, even though the row carries an older number.
    let c = choose(Switch::On, Some(60.0), true, Some(&a), 16.0);
    assert_eq!((c.gib, c.mode), (69.8, MODE_AUTO));
    // ON, Auto unreadable: the last good figure the Automatic row kept, else the deployment's.
    let c = choose(Switch::On, Some(60.0), true, None, 16.0);
    assert_eq!((c.gib, c.mode), (60.0, MODE_AUTO));
    let c = choose(Switch::On, None, false, None, 16.0);
    assert_eq!((c.gib, c.mode), (16.0, MODE_DEPLOYMENT));
    // ON, an admin number and Auto unreadable: the number.
    let c = choose(Switch::On, Some(24.0), false, None, 16.0);
    assert_eq!((c.gib, c.mode), (24.0, MODE_ADMIN));
}

#[test]
fn shadow_and_off_never_enforce_auto() {
    let a = figure(&modelhost()).unwrap();
    for switch in [Switch::Shadow, Switch::Off] {
        // No row: the deployment's figure, though Auto is known (69.8 is only shown).
        let c = choose(switch, None, false, Some(&a), 16.0);
        assert_eq!((c.gib, c.mode), (16.0, MODE_DEPLOYMENT), "{switch:?}");
        // A saved number: that number, as today.
        let c = choose(switch, Some(24.0), false, Some(&a), 16.0);
        assert_eq!((c.gib, c.mode), (24.0, MODE_ADMIN), "{switch:?}");
        // A row that says Automatic is just its number here: today's reading of the row.
        let c = choose(switch, Some(60.0), true, Some(&a), 16.0);
        assert_eq!((c.gib, c.mode), (60.0, MODE_ADMIN), "{switch:?}");
    }
}

#[test]
fn the_get_object_gains_mode_auto_and_above_machine() {
    let a = figure(&modelhost()).unwrap();
    let base = JValue::obj([("budgetGib", JValue::Num(120.0))]);
    let c = choose(Switch::On, Some(120.0), false, Some(&a), 16.0);
    let body = extend(base.clone(), &c, Some(&a));
    assert!(matches!(body.get("mode"), JValue::Str(m) if m == "admin"));
    assert!(matches!(body.get("aboveMachine"), JValue::Bool(true)));
    assert_eq!(body.get("auto").get("gib").as_num(), Some(69.8));
    // Below Auto is not above the machine; Auto itself is not an admin number.
    let c = choose(Switch::On, Some(24.0), false, Some(&a), 16.0);
    assert!(matches!(
        extend(base.clone(), &c, Some(&a)).get("aboveMachine"),
        JValue::Bool(false)
    ));
    let c = choose(Switch::On, None, false, Some(&a), 16.0);
    assert!(matches!(
        extend(base.clone(), &c, Some(&a)).get("aboveMachine"),
        JValue::Bool(false)
    ));
    // Auto unreadable: `auto` is null.
    let c = choose(Switch::On, None, false, None, 16.0);
    assert!(matches!(extend(base, &c, None).get("auto"), JValue::Null));
}

#[test]
fn the_automatic_row_round_trips() {
    assert_eq!(row_auto(69.8), r#"{"mode":"auto","budgetGib":69.8}"#);
    assert!(row_is_auto(&row_auto(69.8)));
    assert!(!row_is_auto(&budget::row(24.0)));
    assert!(!row_is_auto("not json"));
    assert!(!row_is_auto(r#"{"mode":"manual","budgetGib":5}"#));
    // The figure rides in the row: the old reader's `Number(JSON.parse(row)?.budgetGib)` reads it.
    let stored = Stored::Text(row_auto(69.8).into_bytes());
    assert!(stored_is_auto(&stored));
    assert_eq!(budget::parse_stored(&stored), budget::Parsed::Number(69.8));
    assert!(!stored_is_auto(&Stored::Missing));
    assert!(!stored_is_auto(&Stored::Integer(5)));
    assert_eq!(
        wtf16::stringify(&audit_detail_auto(69.8)).unwrap(),
        r#"{"mode":"auto","budgetGib":69.8}"#
    );
}

fn put(body: &str, auto_gib: Option<f64>) -> Option<budget::Put> {
    budget::put_auto(true, Some(body.as_bytes()), 16.0, Some(61.5), auto_gib)
}

#[test]
fn only_the_exact_automatic_request_is_taken() {
    assert!(is_auto_request(
        &wtf16::parse(r#"{"mode":"auto"}"#).unwrap()
    ));
    for not in [
        r#"{"mode":"auto","budgetGib":30}"#,
        r#"{"mode":"manual"}"#,
        r#"{"budgetGib":30}"#,
        r#"{}"#,
    ] {
        assert!(!is_auto_request(&wtf16::parse(not).unwrap()), "{not}");
        assert!(put(not, Some(69.8)).is_none(), "{not}");
    }
    // A non-admin, no body and an unreadable body are `put`'s (403, 400, core).
    assert!(budget::put_auto(false, Some(br#"{"mode":"auto"}"#), 16.0, None, Some(69.8)).is_none());
    assert!(budget::put_auto(true, None, 16.0, None, Some(69.8)).is_none());
    assert!(put("{", Some(69.8)).is_none());
}

#[test]
fn the_automatic_put_saves_the_auto_figure_and_says_it_is_not_an_admin_number() {
    let p = put(r#"{"mode":"auto"}"#, Some(69.8)).unwrap();
    assert_eq!(
        (p.status, p.save, p.auto, p.no_store),
        (200, Some(69.8), true, true)
    );
    assert!(matches!(p.body.get("source"), JValue::Str(s) if s == "deployment"));
    assert_eq!(p.body.get("budgetGib").as_num(), Some(69.8));
    // Auto not readable yet: the deployment's figure rides in the row.
    let p = put(r#"{"mode":"auto"}"#, None).unwrap();
    assert_eq!((p.save, p.auto), (Some(16.0), true));
    // An admin number through `put` is not Automatic and answers as before (no new field).
    let p = budget::put(true, Some(br#"{"budgetGib":24}"#), 16.0, Some(61.5)).unwrap();
    assert_eq!((p.status, p.save, p.auto), (200, Some(24.0), false));
    assert!(matches!(p.body.get("mode"), JValue::Undefined));
    assert!(matches!(p.body.get("source"), JValue::Str(s) if s == "admin"));
}

#[test]
fn the_log_line_has_numbers_only() {
    let a = figure(&modelhost()).unwrap();
    let c = choose(Switch::Shadow, None, false, Some(&a), 16.0);
    assert_eq!(
        budget_auto::log_line(Switch::Shadow, Some(&a), &c),
        "[inference-budget] auto=69.8 effective=16 mode=deployment switch=shadow"
    );
    let c = choose(Switch::On, None, false, None, 16.0);
    assert_eq!(
        budget_auto::log_line(Switch::On, None, &c),
        "[inference-budget] auto=none effective=16 mode=deployment switch=on"
    );
}

#[test]
fn the_ram_floor_is_4_unless_set_to_a_number() {
    use model_writes::budget_auto::ram_floor_gib;
    assert_eq!(ram_floor_gib(None), 4.0);
    assert_eq!(ram_floor_gib(Some("")), 4.0);
    assert_eq!(ram_floor_gib(Some("6.5")), 6.5);
    assert_eq!(ram_floor_gib(Some("0")), 0.0);
    assert_eq!(ram_floor_gib(Some("-1")), 4.0);
    assert_eq!(ram_floor_gib(Some("x")), 4.0);
}

#[test]
fn the_gpu_reserve_is_per_card_and_never_below_zero() {
    assert_eq!(gpu_reserve_gib(None), 1.0);
    assert_eq!(gpu_reserve_gib(Some("")), 1.0);
    assert_eq!(gpu_reserve_gib(Some("2.5")), 2.5);
    assert_eq!(gpu_reserve_gib(Some("0")), 0.0);
    assert_eq!(gpu_reserve_gib(Some("-1")), 1.0);
    assert_eq!(gpu_reserve_gib(Some("x")), 1.0);
    // 0: all the VRAM, the figure before noevia#3504.
    let a = auto(&modelhost(), 8.0, 0.0, "local", 0.0).unwrap();
    assert_eq!((a.gib, a.vram_gib), (71.8, 31.8));
    // A reserve larger than a card leaves that card at zero, it never eats the RAM share.
    let a = auto(&modelhost(), 8.0, 100.0, "local", 0.0).unwrap();
    assert_eq!((a.gib, a.vram_gib), (40.0, 0.0));
    // A card whose size could not be read adds nothing (never a guess).
    let mut host = modelhost();
    host.gpus = Some(vec![gpu("card0", 16303.0), gpu("card1", f64::NAN)]);
    assert_eq!(figure(&host).unwrap().vram_gib, 14.9);
}
