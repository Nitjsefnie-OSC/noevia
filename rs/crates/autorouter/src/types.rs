//! Typed contracts for Autorouter v2.1 (`RouteRequest`, `TurnPlan`, `RouteAudit`).
//!
//! Hard invariants:
//! - Zero hard-coded model names anywhere: logical roles, capabilities, and config profile IDs only.
//! - `RouteAudit` and telemetry carry enum codes and counts only — never raw turn text.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The 15 primary turn categories defined in Autorouter v2.1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    Chitchat,
    QuickFact,
    ReasoningMath,
    Planning,
    LongWriting,
    CreativeShort,
    CreativeLong,
    CodeRead,
    CodeWrite,
    CodeDebug,
    Vision,
    ToolAgent,
    ResearchBrowse,
    DiaryPrivate,
    DocumentRag,
}

impl Category {
    /// All 15 categories in canonical order.
    pub const ALL: [Category; 15] = [
        Category::Chitchat,
        Category::QuickFact,
        Category::ReasoningMath,
        Category::Planning,
        Category::LongWriting,
        Category::CreativeShort,
        Category::CreativeLong,
        Category::CodeRead,
        Category::CodeWrite,
        Category::CodeDebug,
        Category::Vision,
        Category::ToolAgent,
        Category::ResearchBrowse,
        Category::DiaryPrivate,
        Category::DocumentRag,
    ];

    /// Canonical snake_case identifier matching `route-v2.json`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Chitchat => "chitchat",
            Self::QuickFact => "quick_fact",
            Self::ReasoningMath => "reasoning_math",
            Self::Planning => "planning",
            Self::LongWriting => "long_writing",
            Self::CreativeShort => "creative_short",
            Self::CreativeLong => "creative_long",
            Self::CodeRead => "code_read",
            Self::CodeWrite => "code_write",
            Self::CodeDebug => "code_debug",
            Self::Vision => "vision",
            Self::ToolAgent => "tool_agent",
            Self::ResearchBrowse => "research_browse",
            Self::DiaryPrivate => "diary_private",
            Self::DocumentRag => "document_rag",
        }
    }
}

/// Logical model role (config-mapped to concrete models in `models.d` / `default-roles`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Fast,
    Smart,
    Code,
    Creative,
    Vision,
    BackgroundCpu,
}

impl Role {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fast => "fast",
            Self::Smart => "smart",
            Self::Code => "code",
            Self::Creative => "creative",
            Self::Vision => "vision",
            Self::BackgroundCpu => "background_cpu",
        }
    }
}

/// Logical tier in the empirical per-category route table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    /// Tier 0: always-resident CPU small model, thinking OFF.
    CpuFast,
    /// Tier 1: main model with thinking OFF.
    MainNoThink,
    /// Tier 2: main model with low/medium thinking.
    MainThinkBalanced,
    /// Tier 3: main model with high thinking.
    MainThinkHigh,
}

impl Tier {
    /// Relative compute cost rank (lower is cheaper).
    #[must_use]
    pub const fn cost_rank(self) -> u8 {
        match self {
            Self::CpuFast => 0,
            Self::MainNoThink => 1,
            Self::MainThinkBalanced => 2,
            Self::MainThinkHigh => 3,
        }
    }

    /// Next higher tier for feedback-driven promotion proposals.
    #[must_use]
    pub const fn promote(self) -> Option<Self> {
        match self {
            Self::CpuFast => Some(Self::MainNoThink),
            Self::MainNoThink => Some(Self::MainThinkBalanced),
            Self::MainThinkBalanced => Some(Self::MainThinkHigh),
            Self::MainThinkHigh => None,
        }
    }
}

/// Required model/backend capabilities (never concrete model IDs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    Text,
    LongCtx,
    Vision,
    Code,
    Tools,
    LocalOnly,
    Embed,
    Rerank,
}

/// Reasoning/thinking effort as a first-class routing output (v2.1 §9.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThinkingEffort {
    None,
    Low,
    Medium,
    High,
}

impl ThinkingEffort {
    #[must_use]
    pub const fn rank(self) -> u8 {
        match self {
            Self::None => 0,
            Self::Low => 1,
            Self::Medium => 2,
            Self::High => 3,
        }
    }

    #[must_use]
    pub const fn min(self, other: Self) -> Self {
        if self.rank() <= other.rank() {
            self
        } else {
            other
        }
    }

    #[must_use]
    pub const fn promote(self) -> Option<Self> {
        match self {
            Self::None => Some(Self::Low),
            Self::Low => Some(Self::Medium),
            Self::Medium => Some(Self::High),
            Self::High => None,
        }
    }
}

/// Thinking configuration emitted on every `TurnPlan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ThinkingConfig {
    pub enabled: bool,
    pub effort: ThinkingEffort,
}

impl ThinkingConfig {
    pub const OFF: Self = Self {
        enabled: false,
        effort: ThinkingEffort::None,
    };

    #[must_use]
    pub const fn on(effort: ThinkingEffort) -> Self {
        match effort {
            ThinkingEffort::None => Self::OFF,
            other => Self {
                enabled: true,
                effort: other,
            },
        }
    }
}

/// Scoped tool groups to avoid unnecessary tool-schema prefill on casual turns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolGroup {
    Code,
    Web,
    Rag,
    DiaryOnly,
    FileShell,
    Full,
}

/// Tool activation plan for a turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolsPlan {
    pub enabled: bool,
    pub allowed_groups: Vec<ToolGroup>,
}

impl ToolsPlan {
    #[must_use]
    pub const fn off() -> Self {
        Self {
            enabled: false,
            allowed_groups: Vec::new(),
        }
    }

    #[must_use]
    pub fn scoped(groups: Vec<ToolGroup>) -> Self {
        Self {
            enabled: !groups.is_empty(),
            allowed_groups: groups,
        }
    }
}

/// Execution plane selected by the specialist & machine arbiter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DevicePlane {
    SyclMain,
    SyclCard1,
    CpuFast,
    CpuEmbed,
    CpuRerank,
    Rock5bNpu,
}

/// Queue priority class matching the priority scheduler owned by L2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QueuePriority {
    P0User,
    P1Agent,
    P2Background,
}

/// Specialist invocation / swap decision merged from `specialised-models-design.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpecialistAction {
    StayOnLoaded,
    InvokeCpu,
    InvokeCard1,
    HarnessSwap,
    HarnessSwapBatch,
    DeferSwap,
    /// Explicit fail-closed result when no verified eligible machine/profile exists.
    NoEligibleTarget,
}

/// Caller class for queue isolation (`BackgroundJob` never blocks `UserInteractive`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CallerClass {
    #[default]
    UserInteractive,
    UserAgent,
    BackgroundJob,
}

/// Fallback ladder rung that produced the classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rung {
    Rung0,
    Rung1,
    Rung2,
    Rung3,
    Rung4,
}

/// Counts-only enum reason code logged at every rung transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasonCode {
    Rung0DiaryLocalLock,
    Rung0UserPin,
    Rung0VisionAttachment,
    Rung1S1Ok,
    Rung2S1Timeout,
    Rung2S1HttpErr,
    Rung2S1ParseErr,
    Rung2S1LowConf,
    Rung2S1Unavailable,
    Rung3DeciderErr,
    Rung4StaticNoMatch,
}

/// Lightweight in-memory message features (extracted transiently; NEVER persisted in logs).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MessageFeatures {
    pub char_len: u32,
    pub est_tokens: u32,
    pub language_hint: Option<String>,
    pub has_code_fence: bool,
    pub has_stacktrace: bool,
    pub has_math: bool,
    pub has_url: bool,
    pub question_count: u8,
    pub imperative_tool_signal: bool,
    pub has_greeting_only: bool,
    pub has_diary_mention: bool,
    pub has_planning_signal: bool,
    pub has_long_writing_signal: bool,
    pub has_creative_signal: bool,
    pub has_creative_long_signal: bool,
    pub has_code_read_signal: bool,
    pub has_code_write_signal: bool,
    pub has_code_debug_signal: bool,
    pub has_research_signal: bool,
    pub has_rag_doc_signal: bool,
    pub has_quick_fact_signal: bool,
}

/// Attachment metadata (counts & size estimates only).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Attachments {
    pub images: u8,
    pub audio: u8,
    pub docs: u8,
    pub total_doc_tokens_est: u32,
}

/// Conversation history metadata for LCP prompt-cache affinity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct HistorySummary {
    pub turn_count: u32,
    pub history_tokens: u32,
    pub prefix_hash: u64,
}

/// Project/workspace context and privacy flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProjectContext {
    pub is_diary: bool,
    pub is_diary_tainted: bool,
    pub local_only_policy: bool,
    pub has_rag_sources: bool,
    pub has_custom_tools: bool,
}

/// Snapshot of queue depths consumed from L2's priority queue provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct QueueSnapshot {
    pub p0_user: u16,
    pub p1_agent: u16,
    pub p2_bg: u16,
    pub swap_in_progress: bool,
}

/// Live runtime state of the inference fleet.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RuntimeState {
    pub loaded_main_caps: Vec<Capability>,
    pub loaded_main_roles: Vec<Role>,
    pub card1_free_for_specialist: bool,
    pub cache_hit_likely: bool,
    pub slice_mem_pressure: bool,
    pub batch_job_items: u16,
}

/// User-pinned roles or explicit per-chat overrides. Always wins when set.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct UserSavedRoles {
    pub pinned_role: Option<Role>,
    pub explicit_chat_override: Option<String>,
    pub default_role: Option<Role>,
    pub role_aliases: BTreeMap<Role, String>,
}

impl UserSavedRoles {
    /// True only for a real per-chat override: a missing, empty or whitespace-only value is no
    /// pin (fail closed: a malformed field must never unlock a non-local route).
    pub fn has_explicit_chat_override(&self) -> bool {
        self.explicit_chat_override
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
    }
}

/// Complete typed input to `Autorouter::route`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RouteRequest {
    pub features: MessageFeatures,
    pub attachments: Attachments,
    pub history: HistorySummary,
    pub project: ProjectContext,
    pub runtime: RuntimeState,
    pub user_saved_roles: UserSavedRoles,
    pub caller_class: CallerClass,
    /// Optional cloud-preference hint from caller; ALWAYS overridden to `local_only = true`
    /// on Diary / sealed / local-only turns.
    pub allow_cloud_fallback: bool,
}

/// Counts-only audit record emitted with every `TurnPlan` (zero turn text).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteAudit {
    pub rung: Rung,
    pub reason_code: ReasonCode,
    /// Preserves the original System 1 failure reason even when fallback reaches Rung 3 or Rung 4.
    pub s1_failure_reason: Option<ReasonCode>,
    pub s1_latency_ms: Option<u32>,
    pub total_latency_us: u32,
    pub swap_avoided: bool,
    pub fallback_occurred: bool,
    pub user_pin_honored: bool,
    pub privacy_locked_local: bool,
}

/// Unified routing & specialist plan returned for each turn.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TurnPlan {
    pub category: Category,
    pub role: Role,
    pub tier: Tier,
    pub capability_req: Vec<Capability>,
    pub thinking: ThinkingConfig,
    pub context_budget: u32,
    pub tools: ToolsPlan,
    pub device_plane: DevicePlane,
    pub target_machine_id: Option<String>,
    /// Exact config profile ID whose time-cost and capabilities were verified.
    pub target_profile_id: Option<String>,
    pub local_only: bool,
    pub speculative_draft: bool,
    pub max_tokens: u32,
    pub queue_priority: QueuePriority,
    pub specialist_action: SpecialistAction,
    pub est_ttft_s: f64,
    pub est_total_s: f64,
    pub audit: RouteAudit,
}

/// Parameters enforced on every System 1 classifier call (v2.1 §9.2).
///
/// Decoupled from role defaults and model IDs so classifier thinking is ALWAYS OFF.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClassifierCallParams {
    pub enable_thinking: bool,
    pub reasoning_effort: ThinkingEffort,
    pub deadline_ms: u32,
    pub max_tokens: u16,
}

impl ClassifierCallParams {
    /// Construct classifier parameters with thinking strictly OFF and the given p95-derived deadline.
    #[must_use]
    pub const fn thinking_off(deadline_ms: u32) -> Self {
        Self {
            enable_thinking: false,
            reasoning_effort: ThinkingEffort::None,
            deadline_ms,
            max_tokens: 32,
        }
    }
}

/// Result returned by a `SystemOneClassifier` implementation.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct S1Classification {
    pub category: Category,
    pub confidence: f32,
    pub latency_ms: u32,
}

/// Error variants from System 1 (all mapped to explicit counted fallback reason codes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum S1Error {
    Timeout,
    HttpError,
    ParseError,
    Unavailable,
}

impl S1Error {
    #[must_use]
    pub const fn to_reason_code(self) -> ReasonCode {
        match self {
            Self::Timeout => ReasonCode::Rung2S1Timeout,
            Self::HttpError => ReasonCode::Rung2S1HttpErr,
            Self::ParseError => ReasonCode::Rung2S1ParseErr,
            Self::Unavailable => ReasonCode::Rung2S1Unavailable,
        }
    }
}

/// Policy overlay consumed from L2's fast-thinking front rule.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ThinkingPolicyOverlay {
    pub force_off_roles: Vec<Role>,
    pub max_effort_override: Option<ThinkingEffort>,
}

/// Trait implemented by L2's priority queue to supply live queue depth.
pub trait QueueDepthProvider {
    fn snapshot(&self) -> QueueSnapshot;
}

/// Static queue depth provider for tests, offline evaluation, and shadow mode.
#[derive(Debug, Clone, Copy, Default)]
pub struct StaticQueueDepth(pub QueueSnapshot);

impl QueueDepthProvider for StaticQueueDepth {
    fn snapshot(&self) -> QueueSnapshot {
        self.0
    }
}

/// Trait implemented by L2's thinking-policy layer so Autorouter consumes rather than reimplements it.
pub trait ThinkingPolicyProvider {
    fn overlay_for(&self, role: Role, category: Category) -> ThinkingPolicyOverlay;
}

/// Default thinking policy that enforces thinking OFF on `Role::Fast` when not overridden.
#[derive(Debug, Clone, Copy, Default)]
pub struct DefaultThinkingPolicy;

impl ThinkingPolicyProvider for DefaultThinkingPolicy {
    fn overlay_for(&self, role: Role, _category: Category) -> ThinkingPolicyOverlay {
        if role == Role::Fast {
            ThinkingPolicyOverlay {
                force_off_roles: vec![Role::Fast],
                max_effort_override: Some(ThinkingEffort::None),
            }
        } else {
            ThinkingPolicyOverlay::default()
        }
    }
}

/// Trait for the System 1 CPU classifier (Rung 1).
pub trait SystemOneClassifier {
    fn classify(
        &self,
        req: &RouteRequest,
        params: ClassifierCallParams,
    ) -> Result<S1Classification, S1Error>;
}
