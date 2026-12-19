//! Fire-and-forget Autorouter v2.1 shadow-mode hook for `noevia-server` (PR4).
//!
//! L2-agreed invariants:
//! 1. Strictly fire-and-forget: bounded `mpsc` channel (`try_send`, drops when full),
//!    background `tokio::spawn` worker, zero `.await` on the turn path.
//! 2. Default-OFF `NOEVIA_AUTOROUTER_V2_SHADOW` parsed as a strict `Config` bool.
//! 3. Counts-only telemetry, and skips the hook ENTIRELY for Diary-tainted chats,
//!    Diary/journal chats (`turn.spaceId`, `diaryJournal`, `cowork-diary-extras`),
//!    and temporary (`record: false`) chats.
//! 4. Never mutates the served v1 turn plan or `&frame`.

use autorouter::decider::extract_features;
use autorouter::shadow::{evaluate_shadow_turn, ShadowDeps, ShadowMetrics, V1ServedDecision};
use autorouter::telemetry::RouterMetrics;
use autorouter::types::{
    Attachments, CallerClass, DevicePlane, HistorySummary, MessageFeatures, ProjectContext,
    QueueSnapshot, Role, RouteRequest, RuntimeState, StaticQueueDepth, ThinkingEffort,
    ThinkingPolicyOverlay, ThinkingPolicyProvider, UserSavedRoles,
};
use autorouter::{Autorouter, UnavailableSystemOne};
use js_json::JValue;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use tokio::sync::mpsc;

/// Strict environment flag enabling shadow mode (`"1"` = on, absent/`"0"` = off).
pub const SWITCH: &str = "NOEVIA_AUTOROUTER_V2_SHADOW";

/// Bounded shadow queue capacity; excess turns are dropped immediately without blocking.
const CHANNEL_CAPACITY: usize = 64;

/// Emit one counts-only summary line to the server log every N processed shadow turns.
pub const LOG_INTERVAL_TURNS: u64 = 25;

/// Counts-only readout snapshot for PR5 switch-on evaluation (zero prompt text, Diary never counted).
#[derive(Debug, Clone, serde::Serialize)]
pub struct ShadowReadout {
    pub enabled: bool,
    pub turns_total: u64,
    pub role_agreed_total: u64,
    pub role_disagreed_total: u64,
    pub role_agreement_pct: f64,
    pub thinking_agreement_pct: f64,
    pub tools_agreement_pct: f64,
    pub local_only_agreement_pct: f64,
    pub diary_v1_cloud_gap_total: u64,
    pub v2_avoided_v1_swap_total: u64,
    pub v2_extra_swap_total: u64,
    pub net_swaps_saved: i64,
    pub v2_latency_p50_us: u32,
    pub v2_latency_p95_us: u32,
    pub dropped_full_total: u64,
    pub category_counts: std::collections::BTreeMap<autorouter::types::Category, u64>,
    pub rung_counts: std::collections::BTreeMap<autorouter::types::Rung, u64>,
    pub role_pair_counts: std::collections::BTreeMap<String, u64>,
}

/// Build a counts-only readout from `ShadowMetrics` and `dropped_full_total`.
#[must_use]
pub fn build_readout(enabled: bool, sm: &ShadowMetrics, dropped_full: u64) -> ShadowReadout {
    let summary = sm.summary();
    ShadowReadout {
        enabled,
        turns_total: sm.turns_total,
        role_agreed_total: sm.role_agreed_total,
        role_disagreed_total: sm.turns_total.saturating_sub(sm.role_agreed_total),
        role_agreement_pct: summary.role_agreement_pct,
        thinking_agreement_pct: summary.thinking_agreement_pct,
        tools_agreement_pct: summary.tools_agreement_pct,
        local_only_agreement_pct: summary.local_only_agreement_pct,
        diary_v1_cloud_gap_total: sm.diary_v1_cloud_gap_total,
        v2_avoided_v1_swap_total: sm.v2_avoided_v1_swap_total,
        v2_extra_swap_total: sm.v2_extra_swap_total,
        net_swaps_saved: summary.net_swaps_saved,
        v2_latency_p50_us: summary.v2_latency_p50_us,
        v2_latency_p95_us: summary.v2_latency_p95_us,
        dropped_full_total: dropped_full,
        category_counts: sm.category_counts.clone(),
        rung_counts: sm.rung_counts.clone(),
        role_pair_counts: sm.role_pair_counts.clone(),
    }
}

/// Format one counts-only JSON log line (zero prompt text) for server logs.
#[must_use]
pub fn format_counts_log_line(sm: &ShadowMetrics, dropped_full: u64) -> Option<String> {
    let readout = build_readout(true, sm, dropped_full);
    serde_json::to_string(&readout)
        .ok()
        .map(|json| format!("autorouter_v2_shadow_counts {json}"))
}

/// Read-only, counts-only snapshot of the process-wide shadow counters.
#[must_use]
pub fn snapshot_counts(enabled: bool) -> ShadowReadout {
    let state = global_state();
    let dropped = state.dropped_full_total.load(Ordering::Relaxed);
    match state.shadow_metrics.lock() {
        Ok(sm) => build_readout(enabled, &sm, dropped),
        Err(_) => build_readout(enabled, &ShadowMetrics::new(), dropped),
    }
}

/// Counts-only shadow work item — NEVER carries raw prompt text.
#[derive(Debug, Clone)]
pub struct ShadowWorkItem {
    pub req: RouteRequest,
    pub v1_served: V1ServedDecision,
    pub thinking_off_roles: Vec<Role>,
}

struct ServerThinkingPolicy {
    force_off_roles: Vec<Role>,
}

impl ThinkingPolicyProvider for ServerThinkingPolicy {
    fn overlay_for(
        &self,
        role: Role,
        _category: autorouter::types::Category,
    ) -> ThinkingPolicyOverlay {
        if self.force_off_roles.contains(&role) {
            ThinkingPolicyOverlay {
                force_off_roles: self.force_off_roles.clone(),
                max_effort_override: Some(ThinkingEffort::None),
            }
        } else {
            ThinkingPolicyOverlay::default()
        }
    }
}

struct ShadowState {
    router_metrics: Mutex<RouterMetrics>,
    shadow_metrics: Mutex<ShadowMetrics>,
    dropped_full_total: AtomicU64,
}

impl ShadowState {
    fn new() -> Self {
        Self {
            router_metrics: Mutex::new(RouterMetrics::new()),
            shadow_metrics: Mutex::new(ShadowMetrics::new()),
            dropped_full_total: AtomicU64::new(0),
        }
    }

    fn process(&self, item: ShadowWorkItem) {
        let router = Autorouter::default();
        let queue = StaticQueueDepth(QueueSnapshot::default());
        let policy = ServerThinkingPolicy {
            force_off_roles: item.thinking_off_roles,
        };
        if let (Ok(mut rm), Ok(mut sm)) = (self.router_metrics.lock(), self.shadow_metrics.lock()) {
            let _ = evaluate_shadow_turn(
                &router,
                &item.req,
                &item.v1_served,
                ShadowDeps {
                    s1: &UnavailableSystemOne,
                    queue_provider: &queue,
                    thinking_policy: &policy,
                    router_telemetry: &mut *rm,
                },
                &mut sm,
            );
            if sm.turns_total > 0 && sm.turns_total % LOG_INTERVAL_TURNS == 0 {
                let dropped = self.dropped_full_total.load(Ordering::Relaxed);
                if let Some(line) = format_counts_log_line(&sm, dropped) {
                    eprintln!("{line}");
                }
            }
        }
    }
}

fn global_state() -> &'static ShadowState {
    static STATE: OnceLock<ShadowState> = OnceLock::new();
    STATE.get_or_init(ShadowState::new)
}

fn global_sender() -> &'static mpsc::Sender<ShadowWorkItem> {
    static TX: OnceLock<mpsc::Sender<ShadowWorkItem>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, mut rx) = mpsc::channel::<ShadowWorkItem>(CHANNEL_CAPACITY);
        let state = global_state();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                while let Some(item) = rx.recv().await {
                    state.process(item);
                }
            });
        }
        tx
    })
}

/// Number of shadow work items dropped because the bounded channel was full.
#[must_use]
pub fn dropped_full_total() -> u64 {
    global_state().dropped_full_total.load(Ordering::Relaxed)
}

fn str_is_diary_or_journal(val: &JValue) -> bool {
    val.as_str()
        .is_some_and(policy_leaves::diary_scope::is_diary_or_journal_marker)
}

pub(crate) fn is_diary_or_journal_frame(frame: &JValue, features: &MessageFeatures) -> bool {
    if features.has_diary_mention {
        return true;
    }

    // Production markers: turn.spaceId / spaceId, turn.diaryJournal / diaryJournal,
    // project.id / projectId / turn.projectId == "cowork-diary-extras".
    if str_is_diary_or_journal(frame.get("turn").get("spaceId"))
        || str_is_diary_or_journal(frame.get("spaceId"))
        || str_is_diary_or_journal(frame.get("project").get("id"))
        || str_is_diary_or_journal(frame.get("projectId"))
        || str_is_diary_or_journal(frame.get("turn").get("projectId"))
        || str_is_diary_or_journal(frame.get("space"))
        || str_is_diary_or_journal(frame.get("chat").get("space"))
        || str_is_diary_or_journal(frame.get("project").get("space"))
        || str_is_diary_or_journal(frame.get("project").get("kind"))
    {
        return true;
    }

    if frame.get("diaryJournal").truthy() || frame.get("turn").get("diaryJournal").truthy() {
        return true;
    }

    frame.get("diary") == &JValue::Bool(true)
        || frame.get("isDiary") == &JValue::Bool(true)
        || frame.get("diaryTainted") == &JValue::Bool(true)
        || frame.get("turn").get("diaryTainted") == &JValue::Bool(true)
        || frame.get("project").get("isDiary") == &JValue::Bool(true)
        || frame.get("project").get("diaryTainted") == &JValue::Bool(true)
}

fn is_temporary_frame(frame: &JValue) -> bool {
    frame.get("record") == &JValue::Bool(false)
        || frame.get("turn").get("record") == &JValue::Bool(false)
        || frame.get("temporary") == &JValue::Bool(true)
}

/// Returns `true` when the frame MUST be skipped entirely by shadow mode:
/// - Temporary chats (`record: false` on frame or `turn`)
/// - Diary / journal / Diary-tainted chats (production `turn.spaceId`, `diaryJournal`,
///   `cowork-diary-extras`, taint flags, or message mention)
#[must_use]
pub fn should_skip_frame(frame: &JValue) -> bool {
    if is_temporary_frame(frame) {
        return true;
    }
    let text = frame.get("turn").get("message").as_str().unwrap_or("");
    let features = extract_features(text);
    is_diary_or_journal_frame(frame, &features)
}

/// Extract a counts-only `ShadowWorkItem` from `&frame`, returning `None` if the frame
/// must be skipped (Diary, Diary-tainted, journal, or temporary `record: false`).
#[must_use]
pub fn build_work_item(
    frame: &JValue,
    thinking_off_role_names: &[String],
) -> Option<ShadowWorkItem> {
    if is_temporary_frame(frame) {
        return None;
    }

    let text = frame.get("turn").get("message").as_str().unwrap_or("");
    let features = extract_features(text);
    let diary_flag = is_diary_or_journal_frame(frame, &features);
    if diary_flag {
        return None;
    }

    let has_images = match frame.get("messages") {
        JValue::Arr(list) => list.iter().any(|m| match m.get("content") {
            JValue::Arr(parts) => parts
                .iter()
                .any(|p| p.get("type").as_str().is_some_and(|t| t.contains("image"))),
            _ => false,
        }),
        _ => false,
    };

    let v1_role = parse_role(frame.get("role").as_str()).unwrap_or(Role::Fast);
    let local_engine = frame.get("provider").get("localEngine") == &JValue::Bool(true);
    let needs_tools = frame.get("gate").get("tool").as_str().is_some();

    let req = RouteRequest {
        features,
        attachments: Attachments {
            images: u8::from(has_images),
            audio: 0,
            docs: 0,
            total_doc_tokens_est: 0,
        },
        history: HistorySummary::default(),
        project: ProjectContext {
            is_diary: diary_flag,
            is_diary_tainted: diary_flag,
            local_only_policy: local_engine,
            has_rag_sources: false,
            has_custom_tools: needs_tools,
        },
        runtime: RuntimeState::default(),
        user_saved_roles: UserSavedRoles::default(),
        caller_class: CallerClass::UserInteractive,
        allow_cloud_fallback: !local_engine,
    };

    let v1_served = V1ServedDecision {
        role: v1_role,
        thinking_enabled: !thinking_off_role_names
            .iter()
            .any(|r| r.eq_ignore_ascii_case(v1_role.as_str())),
        tools_enabled: needs_tools,
        local_only: local_engine,
        device_plane: DevicePlane::SyclMain,
        swap_triggered: false,
        latency_us: 0,
    };

    let thinking_off_roles = thinking_off_role_names
        .iter()
        .filter_map(|name| parse_role(Some(name.as_str())))
        .collect();

    Some(ShadowWorkItem {
        req,
        v1_served,
        thinking_off_roles,
    })
}

fn enqueue_if_enabled(
    enabled: bool,
    frame: &JValue,
    thinking_off_role_names: &[String],
    tx: &mpsc::Sender<ShadowWorkItem>,
    dropped_full_total: &AtomicU64,
) {
    if !enabled {
        return;
    }
    let Some(item) = build_work_item(frame, thinking_off_role_names) else {
        return;
    };
    if let Err(mpsc::error::TrySendError::Full(_)) = tx.try_send(item) {
        dropped_full_total.fetch_add(1, Ordering::Relaxed);
    }
}

/// Non-blocking, fire-and-forget shadow hook called from `chat_native.rs`.
///
/// When `NOEVIA_AUTOROUTER_V2_SHADOW` is off, returns immediately before inspecting `&frame`
/// or running `extract_features` / `should_skip_frame` (OFF = zero work).
pub fn spawn(app: &crate::App, frame: &JValue) {
    if !app.config.autorouter_v2_shadow {
        return;
    }
    enqueue_if_enabled(
        true,
        frame,
        &app.config.thinking_off_roles,
        global_sender(),
        &global_state().dropped_full_total,
    );
}

fn parse_role(raw: Option<&str>) -> Option<Role> {
    match raw {
        Some("fast") => Some(Role::Fast),
        Some("smart") => Some(Role::Smart),
        Some("code") => Some(Role::Code),
        Some("creative") => Some(Role::Creative),
        Some("vision") => Some(Role::Vision),
        Some("background_cpu") => Some(Role::BackgroundCpu),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prod_frame(
        turn_extra: Vec<(&str, JValue)>,
        top_extra: Vec<(&str, JValue)>,
        message: &str,
    ) -> JValue {
        let mut turn_fields = vec![("message", JValue::from(message))];
        turn_fields.extend(turn_extra);
        let mut top_fields = vec![
            ("role", JValue::from("fast")),
            ("turn", JValue::obj(turn_fields)),
            (
                "provider",
                JValue::obj([("localEngine", JValue::Bool(true))]),
            ),
        ];
        top_fields.extend(top_extra);
        JValue::obj(top_fields)
    }

    #[test]
    fn diary_and_temporary_production_frames_emit_nothing_end_to_end() {
        let (tx, mut rx) = mpsc::channel::<ShadowWorkItem>(8);
        let dropped = AtomicU64::new(0);
        let state = ShadowState::new();
        let off_roles = vec!["fast".to_owned()];

        let skipped_frames = vec![
            // Production Diary spaceId with completely neutral message + record: true
            prod_frame(
                vec![
                    ("spaceId", JValue::from("diary/2026")),
                    ("record", JValue::Bool(true)),
                ],
                vec![("record", JValue::Bool(true))],
                "Summarize my week",
            ),
            // NEL / invisible / full-width Diary and journal look-alikes (#4222)
            prod_frame(
                vec![("spaceId", JValue::from("\u{0085}Diary-notes"))],
                vec![("record", JValue::Bool(true))],
                "Summarize my week",
            ),
            prod_frame(
                vec![("spaceId", JValue::from("\u{200B}Diary"))],
                vec![("record", JValue::Bool(true))],
                "Summarize my week",
            ),
            prod_frame(
                vec![(
                    "spaceId",
                    JValue::from("\u{FF24}\u{FF29}\u{FF21}\u{FF32}\u{FF39}"),
                )],
                vec![("record", JValue::Bool(true))],
                "Summarize my week",
            ),
            prod_frame(
                vec![("spaceId", JValue::from("\u{0085}Journal-2026"))],
                vec![("record", JValue::Bool(true))],
                "Evening notes",
            ),
            // Production journal spaceId with neutral message
            prod_frame(
                vec![("spaceId", JValue::from("journal"))],
                vec![("record", JValue::Bool(true))],
                "Evening notes",
            ),
            // Production Diary extras project id (cowork-diary-extras) with neutral message
            prod_frame(
                vec![("projectId", JValue::from("cowork-diary-extras"))],
                vec![
                    (
                        "project",
                        JValue::obj([("id", JValue::from("cowork-diary-extras"))]),
                    ),
                    ("record", JValue::Bool(true)),
                ],
                "Reflect on recent events",
            ),
            // Production diaryJournal handle on frame
            prod_frame(
                vec![],
                vec![(
                    "diaryJournal",
                    JValue::obj([("handle", JValue::from("h1"))]),
                )],
                "Summarize my week",
            ),
            // Temporary chat: top-level record: false
            prod_frame(vec![], vec![("record", JValue::Bool(false))], "Hello world"),
            // Temporary chat: turn.record: false
            prod_frame(vec![("record", JValue::Bool(false))], vec![], "Hello world"),
            // Explicit diary mention in message
            prod_frame(
                vec![],
                vec![("record", JValue::Bool(true))],
                "Summarize the diary",
            ),
        ];

        // Exercise the exact enqueue gate used by spawn() with enabled = true.
        for frame in &skipped_frames {
            assert!(should_skip_frame(frame));
            enqueue_if_enabled(true, frame, &off_roles, &tx, &dropped);
        }

        // Also verify disabled flag emits nothing even for a normal frame.
        let normal = prod_frame(
            vec![("spaceId", JValue::from("free"))],
            vec![("record", JValue::Bool(true))],
            "What is the capital of Norway?",
        );
        enqueue_if_enabled(false, &normal, &off_roles, &tx, &dropped);

        assert!(
            rx.try_recv().is_err(),
            "Diary, temporary, and disabled-flag turns must enqueue nothing"
        );
        let turns = state
            .shadow_metrics
            .lock()
            .map(|m| m.turns_total)
            .unwrap_or(u64::MAX);
        assert_eq!(turns, 0);
        assert_eq!(dropped.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn normal_frame_enqueues_counts_only_and_drops_when_channel_full() {
        let (tx, mut rx) = mpsc::channel::<ShadowWorkItem>(1);
        let dropped = AtomicU64::new(0);
        let state = ShadowState::new();
        let off_roles = vec!["fast".to_owned()];
        let sentinel = "PRIVATE_TEXT_SENTINEL_776655";
        let frame = prod_frame(
            vec![("spaceId", JValue::from("free"))],
            vec![("record", JValue::Bool(true))],
            &format!("What is the capital of Norway? {sentinel}"),
        );

        assert!(!should_skip_frame(&frame));
        // 1st enqueue succeeds; 2nd drops because capacity is 1.
        enqueue_if_enabled(true, &frame, &off_roles, &tx, &dropped);
        enqueue_if_enabled(true, &frame, &off_roles, &tx, &dropped);
        assert_eq!(dropped.load(Ordering::Relaxed), 1);

        let received = rx.try_recv();
        assert!(received.is_ok());
        if let Ok(item) = received {
            assert!(
                !format!("{item:?}").contains(sentinel),
                "ShadowWorkItem itself must never carry raw prompt text"
            );
            state.process(item);
        }

        let (turns, json_ok, leaked) = state
            .shadow_metrics
            .lock()
            .map(|m| {
                let s = serde_json::to_string(&*m);
                let ok = s.is_ok();
                let leak = s.unwrap_or_default().contains(sentinel);
                (m.turns_total, ok, leak)
            })
            .unwrap_or((0, false, true));
        assert_eq!(turns, 1);
        assert!(json_ok);
        assert!(!leaked);
    }

    #[test]
    fn periodic_counts_log_line_exposes_agree_disagree_categories_and_drops_with_zero_text() {
        let state = ShadowState::new();
        let off_roles = vec!["fast".to_owned()];
        let sentinel = "SHADOW_LOG_SENTINEL_443322";

        // 1 normal frame that agrees on fast + 1 Diary frame that must be skipped.
        let normal = prod_frame(
            vec![("spaceId", JValue::from("free"))],
            vec![("record", JValue::Bool(true))],
            &format!("What is the capital of Norway? {sentinel}"),
        );
        let diary = prod_frame(
            vec![("spaceId", JValue::from("diary/2026"))],
            vec![("record", JValue::Bool(true))],
            &format!("Summarize my week {sentinel}"),
        );

        assert!(build_work_item(&diary, &off_roles).is_none());
        if let Some(item) = build_work_item(&normal, &off_roles) {
            state.process(item);
        }
        state.dropped_full_total.fetch_add(3, Ordering::Relaxed);

        let log_line = state.shadow_metrics.lock().ok().and_then(|sm| {
            format_counts_log_line(&sm, state.dropped_full_total.load(Ordering::Relaxed))
        });
        assert!(log_line.is_some());
        let line = log_line.unwrap_or_default();
        assert!(line.starts_with("autorouter_v2_shadow_counts "));
        assert!(line.contains("\"turns_total\":1"));
        assert!(line.contains("\"role_agreed_total\":"));
        assert!(line.contains("\"role_disagreed_total\":"));
        assert!(line.contains("\"dropped_full_total\":3"));
        assert!(line.contains("\"category_counts\":"));
        assert!(
            !line.contains("diary_private"),
            "Diary frames must never be counted"
        );
        assert!(
            !line.contains(sentinel),
            "Log line must never contain prompt text"
        );
    }
}
