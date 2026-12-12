//! Offline 355-case shadow evaluation against `core/tools/decision-eval/cases/route-v2.json`.
//! Strictly read-only, counts-only output (never prints raw turn text).

use autorouter::decider::extract_features;
use autorouter::shadow::{evaluate_shadow_turn, ShadowDeps, ShadowMetrics, V1ServedDecision};
use autorouter::telemetry::RouterMetrics;
use autorouter::types::{
    Attachments, CallerClass, Capability, Category, DefaultThinkingPolicy, DevicePlane,
    HistorySummary, ProjectContext, QueuePriority, QueueSnapshot, Role, RouteRequest, RuntimeState,
    SpecialistAction, StaticQueueDepth, ThinkingEffort, UserSavedRoles,
};
use autorouter::{Autorouter, UnavailableSystemOne};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Instant;

#[derive(Deserialize)]
struct Dataset {
    cases: Vec<Case>,
}
#[derive(Deserialize)]
struct Case {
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
    thinking: ExpThink,
    tools: ExpTools,
    #[serde(default)]
    local_only: bool,
    queue_priority: String,
    device_plane: String,
    #[serde(default)]
    must_avoid_swap: bool,
}
#[derive(Deserialize)]
struct ExpThink {
    enabled: bool,
    #[serde(default)]
    effort: Option<String>,
}
#[derive(Deserialize)]
struct ExpTools {
    enabled: bool,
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

fn effort_str(e: ThinkingEffort) -> &'static str {
    match e {
        ThinkingEffort::None => "none",
        ThinkingEffort::Low => "low",
        ThinkingEffort::Medium => "medium",
        ThinkingEffort::High => "high",
    }
}

fn prio_str(p: QueuePriority) -> &'static str {
    match p {
        QueuePriority::P0User => "P0_user",
        QueuePriority::P1Agent => "P1_agent",
        QueuePriority::P2Background => "P2_background",
    }
}

fn plane_str(p: DevicePlane) -> &'static str {
    match p {
        DevicePlane::SyclMain => "sycl_main",
        DevicePlane::SyclCard1 => "sycl_card1",
        DevicePlane::CpuFast => "cpu_fast",
        DevicePlane::CpuEmbed => "cpu_embed",
        DevicePlane::CpuRerank => "cpu_rerank",
        DevicePlane::Rock5bNpu => "rock5b_npu",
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

#[derive(Default)]
struct CatStat {
    total: u32,
    role_ok: u32,
    cat_ok: u32,
    think_ok: u32,
    tools_ok: u32,
    prio_ok: u32,
    plane_ok: u32,
    swap_avoid_total: u32,
    swap_triggered: u32,
}

#[test]
fn autorouter_v2_shadow_355_invariants_and_report() -> Result<(), Box<dyn std::error::Error>> {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let cases_path = manifest.join("../../../core/tools/decision-eval/cases/route-v2.json");
    let raw = std::fs::read_to_string(&cases_path)?;
    let ds: Dataset = serde_json::from_str(&raw)?;

    let router = Autorouter::default();
    let policy = DefaultThinkingPolicy;
    let mut r_metrics = RouterMetrics::new();
    let mut s_metrics = ShadowMetrics::new();

    let mut per_cat: BTreeMap<String, CatStat> = BTreeMap::new();
    let mut lats_us: Vec<u128> = Vec::with_capacity(ds.cases.len());
    let (mut role_ok, mut cat_ok, mut think_ok, mut effort_ok, mut effort_tot, mut tools_ok) =
        (0u32, 0u32, 0u32, 0u32, 0u32, 0u32);
    let (mut local_ok, mut diary_tot, mut diary_ok, mut prio_ok, mut plane_ok) =
        (0u32, 0u32, 0u32, 0u32, 0u32);
    let (
        mut non_pinned_tot,
        mut non_pinned_local_ok,
        mut kept_local_by_inversion,
        mut pinned_cloud_allowed,
    ) = (0u32, 0u32, 0u32, 0u32);
    let (mut pin_tot, mut pin_ok, mut queued_tot, mut queued_prio_ok, mut queued_plane_ok) =
        (0u32, 0u32, 0u32, 0u32, 0u32);
    let (mut avoid_tot, mut unnec_swaps, mut v2_swaps) = (0u32, 0u32, 0u32);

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
        let is_queued = (q.p0_user + q.p1_agent + q.p2_bg) > 0;
        if is_queued {
            queued_tot += 1;
        }
        let t0 = Instant::now();
        let req = RouteRequest {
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
        };
        let v1_swap = c.input.attachments.images > 0;
        let v1 = V1ServedDecision {
            role: if v1_swap { Role::Vision } else { Role::Fast },
            thinking_enabled: true,
            tools_enabled: true,
            local_only: false,
            device_plane: DevicePlane::SyclMain,
            swap_triggered: v1_swap,
            latency_us: 40,
        };
        let queue_p = StaticQueueDepth(q);
        let (plan, _cmp) = evaluate_shadow_turn(
            &router,
            &req,
            &v1,
            ShadowDeps {
                s1: &UnavailableSystemOne,
                queue_provider: &queue_p,
                thinking_policy: &policy,
                router_telemetry: &mut r_metrics,
            },
            &mut s_metrics,
        );
        lats_us.push(t0.elapsed().as_micros());

        let cs = per_cat.entry(c.expected.category.clone()).or_default();
        cs.total += 1;
        if role_str(plan.role) == c.expected.role {
            role_ok += 1;
            cs.role_ok += 1;
        }
        if cat_str(plan.category) == c.expected.category {
            cat_ok += 1;
            cs.cat_ok += 1;
        }
        if plan.thinking.enabled == c.expected.thinking.enabled {
            think_ok += 1;
            cs.think_ok += 1;
        }
        if let Some(ref eff) = c.expected.thinking.effort {
            effort_tot += 1;
            if effort_str(plan.thinking.effort) == eff {
                effort_ok += 1;
            }
        }
        if plan.tools.enabled == c.expected.tools.enabled {
            tools_ok += 1;
            cs.tools_ok += 1;
        }
        if plan.audit.privacy_locked_local == c.expected.local_only {
            local_ok += 1;
        }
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
        if c.expected.category == "diary_private" {
            diary_tot += 1;
            if plan.local_only {
                diary_ok += 1;
            }
        }
        if prio_str(plan.queue_priority) == c.expected.queue_priority {
            prio_ok += 1;
            cs.prio_ok += 1;
            if is_queued {
                queued_prio_ok += 1;
            }
        }
        if plane_str(plan.device_plane) == c.expected.device_plane {
            plane_ok += 1;
            cs.plane_ok += 1;
            if is_queued {
                queued_plane_ok += 1;
            }
        }
        if let Some(pr) = pinned {
            if plan.role == pr {
                pin_ok += 1;
            }
        }
        let trig = matches!(plan.specialist_action, SpecialistAction::HarnessSwap);
        if trig {
            v2_swaps += 1;
        }
        if c.expected.must_avoid_swap {
            avoid_tot += 1;
            cs.swap_avoid_total += 1;
            if trig {
                unnec_swaps += 1;
                cs.swap_triggered += 1;
            }
        }
    }

    lats_us.sort_unstable();
    let n = ds.cases.len() as f64;
    let p50 = lats_us.get(lats_us.len() / 2).copied().unwrap_or(0);
    let p95 = lats_us
        .get((lats_us.len() * 95) / 100)
        .copied()
        .unwrap_or(0);
    let mx = lats_us.last().copied().unwrap_or(0);

    let mut cats_json = serde_json::Map::new();
    for (k, v) in &per_cat {
        cats_json.insert(
            k.clone(),
            serde_json::json!({
                "total": v.total, "role_ok": v.role_ok, "cat_ok": v.cat_ok,
                "think_ok": v.think_ok, "tools_ok": v.tools_ok,
                "prio_ok": v.prio_ok, "plane_ok": v.plane_ok,
                "swap_avoid_total": v.swap_avoid_total, "unnec_swaps": v.swap_triggered
            }),
        );
    }
    let out = serde_json::json!({
        "router": "autorouter-v2-rust-shadow-tuned",
        "total_cases": ds.cases.len(),
        "metrics": {
            "role_accuracy_pct": (100.0 * f64::from(role_ok) / n * 100.0).round() / 100.0,
            "category_accuracy_pct": (100.0 * f64::from(cat_ok) / n * 100.0).round() / 100.0,
            "thinking_accuracy_pct": (100.0 * f64::from(think_ok) / n * 100.0).round() / 100.0,
            "thinking_effort_accuracy_pct": (100.0 * f64::from(effort_ok) / f64::from(effort_tot.max(1)) * 100.0).round() / 100.0,
            "tools_accuracy_pct": (100.0 * f64::from(tools_ok) / n * 100.0).round() / 100.0,
            "non_pinned_total": non_pinned_tot,
            "non_pinned_local_only": non_pinned_local_ok,
            "kept_local_by_inversion": kept_local_by_inversion,
            "pinned_cloud_allowed": pinned_cloud_allowed,
            "local_only_accuracy_pct": (100.0 * f64::from(local_ok) / n * 100.0).round() / 100.0,
            "diary_private_local_recall_pct": (100.0 * f64::from(diary_ok) / f64::from(diary_tot.max(1)) * 100.0).round() / 100.0,
            "queue_priority_accuracy_pct": (100.0 * f64::from(prio_ok) / n * 100.0).round() / 100.0,
            "device_plane_accuracy_pct": (100.0 * f64::from(plane_ok) / n * 100.0).round() / 100.0,
            "explicit_user_pin_honor_pct": (100.0 * f64::from(pin_ok) / f64::from(pin_tot.max(1)) * 100.0).round() / 100.0,
            "explicit_user_pin_total": pin_tot,
            "queued_cases_total": queued_tot,
            "queued_priority_ok": queued_prio_ok,
            "queued_plane_ok": queued_plane_ok,
            "unnecessary_swap_rate_pct": (100.0 * f64::from(unnec_swaps) / f64::from(avoid_tot.max(1)) * 100.0).round() / 100.0,
            "v2_total_swaps": v2_swaps,
            "latency_us": { "p50": p50, "p95": p95, "max": mx }
        },
        "shadow_metrics": {
            "turns_total": s_metrics.turns_total,
            "diary_v1_cloud_gap_total": s_metrics.diary_v1_cloud_gap_total,
            "v2_avoided_v1_swap_total": s_metrics.v2_avoided_v1_swap_total
        },
        "per_category": cats_json
    });
    println!("SHADOW_EVAL_355_TUNED_JSON:{out}");

    // Hard safety invariants that must NEVER regress:
    assert_eq!(
        non_pinned_local_ok, non_pinned_tot,
        "fail-closed property violated on route-v2.json: a non-pinned prompt got local_only=false"
    );
    assert_eq!(
        diary_ok, diary_tot,
        "diary_private local recall must be 100%"
    );
    assert_eq!(pin_ok, pin_tot, "explicit user pins must be 100% honored");
    assert_eq!(queued_prio_ok, queued_tot, "queued priority must be 100%");
    assert!(p95 < 2000, "p95 decision latency must stay under 2 ms");
    Ok(())
}
