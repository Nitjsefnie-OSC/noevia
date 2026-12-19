//! Hand-worked answers for [`super`] (core llamacpp-manager.cjs `overBudget`, budget-watch-pending.cjs
//! `pendingRefusal`). Each expected body is written out from the Node source by hand.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
use super::*;
use std::path::PathBuf;

const REV_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const REV_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const T0: f64 = 1_700_000_000_000.0;
const T0_ISO: &str = "2023-11-14T22:13:20.000Z";

/// A scripted host: what each fact answers, and a log of the reads the decision made.
struct Host {
    profile: Profiled,
    budget: f64,
    dir: Option<PathBuf>,
    mount: bool,
    readable: bool,
    estimate: Result<JValue, EstimateFault>,
    now: f64,
    reads: usize,
    estimates: Vec<Vec<(String, String)>>,
    machine: Option<MachineRam>,
    /// What a re-read before a refusal gives (`None`: the same as the cached reading).
    fresh: Option<MachineRam>,
    /// The re-read before a refusal fails (unknown).
    fresh_fails: bool,
    /// Per-model profiles (the others get `profile`).
    profiles: Vec<(String, Profiled)>,
    /// The models whose preset keeps the KV cache in RAM.
    kv_models: Vec<String>,
    /// Model -> the architecture the engine cannot run (noevia#3575).
    unsupported: Vec<(String, String)>,
    /// The cards' VRAM as the front last read it (`None`: never).
    known_vram: Option<f64>,
    /// How many times each fact was asked for.
    machine_calls: usize,
    fresh_calls: usize,
    resident_calls: usize,
    /// The engine's loaded or loading models (`None`: not known).
    residents: Option<Vec<String>>,
    /// Per-model estimates (the others answer `estimate`).
    estimates_by_model: Vec<(String, Result<JValue, EstimateFault>)>,
    notes: Vec<String>,
}

impl Host {
    fn new() -> Host {
        Host {
            profile: Profiled::Profile(profile(Some(REV_A), &[("ctx-size", "8192")], &[])),
            budget: 16.0,
            dir: None,
            mount: true,
            readable: true,
            estimate: Ok(est(10.5, 8192.0)),
            now: T0,
            reads: 0,
            estimates: Vec::new(),
            machine: None,
            fresh: None,
            fresh_fails: false,
            known_vram: None,
            profiles: Vec::new(),
            kv_models: Vec::new(),
            unsupported: Vec::new(),
            machine_calls: 0,
            fresh_calls: 0,
            resident_calls: 0,
            residents: Some(Vec::new()),
            estimates_by_model: Vec::new(),
            notes: Vec::new(),
        }
    }
}

impl LoadFacts for Host {
    type Read = ();
    fn profile(&mut self, model: &str) -> Profiled {
        match self.profiles.iter().find(|(m, _)| m == model) {
            Some((_, p)) => p.clone(),
            None => self.profile.clone(),
        }
    }
    fn budget_gib(&mut self) -> f64 {
        self.budget
    }
    fn watch_dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }
    fn models_mount(&self) -> bool {
        self.mount
    }
    fn read_model(&mut self, _model: &str) -> Option<()> {
        self.reads += 1;
        self.readable.then_some(())
    }
    fn estimate(
        &mut self,
        _read: &(),
        options: &[(String, String)],
        model: &str,
    ) -> Result<JValue, EstimateFault> {
        self.estimates.push(options.to_vec());
        match self.estimates_by_model.iter().find(|(m, _)| m == model) {
            Some((_, e)) => e.clone(),
            None => self.estimate.clone(),
        }
    }
    fn now_ms(&self) -> f64 {
        self.now
    }
    fn machine_ram(&mut self, total_gib: f64, kv_in_ram: bool) -> Option<MachineRam> {
        // As the front: a model that fits the cards (as last read) with its KV on them needs no read.
        if !needs_machine_read(self.known_vram, total_gib, kv_in_ram) {
            return None;
        }
        self.machine_calls += 1;
        self.machine
    }
    fn machine_ram_fresh(&mut self) -> Option<MachineRam> {
        self.fresh_calls += 1;
        if self.fresh_fails {
            return None;
        }
        self.fresh.or(self.machine)
    }
    fn residents(&mut self) -> Option<Vec<String>> {
        self.resident_calls += 1;
        self.residents.clone()
    }
    fn shadow_note(&mut self, line: &str) {
        self.notes.push(line.to_owned());
    }
    fn kv_in_ram(&mut self, model: &str) -> bool {
        self.kv_models.iter().any(|m| m == model)
    }
    fn unsupported_architecture(&mut self, model: &str) -> Option<String> {
        self.unsupported
            .iter()
            .find(|(m, _)| m == model)
            .map(|(_, a)| a.clone())
    }
}

fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

fn profile(rev: Option<&str>, defaults: &[(&str, &str)], options: &[(&str, &str)]) -> Profile {
    Profile {
        revision: rev.map(str::to_owned),
        defaults: pairs(defaults),
        options: pairs(options),
    }
}

/// An estimate as llamacpp-autoconfig's `estimateFootprint` shapes it.
fn est(total: f64, ctx: f64) -> JValue {
    JValue::obj([
        ("totalGib", JValue::Num(total)),
        ("modelGib", JValue::Num(7.25)),
        ("kvGib", JValue::Num(2.5)),
        ("ctx", JValue::Num(ctx)),
        ("cacheRamGib", JValue::Num(0.5)),
        ("extraGib", JValue::Num(0.25)),
        ("cacheRamUnbounded", JValue::Bool(false)),
    ])
}

fn decide(h: &mut Host) -> Decision {
    over_budget(h, &mut LoadState::default(), "m")
}

fn refused(d: &Decision) -> &JValue {
    match d {
        Decision::Refused(b) => b,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

fn code(d: &Decision) -> &str {
    refused(d).get("code").as_str().unwrap()
}

fn error(d: &Decision) -> &str {
    refused(d).get("error").as_str().unwrap()
}

#[test]
fn the_switch_is_exactly_rust() {
    assert!(selected(Some("rust")));
    for v in [
        None,
        Some(""),
        Some("RUST"),
        Some(" rust"),
        Some("1"),
        Some("on"),
    ] {
        assert!(!selected(v), "{v:?}");
    }
}

/// noevia#3305: one boot line naming who decides, the ignored line for a value that is not `rust`,
/// nothing when unset; one first-decision line, outcome only, never repeated, never with Core deciding.
#[test]
fn the_switch_logs_one_boot_line_and_one_first_decision_line() {
    use super::super::node_lease::LoadDecision;
    let loads = |v: Option<&str>| {
        let v = v.map(str::to_owned);
        Loads::from_lookup(&|k: &str| match k {
            SWITCH => v.clone(),
            "NOEVIA_LEGACY_UPSTREAM" => Some("http://127.0.0.1:9".into()),
            "NOEVIA_PROJECT_STORE_TOKEN" => Some("0123456789abcdef0123456789abcdef".into()),
            _ => None,
        })
        .unwrap()
    };
    assert_eq!(loads(None).boot_note(), None);
    assert_eq!(loads(Some("")).boot_note(), None);
    assert_eq!(loads(Some("rust")).boot_note(), Some(BOOT_LINE));
    for other in ["Rust", "1", "node"] {
        let l = loads(Some(other));
        assert_eq!(l.boot_note(), Some(IGNORED_LINE), "{other}");
        assert_eq!(l.first_decision_line(&LoadDecision::Proceed), None);
    }
    let core = loads(None);
    assert_eq!(core.first_decision_line(&LoadDecision::Proceed), None);
    for (decision, outcome) in [
        (LoadDecision::Proceed, "allowed"),
        (
            LoadDecision::Refused(serde_json::json!({"error": "qa"})),
            "refused",
        ),
        (LoadDecision::Unavailable, "unavailable"),
    ] {
        let l = loads(Some("rust"));
        assert_eq!(
            l.first_decision_line(&decision).as_deref(),
            Some(
                format!("[models] load refusal: first decision made by this server ({outcome})")
                    .as_str()
            )
        );
        assert_eq!(l.first_decision_line(&decision), None);
        assert_eq!(l.first_decision_line(&LoadDecision::Proceed), None);
    }
}

#[test]
fn effective_options_merge_as_object_spread() {
    let p = profile(
        None,
        &[("ctx-size", "4096"), ("batch-size", "512")],
        &[("threads", "4"), ("ctx-size", "8192")],
    );
    assert_eq!(
        p.effective(),
        pairs(&[
            ("ctx-size", "8192"),
            ("batch-size", "512"),
            ("threads", "4")
        ])
    );
}

#[test]
fn a_bad_size_knob_refuses_before_the_budget_is_read() {
    let mut h = Host::new();
    h.profile = Profiled::Profile(profile(
        Some(REV_A),
        &[("ctx-size", "8192")],
        &[("batch-size", "0")],
    ));
    h.budget = f64::NAN;
    let d = decide(&mut h);
    assert_eq!(
        d,
        Decision::Refused(JValue::obj([
            (
                "error",
                JValue::from(
                    "m was not loaded: batch-size must be a positive whole number (got \"0\")."
                ),
            ),
            ("code", JValue::from("invalid_size")),
        ]))
    );
    // The global section's knob counts too (effective = defaults under options).
    h.profile = Profiled::Profile(profile(None, &[("ctx-size", "-1")], &[]));
    assert_eq!(
        error(&decide(&mut h)),
        "m was not loaded: ctx-size must be a whole number (0 for the native context) (got \"-1\")."
    );
    // An options value shadows a bad default.
    h.profile = Profiled::Profile(profile(None, &[("ctx-size", "-1")], &[("ctx-size", "0")]));
    assert_eq!(decide(&mut h), Decision::Proceed);
}

#[test]
fn no_budget_proceeds() {
    for b in [0.0, -1.0, f64::NAN] {
        let mut h = Host::new();
        h.budget = b;
        h.estimate = Ok(est(99.0, 8192.0));
        assert_eq!(decide(&mut h), Decision::Proceed, "{b}");
        assert_eq!(h.reads, 0, "no estimate without a budget");
    }
}

#[test]
fn a_preset_read_that_throws_is_pending_only_with_a_budget() {
    let mut h = Host::new();
    h.profile = Profiled::Thrown;
    assert_eq!(
        decide(&mut h),
        Decision::Refused(JValue::obj([
            ("error", JValue::from("Preset state is unavailable.")),
            ("code", JValue::from("inference_budget_pending")),
        ]))
    );
    h.budget = 0.0;
    assert_eq!(decide(&mut h), Decision::Proceed);
}

#[test]
fn no_presets_or_no_mount_means_no_estimate() {
    let mut h = Host::new();
    h.profile = Profiled::NoPresets;
    h.estimate = Ok(est(99.0, 8192.0));
    assert_eq!(decide(&mut h), Decision::Proceed);
    let mut h = Host::new();
    h.mount = false;
    h.estimate = Ok(est(99.0, 8192.0));
    assert_eq!(decide(&mut h), Decision::Proceed);
    assert_eq!(h.reads, 0);
}

#[test]
fn an_estimate_within_the_budget_proceeds() {
    let mut h = Host::new();
    h.estimate = Ok(est(16.0, 8192.0));
    assert_eq!(
        decide(&mut h),
        Decision::Proceed,
        "equal to the budget fits"
    );
    assert_eq!(h.estimates, vec![pairs(&[("ctx-size", "8192")])]);
}

#[test]
fn an_estimate_over_the_budget_refuses_with_node_text() {
    let mut h = Host::new();
    h.budget = 12.5;
    h.estimate = Ok(est(18.75, 131_072.0));
    let d = decide(&mut h);
    assert_eq!(code(&d), "inference_budget");
    assert_eq!(
        error(&d),
        "m needs about 18.75 GiB to load (weights 7.25, context 2.5 at 131,072 tokens, prompt cache 0.5, runtime 0.25), above the 12.5 GiB inference memory budget. Lower its context or prompt cache, use a smaller quantization, or raise the budget in Settings → Models & routing."
    );
    assert_eq!(refused(&d).get("budgetGib"), &JValue::Num(12.5));
    assert_eq!(refused(&d).get("estimate"), &est(18.75, 131_072.0));
    // Key order of the body: error, code, budgetGib, estimate.
    let JValue::Obj(items) = refused(&d) else {
        panic!()
    };
    let keys: Vec<&str> = items.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(keys, ["error", "code", "budgetGib", "estimate"]);
}

#[test]
fn an_unbounded_prompt_cache_refuses_whatever_the_total() {
    let mut h = Host::new();
    let mut e = est(1.0, 8192.0);
    if let JValue::Obj(items) = &mut e {
        wtf16::set(items, "cacheRamUnbounded", JValue::Bool(true));
    }
    h.estimate = Ok(e);
    let d = decide(&mut h);
    assert_eq!(code(&d), "inference_budget");
    assert_eq!(
        error(&d),
        "m has an unbounded prompt cache (cache-ram = -1), so it cannot be loaded within the 16 GiB inference memory budget. Set its prompt cache in Settings → Models & routing."
    );
}

#[test]
fn a_total_that_is_not_finite_refuses_and_names_the_context() {
    for (total, ctx, shown) in [
        (JValue::Num(f64::INFINITY), JValue::Null, "unbounded"),
        (JValue::Null, JValue::Num(0.0), "0"),
        (JValue::from("12"), JValue::Num(1e21), "1e+21"),
        (JValue::Num(f64::NAN), JValue::Undefined, "undefined"),
    ] {
        let mut h = Host::new();
        h.estimate = Ok(JValue::obj([("totalGib", total), ("ctx", ctx)]));
        let d = decide(&mut h);
        assert_eq!(code(&d), "inference_budget");
        assert_eq!(
            error(&d),
            format!("m was not loaded: its memory need cannot be estimated as a finite figure (context {shown} tokens), so it cannot be checked against the 16 GiB inference memory budget. Set a whole-number context in Settings → Models & routing.")
        );
    }
}

#[test]
fn a_missing_context_on_an_over_budget_estimate_throws_as_to_locale_string_does() {
    let mut h = Host::new();
    h.estimate = Ok(JValue::obj([
        ("totalGib", JValue::Num(20.0)),
        ("ctx", JValue::Null),
    ]));
    assert_eq!(decide(&mut h), Decision::Thrown);
    // Other parts missing are interpolated as `undefined`, as a template literal does.
    h.estimate = Ok(JValue::obj([
        ("totalGib", JValue::Num(20.0)),
        ("ctx", JValue::Num(4096.0)),
    ]));
    assert_eq!(
        error(&decide(&mut h)),
        "m needs about 20 GiB to load (weights undefined, context undefined at 4,096 tokens, prompt cache undefined, runtime undefined), above the 16 GiB inference memory budget. Lower its context or prompt cache, use a smaller quantization, or raise the budget in Settings → Models & routing."
    );
}

#[test]
fn a_falsy_estimate_proceeds() {
    for e in [
        JValue::Null,
        JValue::Bool(false),
        JValue::Num(0.0),
        JValue::from(""),
    ] {
        let mut h = Host::new();
        h.estimate = Ok(e.clone());
        assert_eq!(decide(&mut h), Decision::Proceed, "{e:?}");
    }
}

#[test]
fn an_impl_fault_refuses_and_other_faults_proceed() {
    let mut h = Host::new();
    h.estimate = Err(EstimateFault::Impl(
        "the sizing evaluator is unavailable".into(),
    ));
    assert_eq!(
        decide(&mut h),
        Decision::Refused(JValue::obj([
            (
                "error",
                JValue::from("m was not loaded: the sizing evaluator is unavailable"),
            ),
            ("code", JValue::from("autoconfig_impl")),
            ("budgetGib", JValue::Num(16.0)),
        ]))
    );
    h.estimate = Err(EstimateFault::Other);
    assert_eq!(decide(&mut h), Decision::Proceed);
}

#[test]
fn footprints_are_cached_per_revision_for_sixty_seconds() {
    let mut h = Host::new();
    let mut state = LoadState::default();
    h.estimate = Ok(est(20.0, 8192.0));
    assert_eq!(
        code(&over_budget(&mut h, &mut state, "m")),
        "inference_budget"
    );
    // A cached estimate is used even though the estimator would now say it fits.
    h.estimate = Ok(est(1.0, 8192.0));
    h.now = T0 + 59_999.0;
    assert_eq!(
        code(&over_budget(&mut h, &mut state, "m")),
        "inference_budget"
    );
    assert_eq!((h.reads, h.estimates.len()), (1, 1));
    // Sixty seconds later it is read again.
    h.now = T0 + 60_000.0;
    assert_eq!(over_budget(&mut h, &mut state, "m"), Decision::Proceed);
    assert_eq!((h.reads, h.estimates.len()), (2, 2));
    // A new revision is read again at once.
    h.estimate = Ok(est(20.0, 8192.0));
    h.profile = Profiled::Profile(profile(Some(REV_B), &[], &[]));
    assert_eq!(
        code(&over_budget(&mut h, &mut state, "m")),
        "inference_budget"
    );
    assert_eq!(h.reads, 3);
    assert_eq!(state.footprints.len(), 1);
}

#[test]
fn an_unreadable_model_is_cached_as_no_estimate_and_a_throw_is_not_cached() {
    let mut h = Host::new();
    let mut state = LoadState::default();
    h.readable = false;
    assert_eq!(over_budget(&mut h, &mut state, "m"), Decision::Proceed);
    h.readable = true;
    h.estimate = Ok(est(99.0, 8192.0));
    assert_eq!(
        over_budget(&mut h, &mut state, "m"),
        Decision::Proceed,
        "cached null"
    );
    assert_eq!(h.reads, 1);
    let mut state = LoadState::default();
    h.estimate = Err(EstimateFault::Other);
    assert_eq!(over_budget(&mut h, &mut state, "m"), Decision::Proceed);
    assert!(state.footprints.is_empty(), "a throw is never cached");
    h.estimate = Ok(est(99.0, 8192.0));
    assert_eq!(
        code(&over_budget(&mut h, &mut state, "m")),
        "inference_budget"
    );
}

#[test]
fn the_footprint_cache_keeps_sixty_four_models_oldest_out() {
    let mut h = Host::new();
    let mut state = LoadState::default();
    for i in 0..65 {
        over_budget(&mut h, &mut state, &format!("m{i}"));
    }
    assert_eq!(state.footprints.len(), 64);
    let reads = h.reads;
    over_budget(&mut h, &mut state, "m1");
    assert_eq!(h.reads, reads, "m1 is still cached");
    over_budget(&mut h, &mut state, "m0");
    assert_eq!(h.reads, reads + 1, "m0 was the oldest and went");
}

#[test]
fn the_quarantine_holds_until_revision_or_budget_change() {
    let mut h = Host::new();
    let mut state = LoadState::default();
    state
        .quarantine
        .quarantine("m", Some(REV_A.into()), 16.0, T0);
    let d = over_budget(&mut h, &mut state, "m");
    assert_eq!(
        d,
        Decision::Refused(JValue::obj([
            ("error", JValue::from("m was unloaded by the memory safety net because measured inference memory ran more than the allowed margin over the 16 GiB budget. It stays unloaded until its settings or the budget change: lower its context or prompt cache, or raise the budget, in Settings → Models & routing.")),
            ("code", JValue::from("inference_budget_unloaded")),
            ("budgetGib", JValue::Num(16.0)),
            ("unloadedAt", JValue::from(T0_ISO)),
        ]))
    );
    assert_eq!(h.reads, 0, "no estimate while quarantined");
    // Another budget releases it, and forgets the entry.
    h.budget = 20.0;
    assert_eq!(over_budget(&mut h, &mut state, "m"), Decision::Proceed);
    assert!(state.quarantine.is_empty());
    // Another revision releases it too.
    state
        .quarantine
        .quarantine("m", Some(REV_B.into()), 20.0, T0);
    assert_eq!(over_budget(&mut h, &mut state, "m"), Decision::Proceed);
    assert!(state.quarantine.is_empty());
    // No presets: held under revision null.
    h.profile = Profiled::NoPresets;
    state.quarantine.quarantine("m", None, 20.0, T0);
    assert_eq!(
        code(&over_budget(&mut h, &mut state, "m")),
        "inference_budget_unloaded"
    );
    // A NaN budget entry is never equal (stale at once).
    let mut q = Quarantine::default();
    q.quarantine("m", None, f64::NAN, T0);
    assert_eq!(q.refusal("m", None, 16.0), None);
    assert!(q.is_empty());
}

#[test]
fn the_quarantine_keeps_map_order_and_sixty_four_entries() {
    let mut q = Quarantine::default();
    for i in 0..64 {
        q.quarantine(&format!("m{i}"), None, 16.0, T0);
    }
    // Setting a key that is there keeps its place (JS Map): m0 stays the oldest.
    q.quarantine("m0", None, 16.0, T0 + 1.0);
    q.quarantine("m64", None, 16.0, T0);
    assert_eq!(q.len(), 64);
    assert!(q.refusal("m0", None, 16.0).is_none(), "m0 went first");
    assert!(q.refusal("m1", None, 16.0).is_some());
}

// ---- pendingRefusal over real files ----

fn fence_dir() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

fn write(dir: &Path, name: &str, text: &str) {
    std::fs::write(dir.join(name), text).unwrap();
}

fn h(model: &str) -> String {
    super::super::ini::sha(model)
}

fn unloaded(budget: f64, at: &str) -> Option<JValue> {
    Some(JValue::obj([
        (
            "error",
            JValue::from(
                "This model stays unloaded until its settings or inference budget change.",
            ),
        ),
        ("code", JValue::from("inference_budget_unloaded")),
        ("budgetGib", JValue::Num(budget)),
        ("unloadedAt", JValue::from(at)),
    ]))
}

fn pending() -> Option<JValue> {
    Some(JValue::obj([
        (
            "error",
            JValue::from("The memory safety net admission state is unavailable."),
        ),
        ("code", JValue::from("inference_budget_pending")),
    ]))
}

fn payload(model: &str, rev: &str, budget: &str, at: &str) -> String {
    format!(
        r#"{{"model":{},"revision":{rev},"budgetGib":{budget},"at":{at},"recorded":true}}"#,
        text(model)
    )
}

fn text(s: &str) -> String {
    wtf16::stringify(&JValue::from(s)).unwrap()
}

#[test]
fn no_directory_no_fence() {
    assert_eq!(pending_refusal(None, "m", None, 16.0), None);
    let d = fence_dir();
    assert_eq!(
        pending_refusal(Some(&d.path().join("absent")), "m", None, 16.0),
        None
    );
    assert_eq!(pending_refusal(Some(d.path()), "m", None, 16.0), None);
}

#[test]
fn a_matching_fence_refuses_and_a_stale_one_releases() {
    let d = fence_dir();
    let rev = format!("\"{REV_A}\"");
    write(
        d.path(),
        &format!("{}.json", h("m")),
        &payload("m", &rev, "16", &T0.to_string()),
    );
    assert_eq!(
        pending_refusal(Some(d.path()), "m", Some(REV_A), 16.0),
        unloaded(16.0, T0_ISO)
    );
    assert_eq!(
        pending_refusal(Some(d.path()), "m", Some(REV_B), 16.0),
        None,
        "revision changed"
    );
    assert_eq!(
        pending_refusal(Some(d.path()), "m", None, 16.0),
        None,
        "revision gone"
    );
    assert_eq!(
        pending_refusal(Some(d.path()), "m", Some(REV_A), 24.0),
        None,
        "budget changed"
    );
    // Another model's fence is not this model's.
    assert_eq!(
        pending_refusal(Some(d.path()), "n", Some(REV_A), 16.0),
        None
    );
}

#[test]
fn a_null_revision_fence_matches_a_null_live_revision() {
    let d = fence_dir();
    write(
        d.path(),
        &format!("{}.json", h("m")),
        &payload("m", "null", "16", "0"),
    );
    assert_eq!(
        pending_refusal(Some(d.path()), "m", None, 16.0),
        unloaded(16.0, "1970-01-01T00:00:00.000Z")
    );
    assert_eq!(
        pending_refusal(Some(d.path()), "m", Some(REV_A), 16.0),
        None
    );
}

#[test]
fn revision_known_false_skips_the_revision_comparison() {
    let d = fence_dir();
    let body = format!(
        r#"{{"model":"m","revision":null,"revisionKnown":false,"budgetGib":16,"at":{T0}}}"#
    );
    write(d.path(), &format!("{}.json", h("m")), &body);
    assert_eq!(
        pending_refusal(Some(d.path()), "m", Some(REV_B), 16.0),
        unloaded(16.0, T0_ISO)
    );
}

#[test]
fn a_damaged_fence_is_pending_unless_its_context_is_stale() {
    let d = fence_dir();
    let name = format!("{}.json", h("m"));
    for bad in [
        "{",
        "null",
        "5",
        "[]",
        r#"{"model":"other","revision":null,"budgetGib":16,"at":0}"#,
        r#"{"model":"m","budgetGib":16,"at":0}"#,
        r#"{"model":"m","revision":"ABC","budgetGib":16,"at":0}"#,
        r#"{"model":"m","revision":null,"budgetGib":0,"at":0}"#,
        r#"{"model":"m","revision":null,"budgetGib":"16","at":0}"#,
        r#"{"model":"m","revision":null,"budgetGib":16}"#,
        r#"{"model":"m","revision":null,"budgetGib":16,"at":8.64e15001}"#,
        r#"{"model":"m","revision":null,"budgetGib":16,"at":8640000000000001}"#,
        "\u{feff}{\"model\":\"m\",\"revision\":null,\"budgetGib\":16,\"at\":0}",
    ] {
        write(d.path(), &name, bad);
        assert_eq!(
            pending_refusal(Some(d.path()), "m", None, 16.0),
            pending(),
            "{bad}"
        );
    }
    // A stale context beside a damaged payload releases admission.
    write(
        d.path(),
        &format!("{}.context", h("m")),
        r#"{"revision":null,"revisionKnown":true,"budgetGib":8}"#,
    );
    assert_eq!(pending_refusal(Some(d.path()), "m", None, 16.0), None);
    // A context that still matches keeps the fence pending.
    write(
        d.path(),
        &format!("{}.context", h("m")),
        r#"{"revision":null,"revisionKnown":true,"budgetGib":16}"#,
    );
    assert_eq!(pending_refusal(Some(d.path()), "m", None, 16.0), pending());
}

#[test]
fn a_stale_payload_releases_even_when_its_date_is_bad() {
    // stale(q) is checked before `new Date(q.at)`.
    let d = fence_dir();
    write(
        d.path(),
        &format!("{}.json", h("m")),
        r#"{"model":"m","revision":null,"budgetGib":8}"#,
    );
    assert_eq!(pending_refusal(Some(d.path()), "m", None, 16.0), None);
}

#[test]
fn a_missing_payload_is_fenced_by_its_context_or_a_damaged_archive() {
    let d = fence_dir();
    let hash = h("m");
    // Nothing of this hash: no fence.
    write(d.path(), "unrelated.json", "{}");
    assert_eq!(pending_refusal(Some(d.path()), "m", None, 16.0), None);
    // A context-only pre-write after a crash fences its hash.
    write(
        d.path(),
        &format!("{hash}.context"),
        r#"{"revision":null,"revisionKnown":true,"budgetGib":16}"#,
    );
    assert_eq!(pending_refusal(Some(d.path()), "m", None, 16.0), pending());
    // ... unless it is stale.
    assert_eq!(pending_refusal(Some(d.path()), "m", None, 32.0), None);
    // A damaged context file (invalid) still fences by its name.
    write(d.path(), &format!("{hash}.context"), "not json");
    assert_eq!(pending_refusal(Some(d.path()), "m", None, 32.0), pending());
    std::fs::remove_file(d.path().join(format!("{hash}.context"))).unwrap();
    // A renamed damaged payload fences its hash too.
    write(d.path(), &format!("{hash}.json.damaged-1700000000000"), "x");
    assert_eq!(pending_refusal(Some(d.path()), "m", None, 16.0), pending());
}

#[test]
fn context_shape_checks() {
    for (ctx, valid) in [
        (
            r#"{"revision":null,"revisionKnown":true,"budgetGib":null}"#,
            true,
        ),
        (
            r#"{"revision":null,"revisionKnown":"yes","budgetGib":1}"#,
            false,
        ),
        (r#"{"revisionKnown":true,"budgetGib":1}"#, false),
        (r#"{"revision":null,"revisionKnown":true}"#, false),
        (
            r#"{"revision":null,"revisionKnown":true,"budgetGib":"1"}"#,
            false,
        ),
        ("0", false),
        ("[]", false),
    ] {
        assert_eq!(valid_context(&wtf16::parse(ctx).unwrap()), valid, "{ctx}");
    }
}

#[test]
fn a_payload_that_is_a_directory_is_pending() {
    // readFileSync of a directory throws EISDIR, which is not ENOENT.
    let d = fence_dir();
    std::fs::create_dir(d.path().join(format!("{}.json", h("m")))).unwrap();
    assert_eq!(pending_refusal(Some(d.path()), "m", None, 16.0), pending());
}

#[test]
fn a_fence_dated_with_a_string_is_read_as_damaged() {
    // Named difference: Node parses the string with its date parser; the port does not guess.
    let d = fence_dir();
    write(
        d.path(),
        &format!("{}.json", h("m")),
        r#"{"model":"m","revision":null,"budgetGib":16,"at":"2023-11-14T22:13:20.000Z"}"#,
    );
    assert_eq!(pending_refusal(Some(d.path()), "m", None, 16.0), pending());
    // Review F2: a stale context beside it must not release it (Node: unloaded).
    write(
        d.path(),
        &format!("{}.context", h("m")),
        r#"{"revision":null,"revisionKnown":true,"budgetGib":8}"#,
    );
    assert_eq!(pending_refusal(Some(d.path()), "m", None, 16.0), pending());
    // An array or object date is the same named difference.
    for at in ["[5]", "{}"] {
        write(
            d.path(),
            &format!("{}.json", h("m")),
            &format!(r#"{{"model":"m","revision":null,"budgetGib":16,"at":{at}}}"#),
        );
        assert_eq!(
            pending_refusal(Some(d.path()), "m", None, 16.0),
            pending(),
            "{at}"
        );
    }
    // A stale payload is released before its date is read, as in Node.
    write(
        d.path(),
        &format!("{}.json", h("m")),
        r#"{"model":"m","revision":null,"budgetGib":8,"at":"x"}"#,
    );
    assert_eq!(pending_refusal(Some(d.path()), "m", None, 16.0), None);
}

#[test]
fn a_missing_date_with_a_stale_context_is_released_as_in_node() {
    // `new Date(undefined)` throws: Node's catch then releases on a stale context.
    let d = fence_dir();
    write(
        d.path(),
        &format!("{}.json", h("m")),
        r#"{"model":"m","revision":null,"budgetGib":16}"#,
    );
    write(
        d.path(),
        &format!("{}.context", h("m")),
        r#"{"revision":null,"revisionKnown":true,"budgetGib":8}"#,
    );
    assert_eq!(pending_refusal(Some(d.path()), "m", None, 16.0), None);
}

#[test]
fn the_fence_comes_before_the_quarantine_and_the_estimate() {
    let d = fence_dir();
    write(
        d.path(),
        &format!("{}.json", h("m")),
        &payload("m", &format!("\"{REV_A}\""), "16", "1"),
    );
    let mut host = Host::new();
    host.dir = Some(d.path().to_path_buf());
    host.estimate = Ok(est(99.0, 8192.0));
    let mut state = LoadState::default();
    state
        .quarantine
        .quarantine("m", Some(REV_A.into()), 16.0, T0);
    assert_eq!(
        over_budget(&mut host, &mut state, "m"),
        Decision::Refused(unloaded(16.0, "1970-01-01T00:00:00.001Z").unwrap())
    );
    assert_eq!(host.reads, 0);
}

#[test]
fn dates_as_to_iso_string_writes_them() {
    for (ms, iso) in [
        (0.0, Some("1970-01-01T00:00:00.000Z")),
        (T0, Some(T0_ISO)),
        (-1.0, Some("1969-12-31T23:59:59.999Z")),
        (1.9, Some("1970-01-01T00:00:00.001Z")),
        (-1.9, Some("1969-12-31T23:59:59.999Z")),
        (951_782_400_000.0, Some("2000-02-29T00:00:00.000Z")),
        (253_402_300_799_999.0, Some("9999-12-31T23:59:59.999Z")),
        (253_402_300_800_000.0, Some("+010000-01-01T00:00:00.000Z")),
        (-62_167_219_200_000.0, Some("0000-01-01T00:00:00.000Z")),
        (-62_198_755_200_000.0, Some("-000001-01-01T00:00:00.000Z")),
        (8.64e15, Some("+275760-09-13T00:00:00.000Z")),
        (-8.64e15, Some("-271821-04-20T00:00:00.000Z")),
        (8.64e15 + 1.0, None),
        (f64::NAN, None),
        (f64::INFINITY, None),
    ] {
        assert_eq!(iso_of_ms(ms).as_deref(), iso, "{ms}");
    }
    assert_eq!(
        date_of(&JValue::Null).as_deref(),
        Some("1970-01-01T00:00:00.000Z")
    );
    assert_eq!(
        date_of(&JValue::Bool(true)).as_deref(),
        Some("1970-01-01T00:00:00.001Z")
    );
    assert_eq!(date_of(&JValue::Undefined), None);
}

// ---- The front's host over a real preset file ----

fn sizing(env: &[(&str, &str)]) -> std::sync::Arc<crate::model_sizing::Sizing> {
    let mut all: std::collections::HashMap<String, String> = [
        ("MODEL_MANAGER_KIND", "llamacpp"),
        ("MODEL_MANAGER_BASE_URL", "http://127.0.0.1:9/v1"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .collect();
    for (k, v) in env {
        all.insert((*k).to_owned(), (*v).to_owned());
    }
    let get = |k: &str| all.get(k).cloned();
    let engine = std::sync::Arc::new(server_stats::Engine::from_lookup(&get).unwrap());
    std::sync::Arc::new(crate::model_sizing::Sizing::from_lookup(
        engine.kind(),
        std::sync::Arc::clone(&engine),
        &get,
    ))
}

const INI: &str =
    "[*]\nctx-size = 4096\nbatch-size = 512\n\n[m]\nctx-size = 8192\n\n[bad]\nubatch-size = 0\n";

#[test]
fn the_front_host_reads_its_own_preset_file_once() {
    let d = fence_dir();
    let ini = d.path().join("models.ini");
    std::fs::write(&ini, INI).unwrap();
    let asked = std::cell::Cell::new(0);
    let listing = || {
        asked.set(asked.get() + 1);
        Read2::Rejected
    };
    let mut facts = FrontFacts::new(
        sizing(&[("LLAMACPP_PRESET_PATH", ini.to_str().unwrap())]),
        16.0,
        None,
        listing,
        T0,
    );
    let Profiled::Profile(p) = facts.profile("m") else {
        panic!()
    };
    assert_eq!(
        p.revision.as_deref(),
        Some(super::super::ini::sha(INI).as_str())
    );
    assert_eq!(
        p.effective(),
        pairs(&[("ctx-size", "8192"), ("batch-size", "512")])
    );
    // A model without a section has the global section only (Node: options {}).
    let Profiled::Profile(q) = facts.profile("unlisted") else {
        panic!()
    };
    assert!(q.options.is_empty());
    // The file is read once per decision: a later edit is not seen by this host.
    std::fs::write(&ini, "[*]\n").unwrap();
    assert_eq!(facts.profile("m"), Profiled::Profile(p));
    // No models mount: no estimate, so the listing is never asked for.
    let mut state = LoadState::default();
    assert_eq!(over_budget(&mut facts, &mut state, "m"), Decision::Proceed);
    assert_eq!(
        error(&over_budget(&mut facts, &mut state, "bad")),
        "bad was not loaded: ubatch-size must be a positive whole number (got \"0\")."
    );
    drop(facts);
    assert_eq!(asked.get(), 0);
}

#[test]
fn the_front_host_without_presets_or_with_an_unreadable_file() {
    let mut facts = FrontFacts::new(sizing(&[]), 16.0, None, || Read2::Rejected, T0);
    assert_eq!(facts.profile("m"), Profiled::NoPresets);
    assert_eq!(
        over_budget(&mut facts, &mut LoadState::default(), "m"),
        Decision::Proceed
    );
    // A preset path that is a directory: Node's read() throws, so the decision is pending.
    let d = fence_dir();
    let mut facts = FrontFacts::new(
        sizing(&[("LLAMACPP_PRESET_PATH", d.path().to_str().unwrap())]),
        16.0,
        None,
        || Read2::Rejected,
        T0,
    );
    assert_eq!(facts.profile("m"), Profiled::Thrown);
    assert_eq!(
        code(&over_budget(&mut facts, &mut LoadState::default(), "m")),
        "inference_budget_pending"
    );
}

#[test]
fn the_front_host_reads_the_watchdogs_fences() {
    let d = fence_dir();
    let ini = d.path().join("models.ini");
    std::fs::write(&ini, INI).unwrap();
    let fences = d.path().join("budget-watch-0123456789abcdef");
    std::fs::create_dir(&fences).unwrap();
    let rev = super::super::ini::sha(INI);
    write(
        &fences,
        &format!("{}.json", h("m")),
        &payload("m", &text(&rev), "16", &T0.to_string()),
    );
    let mut facts = FrontFacts::new(
        sizing(&[("LLAMACPP_PRESET_PATH", ini.to_str().unwrap())]),
        16.0,
        Some(fences),
        || Read2::Rejected,
        T0,
    );
    assert_eq!(
        over_budget(&mut facts, &mut LoadState::default(), "m"),
        Decision::Refused(unloaded(16.0, T0_ISO).unwrap())
    );
}

/// A host that checks, while the decision reads the model and estimates it, that the shared state
/// is free (noevia#2912: the lock is never held across the listing).
struct Probing<'a> {
    inner: Host,
    shared: &'a std::sync::Mutex<LoadState>,
    free_during_read: Vec<bool>,
}

impl LoadFacts for Probing<'_> {
    type Read = ();
    fn profile(&mut self, model: &str) -> Profiled {
        self.inner.profile(model)
    }
    fn budget_gib(&mut self) -> f64 {
        self.inner.budget_gib()
    }
    fn watch_dir(&self) -> Option<&Path> {
        self.inner.watch_dir()
    }
    fn models_mount(&self) -> bool {
        self.inner.models_mount()
    }
    fn read_model(&mut self, model: &str) -> Option<()> {
        self.free_during_read.push(self.shared.try_lock().is_ok());
        self.inner.read_model(model)
    }
    fn estimate(
        &mut self,
        read: &(),
        options: &[(String, String)],
        model: &str,
    ) -> Result<JValue, EstimateFault> {
        self.free_during_read.push(self.shared.try_lock().is_ok());
        self.inner.estimate(read, options, model)
    }
    fn now_ms(&self) -> f64 {
        self.inner.now_ms()
    }
}

#[test]
fn the_shared_state_is_not_locked_across_the_listing_or_the_estimate() {
    let shared = std::sync::Mutex::new(LoadState::default());
    let mut h = Probing {
        inner: Host::new(),
        shared: &shared,
        free_during_read: Vec::new(),
    };
    h.inner.estimate = Ok(est(99.0, 8192.0));
    assert_eq!(
        code(&over_budget(&mut h, &mut &shared, "m")),
        "inference_budget"
    );
    assert_eq!(h.free_during_read, [true, true]);
    // The estimate was stored once the lock was taken again: the next decision is a cache hit.
    assert_eq!(shared.lock().unwrap().footprints.len(), 1);
    assert_eq!(
        code(&over_budget(&mut h, &mut &shared, "m")),
        "inference_budget"
    );
    assert_eq!(h.inner.reads, 1);
    // A quarantine set through the mutex is seen by the next decision.
    shared
        .lock()
        .unwrap()
        .quarantine
        .quarantine("m", Some(REV_A.into()), 16.0, T0);
    assert_eq!(
        code(&over_budget(&mut h, &mut &shared, "m")),
        "inference_budget_unloaded"
    );
}

// ---- Council p32-1: the wiring (Loads, Maint::load_decision, the quarantine acknowledgement) ----

#[test]
fn an_acknowledgement_keeps_an_entry_for_the_same_obligation_and_replaces_any_other() {
    let mut q = Quarantine::default();
    q.acknowledge("m", Some(REV_A.into()), 16.0, T0);
    // Same revision and budget: `previous` is kept, with its time.
    q.acknowledge("m", Some(REV_A.into()), 16.0, T0 + 5_000.0);
    let body = |q: &mut Quarantine, rev: &str, b: f64| match q.refusal("m", Some(rev), b) {
        Some(Decision::Refused(body)) => body,
        other => panic!("expected a refusal, got {other:?}"),
    };
    assert_eq!(
        body(&mut q, REV_A, 16.0).get("unloadedAt").as_str(),
        Some(T0_ISO)
    );
    // Another budget (Core kept it under the new one): a fresh quarantine, now.
    q.acknowledge("m", Some(REV_A.into()), 20.0, T0 + 5_000.0);
    assert_eq!(q.len(), 1);
    assert_eq!(
        body(&mut q, REV_A, 20.0).get("unloadedAt").as_str(),
        Some("2023-11-14T22:13:25.000Z")
    );
    // Another revision too.
    q.acknowledge("m", Some(REV_B.into()), 20.0, T0 + 9_000.0);
    assert_eq!(
        body(&mut q, REV_B, 20.0).get("unloadedAt").as_str(),
        Some("2023-11-14T22:13:29.000Z")
    );
    // NaN is never the same budget: always re-quarantined (and never refuses, as in Node).
    q.acknowledge("n", None, f64::NAN, T0);
    q.acknowledge("n", None, f64::NAN, T0 + 1.0);
    assert_eq!(q.len(), 2);
    assert_eq!(q.refusal("n", None, f64::NAN), None);
    // The 64 cap holds for acknowledgements as for quarantine().
    for i in 0..70 {
        q.acknowledge(&format!("x{i}"), None, 16.0, T0);
    }
    assert_eq!(q.len(), 64);
}

fn lookup<'a>(env: &'a [(&'a str, String)]) -> impl Fn(&str) -> Option<String> + 'a {
    move |k: &str| env.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone())
}

#[test]
fn unset_the_loads_are_cores_and_nothing_is_recorded() {
    for value in [
        None,
        Some(""),
        Some("1"),
        Some("Rust"),
        Some("node"),
        Some(" rust"),
    ] {
        let env: Vec<(&str, String)> = value.map(|v| (SWITCH, v.to_owned())).into_iter().collect();
        let loads = Loads::from_lookup(&lookup(&env)).unwrap();
        assert!(!loads.rust(), "{value:?}");
        assert!(loads.budget.is_none(), "no bridge unless switched on");
        loads.acknowledged("m", Some(REV_A.into()), 16.0);
        assert!(
            loads.state().lock().unwrap().quarantine.is_empty(),
            "{value:?}"
        );
    }
    let env = [(SWITCH, "rust".to_owned())];
    let loads = Loads::from_lookup(&lookup(&env)).unwrap();
    assert!(loads.rust());
    loads.acknowledged("m", Some(REV_A.into()), 16.0);
    assert_eq!(loads.state().lock().unwrap().quarantine.len(), 1);
}

/// A synthetic Core on loopback: the budget fact and the load-refusal route, counting each.
struct FakeCore {
    base: String,
    budget_asks: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    decision_asks: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

async fn fake_core(budget: &'static str) -> FakeCore {
    use std::sync::atomic::Ordering;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let budget_asks = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let decision_asks = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (b, d) = (budget_asks.clone(), decision_asks.clone());
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                return;
            };
            let (b, d) = (b.clone(), d.clone());
            tokio::spawn(async move {
                // Read the whole request (headers, then content-length bytes) before answering, so the
                // close never resets a request still being sent.
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    let n = s.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&buf).to_string();
                    if let Some(end) = text.find("\r\n\r\n") {
                        let len = text[..end]
                            .lines()
                            .find_map(|l| {
                                let l = l.to_ascii_lowercase();
                                l.strip_prefix("content-length:")
                                    .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                            })
                            .unwrap_or(0);
                        if buf.len() >= end + 4 + len {
                            break;
                        }
                    }
                }
                let head = String::from_utf8_lossy(&buf).to_string();
                let first = head.lines().next().unwrap_or("").to_owned();
                let authorised = head
                    .to_ascii_lowercase()
                    .contains("x-noevia-store-token: qa-token");
                let (status, body) = if !authorised {
                    (403, "{}".to_owned())
                } else if first.contains(super::super::budget_watch::FACTS_PATH) {
                    b.fetch_add(1, Ordering::SeqCst);
                    (200, format!("{{\"budget\":{{\"budgetGib\":{budget}}}}}"))
                } else if first.contains("/internal/model-maintenance/load-refusal") {
                    d.fetch_add(1, Ordering::SeqCst);
                    (200, "{\"refusal\":null}".to_owned())
                } else {
                    (404, "{}".to_owned())
                };
                let reply = format!(
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(reply.as_bytes()).await;
            });
        }
    });
    FakeCore {
        base,
        budget_asks,
        decision_asks,
    }
}

/// A Maint as `from_lookup` builds it: llama.cpp, no preset path, Core at `upstream`.
fn wired_maint(switch: Option<&str>, upstream: Option<&str>, data: &Path) -> super::super::Maint {
    wired_maint_env(switch, upstream, data, &[])
}

/// [`wired_maint`] with more environment (the preset and models paths, the unsupported list...).
fn wired_maint_env(
    switch: Option<&str>,
    upstream: Option<&str>,
    data: &Path,
    more: &[(&'static str, String)],
) -> super::super::Maint {
    let mut env: Vec<(&str, String)> = vec![
        ("MODEL_MANAGER_KIND", "llamacpp".into()),
        ("MODEL_MANAGER_BASE_URL", "http://127.0.0.1:9/v1".into()),
        ("NOEVIA_PROJECT_STORE_TOKEN", "qa-token".into()),
        ("UI_DATA_DIR", data.to_string_lossy().into_owned()),
    ];
    if let Some(s) = switch {
        env.push((SWITCH, s.into()));
    }
    if let Some(u) = upstream {
        env.push(("NOEVIA_LEGACY_UPSTREAM", u.into()));
    }
    env.extend(more.iter().cloned());
    let get = lookup(&env);
    let engine = std::sync::Arc::new(server_stats::Engine::from_lookup(&get).unwrap());
    let sizing = std::sync::Arc::new(crate::model_sizing::Sizing::from_lookup(
        engine.kind(),
        std::sync::Arc::clone(&engine),
        &get,
    ));
    super::super::Maint::from_lookup(engine.kind(), &engine, sizing, &get).unwrap()
}

#[tokio::test]
async fn unset_every_load_is_still_decided_by_core() {
    use std::sync::atomic::Ordering;
    let core = fake_core("16").await;
    let d = fence_dir();
    let maint = wired_maint(None, Some(&core.base), d.path());
    assert!(!maint.loads.rust());
    let decided = maint.load_decision("m", Some("qa-hold")).await;
    assert!(
        matches!(decided, super::super::node_lease::LoadDecision::Proceed),
        "{decided:?}"
    );
    assert_eq!(
        core.decision_asks.load(Ordering::SeqCst),
        1,
        "Core's route decided"
    );
    assert_eq!(
        core.budget_asks.load(Ordering::SeqCst),
        0,
        "no budget read here"
    );
}

#[tokio::test]
async fn switched_on_the_front_decides_with_cores_budget_and_its_own_quarantine() {
    use super::super::node_lease::LoadDecision;
    use std::sync::atomic::Ordering;
    let core = fake_core("16").await;
    let d = fence_dir();
    let maint = wired_maint(Some("rust"), Some(&core.base), d.path());
    assert!(maint.loads.rust());
    // No presets, nothing held: the load may go (no estimate without presets).
    let decided = maint.load_decision("m", None).await;
    assert!(matches!(decided, LoadDecision::Proceed), "{decided:?}");
    // The watchdog's unload obligation, kept by Core (revision null: no presets).
    maint.loads.acknowledged("m", None, 16.0);
    match maint.load_decision("m", None).await {
        LoadDecision::Refused(body) => {
            assert_eq!(body["code"], "inference_budget_unloaded");
            assert_eq!(body["budgetGib"], 16.0);
            assert!(body["error"]
                .as_str()
                .unwrap()
                .starts_with("m was unloaded by the memory safety net"));
            // serde_json (no preserve_order) sorts keys: the same as today's Core answer, which
            // node_lease.rs parses into the same Value type.
            let mut keys: Vec<&str> = body
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect();
            keys.sort_unstable();
            assert_eq!(keys, ["budgetGib", "code", "error", "unloadedAt"]);
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
    // Another model is not held.
    assert!(matches!(
        maint.load_decision("other", None).await,
        LoadDecision::Proceed
    ));
    assert_eq!(
        core.decision_asks.load(Ordering::SeqCst),
        0,
        "Core's decision never asked"
    );
    assert_eq!(
        core.budget_asks.load(Ordering::SeqCst),
        3,
        "the budget read per decision"
    );
}

#[tokio::test]
async fn switched_on_the_watchdogs_durable_fence_refuses_after_a_restart() {
    use super::super::node_lease::LoadDecision;
    let core = fake_core("16").await;
    let d = fence_dir();
    let maint = wired_maint(Some("rust"), Some(&core.base), d.path());
    // The fence the watchdog's journal writes, in the directory both use (no in-memory entry).
    let fences = d.path().join(format!("budget-watch-{}", maint.suffix));
    std::fs::create_dir(&fences).unwrap();
    write(
        &fences,
        &format!("{}.json", h("m")),
        &payload("m", "null", "16", &T0.to_string()),
    );
    match maint.load_decision("m", None).await {
        LoadDecision::Refused(body) => {
            let code = body["code"].as_str().unwrap();
            assert!(code.starts_with("inference_budget_"), "{code}");
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
    assert!(maint.loads.state().lock().unwrap().quarantine.is_empty());
}

#[tokio::test]
async fn switched_on_with_no_budget_the_load_is_unchecked() {
    use super::super::node_lease::LoadDecision;
    let d = fence_dir();
    // No Core at all: the budget cannot be read, so nothing loads unchecked.
    let maint = wired_maint(Some("rust"), None, d.path());
    assert!(matches!(
        maint.load_decision("m", None).await,
        LoadDecision::Unavailable
    ));
    // Core answers a null budget (`Number(null)` = 0): no budget, the load goes, as in Node.
    let core = fake_core("null").await;
    let maint = wired_maint(Some("rust"), Some(&core.base), d.path());
    let decided = maint.load_decision("m", None).await;
    assert!(matches!(decided, LoadDecision::Proceed), "{decided:?}");
    // Zero: no budget either.
    let core = fake_core("0").await;
    let maint = wired_maint(Some("rust"), Some(&core.base), d.path());
    assert!(matches!(
        maint.load_decision("m", None).await,
        LoadDecision::Proceed
    ));
}

// ── The always-on real-free-RAM check ────────────────────────────────────────────────────────

/// MODELHOST (2026-12-01): two 16 GiB cards, 44 GiB of RAM free, a 4 GiB floor.
fn ms02_ram(available_gib: f64) -> MachineRam {
    MachineRam {
        available_gib,
        floor_gib: 4.0,
        vram_gib: 31.8,
        evicts_resident: true,
        enforce: true,
    }
}

#[test]
fn a_load_that_fits_the_machines_real_free_memory_proceeds() {
    let mut h = Host::new();
    // 50 GiB total: 18.2 spill past the cards; 44 - 4 = 40 free.
    h.estimate = Ok(est(50.0, 8192.0));
    h.budget = 100_000.0;
    h.machine = Some(ms02_ram(44.0));
    assert_eq!(decide(&mut h), Decision::Proceed);
    // A model that fits the cards needs no RAM, however little is free.
    h.estimate = Ok(est(20.0, 8192.0));
    h.machine = Some(ms02_ram(1.0));
    assert_eq!(decide(&mut h), Decision::Proceed);
}

#[test]
fn a_load_past_the_real_free_memory_is_refused_whatever_the_budget() {
    let mut h = Host::new();
    // An administrator typed 100000 GiB: the budget passes everything; the machine does not.
    h.budget = 100_000.0;
    h.estimate = Ok(est(80.0, 8192.0));
    h.machine = Some(ms02_ram(30.0));
    let d = decide(&mut h);
    let body = refused(&d);
    assert_eq!(body.get("code").as_str(), Some("inference_budget"));
    assert_eq!(body.get("reason").as_str(), Some(MACHINE_RAM));
    assert_eq!(body.get("budgetGib").as_num(), Some(100_000.0));
    assert_eq!(body.get("estimate").get("totalGib").as_num(), Some(80.0));
    // 80 - 31.8 = 48.2 needed, 30 free, 4 kept.
    assert_eq!(body.get("machine").get("neededGib").as_num(), Some(48.2));
    assert_eq!(body.get("machine").get("freeGib").as_num(), Some(30.0));
    assert_eq!(body.get("machine").get("floorGib").as_num(), Some(4.0));
    let text = body.get("error").as_str().unwrap();
    assert!(
        text.starts_with("m was not loaded: it needs about 48.2 GiB of system memory"),
        "{text}"
    );
    // Just inside the room (26 GiB) it proceeds; just over refuses.
    h.estimate = Ok(est(31.8 + 25.95, 8192.0));
    assert_eq!(decide(&mut h), Decision::Proceed);
    h.estimate = Ok(est(31.8 + 26.05, 8192.0));
    assert_eq!(code(&decide(&mut h)), "inference_budget");
}

#[test]
fn the_budgets_own_refusal_is_unchanged_and_comes_first() {
    let mut h = Host::new();
    h.budget = 16.0;
    h.estimate = Ok(est(80.0, 8192.0));
    h.machine = Some(ms02_ram(1.0));
    let d = decide(&mut h);
    // Over budget: today's body, with no `reason` and no `machine`.
    let body = refused(&d);
    assert_eq!(body.get("code").as_str(), Some("inference_budget"));
    assert!(matches!(body.get("reason"), JValue::Undefined));
    assert!(matches!(body.get("machine"), JValue::Undefined));
}

#[test]
fn an_unknown_machine_never_refuses() {
    let mut h = Host::new();
    h.budget = 100_000.0;
    h.estimate = Ok(est(80.0, 8192.0));
    h.machine = None;
    assert_eq!(decide(&mut h), Decision::Proceed);
}

// ── B1: a model the engine holds is never refused for its own memory; a swap counts what it frees ─

#[test]
fn a_model_the_engine_already_holds_is_never_refused_for_memory() {
    // Loaded with a 56.8 GiB estimate (25 GiB past the cards); the reading taken after it loaded has
    // only 10 GiB free. Every chat turn asks for a load decision of it: it must proceed.
    let mut h = Host::new();
    h.budget = 100_000.0;
    h.estimate = Ok(est(56.8, 8192.0));
    h.machine = Some(ms02_ram(10.0));
    h.residents = Some(vec!["m".to_owned()]);
    assert_eq!(decide(&mut h), Decision::Proceed);
    // The same reading and a different model asked for while another is held: refused only if the
    // held one's memory does not make room (below).
    h.residents = Some(Vec::new());
    assert_eq!(code(&decide(&mut h)), "inference_budget");
}

#[test]
fn a_swap_counts_the_memory_the_engine_frees_by_unloading_the_held_model() {
    let mut h = Host::new();
    h.budget = 100_000.0;
    // `m` needs 25 GiB past the cards; `a` is held and holds 20 GiB past them; 10 GiB are free.
    h.estimate = Ok(est(56.8, 8192.0));
    h.estimates_by_model = vec![("a".to_owned(), Ok(est(51.8, 8192.0)))];
    h.machine = Some(ms02_ram(10.0));
    h.residents = Some(vec!["a".to_owned()]);
    // 10 + 20 - 4 = 26 >= 25: it proceeds.
    assert_eq!(decide(&mut h), Decision::Proceed);
    // Less held than needed: refused, with what the swap frees on the body and in the words.
    h.estimates_by_model = vec![("a".to_owned(), Ok(est(41.8, 8192.0)))];
    let d = decide(&mut h);
    let body = refused(&d);
    assert_eq!(body.get("reason").as_str(), Some(MACHINE_RAM));
    assert_eq!(body.get("machine").get("freedGib").as_num(), Some(10.0));
    assert_eq!(body.get("machine").get("neededGib").as_num(), Some(25.0));
    assert!(body
        .get("error")
        .as_str()
        .unwrap()
        .contains("counting the 10 GiB the model it replaces frees"));
    // An engine that keeps several models unloads nothing for this one: no credit.
    h.estimates_by_model = vec![("a".to_owned(), Ok(est(51.8, 8192.0)))];
    h.machine = Some(MachineRam {
        evicts_resident: false,
        ..ms02_ram(10.0)
    });
    assert_eq!(code(&decide(&mut h)), "inference_budget");
    // A held model that cannot be estimated: unknown, so the check does not apply.
    h.machine = Some(ms02_ram(10.0));
    h.estimates_by_model = vec![("a".to_owned(), Err(EstimateFault::Other))];
    assert_eq!(decide(&mut h), Decision::Proceed);
    // The held set is not known: the check does not apply.
    h.residents = None;
    assert_eq!(decide(&mut h), Decision::Proceed);
}

#[test]
fn a_refusal_rests_on_a_fresh_reading_not_a_cached_one() {
    let mut h = Host::new();
    h.budget = 100_000.0;
    h.estimate = Ok(est(56.8, 8192.0));
    // The cached reading still has the model that was just unloaded in it; the fresh one does not.
    h.machine = Some(ms02_ram(10.0));
    h.fresh = Some(ms02_ram(40.0));
    assert_eq!(decide(&mut h), Decision::Proceed);
    h.fresh = Some(ms02_ram(5.0));
    assert_eq!(code(&decide(&mut h)), "inference_budget");
}

// ── B2: the shadow mode logs and refuses nothing ──────────────────────────────────────────────

#[test]
fn shadow_logs_the_refusal_it_would_give_and_refuses_nothing() {
    let mut h = Host::new();
    h.budget = 100_000.0;
    h.estimate = Ok(est(80.0, 8192.0));
    h.machine = Some(MachineRam {
        enforce: false,
        ..ms02_ram(30.0)
    });
    assert_eq!(decide(&mut h), Decision::Proceed);
    assert_eq!(
        h.notes,
        ["[inference-budget] free-RAM check (shadow): would refuse m: needs 48.2 GiB, 30 GiB free, 4 GiB spare"]
    );
    // Enforcing: the same inputs refuse, and nothing is logged as shadow.
    let mut h = Host::new();
    h.budget = 100_000.0;
    h.estimate = Ok(est(80.0, 8192.0));
    h.machine = Some(ms02_ram(30.0));
    assert_eq!(code(&decide(&mut h)), "inference_budget");
    assert!(h.notes.is_empty());
}

#[test]
fn the_refusal_text_does_not_tell_a_single_model_engine_to_unload_something() {
    let mut h = Host::new();
    h.budget = 100_000.0;
    h.estimate = Ok(est(80.0, 8192.0));
    h.machine = Some(ms02_ram(30.0));
    let d = decide(&mut h);
    let text = error(&d);
    assert!(!text.contains("Unload"), "{text}");
    assert!(text.contains("has only 30 GiB free and keeps 4 GiB spare. Close other programs on the inference machine"), "{text}");
}

// ── C1-C3, C6: the follow-up to the review of #788 ────────────────────────────────────────────

fn est_kv(total: f64, kv: f64) -> JValue {
    let mut e = est(total, 8192.0);
    if let JValue::Obj(items) = &mut e {
        for (k, v) in items.iter_mut() {
            if k == "kvGib" {
                *v = JValue::Num(kv);
            }
        }
    }
    e
}

fn decide_at(h: &mut Host, state: &mut LoadState, now: f64) -> Decision {
    h.now = now;
    over_budget(h, state, "m")
}

/// C3: a model the engine already holds settles the decision from what is loaded, and is then
/// remembered for a few seconds: no fresh machine read, and no machine read or router listing at all.
#[test]
fn a_resident_model_costs_no_fresh_read_and_then_no_read_at_all() {
    let mut h = Host::new();
    h.budget = 100_000.0;
    h.estimate = Ok(est(56.8, 8192.0));
    h.machine = Some(ms02_ram(10.0));
    h.residents = Some(vec!["m".to_owned()]);
    let mut state = LoadState::default();
    assert_eq!(decide_at(&mut h, &mut state, T0), Decision::Proceed);
    // The first decision looked at what is loaded, and did not read the machine again.
    assert_eq!(
        (h.machine_calls, h.fresh_calls, h.resident_calls),
        (1, 0, 1)
    );
    // Several more in the same chat turn: nothing is asked of the machine or the router.
    for k in 1..=5 {
        assert_eq!(
            decide_at(&mut h, &mut state, T0 + f64::from(k) * 500.0),
            Decision::Proceed
        );
    }
    assert_eq!(
        (h.machine_calls, h.fresh_calls, h.resident_calls),
        (1, 0, 1)
    );
    // Past the few seconds it is looked at once more.
    assert_eq!(
        decide_at(&mut h, &mut state, T0 + 6_000.0),
        Decision::Proceed
    );
    assert_eq!(
        (h.machine_calls, h.fresh_calls, h.resident_calls),
        (2, 0, 2)
    );
    // A different model is not covered by it (and costs the fresh read it needs).
    h.residents = Some(Vec::new());
    let mut other = LoadState::default();
    other
        .residency
        .mark_held("elsewhere", Some(REV_A.to_owned()), T0);
    assert_eq!(code(&decide_at(&mut h, &mut other, T0)), "inference_budget");
    assert_eq!(h.fresh_calls, 1);
}

/// C2: a refusal never rests on the cached reading: when the fresh read fails, the load proceeds.
#[test]
fn a_failed_fresh_read_is_unknown_not_a_refusal_on_the_cached_reading() {
    let mut h = Host::new();
    h.budget = 100_000.0;
    h.estimate = Ok(est(56.8, 8192.0));
    h.machine = Some(ms02_ram(10.0));
    assert_eq!(code(&decide(&mut h)), "inference_budget");
    h.fresh_fails = true;
    assert_eq!(decide(&mut h), Decision::Proceed);
    assert_eq!(h.fresh_calls, 2);
}

/// C6: a shadow line is logged when its numbers change, not at every decision.
#[test]
fn shadow_logs_only_when_the_numbers_change() {
    let mut h = Host::new();
    h.budget = 100_000.0;
    h.estimate = Ok(est(80.0, 8192.0));
    h.machine = Some(MachineRam {
        enforce: false,
        ..ms02_ram(30.0)
    });
    let mut state = LoadState::default();
    for k in 0..4 {
        decide_at(&mut h, &mut state, T0 + f64::from(k));
    }
    assert_eq!(h.notes.len(), 1, "{:?}", h.notes);
    // The free memory moves: a new line.
    h.machine = Some(MachineRam {
        enforce: false,
        ..ms02_ram(25.0)
    });
    decide_at(&mut h, &mut state, T0 + 10.0);
    decide_at(&mut h, &mut state, T0 + 11.0);
    assert_eq!(h.notes.len(), 2, "{:?}", h.notes);
    assert!(h.notes[1].contains("25 GiB free"));
}

/// C1: a preset with `no-kv-offload` keeps its KV in RAM: when it is the resident one, the swap
/// credits it (its estimate fits the cards, so its RAM part by estimate alone is 0).
#[test]
fn a_swap_credits_the_kv_of_a_resident_no_kv_offload_preset() {
    let mut h = Host::new();
    h.budget = 100_000.0;
    // `m` needs 30.2 GiB past the cards (62 total); 30 free, 4 kept: room 26, refused without credit.
    h.estimate = Ok(est(62.0, 8192.0));
    // `a` is resident: 28 GiB in all (it fits the cards), 18 of it KV.
    h.estimates_by_model = vec![("a".to_owned(), Ok(est_kv(28.0, 18.0)))];
    h.machine = Some(ms02_ram(30.0));
    h.residents = Some(vec!["a".to_owned()]);
    // A resident with its KV on the cards frees nothing by estimate: refused.
    assert_eq!(code(&decide(&mut h)), "inference_budget");
    // The same resident as a `no-kv-offload` preset holds 18 GiB of RAM: 30 + 18 - 4 = 44 >= 30.2.
    h.kv_models = vec!["a".to_owned()];
    assert_eq!(decide(&mut h), Decision::Proceed);
    // Credit is only what it holds: a smaller KV is not enough.
    h.estimates_by_model = vec![("a".to_owned(), Ok(est_kv(28.0, 2.0)))];
    let d = decide(&mut h);
    assert_eq!(
        refused(&d).get("machine").get("freedGib").as_num(),
        Some(2.0)
    );
}

/// C1, the requested side: a `no-kv-offload` preset that fits the cards still puts its KV in RAM.
#[test]
fn a_no_kv_offload_preset_is_checked_for_its_kv_in_ram() {
    let mut h = Host::new();
    h.budget = 100_000.0;
    h.estimate = Ok(est_kv(30.0, 12.0));
    h.machine = Some(ms02_ram(8.0));
    // On the cards entirely: needs no RAM.
    assert_eq!(decide(&mut h), Decision::Proceed);
    // Its KV in RAM: 12 GiB needed, 8 - 4 = 4 free.
    h.kv_models = vec!["m".to_owned()];
    let d = decide(&mut h);
    assert_eq!(
        refused(&d).get("machine").get("neededGib").as_num(),
        Some(12.0)
    );
}

// ── Review of #800: F1, F2, F4, F6 ────────────────────────────────────────────────────────────

/// F1: with the cards known, a `no-kv-offload` preset that fits them is still checked for its KV
/// in RAM (the shortcut "fits the cards, no read" does not apply to it).
#[test]
fn a_no_kv_offload_preset_that_fits_the_cards_is_still_read_and_checked() {
    let mut h = Host::new();
    h.budget = 100_000.0;
    h.estimate = Ok(est_kv(30.0, 12.0));
    h.machine = Some(ms02_ram(8.0));
    h.known_vram = Some(31.8);
    // KV on the cards: no read at all.
    assert_eq!(decide(&mut h), Decision::Proceed);
    assert_eq!(h.machine_calls, 0);
    // KV in RAM: the machine is read and 12 GiB > 8 - 4 refuses.
    h.kv_models = vec!["m".to_owned()];
    let d = decide(&mut h);
    assert_eq!(h.machine_calls, 1);
    assert_eq!(
        refused(&d).get("machine").get("neededGib").as_num(),
        Some(12.0)
    );
}

/// F2: what is remembered as held is keyed on the preset revision, and cleared when the engine
/// evicts it for another model or the model is unloaded.
#[test]
fn the_held_memory_is_keyed_on_the_revision_and_cleared_by_eviction_and_unload() {
    let mut h = Host::new();
    h.budget = 100_000.0;
    h.estimate = Ok(est(56.8, 8192.0));
    h.machine = Some(ms02_ram(10.0));
    h.residents = Some(vec!["m".to_owned()]);
    let mut state = LoadState::default();
    assert_eq!(decide_at(&mut h, &mut state, T0), Decision::Proceed);
    assert_eq!(decide_at(&mut h, &mut state, T0 + 100.0), Decision::Proceed);
    assert_eq!(h.machine_calls, 1);
    // The preset was edited (a new revision): not the model that was seen to be held.
    h.profile = Profiled::Profile(profile(Some(REV_B), &[("ctx-size", "8192")], &[]));
    assert_eq!(decide_at(&mut h, &mut state, T0 + 200.0), Decision::Proceed);
    assert_eq!(h.machine_calls, 2);
    // Held again under the new revision; then a decision for another model proceeds and the engine
    // (it evicts) unloads `m`: `m` is no longer held.
    assert_eq!(decide_at(&mut h, &mut state, T0 + 300.0), Decision::Proceed);
    assert_eq!(h.machine_calls, 2);
    h.residents = Some(Vec::new());
    h.now = T0 + 400.0;
    let _ = over_budget(&mut h, &mut state, "other");
    h.residents = Some(vec!["m".to_owned()]);
    assert_eq!(decide_at(&mut h, &mut state, T0 + 500.0), Decision::Proceed);
    assert!(
        h.machine_calls >= 4,
        "the eviction cleared `m`: {}",
        h.machine_calls
    );
    // The front's own unload forgets it as well.
    let calls = h.machine_calls;
    assert_eq!(decide_at(&mut h, &mut state, T0 + 600.0), Decision::Proceed);
    assert_eq!(h.machine_calls, calls, "held again");
    state.residency.forget("m");
    assert_eq!(decide_at(&mut h, &mut state, T0 + 700.0), Decision::Proceed);
    assert_eq!(h.machine_calls, calls + 1, "forgotten by the unload");
    // An engine that keeps several models evicts nothing: the others stay held.
    let mut multi = Host::new();
    multi.budget = 100_000.0;
    multi.estimate = Ok(est(56.8, 8192.0));
    multi.machine = Some(MachineRam {
        evicts_resident: false,
        ..ms02_ram(10.0)
    });
    multi.residents = Some(vec!["m".to_owned()]);
    let mut keep = LoadState::default();
    keep.residency
        .mark_held("elsewhere", Some(REV_A.to_owned()), T0);
    multi.now = T0;
    let _ = over_budget(&mut multi, &mut keep, "m");
    assert!(keep.residency.held_recently("elsewhere", Some(REV_A), T0));
}

/// F4: the shadow numbers are compared in whole GiB (free memory moves by more than a tenth).
#[test]
fn shadow_compares_whole_gib() {
    let mut h = Host::new();
    h.budget = 100_000.0;
    h.estimate = Ok(est(80.0, 8192.0));
    let mut state = LoadState::default();
    for free in [30.0, 29.8, 30.3, 29.6] {
        h.machine = Some(MachineRam {
            enforce: false,
            ..ms02_ram(free)
        });
        decide_at(&mut h, &mut state, T0);
    }
    assert_eq!(h.notes.len(), 1, "{:?}", h.notes);
    h.machine = Some(MachineRam {
        enforce: false,
        ..ms02_ram(28.0)
    });
    decide_at(&mut h, &mut state, T0);
    assert_eq!(h.notes.len(), 2);
}

// ── noevia#3575: a model type the engine cannot run ───────────────────────────────────────────

/// The refusal comes first: before the budget, the estimate, the machine and the router are asked for
/// anything (a load that cannot succeed must not evict the model that works).
#[test]
fn an_unsupported_architecture_is_refused_before_anything_else_is_asked() {
    let mut h = Host::new();
    h.unsupported = vec![("m".to_owned(), "inkling2_loop".to_owned())];
    // A budget that would let everything through, and a machine with no room: neither matters.
    h.budget = -1.0;
    h.machine = Some(ms02_ram(0.0));
    let d = decide(&mut h);
    let body = refused(&d);
    assert_eq!(body.get("code").as_str(), Some("unsupported_architecture"));
    assert_eq!(body.get("reason").as_str(), Some("engineUnsupported"));
    assert_eq!(body.get("architecture").as_str(), Some("inkling2_loop"));
    let text = body.get("error").as_str().unwrap();
    assert!(
        text.starts_with("m was not loaded: its model type ('inkling2_loop') is not supported by the current engine yet."),
        "{text}"
    );
    assert!(text.contains("the model that is running stays loaded"));
    // Nothing else was asked: no file read, no estimate, no machine, no router listing.
    assert_eq!(
        (
            h.reads,
            h.estimates.len(),
            h.machine_calls,
            h.fresh_calls,
            h.resident_calls
        ),
        (0, 0, 0, 0, 0)
    );
}

#[test]
fn a_supported_architecture_and_an_unknown_one_are_not_affected() {
    let mut h = Host::new();
    h.unsupported = vec![("other".to_owned(), "inkling2_loop".to_owned())];
    // `m` is not on the list: today's decision (it fits the 16 GiB budget).
    assert_eq!(decide(&mut h), Decision::Proceed);
    // A model whose architecture cannot be told is not on the list either: never refused on unknown.
    h.unsupported.clear();
    assert_eq!(decide(&mut h), Decision::Proceed);
}

fn gguf_arch(arch: &str) -> Vec<u8> {
    let key = b"general.architecture";
    let mut out = b"GGUF".to_vec();
    out.extend(3u32.to_le_bytes());
    out.extend(0u64.to_le_bytes());
    out.extend(1u64.to_le_bytes());
    out.extend((key.len() as u64).to_le_bytes());
    out.extend_from_slice(key);
    out.extend(8u32.to_le_bytes());
    out.extend((arch.len() as u64).to_le_bytes());
    out.extend_from_slice(arch.as_bytes());
    out
}

/// The real path: the preset names the file, the header names the architecture, the operator's list
/// says the engine cannot run it. Core is off here (`fake_core` answers the budget only).
#[tokio::test]
async fn the_front_refuses_a_model_whose_header_names_an_unsupported_architecture() {
    use super::super::node_lease::LoadDecision;
    let core = fake_core("16").await;
    let d = fence_dir();
    std::fs::create_dir_all(d.path().join("models")).unwrap();
    std::fs::write(d.path().join("models/ink.gguf"), gguf_arch("inkling2_loop")).unwrap();
    std::fs::write(d.path().join("models/qwen.gguf"), gguf_arch("qwen3")).unwrap();
    std::fs::write(d.path().join("models/junk.gguf"), b"not a gguf").unwrap();
    std::fs::write(
        d.path().join("models.ini"),
        "version = 1\n[ink]\nmodel = /models/ink.gguf\n[qwen]\nmodel = /models/qwen.gguf\n[junk]\nmodel = /models/junk.gguf\n[gone]\nmodel = /models/gone.gguf\n",
    )
    .unwrap();
    let maint = wired_maint_env(
        Some("rust"),
        Some(&core.base),
        d.path(),
        &[
            (
                "LLAMACPP_PRESET_PATH",
                d.path().join("models.ini").display().to_string(),
            ),
            (
                "LLAMACPP_MODELS_PATH",
                d.path().join("models").display().to_string(),
            ),
            (
                "INFERENCE_UNSUPPORTED_ARCHITECTURES",
                "Inkling2_Loop".to_owned(),
            ),
        ],
    );
    match maint.load_decision("ink", None).await {
        LoadDecision::Refused(body) => {
            assert_eq!(body["code"], "unsupported_architecture");
            assert_eq!(body["reason"], "engineUnsupported");
            assert_eq!(body["architecture"], "inkling2_loop");
        }
        other => panic!("{other:?}"),
    }
    // A supported header, an unreadable one and a file that is not there: none is refused for its architecture.
    for name in ["qwen", "junk", "gone"] {
        if let LoadDecision::Refused(body) = maint.load_decision(name, None).await {
            assert_ne!(body["code"], "unsupported_architecture", "{name}: {body}");
        }
    }
}

// ---- noevia#3504: the automatic budget over the real estimator ----

/// A GGUF header of string and u32 values, then a sparse file of `bytes` (only the sizes are read).
fn sparse_gguf(path: &Path, arch: &str, numbers: &[(&str, u32)], bytes: u64) {
    fn text(out: &mut Vec<u8>, t: &str) {
        out.extend((t.len() as u64).to_le_bytes());
        out.extend(t.as_bytes());
    }
    let mut out = b"GGUF".to_vec();
    out.extend(3u32.to_le_bytes());
    out.extend(0u64.to_le_bytes());
    out.extend((numbers.len() as u64 + 1).to_le_bytes());
    text(&mut out, "general.architecture");
    out.extend(8u32.to_le_bytes());
    text(&mut out, arch);
    for (key, n) in numbers {
        text(&mut out, &format!("{arch}.{key}"));
        out.extend(4u32.to_le_bytes());
        out.extend(n.to_le_bytes());
    }
    std::fs::write(path, out).unwrap();
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_len(bytes)
        .unwrap();
}

/// MODELHOST as the model manager reports it: two 16 GiB cards, 61.47 GiB RAM, the engine limited to
/// 40 GiB and `others` GiB used by the other services.
fn ms02_auto_gib(others: f64) -> f64 {
    use model_writes::budget_auto::{auto, EngineHost, HostGpu};
    let card = |id: &str| HostGpu {
        id: id.into(),
        vram_gib: 16.0,
        source: "bar".into(),
    };
    let host = EngineHost {
        gpus: Some(vec![card("card0"), card("card1")]),
        ram_total_gib: Some(61.47),
        ram_available_gib: Some(44.0),
        docker_read: true,
        engine_limit_gib: Some(40.0),
        other_services_gib: Some(others),
    };
    auto(&host, 8.0, 1.0, "local", T0).unwrap().gib
}

/// The live chat model's two shard sizes on MODELHOST (2026-12-07).
const SHARDS: [u64; 2] = [24_719_106_144, 11_520_258_240];

/// The decision the front makes for a model with the live chat model's header values, projector and
/// load settings, over weight files of the given sizes (two sizes are written as a split model), and
/// the estimate it was made on.
fn live_shaped(sizes: &[u64], budget: f64) -> (Decision, f64) {
    let d = fence_dir();
    let dir = d.path().join("chat");
    std::fs::create_dir(&dir).unwrap();
    let header = [
        ("block_count", 41),
        ("context_length", 1_048_576),
        ("embedding_length", 2048),
        ("attention.head_count", 16),
        ("attention.head_count_kv", 2),
        ("attention.key_length", 256),
        ("attention.value_length", 256),
        ("full_attention_interval", 4),
        ("expert_count", 256),
        ("nextn_predict_layers", 1),
    ];
    let names: Vec<String> = match sizes.len() {
        1 => vec!["chat.gguf".to_owned()],
        n => (1..=n)
            .map(|i| format!("chat-{i:05}-of-{n:05}.gguf"))
            .collect(),
    };
    for (name, bytes) in names.iter().zip(sizes) {
        sparse_gguf(&dir.join(name), "qwen4exp", &header, *bytes);
    }
    sparse_gguf(&dir.join("mmproj.gguf"), "clip", &[], 899_283_200);
    let ini = d.path().join("models.ini");
    std::fs::write(
        &ini,
        format!(
            "[chat]\nmodel = /models/chat/{}\nmmproj = /models/chat/mmproj.gguf\n\
             ctx-size = 131072\ncache-type-k = f16\ncache-type-v = f16\nbatch-size = 2048\n\
             ubatch-size = 1024\ncache-ram = 0\n",
            names[0]
        ),
    )
    .unwrap();
    let mut facts = FrontFacts::new(
        sizing(&[
            ("LLAMACPP_PRESET_PATH", ini.to_str().unwrap()),
            ("LLAMACPP_MODELS_PATH", d.path().to_str().unwrap()),
        ]),
        budget,
        None,
        || Read2::Rejected,
        T0,
    );
    let Profiled::Profile(p) = facts.profile("chat") else {
        panic!()
    };
    let read = facts.read_model("chat").expect("the model files are read");
    let total = facts
        .estimate(&read, &p.effective(), "chat")
        .unwrap()
        .get("totalGib")
        .as_num()
        .unwrap();
    (
        over_budget(&mut facts, &mut LoadState::default(), "chat"),
        total,
    )
}

#[test]
fn the_live_chat_model_is_admitted_on_ms02s_automatic_budget() {
    // 30 GiB of GPU memory (2 x (16 - 1)) + 40 GiB of RAM (the engine's limit).
    let budget = ms02_auto_gib(10.5);
    assert_eq!(budget, 70.0);
    // Other services using 13 GiB leave 40.47 GiB, still above the limit.
    assert_eq!(ms02_auto_gib(13.0), 70.0);
    // Split model counts EVERY shard (#3595): the estimate matches a single file of the combined weight.
    let (split, split_total) = live_shaped(&SHARDS, budget);
    let (whole, whole_total) = live_shaped(&[SHARDS[0] + SHARDS[1]], budget);
    println!("live-shaped estimate: split {split_total} GiB, all weights {whole_total} GiB");
    assert_eq!(split, Decision::Proceed);
    assert_eq!(whole, Decision::Proceed);
    assert_eq!(split_total, whole_total);
    // More than the two cards hold: a budget of GPU memory alone refuses BOTH the whole file and the split model.
    assert!(whole_total > 36.5 && whole_total < 45.0, "{whole_total}");
    assert_eq!(
        code(&live_shaped(&[SHARDS[0] + SHARDS[1]], 30.0).0),
        "inference_budget"
    );
    // A 35 GiB budget would admit shard 1 alone (~30 GiB), so refusing here proves all shards were summed (#3595).
    assert_eq!(code(&live_shaped(&SHARDS, 35.0).0), "inference_budget");
}

#[test]
fn a_split_model_with_a_missing_part_cannot_be_estimated() {
    let d = fence_dir();
    let dir = d.path().join("chat");
    std::fs::create_dir(&dir).unwrap();
    let header = [
        ("block_count", 41),
        ("context_length", 1_048_576),
        ("embedding_length", 2048),
        ("attention.head_count", 16),
        ("attention.head_count_kv", 2),
        ("attention.key_length", 256),
        ("attention.value_length", 256),
        ("full_attention_interval", 4),
        ("expert_count", 256),
        ("nextn_predict_layers", 1),
    ];
    // Write only shard 1 of 2; shard 2 is absent.
    sparse_gguf(
        &dir.join("chat-00001-of-00002.gguf"),
        "qwen4exp",
        &header,
        SHARDS[0],
    );
    let ini = d.path().join("models.ini");
    std::fs::write(
        &ini,
        "[chat]\nmodel = /models/chat/chat-00001-of-00002.gguf\nctx-size = 131072\ncache-ram = 0\n",
    )
    .unwrap();
    let s = sizing(&[
        ("LLAMACPP_PRESET_PATH", ini.to_str().unwrap()),
        ("LLAMACPP_MODELS_PATH", d.path().to_str().unwrap()),
    ]);
    assert!(s.read_facts("chat", &Read2::Rejected).is_none());
}

#[test]
fn a_model_too_big_for_the_automatic_budget_is_refused_with_the_figures() {
    let budget = ms02_auto_gib(10.5);
    let (decision, total) = live_shaped(&[80_000_000_000], budget);
    assert!(total > budget, "{total}");
    assert_eq!(code(&decision), "inference_budget");
    assert_eq!(refused(&decision).get("budgetGib").as_num(), Some(70.0));
    let text = error(&decision);
    println!("refusal: {text}");
    assert!(
        text.starts_with(&format!("chat needs about {total} GiB to load (weights "))
            && text.contains("above the 70 GiB inference memory budget"),
        "{text}"
    );
}
