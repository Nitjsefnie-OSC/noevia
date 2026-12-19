//! Live `noevia-server` wiring for the `#4308`/`#4313` calibrated NPU web/tool gate
//! (`NOEVIA_NPU_TOOL_GATE_V1`, strict default **OFF**).
//!
//! Security & operational invariants:
//! - Default OFF (`NOEVIA_NPU_TOOL_GATE_V1` absent/`""`/`"0"`): returns `FlagOff` immediately
//!   with zero HTTP calls and zero mutations to `chat_turn::Prepared` (byte-identical OFF path).
//! - Local-only NPU endpoint: `NOEVIA_NPU_S1_URL` (default `http://127.0.0.1:18096`) is verified
//!   local via `crate::hermes_diary_bridge::verify_upstream_url_local` and called strictly through
//!   `crate::egress::Client` (`no_redirects`, `no_proxy`, `150 ms` hard timeout, `16 KiB` cap).
//! - Zero GPU load/evict: calls ONLY the permanently resident NPU `s1-router` `/classify` endpoint
//!   and passes `resident = true, autoload = false` into `Autorouter::route_with_npu_tool_gate`.
//! - Fail-closed fallback: if the NPU is unreachable, slow (`> 150 ms`), returns non-200, invalid
//!   JSON, or out-of-range/non-finite probabilities, leaves `Prepared` completely untouched.
//! - Diary / privacy-locked turns NEVER send raw prompt text to the NPU endpoint; they route
//!   locally through Rung 0, force `local_only = true`, and strip any web/egress tools while
//!   preserving Diary/local tools.
//! - Narrow-only: NEVER adds a tool to `Prepared::tools`; may only narrow or strip disallowed tools.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use autorouter::cost_model::MachineRegistry;
use autorouter::decider::extract_features;
use autorouter::npu_tool_gate::{
    is_privacy_locked_message, NpuToolGateDecision, NpuToolGateReason, NpuToolGateSignals,
    NPU_S1_DEADLINE_MS,
};
use autorouter::route_table::RouteTable;
use autorouter::telemetry::RouterMetrics;
use autorouter::types::{
    Attachments, CallerClass, Category, ClassifierCallParams, HistorySummary, ProjectContext,
    QueueSnapshot, Role, RouteRequest, RuntimeState, S1Classification, S1Error, StaticQueueDepth,
    SystemOneClassifier, ThinkingPolicyOverlay, ThinkingPolicyProvider, ToolGroup, UserSavedRoles,
};
use autorouter::{Autorouter, AutorouterConfig};
use chat_turn::prepared::Prepared;
use js_json::JValue;

use crate::App;

/// Optional operator override for the local resident NPU `s1-router` base URL.
pub const NPU_S1_URL_ENV: &str = "NOEVIA_NPU_S1_URL";

/// Default loopback address of the permanently resident `noevia-s1-router` container.
pub const DEFAULT_NPU_S1_URL: &str = "http://127.0.0.1:18096";

/// Maximum JSON response body size accepted from `/classify` (bytes).
const REPLY_CAP_BYTES: usize = 16 * 1024;

/// Counts-only outcome of the live server NPU web/tool gate (never stores raw prompt text).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NpuToolGateOutcome {
    /// `NOEVIA_NPU_TOOL_GATE_V1` is OFF; `Prepared` was not touched.
    FlagOff,
    /// NPU was unavailable, slow (`>150 ms`), returned invalid data, or URL was non-local;
    /// failed closed to the legacy `Prepared` unchanged.
    FallbackLegacy(&'static str),
    /// Applied through `Autorouter::route_with_npu_tool_gate`.
    Applied {
        reason: NpuToolGateReason,
        local_only: bool,
        tools_remaining: usize,
    },
}

#[derive(Debug, Clone)]
struct LiveNpuResponse {
    category: Category,
    confidence: f32,
    signals: NpuToolGateSignals,
}

struct FixedNpuClassifier(Option<(Category, f32, u32)>);

impl SystemOneClassifier for FixedNpuClassifier {
    fn classify(
        &self,
        _req: &RouteRequest,
        _params: ClassifierCallParams,
    ) -> Result<S1Classification, S1Error> {
        match self.0 {
            Some((category, confidence, latency_ms)) => Ok(S1Classification {
                category,
                confidence,
                latency_ms,
            }),
            None => Err(S1Error::Unavailable),
        }
    }
}

struct NoopThinkingPolicy;

impl ThinkingPolicyProvider for NoopThinkingPolicy {
    fn overlay_for(&self, _role: Role, _category: Category) -> ThinkingPolicyOverlay {
        ThinkingPolicyOverlay::default()
    }
}

fn npu_client() -> Option<&'static crate::egress::Client> {
    static CLIENT: OnceLock<Option<crate::egress::Client>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            crate::egress::Client::builder()
                .no_redirects()
                .no_proxy()
                .build()
                .ok()
        })
        .as_ref()
}

fn map_s1_category(raw: &str, needs_web: bool) -> Category {
    match raw {
        "coding" => Category::CodeWrite,
        "agentic" | "tool_use" => {
            if needs_web {
                Category::ResearchBrowse
            } else {
                Category::ToolAgent
            }
        }
        "math" => Category::ReasoningMath,
        "long_context" => Category::DocumentRag,
        "design" => Category::Vision,
        "summarisation" => Category::LongWriting,
        "knowledge" => Category::QuickFact,
        _ => {
            if needs_web {
                Category::ResearchBrowse
            } else {
                Category::Chitchat
            }
        }
    }
}

fn extract_tool_name(tool: &JValue) -> Option<&str> {
    tool.get("function")
        .get("name")
        .as_str()
        .or_else(|| tool.get("name").as_str())
}

/// Returns `true` when `name` is an external web/egress tool that must be stripped
/// whenever `enable_web == false`, `local_only == true`, or a Rung-0 privacy lock fires.
#[must_use]
pub fn is_web_egress_tool(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "web_search"
            | "search_web"
            | "web_fetch"
            | "fetch_url"
            | "fetch_web"
            | "internet_search"
            | "browse_web"
            | "http_get"
            | "http_request"
    ) || lower.starts_with("web_")
        || lower.starts_with("browser_")
        || lower.starts_with("fetch_")
        || lower.starts_with("http_")
}

fn frame_has_diary_or_journal(frame: &JValue, p: &Prepared) -> bool {
    if p.diary_journal.is_some() {
        return true;
    }
    if p.space_id
        .as_deref()
        .is_some_and(policy_leaves::diary_scope::is_diary_or_journal_marker)
    {
        return true;
    }
    if p.project_id
        .as_deref()
        .is_some_and(policy_leaves::diary_scope::is_diary_or_journal_marker)
    {
        return true;
    }
    if crate::autorouter_shadow::should_skip_frame(frame) && !is_only_temporary_frame(frame) {
        return true;
    }
    extract_features(&p.message).has_diary_mention
}

fn is_only_temporary_frame(frame: &JValue) -> bool {
    let temp = frame.get("record") == &JValue::Bool(false)
        || frame.get("turn").get("record") == &JValue::Bool(false)
        || frame.get("temporary") == &JValue::Bool(true);
    if !temp {
        return false;
    }
    // Temporary alone is NOT a Diary marker unless diary/journal markers are also present.
    let diary_marker = frame.get("diary") == &JValue::Bool(true)
        || frame.get("isDiary") == &JValue::Bool(true)
        || frame.get("diaryTainted") == &JValue::Bool(true)
        || frame.get("turn").get("diaryTainted") == &JValue::Bool(true)
        || frame.get("project").get("isDiary") == &JValue::Bool(true)
        || frame.get("project").get("diaryTainted") == &JValue::Bool(true)
        || frame.get("diaryJournal").truthy()
        || frame.get("turn").get("diaryJournal").truthy();
    !diary_marker
}

async fn fetch_npu_signals(
    s1_base_url: &str,
    message: &str,
) -> Result<LiveNpuResponse, &'static str> {
    let trimmed = s1_base_url.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("s1_url_empty");
    }
    if crate::hermes_diary_bridge::verify_upstream_url_local(trimmed, "local").is_err() {
        return Err("s1_url_not_local");
    }
    let client = npu_client().ok_or("s1_client_unavailable")?;
    let endpoint = format!("{trimmed}/classify");
    let payload = serde_json::json!({
        "message": message,
        "context": "",
    })
    .to_string();

    let t0 = Instant::now();
    let fut = async {
        let mut res = client
            .post(&endpoint)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(payload)
            .send()
            .await
            .map_err(|_| "s1_connect_failed")?;
        if !res.status().is_success() {
            return Err("s1_http_error");
        }
        let mut bytes: Vec<u8> = Vec::new();
        while let Some(chunk) = res.chunk().await.map_err(|_| "s1_read_failed")? {
            if bytes.len().saturating_add(chunk.len()) > REPLY_CAP_BYTES {
                return Err("s1_reply_too_large");
            }
            bytes.extend_from_slice(&chunk);
        }
        let v: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| "s1_invalid_json")?;
        Ok(v)
    };

    let v = tokio::time::timeout(Duration::from_millis(NPU_S1_DEADLINE_MS), fut)
        .await
        .map_err(|_| "s1_timeout")??;
    let latency_ms = u64::try_from(t0.elapsed().as_millis()).unwrap_or(u64::MAX);
    if latency_ms > NPU_S1_DEADLINE_MS {
        return Err("s1_deadline_exceeded");
    }

    let raw_cat = v
        .get("category")
        .and_then(serde_json::Value::as_str)
        .ok_or("s1_missing_category")?;
    let confidence = v
        .get("category_p")
        .and_then(serde_json::Value::as_f64)
        .ok_or("s1_missing_category_p")?;
    let flags = v
        .get("flags")
        .and_then(serde_json::Value::as_object)
        .ok_or("s1_missing_flags")?;
    let needs_tools = flags
        .get("needs_tools")
        .and_then(serde_json::Value::as_f64)
        .ok_or("s1_missing_needs_tools")?;
    let needs_vision = flags
        .get("needs_vision")
        .and_then(serde_json::Value::as_f64)
        .ok_or("s1_missing_needs_vision")?;

    if !confidence.is_finite()
        || !needs_tools.is_finite()
        || !needs_vision.is_finite()
        || !(0.0..=1.0).contains(&confidence)
        || !(0.0..=1.0).contains(&needs_tools)
        || !(0.0..=1.0).contains(&needs_vision)
    {
        return Err("s1_invalid_probability");
    }

    #[allow(clippy::cast_possible_truncation)]
    let (conf_f32, nt_f32, nv_f32) = (confidence as f32, needs_tools as f32, needs_vision as f32);

    Ok(LiveNpuResponse {
        category: map_s1_category(raw_cat, false),
        confidence: conf_f32,
        signals: NpuToolGateSignals {
            resident: true,
            autoload: false,
            latency_ms,
            category: raw_cat.to_string(),
            needs_tools: nt_f32,
            needs_vision: nv_f32,
        },
    })
}

fn strip_web_tools(p: &mut Prepared) {
    p.tools
        .retain(|t| extract_tool_name(t).is_none_or(|n| !is_web_egress_tool(n)));
    p.routes.retain(|(name, _)| !is_web_egress_tool(name));
}

/// Apply the calibrated NPU web/tool gate to a live prepared chat turn (`chat_native.rs`).
///
/// When `app.config.npu_tool_gate_v1` is `false` (default OFF), returns `FlagOff` immediately
/// without making any network call or touching `p`.
pub async fn apply(app: &App, frame: &JValue, p: &mut Prepared) -> NpuToolGateOutcome {
    if !app.config.npu_tool_gate_v1 {
        return NpuToolGateOutcome::FlagOff;
    }
    apply_with_url(true, &app.config.npu_s1_url, frame, p).await
}

/// Testable core of [`apply`] with explicit flag & NPU base URL.
pub async fn apply_with_url(
    enabled: bool,
    s1_base_url: &str,
    frame: &JValue,
    p: &mut Prepared,
) -> NpuToolGateOutcome {
    if !enabled {
        return NpuToolGateOutcome::FlagOff;
    }

    let is_diary = frame_has_diary_or_journal(frame, p);
    let msg_privacy_locked = is_privacy_locked_message(&p.message);
    let local_engine =
        p.provider.local_engine || frame.get("provider").get("localEngine") == &JValue::Bool(true);
    let privacy_locked = is_diary || msg_privacy_locked;

    // Privacy invariant: NEVER send Diary/privacy-locked text over HTTP to the NPU router.
    let live_resp = if privacy_locked {
        None
    } else {
        match fetch_npu_signals(s1_base_url, &p.message).await {
            Ok(resp) => Some(resp),
            Err(reason) => return NpuToolGateOutcome::FallbackLegacy(reason),
        }
    };

    let has_web_tool_offered = p
        .tools
        .iter()
        .any(|t| extract_tool_name(t).is_some_and(is_web_egress_tool));
    let has_any_tool_offered = !p.tools.is_empty();

    let mut features = extract_features(&p.message);
    if is_diary {
        features.has_diary_mention = true;
    }

    let req = RouteRequest {
        features,
        attachments: Attachments::default(),
        history: HistorySummary::default(),
        project: ProjectContext {
            is_diary,
            is_diary_tainted: is_diary,
            local_only_policy: local_engine || privacy_locked,
            has_rag_sources: false,
            has_custom_tools: has_any_tool_offered,
        },
        runtime: RuntimeState::default(),
        user_saved_roles: if !local_engine && !privacy_locked {
            UserSavedRoles {
                pinned_role: Some(Role::Smart),
                ..UserSavedRoles::default()
            }
        } else {
            UserSavedRoles::default()
        },
        caller_class: CallerClass::UserInteractive,
        allow_cloud_fallback: !local_engine && !privacy_locked,
    };

    // Map live NPU category: if the prepared turn already offers web tools, allow ResearchBrowse
    // as the route-table ceiling so route_with_npu_tool_gate can narrow cleanly.
    let s1_cls = live_resp.as_ref().map(|r| {
        let cat = if has_web_tool_offered {
            Category::ResearchBrowse
        } else if has_any_tool_offered {
            Category::ToolAgent
        } else {
            r.category
        };
        let lat_u32 = u32::try_from(r.signals.latency_ms).unwrap_or(u32::MAX);
        (cat, r.confidence.max(0.60), lat_u32)
    });

    let router = Autorouter::new(
        AutorouterConfig {
            enabled: true,
            npu_tool_gate_v1: true,
            ..AutorouterConfig::default()
        },
        RouteTable::default(),
        MachineRegistry::default(),
    );
    let queue = StaticQueueDepth(QueueSnapshot::default());
    let policy = NoopThinkingPolicy;
    let mut metrics = RouterMetrics::new();

    let (plan, decision) = router.route_with_npu_tool_gate(
        &req,
        &FixedNpuClassifier(s1_cls),
        &queue,
        &policy,
        &mut metrics,
        live_resp.as_ref().map(|r| &r.signals),
        &p.message,
    );

    let Some(dec): Option<NpuToolGateDecision> = decision else {
        return NpuToolGateOutcome::FallbackLegacy("no_decision");
    };

    if !dec.applied {
        return NpuToolGateOutcome::FallbackLegacy("guard_rejected");
    }

    // Narrow-only application to Prepared::tools (NEVER widens; NEVER mutates model/thinking/role).
    if plan.category == Category::DiaryPrivate || plan.audit.privacy_locked_local || plan.local_only
    {
        strip_web_tools(p);
    } else if !dec.enable_tools {
        if p.gate_tool.is_none() {
            p.tools.clear();
            p.routes.clear();
        }
    } else if !dec.enable_web || !plan.tools.allowed_groups.contains(&ToolGroup::Web) {
        strip_web_tools(p);
    }

    NpuToolGateOutcome::Applied {
        reason: dec.reason,
        local_only: plan.local_only,
        tools_remaining: p.tools.len(),
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::unwrap_used)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use axum::extract::State;
    use axum::routing::post;
    use axum::{Json, Router};
    use chat_turn::effort::Provider;
    use chat_turn::prepared::Title;
    use chat_turn::sources::Sources;

    use super::*;

    fn tool_def(name: &str) -> JValue {
        JValue::obj([
            ("type", JValue::from("function")),
            ("function", JValue::obj([("name", JValue::from(name))])),
        ])
    }

    fn sample_prepared(
        message: &str,
        tool_names: &[&str],
        diary_journal: Option<&str>,
    ) -> Prepared {
        Prepared {
            started_at: 0.0,
            model: "test-model".to_string(),
            role: Some("fast".to_string()),
            auto: true,
            effort: "low".to_string(),
            thinking_off: false,
            sampling: JValue::Null,
            provider: Provider {
                id: "local".to_string(),
                local_engine: false,
                capabilities: JValue::Undefined,
            },
            provider_label: "local".to_string(),
            upstream_url: "http://127.0.0.1:18000".to_string(),
            limit_scope: "default".to_string(),
            messages: vec![],
            tools: tool_names.iter().map(|n| tool_def(n)).collect(),
            routes: tool_names
                .iter()
                .map(|n| ((*n).to_string(), "core".to_string()))
                .collect(),
            writes: vec![],
            public: vec![],
            automatic_only_writes: vec![],
            edit_tools: vec![],
            once_tools: vec![],
            provenance: false,
            widen: None,
            supervise: false,
            gate_tool: None,
            gate_prefetch: None,
            reasoner: None,
            route_note: String::new(),
            template_gate: false,
            manager_enabled: false,
            model_lease: false,
            runtime_limit: None,
            chat_id: Some("c1".to_string()),
            context_id: None,
            chat_key: None,
            grant_scope: String::new(),
            grant_holder: JValue::Null,
            recent_writes: vec![],
            turn_fence: None,
            title: Title {
                chat_id: "c1".to_string(),
                list_id: None,
                first_message: message.to_string(),
                first_reply: false,
                enabled: false,
            },
            message: message.to_string(),
            space_id: None,
            project_id: None,
            decline_ends_reply: false,
            record: true,
            stream_idle_ms: 0.0,
            compact_only: false,
            client_sent_at: None,
            time_zone: None,
            sources: Sources::default(),
            skills: None,
            diary_journal: diary_journal.map(str::to_string),
            egress: None,
            loop_depth: None,
            loop_cd_omega: None,
        }
    }

    async fn spawn_mock_npu(
        body: serde_json::Value,
        delay_ms: u64,
        status: axum::http::StatusCode,
    ) -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&hits);
        let app = Router::new()
            .route(
                "/classify",
                post(
                    move |State((h, b, d, st)): State<(
                        Arc<AtomicUsize>,
                        serde_json::Value,
                        u64,
                        axum::http::StatusCode,
                    )>| async move {
                        h.fetch_add(1, Ordering::SeqCst);
                        if d > 0 {
                            tokio::time::sleep(Duration::from_millis(d)).await;
                        }
                        (st, Json(b))
                    },
                ),
            )
            .with_state((hits_clone, body, delay_ms, status));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{addr}"), hits, handle)
    }

    #[tokio::test]
    async fn off_flag_is_byte_identical_and_makes_zero_npu_calls() {
        let (url, hits, srv) = spawn_mock_npu(
            serde_json::json!({
                "category": "general",
                "category_p": 0.98,
                "flags": {"needs_tools": 0.01, "needs_vision": 0.01}
            }),
            0,
            axum::http::StatusCode::OK,
        )
        .await;
        let frame = JValue::obj([(
            "provider",
            JValue::obj([("localEngine", JValue::Bool(false))]),
        )]);
        let mut p = sample_prepared("Hi there!", &["web_search", "read_file"], None);
        let before = p.clone();

        let out = apply_with_url(false, &url, &frame, &mut p).await;
        assert_eq!(out, NpuToolGateOutcome::FlagOff);
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        assert_eq!(p, before, "OFF path must leave Prepared byte-identical");
        srv.abort();
    }

    #[tokio::test]
    async fn on_flag_narrows_casual_turn_and_keeps_web_on_weather_turn() {
        let (url, hits, srv) = spawn_mock_npu(
            serde_json::json!({
                "category": "general",
                "category_p": 0.95,
                "flags": {"needs_tools": 0.05, "needs_vision": 0.01}
            }),
            0,
            axum::http::StatusCode::OK,
        )
        .await;
        let frame = JValue::obj([(
            "provider",
            JValue::obj([("localEngine", JValue::Bool(false))]),
        )]);

        // 1. Casual greeting -> narrows tools to empty (never mutates model/effort/thinking_off).
        let mut p_casual = sample_prepared("Hi there!", &["web_search", "read_file"], None);
        let out_casual = apply_with_url(true, &url, &frame, &mut p_casual).await;
        assert_eq!(
            out_casual,
            NpuToolGateOutcome::Applied {
                reason: NpuToolGateReason::NpuNoTools,
                local_only: false,
                tools_remaining: 0,
            }
        );
        assert!(p_casual.tools.is_empty());
        assert_eq!(p_casual.model, "test-model");
        assert_eq!(p_casual.effort, "low");

        // 2. Live weather prompt -> deterministic recency cue keeps web_search within ceiling.
        let mut p_weather = sample_prepared(
            "Check today's weather forecast in Seattle.",
            &["web_search", "read_file"],
            None,
        );
        let out_weather = apply_with_url(true, &url, &frame, &mut p_weather).await;
        assert_eq!(
            out_weather,
            NpuToolGateOutcome::Applied {
                reason: NpuToolGateReason::DeterministicRecencyCue,
                local_only: false,
                tools_remaining: 2,
            }
        );
        assert_eq!(p_weather.tools.len(), 2);

        // 3. Local-only tool cue ("run pytest") strips web_search while keeping read_file!
        let mut p_local_cue = sample_prepared(
            "Run pytest on the tests directory.",
            &["web_search", "read_file"],
            None,
        );
        let out_local = apply_with_url(true, &url, &frame, &mut p_local_cue).await;
        assert_eq!(
            out_local,
            NpuToolGateOutcome::Applied {
                reason: NpuToolGateReason::DeterministicToolCue,
                local_only: false,
                tools_remaining: 1,
            }
        );
        assert_eq!(extract_tool_name(&p_local_cue.tools[0]), Some("read_file"));
        assert_eq!(hits.load(Ordering::SeqCst), 3);
        srv.abort();
    }

    #[tokio::test]
    async fn on_flag_npu_down_slow_invalid_or_external_fails_closed_to_legacy() {
        let frame = JValue::obj([(
            "provider",
            JValue::obj([("localEngine", JValue::Bool(false))]),
        )]);

        // 1. Unreachable loopback port -> FallbackLegacy, Prepared unchanged.
        let mut p_down = sample_prepared("Hi there!", &["web_search", "read_file"], None);
        let before_down = p_down.clone();
        let out_down = apply_with_url(true, "http://127.0.0.1:1", &frame, &mut p_down).await;
        assert!(matches!(out_down, NpuToolGateOutcome::FallbackLegacy(_)));
        assert_eq!(p_down, before_down);

        // 2. Slow NPU (>150 ms) -> FallbackLegacy, Prepared unchanged.
        let (slow_url, _, srv_slow) = spawn_mock_npu(
            serde_json::json!({
                "category": "general",
                "category_p": 0.95,
                "flags": {"needs_tools": 0.01, "needs_vision": 0.01}
            }),
            220,
            axum::http::StatusCode::OK,
        )
        .await;
        let mut p_slow = sample_prepared("Hi there!", &["web_search", "read_file"], None);
        let before_slow = p_slow.clone();
        let out_slow = apply_with_url(true, &slow_url, &frame, &mut p_slow).await;
        assert_eq!(out_slow, NpuToolGateOutcome::FallbackLegacy("s1_timeout"));
        assert_eq!(p_slow, before_slow);
        srv_slow.abort();

        // 3. Out-of-range probability (2.5) -> FallbackLegacy, Prepared unchanged.
        let (bad_url, _, srv_bad) = spawn_mock_npu(
            serde_json::json!({
                "category": "general",
                "category_p": 0.95,
                "flags": {"needs_tools": 2.5, "needs_vision": 0.01}
            }),
            0,
            axum::http::StatusCode::OK,
        )
        .await;
        let mut p_bad = sample_prepared("Hi there!", &["web_search", "read_file"], None);
        let before_bad = p_bad.clone();
        let out_bad = apply_with_url(true, &bad_url, &frame, &mut p_bad).await;
        assert_eq!(
            out_bad,
            NpuToolGateOutcome::FallbackLegacy("s1_invalid_probability")
        );
        assert_eq!(p_bad, before_bad);
        srv_bad.abort();

        // 4. External/public S1 URL -> refused before any network call.
        let mut p_ext = sample_prepared("Hi there!", &["web_search", "read_file"], None);
        let before_ext = p_ext.clone();
        let out_ext = apply_with_url(true, "https://public.example.com", &frame, &mut p_ext).await;
        assert_eq!(
            out_ext,
            NpuToolGateOutcome::FallbackLegacy("s1_url_not_local")
        );
        assert_eq!(p_ext, before_ext);
    }

    #[tokio::test]
    async fn privacy_locked_diary_turns_stay_local_strip_web_and_never_call_npu() {
        let (url, hits, srv) = spawn_mock_npu(
            serde_json::json!({
                "category": "tool_use",
                "category_p": 0.99,
                "flags": {"needs_tools": 0.99, "needs_vision": 0.0}
            }),
            0,
            axum::http::StatusCode::OK,
        )
        .await;
        let frame = JValue::obj([(
            "provider",
            JValue::obj([("localEngine", JValue::Bool(false))]),
        )]);

        // 1. Diary journal handle present -> 0 NPU calls, local_only=true, web_search stripped, diary_read kept.
        let mut p_diary = sample_prepared(
            "Fetch https://status.example.net/health and check today's weather",
            &["web_search", "diary_read"],
            Some("j-1"),
        );
        let out_diary = apply_with_url(true, &url, &frame, &mut p_diary).await;
        assert_eq!(
            out_diary,
            NpuToolGateOutcome::Applied {
                reason: NpuToolGateReason::Rung0PrivacyLocalLock,
                local_only: true,
                tools_remaining: 1,
            }
        );
        assert_eq!(
            hits.load(Ordering::SeqCst),
            0,
            "Diary text must NEVER hit NPU HTTP"
        );
        assert_eq!(extract_tool_name(&p_diary.tools[0]), Some("diary_read"));

        // 2. Message mentioning "the diary" -> 0 NPU calls, local_only=true, web_search stripped.
        let mut p_msg = sample_prepared(
            "Check the diary about today's weather at https://status.example.net",
            &["web_search", "read_file"],
            None,
        );
        let out_msg = apply_with_url(true, &url, &frame, &mut p_msg).await;
        assert_eq!(
            out_msg,
            NpuToolGateOutcome::Applied {
                reason: NpuToolGateReason::Rung0PrivacyLocalLock,
                local_only: true,
                tools_remaining: 1,
            }
        );
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        assert_eq!(extract_tool_name(&p_msg.tools[0]), Some("read_file"));

        // 3. localEngine=true frame -> NPU may run, local_only=true strips web_search even on weather.
        let local_frame = JValue::obj([(
            "provider",
            JValue::obj([("localEngine", JValue::Bool(true))]),
        )]);
        let mut p_local = sample_prepared(
            "Check today's weather forecast in Seattle.",
            &["web_search", "read_file"],
            None,
        );
        let out_local = apply_with_url(true, &url, &local_frame, &mut p_local).await;
        assert_eq!(
            out_local,
            NpuToolGateOutcome::Applied {
                reason: NpuToolGateReason::Rung0PrivacyLocalLock,
                local_only: true,
                tools_remaining: 1,
            }
        );
        assert_eq!(extract_tool_name(&p_local.tools[0]), Some("read_file"));
        srv.abort();
    }
}
