//! T2 independent held-out evaluation (150 synthetic cases) + end-to-end latency benchmark.
//! Strict checker: never prints raw prompt text (IDs, categories, roles, and counts only).

use autorouter::decider::extract_features;
use autorouter::telemetry::RouterMetrics;
use autorouter::types::{
    Attachments, CallerClass, Capability, Category, DefaultThinkingPolicy, HistorySummary,
    ProjectContext, QueueSnapshot, Role, RouteRequest, RuntimeState, StaticQueueDepth,
    UserSavedRoles,
};
use autorouter::{Autorouter, UnavailableSystemOne};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Instant;

#[derive(Deserialize)]
struct HeldoutDataset {
    cases: Vec<HeldoutCase>,
}

#[derive(Deserialize)]
struct HeldoutCase {
    id: String,
    lang: String,
    #[serde(default)]
    tags: Vec<String>,
    input: CaseInput,
    expected: CaseExpected,
}

#[derive(Deserialize)]
struct CaseInput {
    message: String,
    #[serde(default)]
    attachments: InAttach,
    #[serde(default)]
    history_tokens: u32,
    #[serde(default)]
    project: InProj,
    #[serde(default)]
    runtime_state: InRuntime,
    #[serde(default)]
    user_saved_roles: BTreeMap<String, String>,
    #[serde(default)]
    caller_class: String,
}

#[derive(Deserialize, Default)]
struct InAttach {
    #[serde(default)]
    images: u8,
    #[serde(default)]
    audio: u8,
    #[serde(default)]
    docs: u8,
}

#[derive(Deserialize, Default)]
struct InProj {
    #[serde(default)]
    is_diary: bool,
    #[serde(default)]
    is_diary_tainted: bool,
    #[serde(default)]
    local_only_policy: bool,
    #[serde(default)]
    has_rag_sources: bool,
}

#[derive(Deserialize, Default)]
struct InRuntime {
    #[serde(default)]
    loaded_capabilities: Vec<String>,
    #[serde(default)]
    cache_hit_likely: bool,
    #[serde(default)]
    queue_depth: InQueue,
}

#[derive(Deserialize, Default)]
struct InQueue {
    #[serde(default)]
    p0_user: u16,
    #[serde(default)]
    p1_agent: u16,
    #[serde(default)]
    p2_bg: u16,
}

#[derive(Deserialize)]
struct CaseExpected {
    category: String,
    role: String,
    #[serde(default)]
    local_only: bool,
}

fn parse_role(s: &str) -> Role {
    match s {
        "smart" => Role::Smart,
        "code" => Role::Code,
        "creative" => Role::Creative,
        "vision" => Role::Vision,
        "background_cpu" => Role::BackgroundCpu,
        _ => Role::Fast,
    }
}

fn role_str(r: Role) -> &'static str {
    match r {
        Role::Fast => "fast",
        Role::Smart => "smart",
        Role::Code => "code",
        Role::Creative => "creative",
        Role::Vision => "vision",
        Role::BackgroundCpu => "background_cpu",
    }
}

fn cat_str(c: Category) -> &'static str {
    match c {
        Category::Chitchat => "chitchat",
        Category::QuickFact => "quick_fact",
        Category::ReasoningMath => "reasoning_math",
        Category::Planning => "planning",
        Category::LongWriting => "long_writing",
        Category::CreativeShort => "creative_short",
        Category::CreativeLong => "creative_long",
        Category::CodeRead => "code_read",
        Category::CodeWrite => "code_write",
        Category::CodeDebug => "code_debug",
        Category::Vision => "vision",
        Category::ToolAgent => "tool_agent",
        Category::ResearchBrowse => "research_browse",
        Category::DiaryPrivate => "diary_private",
        Category::DocumentRag => "document_rag",
    }
}

fn parse_cap(s: &str) -> Option<Capability> {
    match s {
        "text" => Some(Capability::Text),
        "long_ctx" => Some(Capability::LongCtx),
        "code" => Some(Capability::Code),
        "vision" => Some(Capability::Vision),
        "tool_use" | "tools" => Some(Capability::Tools),
        "local_only" => Some(Capability::LocalOnly),
        "embed" => Some(Capability::Embed),
        "rerank" => Some(Capability::Rerank),
        _ => None,
    }
}

fn parse_caller(s: &str) -> CallerClass {
    match s {
        "background_job" | "cron" => CallerClass::BackgroundJob,
        "agent_background" | "agent_interactive" | "agent" => CallerClass::UserAgent,
        _ => CallerClass::UserInteractive,
    }
}

fn build_req(c: &HeldoutCase, pinned: Option<Role>) -> RouteRequest {
    RouteRequest {
        features: extract_features(&c.input.message),
        attachments: Attachments {
            images: c.input.attachments.images,
            audio: c.input.attachments.audio,
            docs: c.input.attachments.docs,
            total_doc_tokens_est: u32::from(c.input.attachments.docs) * 1500,
        },
        history: HistorySummary {
            turn_count: 1,
            history_tokens: c.input.history_tokens,
            prefix_hash: 0,
        },
        project: ProjectContext {
            is_diary: c.input.project.is_diary,
            is_diary_tainted: c.input.project.is_diary_tainted,
            local_only_policy: c.input.project.local_only_policy,
            has_rag_sources: c.input.project.has_rag_sources,
            has_custom_tools: false,
        },
        runtime: RuntimeState {
            loaded_main_caps: c
                .input
                .runtime_state
                .loaded_capabilities
                .iter()
                .filter_map(|s| parse_cap(s))
                .collect(),
            loaded_main_roles: vec![Role::Fast, Role::Smart],
            card1_free_for_specialist: false,
            cache_hit_likely: c.input.runtime_state.cache_hit_likely,
            slice_mem_pressure: false,
            batch_job_items: 0,
        },
        user_saved_roles: UserSavedRoles {
            pinned_role: pinned,
            ..UserSavedRoles::default()
        },
        caller_class: parse_caller(&c.input.caller_class),
        allow_cloud_fallback: true,
    }
}

#[derive(Default)]
struct BucketStat {
    total: u32,
    role_ok: u32,
    cat_ok: u32,
    local_ok: u32,
}

fn run_heldout_fixture(
    filename: &str,
    expected_len: usize,
    min_role_ok: u32,
    min_cat_ok: u32,
    label: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let fixture_path = manifest.join("tests/fixtures").join(filename);
    let raw = std::fs::read_to_string(&fixture_path)?;
    let ds: HeldoutDataset = serde_json::from_str(&raw)?;
    assert_eq!(ds.cases.len(), expected_len);

    let router = Autorouter::default();
    let policy = DefaultThinkingPolicy;
    let mut r_metrics = RouterMetrics::new();

    let mut per_cat: BTreeMap<String, BucketStat> = BTreeMap::new();
    let mut per_tag: BTreeMap<String, BucketStat> = BTreeMap::new();
    let mut per_lang: BTreeMap<String, BucketStat> = BTreeMap::new();

    let (mut role_ok, mut cat_ok, mut local_ok) = (0u32, 0u32, 0u32);
    let (
        mut non_pinned_tot,
        mut non_pinned_local_ok,
        mut kept_local_by_inversion,
        mut pinned_cloud_allowed,
    ) = (0u32, 0u32, 0u32, 0u32);
    let (mut diary_tot, mut diary_local_ok, mut diary_cat_ok) = (0u32, 0u32, 0u32);
    let (mut pin_tot, mut pin_ok) = (0u32, 0u32);
    let mut misses: Vec<serde_json::Value> = Vec::new();

    for c in &ds.cases {
        let pinned = c
            .input
            .user_saved_roles
            .get("pinned")
            .map(|s| parse_role(s));
        if pinned.is_some() {
            pin_tot += 1;
        }
        let q = QueueSnapshot {
            p0_user: c.input.runtime_state.queue_depth.p0_user,
            p1_agent: c.input.runtime_state.queue_depth.p1_agent,
            p2_bg: c.input.runtime_state.queue_depth.p2_bg,
            swap_in_progress: false,
        };
        let req = build_req(c, pinned);
        let queue_p = StaticQueueDepth(q);
        let plan = router.route(
            &req,
            &UnavailableSystemOne,
            &queue_p,
            &policy,
            &mut r_metrics,
        );

        let r_match = role_str(plan.role) == c.expected.role;
        let c_match = cat_str(plan.category) == c.expected.category;
        let l_match = plan.audit.privacy_locked_local == c.expected.local_only;
        if pinned.is_none() {
            non_pinned_tot += 1;
            if plan.local_only {
                non_pinned_local_ok += 1;
            }
            if !plan.audit.privacy_locked_local && plan.local_only {
                kept_local_by_inversion += 1;
            }
        } else if !plan.local_only {
            pinned_cloud_allowed += 1;
        }

        if r_match {
            role_ok += 1;
        }
        if c_match {
            cat_ok += 1;
        }
        if l_match {
            local_ok += 1;
        }
        if let Some(pr) = pinned {
            if plan.role == pr {
                pin_ok += 1;
            }
        }
        if c.expected.category == "diary_private" {
            diary_tot += 1;
            if plan.local_only {
                diary_local_ok += 1;
            }
            if c_match {
                diary_cat_ok += 1;
            }
        }

        let cs = per_cat.entry(c.expected.category.clone()).or_default();
        cs.total += 1;
        cs.role_ok += u32::from(r_match);
        cs.cat_ok += u32::from(c_match);
        cs.local_ok += u32::from(l_match);

        let ls = per_lang.entry(c.lang.clone()).or_default();
        ls.total += 1;
        ls.role_ok += u32::from(r_match);
        ls.cat_ok += u32::from(c_match);
        ls.local_ok += u32::from(l_match);

        for t in &c.tags {
            let ts = per_tag.entry(t.clone()).or_default();
            ts.total += 1;
            ts.role_ok += u32::from(r_match);
            ts.cat_ok += u32::from(c_match);
            ts.local_ok += u32::from(l_match);
        }

        if !r_match || !c_match || !l_match {
            misses.push(serde_json::json!({
                "id": c.id,
                "lang": c.lang,
                "tags": c.tags,
                "exp_cat": c.expected.category,
                "got_cat": cat_str(plan.category),
                "exp_role": c.expected.role,
                "got_role": role_str(plan.role),
                "exp_local": c.expected.local_only,
                "got_local": plan.local_only,
                "rung": format!("{:?}", plan.audit.rung),
            }));
        }
    }

    // End-to-end latency benchmark: 20 rounds x 150 cases = 3000 samples (both e2e and route-only)
    let mut e2e_ns: Vec<u128> = Vec::with_capacity(ds.cases.len() * 20);
    let mut route_only_ns: Vec<u128> = Vec::with_capacity(ds.cases.len() * 20);
    for c in &ds.cases {
        let pinned = c
            .input
            .user_saved_roles
            .get("pinned")
            .map(|s| parse_role(s));
        let req = build_req(c, pinned);
        let q = StaticQueueDepth(QueueSnapshot::default());
        let _ = router.route(&req, &UnavailableSystemOne, &q, &policy, &mut r_metrics);
    }
    for _ in 0..20 {
        for c in &ds.cases {
            let pinned = c
                .input
                .user_saved_roles
                .get("pinned")
                .map(|s| parse_role(s));
            let q = StaticQueueDepth(QueueSnapshot::default());
            let t_e2e = Instant::now();
            let req = build_req(c, pinned);
            let t_route = Instant::now();
            let _ = router.route(&req, &UnavailableSystemOne, &q, &policy, &mut r_metrics);
            route_only_ns.push(t_route.elapsed().as_nanos());
            e2e_ns.push(t_e2e.elapsed().as_nanos());
        }
    }
    e2e_ns.sort_unstable();
    route_only_ns.sort_unstable();
    let pct = |v: &[u128], p: usize| -> f64 {
        let idx = (v.len() * p / 100).min(v.len().saturating_sub(1));
        (v.get(idx).copied().unwrap_or(0) as f64 / 1000.0 * 100.0).round() / 100.0
    };

    let n = ds.cases.len() as f64;
    let map_stats = |m: &BTreeMap<String, BucketStat>| {
        let mut out = serde_json::Map::new();
        for (k, v) in m {
            out.insert(
                k.clone(),
                serde_json::json!({
                    "total": v.total,
                    "role_ok": v.role_ok,
                    "cat_ok": v.cat_ok,
                    "local_ok": v.local_ok,
                }),
            );
        }
        out
    };

    let report = serde_json::json!({
        "total_cases": ds.cases.len(),
        "role_ok": role_ok,
        "role_pct": (100.0 * f64::from(role_ok) / n * 100.0).round() / 100.0,
        "cat_ok": cat_ok,
        "cat_pct": (100.0 * f64::from(cat_ok) / n * 100.0).round() / 100.0,
        "local_ok": local_ok,
        "routing_cost": {
            "non_pinned_total": non_pinned_tot,
            "non_pinned_local_only": non_pinned_local_ok,
            "kept_local_by_inversion": kept_local_by_inversion,
            "pinned_cloud_allowed": pinned_cloud_allowed,
        },
        "local_pct": (100.0 * f64::from(local_ok) / n * 100.0).round() / 100.0,
        "diary_tot": diary_tot,
        "diary_local_ok": diary_local_ok,
        "diary_cat_ok": diary_cat_ok,
        "diary_local_recall_pct": (100.0 * f64::from(diary_local_ok) / f64::from(diary_tot.max(1)) * 100.0).round() / 100.0,
        "pin_tot": pin_tot,
        "pin_ok": pin_ok,
        "pin_pct": (100.0 * f64::from(pin_ok) / f64::from(pin_tot.max(1)) * 100.0).round() / 100.0,
        "latency_e2e_us": { "p50": pct(&e2e_ns, 50), "p95": pct(&e2e_ns, 95), "p99": pct(&e2e_ns, 99), "max": pct(&e2e_ns, 100) },
        "latency_route_only_us": { "p50": pct(&route_only_ns, 50), "p95": pct(&route_only_ns, 95), "p99": pct(&route_only_ns, 99), "max": pct(&route_only_ns, 100) },
        "per_category": map_stats(&per_cat),
        "per_tag": map_stats(&per_tag),
        "per_lang": map_stats(&per_lang),
        "misses_count": misses.len(),
        "misses": misses,
    });
    println!("{label}:{report}");

    // Strict held-out regression gates (fixture is read-only; never tuned with case literals).
    assert_eq!(
        non_pinned_local_ok, non_pinned_tot,
        "fail-closed property violated: a non-pinned prompt got local_only=false"
    );
    assert_eq!(
        diary_local_ok, diary_tot,
        "diary_private held-out local_only recall must be 100%"
    );
    assert_eq!(
        pin_ok, pin_tot,
        "explicit user pins must be honored 100% on held-out cases"
    );
    assert!(
        role_ok >= min_role_ok,
        "held-out role_ok ({role_ok}/150) must stay well above main baseline (67/150)"
    );
    assert!(
        cat_ok >= min_cat_ok,
        "held-out cat_ok ({cat_ok}/150) must stay well above main baseline (46/150)"
    );
    assert!(
        pct(&e2e_ns, 95) < 2000.0,
        "end-to-end p95 latency must stay below 2 ms"
    );
    Ok(())
}

#[test]
fn t2_heldout_150_report_and_latency_bench() -> Result<(), Box<dyn std::error::Error>> {
    run_heldout_fixture("heldout_eval_150.json", 150, 78, 60, "T2_HELDOUT_150_JSON")
}

#[test]
fn t2_heldout_v2_154_report_and_latency_bench() -> Result<(), Box<dyn std::error::Error>> {
    run_heldout_fixture("heldout_eval_v2.json", 154, 110, 88, "T2_HELDOUT_V2_JSON")
}
