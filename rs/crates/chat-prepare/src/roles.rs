//! Which model answers a turn, and as which role (slice P5b): noevia-core `server/chat.cjs` from
//! `projectProvider` and `wantsAuto` (~917-926) and from the Automatic roles check to the manual
//! chat-model guard (~1056-1165), with what those lines call: `auto-roles-check.cjs` in full
//! (`missingRoles`, `staleRolesError`, `creativeMoveIsFree`), `route-preload.cjs` `preloadTarget`,
//! `chat-model-kind.cjs` `isChatGenerationModel`, `model-system.cjs` `isSystemModel` (by name), and
//! the resend record of `recordResend`. The classifier is [`crate::router`] and
//! [`crate::system_one`].
//!
//! Pure: [`Routing`] owns chat.cjs's order and asks the caller for every read of a store or a
//! service ([`Seam`]); the caller answers each with a [`Reply`] until [`Step::Done`]:
//! 1. `autoRoles()` for `wantsAuto`, only when the project leaves the turn on Automatic and the
//!    default provider (Node's `&&` reads it last), then `getProvider(id)`.
//! 2. Automatic: `autoRoles()` again (`savedRoles`: none is the 400), `servedCatalogue()` (the 409
//!    for stale roles), `startPreload` of the pre-load target, `classifyFastOrSmart`, the pick and
//!    its resend log entry ([`Step::Done`]'s `resend`, owed even when the pick then refuses).
//! 3. Manual: the project's model; without one on the local engine, `modelsInstalled()` (its error
//!    ignored) and `lastLoadedModel()`.
//! 4. Both: the 400 for no model; for the project's own pick on the local provider,
//!    `servedCatalogue()` again and the 409 for a non-chat model.
//!
//! `codeProject(project)` is a closure ([`Turn::code_project`]), called only when it decides the
//! pre-load, as Node's `likelyCode` reads it. The pre-load (#1863) leaves the caller work on every
//! outcome ([`Preload`]): at the response's finish or close `releaseIfUnused` (chat.cjs ~1106-1112),
//! and when the pick names another model, right after it, `use()` unless the turn was aborted and
//! `cancel()` (~1131).
//!
//! Preconditions (later slices): no routing modes (`routingModes` off, so no `routeTarget`, no cloud
//! route and no `route_pending` question), no Inference machines (`chatMachines` null), and the
//! provider passes the egress and ChatGPT checks chat.cjs runs on the row before step 2 (the caller
//! runs them before it answers [`Seam::Provider`]). The tool gate's move to a tool-capable role
//! (#1550) and the long-context profile (#1079) come after ([`crate::reroute`]).
//!
//! Model names and role values are JS values (`JValue`), compared as `===` does: two JSON objects
//! are never the same one.

use std::collections::HashMap;

use js_json::{wtf16, JValue};

use crate::{js, router, sampling, Thrown};

/// A role of `auto-roles-check.cjs` `LABELS`, in its order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Fast,
    Smart,
    Vision,
    Code,
    Creative,
}

impl Role {
    pub const ALL: [Role; 5] = [
        Role::Fast,
        Role::Smart,
        Role::Vision,
        Role::Code,
        Role::Creative,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Role::Fast => "fast",
            Role::Smart => "smart",
            Role::Vision => "vision",
            Role::Code => "code",
            Role::Creative => "creative",
        }
    }

    /// `LABELS[role]`.
    pub fn label(self) -> &'static str {
        match self {
            Role::Fast => "Fast",
            Role::Smart => "Smart",
            Role::Vision => "Vision",
            Role::Code => "Code",
            Role::Creative => "Creative",
        }
    }

    pub fn of(s: &str) -> Option<Role> {
        Role::ALL.into_iter().find(|r| r.as_str() == s)
    }
}

/// A JSON answer chat.cjs sends instead of the turn (`json(res, status, { error })`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub status: u16,
    pub error: String,
}

impl Refusal {
    /// The answer's body, `{ error }`.
    pub fn body(&self) -> JValue {
        JValue::obj([("error", JValue::from(self.error.as_str()))])
    }
}

/// Why the routing ends the turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Halt {
    Refused(Refusal),
    /// Node throws (a `String()` of an object with its own `toString`, a property read of `null`),
    /// and the turn fails as an uncaught error does.
    Thrown,
    /// The caller answered a [`Seam`] it was not asked, or stepped a finished [`Routing`]: a bug of
    /// the caller, never an answer Node gives.
    OutOfOrder,
}

impl From<Thrown> for Halt {
    fn from(_: Thrown) -> Self {
        Halt::Thrown
    }
}

/// `classifyFastOrSmart(message)`'s answer: `role` and `routingDecision` (`null` for a classifier
/// that answers a bare role string).
#[derive(Debug, Clone, PartialEq)]
pub struct Classification {
    pub role: Role,
    pub decision: JValue,
}

/// What the routing reads of the turn besides its seams.
#[derive(Clone, Copy)]
pub struct Turn<'a> {
    /// The turn's project record; `null` without one.
    pub project: &'a JValue,
    /// `DEFAULT_PROVIDER_ID`.
    pub default_provider_id: &'a str,
    /// `body.message`.
    pub message: &'a str,
    /// `modelManager.enabled` (truthy).
    pub manager_enabled: bool,
    /// `body.compactOnly` (truthy).
    pub compact_only: bool,
    /// `body.mode === 'cowork'` (a Task turn).
    pub task_mode: bool,
    /// The turn carries images: attached or retrieved ones, or a message whose content is not text.
    pub has_images: bool,
    /// chat.cjs `codeProject(project)`: the project shares a Code chat or has Code tasks. Called
    /// only when the pre-load would otherwise go ahead, Code names another model, the message has
    /// no code and it is not a Task turn.
    pub code_project: &'a dyn Fn() -> bool,
    /// `body.resend`.
    pub resend: &'a JValue,
    /// The roles file's section roles (model-system.cjs `sectionRolesOf`: trimmed, lower-cased).
    pub system_roles: &'a HashMap<String, String>,
}

/// JS `===` over JSON values (SameValueZero, as `Set.has` and `includes`, for the same values).
pub fn strict_eq(a: &JValue, b: &JValue) -> bool {
    !matches!(a, JValue::Obj(_) | JValue::Arr(_)) && a == b
}

fn is_default(provider: &JValue, default: &str) -> bool {
    provider.get("id").as_str() == Some(default)
}

/// `projectProvider`: the project's provider, `'lemonade'` read as the default one.
pub fn project_provider(project: &JValue, default: &str) -> JValue {
    match project.get("provider") {
        JValue::Str(s) if s == "lemonade" => JValue::from(default),
        other => other.clone(),
    }
}

/// `missingRoles(roles, installed)`: the roles whose model `installed` does not serve (a row with
/// `missingFile` serves nothing, and neither does one whose load `failed`, #3505). An unknown
/// catalogue (not a list) reports nothing.
pub fn missing_roles(roles: &JValue, installed: &JValue) -> Result<Vec<(Role, JValue)>, Thrown> {
    let (true, JValue::Arr(rows)) = (roles.truthy(), installed) else {
        return Ok(Vec::new());
    };
    let mut names = Vec::new();
    for m in rows {
        if m.is_nullish() {
            return Err(Thrown);
        }
        if !m.get("missingFile").truthy() && !m.get("failed").truthy() {
            names.push(m.get("name"));
        }
    }
    Ok(Role::ALL
        .into_iter()
        .filter_map(|role| {
            let model = roles.get(role.as_str());
            (model.truthy() && !names.iter().any(|n| strict_eq(n, model)))
                .then(|| (role, model.clone()))
        })
        .collect())
}

/// `staleRolesError(missing)`.
pub fn stale_roles_error(missing: &[(Role, JValue)]) -> Result<Option<String>, Thrown> {
    if missing.is_empty() {
        return Ok(None);
    }
    let mut list = Vec::with_capacity(missing.len());
    for (role, model) in missing {
        let model = js_json::to_js_string(model).map_err(|_| Thrown)?;
        list.push(format!("{} ({model})", role.label()));
    }
    Ok(Some(format!(
        "Auto routing uses models that are no longer installed: {}. Choose new ones in Settings → Models & routing.",
        list.join(", ")
    )))
}

/// A role whose saved model is no longer served, and the served chat model that answers for it.
#[derive(Debug, Clone, PartialEq)]
pub struct Fallback {
    pub role: Role,
    /// The saved model as text (the roles file keeps it as the user left it).
    pub was: String,
    pub now: String,
}

/// A saved model as the text the notes and the 409 carry: a string as it is, any other value as
/// JS's `String(value)` reads it, so the wire fields are strings only.
pub fn model_text(model: &JValue) -> String {
    match model.as_str() {
        Some(s) => s.to_owned(),
        None => js_json::to_js_string(model).unwrap_or_default(),
    }
}

/// The roles a role borrows from first when its own model is gone, nearest first.
fn nearest(role: Role) -> [Role; 4] {
    match role {
        Role::Fast => [Role::Smart, Role::Code, Role::Creative, Role::Vision],
        Role::Smart => [Role::Code, Role::Creative, Role::Fast, Role::Vision],
        Role::Vision => [Role::Smart, Role::Code, Role::Creative, Role::Fast],
        Role::Code => [Role::Smart, Role::Creative, Role::Fast, Role::Vision],
        Role::Creative => [Role::Smart, Role::Fast, Role::Code, Role::Vision],
    }
}

/// #3505: a role whose model is gone answers with a served chat model instead of failing every
/// Automatic turn with the 409. Order, the same every time: the model of the nearest other role
/// that is still served (see [`nearest`]); else a served chat model that is loaded, else the first
/// by name. A model the roles file marks as the system one, an embedding, a reranker, one the
/// catalogue says is missing its file, served elsewhere, protected for a sidecar or failed to
/// load is never chosen. Vision is the exception: it is only ever a served model labelled
/// `vision`; with none, the Vision role is left unset (the chat model looks at images itself)
/// and no note is made for it. Returns the roles with the substitutes (the stored roles are not
/// touched) and what was replaced, or `None` when no served chat model exists at all (the 409
/// then stands, and only then).
pub fn fall_back_stale_roles(
    roles: &JValue,
    missing: &[(Role, JValue)],
    catalogue: &JValue,
    system_roles: &HashMap<String, String>,
) -> Option<(JValue, Vec<Fallback>)> {
    let JValue::Arr(rows) = catalogue else {
        return None;
    };
    // Served chat models: (name, loaded, vision).
    let mut served: Vec<(&str, bool, bool)> = Vec::new();
    for m in rows {
        let name = m.get("name");
        let Some(text) = name.as_str().filter(|n| !n.is_empty()) else {
            continue;
        };
        if [
            "missingFile",
            "failed",
            "system",
            "servedElsewhere",
            "sidecarProtected",
        ]
        .iter()
        .any(|k| m.get(k).truthy())
            || !is_chat_generation_model(name, m.get("labels"), system_roles).unwrap_or(false)
        {
            continue;
        }
        let vision = matches!(m.get("labels"), JValue::Arr(ls) if ls.iter().any(|l| l.as_str() == Some("vision")));
        served.push((text, m.get("loaded").truthy(), vision));
    }
    if served.is_empty() {
        return None;
    }
    served.sort_by(|a, b| a.0.cmp(b.0));
    let is_served = |v: &JValue, vision: bool| {
        v.as_str().is_some_and(|s| {
            served
                .iter()
                .any(|(n, _, vis)| *n == s && (*vis || !vision))
        })
    };
    let pick = |vision: bool| {
        served
            .iter()
            .filter(|(_, _, v)| *v || !vision)
            .find(|(_, l, _)| *l)
            .or_else(|| served.iter().find(|(_, _, v)| *v || !vision))
            .map(|(n, _, _)| (*n).to_owned())
    };
    let mut out = roles.clone();
    let mut done = Vec::new();
    for (role, was) in missing {
        let vision = *role == Role::Vision;
        let now = nearest(*role)
            .into_iter()
            .map(|r| roles.get(r.as_str()))
            .find(|m| is_served(m, vision))
            .and_then(|m| m.as_str().map(str::to_owned))
            .or_else(|| pick(vision));
        let JValue::Obj(items) = &mut out else {
            continue;
        };
        match now {
            Some(now) => {
                wtf16::set(items, role.as_str(), JValue::from(now.as_str()));
                done.push(Fallback {
                    role: *role,
                    was: model_text(was),
                    now,
                });
            }
            // Vision with no served vision model: unset, never a text-only stand-in.
            None => wtf16::set(items, role.as_str(), JValue::Null),
        }
    }
    Some((out, done))
}

/// The route's "why": what fell back, for the decision (`fallbacks`), so the UI can show it.
pub fn fallbacks_note(done: &[Fallback]) -> JValue {
    JValue::Arr(
        done.iter()
            .map(|f| {
                JValue::obj([
                    ("role", JValue::from(f.role.as_str())),
                    ("was", JValue::from(f.was.as_str())),
                    ("now", JValue::from(f.now.as_str())),
                    ("why", JValue::from("model_gone")),
                ])
            })
            .collect(),
    )
}

/// The role a per-chat model's fallback note carries: the model a chat chose, not one of the five
/// Auto roles (so it is no [`Role`], which names only those).
pub const CHAT_FALLBACK_ROLE: &str = "chat";

/// A chat's own model (`perChatModel`) that is gone: the catalogue does not serve it. Like a role's
/// model ([`missing_roles`]), a row with `missingFile`, or one whose load `failed`, serves nothing.
/// An unknown catalogue (not a list) reports nothing gone.
pub fn chat_model_gone(installed: &JValue, model: &str) -> bool {
    chat_model_fallback_why(installed, model).is_some()
}

/// Why a chat's own model cannot answer, as the fallback note's `why` (core noevia#3553): a listed
/// model whose file is there but whose load `failed` is `"load_failed"`; one with a `missingFile`, or
/// not listed at all, is `"model_gone"`. `None` when the catalogue serves it (or is unknown).
pub fn chat_model_fallback_why(installed: &JValue, model: &str) -> Option<&'static str> {
    let JValue::Arr(rows) = installed else {
        return None;
    };
    let row = rows
        .iter()
        .find(|m| !m.is_nullish() && m.get("name").as_str() == Some(model));
    match row {
        None => Some("model_gone"),
        Some(m) if m.get("missingFile").truthy() => Some("model_gone"),
        Some(m) if m.get("failed").truthy() => Some("load_failed"),
        Some(_) => None,
    }
}

/// [`fallbacks_note`] for a turn that may also have left a chat's own model that is gone
/// (`{role:"chat", was, now, why}`, listed first, `now` the model that answered, `why` from
/// [`chat_model_fallback_why`]).
/// `None` when nothing fell back.
pub fn fallbacks_note_with_chat(
    done: &[Fallback],
    chat: Option<(&str, &str, &str)>,
) -> Option<JValue> {
    let JValue::Arr(mut items) = fallbacks_note(done) else {
        return None;
    };
    if let Some((was, now, why)) = chat {
        items.insert(
            0,
            JValue::obj([
                ("role", JValue::from(CHAT_FALLBACK_ROLE)),
                ("was", JValue::from(was)),
                ("now", JValue::from(now)),
                ("why", JValue::from(why)),
            ]),
        );
    }
    (!items.is_empty()).then_some(JValue::Arr(items))
}

/// `/^(embedding|embeddings|rerank|reranking|reranker)$/i.test(label)` (`NOT_CHAT`, `NON_CHAT_LABEL`):
/// ASCII case folding only (a non-Unicode JS regex).
fn not_chat_label(label: &JValue) -> Result<bool, Thrown> {
    let text = js_json::to_js_string(label).map_err(|_| Thrown)?;
    Ok(
        ["embedding", "embeddings", "rerank", "reranking", "reranker"]
            .iter()
            .any(|w| text.eq_ignore_ascii_case(w)),
    )
}

/// `creativeMoveIsFree(roles, routedRole, installed)`: the Creative model is the routed role's, is
/// loaded, or no chat model is loaded. An unknown catalogue keeps the router's pick (false).
///
/// Collects eligible chat rows from `installed`, excluding `system`, `servedElsewhere`,
/// `sidecarProtected`, `chatCapable: false`, and embedding/reranker labels (`not_chat_label`).
fn chat_catalogue_rows(installed: &JValue) -> Result<Vec<&JValue>, Thrown> {
    let JValue::Arr(rows) = installed else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for m in rows {
        if !m.truthy()
            || matches!(m.get("chatCapable"), JValue::Bool(false))
            || ["system", "servedElsewhere", "sidecarProtected"]
                .iter()
                .any(|k| m.get(k).truthy())
        {
            continue;
        }
        // `(m.labels || []).some(...)`: a label list that is not an array has no `some` (TypeError).
        let not_chat = match m.get("labels") {
            JValue::Arr(labels) => {
                let mut hit = false;
                for l in labels {
                    if not_chat_label(l)? {
                        hit = true;
                        break;
                    }
                }
                hit
            }
            other if other.truthy() => return Err(Thrown),
            _ => false,
        };
        if !not_chat {
            out.push(m);
        }
    }
    Ok(out)
}

/// Names of currently loaded local chat models in `installed`, excluding `system`,
/// `servedElsewhere`, `sidecarProtected`, `chatCapable: false`, and embedding/reranker labels.
fn loaded_chat_models(installed: &JValue) -> Result<Vec<&JValue>, Thrown> {
    Ok(chat_catalogue_rows(installed)?
        .into_iter()
        .filter(|m| m.get("loaded").truthy())
        .map(|m| m.get("name"))
        .collect())
}

pub fn creative_move_is_free(
    roles: &JValue,
    routed: Role,
    installed: &JValue,
) -> Result<bool, Thrown> {
    let creative = roles.get("creative");
    if !creative.truthy() || !matches!(installed, JValue::Arr(_)) {
        return Ok(false);
    }
    if strict_eq(roles.get(routed.as_str()), creative) {
        return Ok(true);
    }
    let loaded = loaded_chat_models(installed)?;
    Ok(loaded.is_empty() || loaded.iter().any(|n| strict_eq(n, creative)))
}

/// Baseline single-GPU swap overhead (unload + init + KV alloc), in seconds (#4104).
pub const SWAP_BASE_SECS: f64 = 8.0;
/// Effective single-GPU weight transfer rate (GB/s): ~23.4 GB Smart ≈ 60 s, ~32 GB ≈ 79 s.
pub const SWAP_GB_PER_SEC: f64 = 0.45;
/// Fallback cold-swap durations when model `sizeGb` is absent from the catalogue (seconds).
pub const DEFAULT_SMART_SWAP_SECS: f64 = 60.0;
pub const DEFAULT_CODE_SWAP_SECS: f64 = 45.0;
pub const DEFAULT_FAST_SWAP_SECS: f64 = 25.0;
/// Reference swap duration and margin mapping cold-load cost into System One score advantage.
pub const SWAP_REF_SECS: f64 = 60.0;
pub const SWAP_REF_MARGIN: f64 = 0.35;
pub const SWAP_MARGIN_MIN: f64 = 0.15;
pub const SWAP_MARGIN_MAX: f64 = 0.50;
/// Reference System One score advantage (`target - runner_up`) for a 60 s cold swap (#4104).
pub const SWAP_TO_SMART_MARGIN: f64 = SWAP_REF_MARGIN;
/// Reference standalone `target` score (no runner-up) for a 60 s cold swap (#4104).
pub const SWAP_TO_SMART_SOLO_SCORE: f64 = 0.85;
/// Approximate input token budget above which a prompt+history+files turn should not demote
/// `Smart -> Fast` when the warm Fast model's `n_ctx` is unknown.
pub const LARGE_CONTEXT_TOKENS: usize = 4096;

/// Context and capability inputs for [`apply_warm_hysteresis`] so warm-model preference never
/// traps a turn on a model that cannot satisfy its context length, high-context profile, or tools.
#[derive(Debug, Clone, Copy)]
pub struct HysteresisTurn<'a> {
    pub message: &'a str,
    pub decision_scores: Option<&'a JValue>,
    /// True when the project requests `contextProfile: "high"` (long-context variant).
    pub context_high: bool,
    /// Approximate input tokens across `message`, `history`, and retrieved `files_block`.
    pub estimated_input_tokens: usize,
    /// True when the turn may offer tools (candidate warm model must support tools).
    pub needs_tools: bool,
    /// True when the fallback LLM classifier ran because System One was unavailable/busy.
    pub llm_classified: bool,
}

impl<'a> HysteresisTurn<'a> {
    pub fn simple(message: &'a str, decision_scores: Option<&'a JValue>) -> Self {
        Self {
            message,
            decision_scores,
            context_high: false,
            estimated_input_tokens: message.len() / 4,
            needs_tools: false,
            llm_classified: false,
        }
    }
}

/// Estimates single-GPU cold-swap duration (seconds) for `model` using catalogue `sizeGb` when
/// available, or the per-role default otherwise.
pub fn estimated_swap_secs(role: Role, row: Option<&JValue>) -> f64 {
    if let Some(gb) = row
        .and_then(|r| r.get("sizeGb").as_num())
        .filter(|n| n.is_finite() && *n > 0.0)
    {
        return SWAP_BASE_SECS + gb / SWAP_GB_PER_SEC;
    }
    match role {
        Role::Smart => DEFAULT_SMART_SWAP_SECS,
        Role::Code => DEFAULT_CODE_SWAP_SECS,
        Role::Fast => DEFAULT_FAST_SWAP_SECS,
        _ => DEFAULT_SMART_SWAP_SECS,
    }
}

/// Maps estimated cold-swap seconds to the required System One margin over the runner-up role.
pub fn swap_margin_for_secs(swap_secs: f64) -> f64 {
    if !swap_secs.is_finite() || swap_secs <= 0.0 {
        return SWAP_MARGIN_MIN;
    }
    (SWAP_REF_MARGIN * (swap_secs / SWAP_REF_SECS)).clamp(SWAP_MARGIN_MIN, SWAP_MARGIN_MAX)
}

/// Maps estimated cold-swap seconds to the required standalone score when no runner-up exists.
pub fn swap_solo_for_secs(swap_secs: f64) -> f64 {
    (0.50 + swap_margin_for_secs(swap_secs)).min(0.95)
}

fn row_is_warm(row: &JValue, context_high: bool) -> bool {
    if row.get("failed").truthy() || row.get("missingFile").truthy() {
        return false;
    }
    let base_warm = row.get("loaded").truthy() || row.get("loading").truthy();
    if !context_high {
        // #4118 H1: non-high-context turns always serve the base model, never `-long`,
        // so `longLoaded`/`longLoading` must not count as warm when `context_high == false`.
        return base_warm;
    }
    if row.get("longVariant").truthy() {
        row.get("longLoaded").truthy() || row.get("longLoading").truthy()
    } else {
        base_warm
    }
}

fn row_any_resident(row: &JValue) -> bool {
    if row.get("failed").truthy() || row.get("missingFile").truthy() {
        return false;
    }
    row.get("loaded").truthy()
        || row.get("loading").truthy()
        || row.get("longLoaded").truthy()
        || row.get("longLoading").truthy()
}

fn row_effective_n_ctx(row: &JValue, context_high: bool) -> Option<usize> {
    let key = if context_high && row.get("longVariant").truthy() {
        "longNCtx"
    } else {
        "nCtx"
    };
    row.get(key)
        .as_num()
        .filter(|n| n.is_finite() && *n > 0.0)
        .map(|n| n as usize)
}

fn finite_score(v: &JValue) -> Option<f64> {
    v.as_num().filter(|n| n.is_finite())
}

fn has_finite_score(scores: Option<&JValue>, role: Role) -> bool {
    scores.is_some_and(|s| finite_score(s.get(role.as_str())).is_some())
}

/// True when `target` beats the highest-scoring runner-up among all other finite roles in
/// `decision_scores` by at least `swap_margin_for_secs(swap_secs)` (or meets
/// `swap_solo_for_secs(swap_secs)` when no runner-up score is present).
fn strong_score_advantage(target: Role, scores: Option<&JValue>, swap_secs: f64) -> bool {
    let Some(JValue::Obj(entries)) = scores else {
        return false;
    };
    let target_key = target.as_str();
    let Some(target_score) = entries
        .iter()
        .rev()
        .find(|(k, _)| k == target_key)
        .and_then(|(_, v)| finite_score(v))
    else {
        return false;
    };
    let mut runner_up: Option<f64> = None;
    for (k, v) in entries {
        if k == target_key {
            continue;
        }
        if let Some(s) = finite_score(v) {
            runner_up = Some(runner_up.map_or(s, |cur| cur.max(s)));
        }
    }
    match runner_up {
        Some(ru) => target_score - ru >= swap_margin_for_secs(swap_secs),
        None => target_score >= swap_solo_for_secs(swap_secs),
    }
}

/// #4104: applies warm-model hysteresis and swap-cost awareness to an Auto routing decision
/// without ever trapping a turn on a model that lacks required capabilities (tools, high-context
/// `-long` variant, or `n_ctx` headroom).
pub fn apply_warm_hysteresis<F>(
    role: Role,
    roles: &JValue,
    installed: &JValue,
    turn: &HysteresisTurn<'_>,
    model_allows_tools: F,
) -> Role
where
    F: Fn(&str) -> bool,
{
    if !matches!(role, Role::Fast | Role::Smart | Role::Code) {
        return role;
    }
    let Ok(chat_rows) = chat_catalogue_rows(installed) else {
        return role;
    };
    if !chat_rows.iter().any(|r| row_any_resident(r)) {
        return role;
    }
    let row_for = |r: Role| -> Option<&JValue> {
        let m = roles.get(r.as_str());
        if !m.truthy() {
            return None;
        }
        chat_rows
            .iter()
            .copied()
            .find(|row| strict_eq(row.get("name"), m))
    };
    let is_warm = |r: Role| row_for(r).is_some_and(|row| row_is_warm(row, turn.context_high));
    if is_warm(role) {
        return role;
    }
    let orig_row = row_for(role);
    let can_override_to = |cand: Role| -> bool {
        if cand == role {
            return false;
        }
        let Some(cand_row) = row_for(cand) else {
            return false;
        };
        if !row_is_warm(cand_row, turn.context_high) {
            return false;
        }
        // #4154 LOW 2: on context_high turns serve switches to `longVariant`, whose tool verdicts
        // are cached under the `-long` model id.
        let cand_model = if turn.context_high {
            cand_row
                .get("longVariant")
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| roles.get(cand.as_str()).as_str().unwrap_or(""))
        } else {
            roles.get(cand.as_str()).as_str().unwrap_or("")
        };
        if turn.needs_tools && !model_allows_tools(cand_model) {
            return false;
        }
        if turn.context_high {
            let orig_has_long = orig_row.is_some_and(|r| r.get("longVariant").truthy());
            let cand_has_long = cand_row.get("longVariant").truthy();
            if orig_has_long && !cand_has_long {
                return false;
            }
        }
        let cand_ctx = row_effective_n_ctx(cand_row, turn.context_high);
        let orig_ctx = orig_row.and_then(|r| row_effective_n_ctx(r, turn.context_high));
        if let Some(c_ctx) = cand_ctx {
            let safe_limit = c_ctx.saturating_mul(3) / 4;
            if turn.estimated_input_tokens > safe_limit
                && !orig_ctx.is_some_and(|o_ctx| o_ctx <= c_ctx)
            {
                return false;
            }
        } else if turn.estimated_input_tokens > LARGE_CONTEXT_TOKENS
            && matches!(role, Role::Smart | Role::Code)
            && cand == Role::Fast
        {
            return false;
        }
        true
    };

    match role {
        Role::Fast => {
            if can_override_to(Role::Smart) {
                return Role::Smart;
            }
            if can_override_to(Role::Code) {
                return Role::Code;
            }
            Role::Fast
        }
        Role::Smart => {
            let warm_alt = if can_override_to(Role::Code) {
                Some(Role::Code)
            } else if can_override_to(Role::Fast) {
                Some(Role::Fast)
            } else {
                None
            };
            let Some(alt) = warm_alt else {
                return Role::Smart;
            };
            // #4118 H4: only escalate via `wants_smart` against warm Fast, not warm Code
            // (`wants_smart` matches code keywords/fences and would cause Code <-> Smart ping-pong).
            if alt == Role::Fast && crate::router::wants_smart(turn.message) {
                return Role::Smart;
            }
            let swap_secs = estimated_swap_secs(Role::Smart, orig_row);
            if strong_score_advantage(Role::Smart, turn.decision_scores, swap_secs) {
                return Role::Smart;
            }
            if turn.llm_classified && !has_finite_score(turn.decision_scores, Role::Smart) {
                return Role::Smart;
            }
            alt
        }
        Role::Code => {
            let warm_alt = if can_override_to(Role::Smart) {
                Some(Role::Smart)
            } else if can_override_to(Role::Fast) {
                Some(Role::Fast)
            } else {
                None
            };
            let Some(alt) = warm_alt else {
                return Role::Code;
            };
            if alt == Role::Fast && crate::router::wants_code(turn.message) {
                return Role::Code;
            }
            let swap_secs = estimated_swap_secs(Role::Code, orig_row);
            if strong_score_advantage(Role::Code, turn.decision_scores, swap_secs) {
                return Role::Code;
            }
            if turn.llm_classified && !has_finite_score(turn.decision_scores, Role::Code) {
                return Role::Code;
            }
            alt
        }
        _ => role,
    }
}

/// `route-preload.cjs` `preloadTarget(...)` as chat.cjs calls it (no role on an Inference machine):
/// the one local model every role this turn could end on names, or `None`.
fn preload_target(t: &Turn<'_>, roles: &JValue) -> Option<JValue> {
    let context_high = t.project.get("contextProfile").as_str() == Some("high");
    if !roles.truthy() || t.has_images || context_high {
        return None;
    }
    let (fast, smart) = (roles.get("fast"), roles.get("smart"));
    let model = if fast.truthy() { fast } else { smart };
    if !model.truthy() || (fast.truthy() && smart.truthy() && !strict_eq(fast, smart)) {
        return None;
    }
    let creative = roles.get("creative");
    if creative.truthy() && !strict_eq(creative, model) {
        return None;
    }
    let code = roles.get("code");
    let likely_code = || router::wants_code(t.message) || t.task_mode || (t.code_project)();
    if code.truthy() && !strict_eq(code, model) && likely_code() {
        return None;
    }
    Some(model.clone())
}

/// `recordResend(resend, { auto: true, role, status })`: only a regenerate or a retry is recorded,
/// with only the enumerated previous role and status.
fn resend_record(resend: &JValue, role: Role, status: JValue) -> Option<JValue> {
    let kind = resend
        .get("kind")
        .as_str()
        .filter(|k| matches!(*k, "regenerate" | "retry"))?;
    let of = |key: &str, allowed: &[&str]| match resend.get(key).as_str() {
        Some(v) if allowed.contains(&v) => JValue::from(v),
        _ => JValue::Null,
    };
    Some(JValue::obj([
        ("event", JValue::from(kind)),
        ("previousRole", of("role", &["fast", "smart", "code"])),
        ("previousStatus", of("status", &["accepted", "fallback"])),
        ("auto", JValue::Bool(true)),
        ("role", JValue::from(role.as_str())),
        ("status", status),
    ]))
}

/// `(project && project.model) || null`: the manual pick.
pub fn manual_model(project: &JValue) -> JValue {
    match project.get("model") {
        m if m.truthy() => m.clone(),
        _ => JValue::Null,
    }
}

/// The 409 for a stored pick that names an embedding, reranking or system routing model.
/// `catalogue` is `servedCatalogue()`'s answer.
fn chat_guard(
    model: &JValue,
    catalogue: &JValue,
    system_roles: &HashMap<String, String>,
) -> Result<(), Halt> {
    let mut labels = &JValue::Undefined;
    let mut chat_capable = &JValue::Undefined;
    if let JValue::Arr(rows) = catalogue {
        for m in rows {
            if m.is_nullish() {
                return Err(Halt::Thrown);
            }
            if strict_eq(m.get("name"), model) {
                labels = m.get("labels");
                chat_capable = m.get("chatCapable");
                break;
            }
        }
    }
    if !matches!(chat_capable, JValue::Bool(false))
        && is_chat_generation_model(model, labels, system_roles)?
    {
        return Ok(());
    }
    let name = js_json::to_js_string(model).map_err(|_| Halt::Thrown)?;
    Err(Halt::Refused(Refusal {
        status: 409,
        error: format!("{name} is an embedding, reranking or routing model and cannot answer chat messages — pick a chat model in the model popup."),
    }))
}

/// What the routing asks of its caller next.
#[derive(Debug, Clone, PartialEq)]
pub enum Seam {
    /// `autoRoles()`: the workspace's roles, `null` when none is saved.
    AutoRoles,
    /// `getProvider(id)`: the provider row.
    Provider(JValue),
    /// `servedCatalogue()`: the served list, `null` when the manager is off or unreadable.
    ServedCatalogue,
    /// `startPreload({ manager, model, signal, busy, log })`: whether a pre-load started.
    StartPreload(JValue),
    /// `classifyFastOrSmart(message)`.
    Classify,
    /// `modelsInstalled()`, answered once it settles (an error is ignored).
    ModelsInstalled,
    /// `lastLoadedModel()`.
    LastLoadedModel,
}

/// The caller's answer to the last [`Seam`]; [`Reply::Start`] for the first step.
#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    Start,
    AutoRoles(JValue),
    Provider(JValue),
    Catalogue(JValue),
    Preload { started: bool },
    Classified(Classification),
    Installed,
    LastLoaded(JValue),
}

/// What the caller does with the pre-load (#1863), whatever the outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preload {
    NotStarted,
    /// When the response finishes or closes, call its `releaseIfUnused` once (idle: no other chat
    /// turn running or waiting, and the engine not busy).
    Started,
    /// Started, and the pick names another model: right away `use()` it unless the turn was
    /// aborted, then `cancel()`; and `releaseIfUnused` at the end, as for [`Preload::Started`].
    Abandoned,
}

/// The settled route.
#[derive(Debug, Clone, PartialEq)]
pub struct Routed {
    /// `wantsAuto`.
    pub wants_auto: bool,
    /// `projectProvider`.
    pub project_provider: JValue,
    /// The provider row (`provider`).
    pub provider: JValue,
    /// `model`.
    pub model: JValue,
    /// `routedRole` (`None` on a Manual turn).
    pub role: Option<Role>,
    /// `routingDecision`, its `effectiveRole` set to the role (`null` on a Manual turn).
    pub decision: JValue,
}

/// One step of [`Routing`].
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Ask(Seam),
    /// The route, or why the turn ends; and, either way, what the caller still does: the pre-load
    /// and, once an Automatic pick was made, the resend log entry (`recordResend` runs before the
    /// 400 for a pick with no model, so a refused turn can owe it too). The entry is written
    /// before the pre-load's `use()`/`cancel()`, which come right after the pick, before the first
    /// `resolveFor` (P6a's [`crate::offer::offer`]) and [`crate::reroute`]; `use()` only when the
    /// turn is not aborted (Node's `!chatSignal.signal.aborted`). No recorded turn is aborted.
    Done {
        route: Result<Routed, Halt>,
        preload: Preload,
        /// What `recordResend` writes for a regenerated or retried message (`recordOutcome`'s
        /// entry).
        resend: Option<JValue>,
    },
}

enum Stage {
    Start,
    WantsRoles,
    Provider,
    SavedRoles,
    Catalogue,
    Preload,
    Classify,
    Installed,
    LastLoaded,
    Guard,
    Over,
}

/// chat.cjs's routing of one turn, in its order (see the module doc).
pub struct Routing<'a> {
    t: Turn<'a>,
    stage: Stage,
    wants: bool,
    provider: JValue,
    roles: JValue,
    catalogue: JValue,
    creative_gone: bool,
    preload_model: JValue,
    preload: Preload,
    model: JValue,
    role: Option<Role>,
    decision: JValue,
    resend: Option<JValue>,
}

impl<'a> Routing<'a> {
    pub fn new(t: Turn<'a>) -> Self {
        Routing {
            t,
            stage: Stage::Start,
            wants: false,
            provider: JValue::Null,
            roles: JValue::Null,
            catalogue: JValue::Null,
            creative_gone: false,
            preload_model: JValue::Null,
            preload: Preload::NotStarted,
            model: JValue::Null,
            role: None,
            decision: JValue::Null,
            resend: None,
        }
    }

    /// The next seam, given the answer to the last one. A reply to a seam that was not asked, or a
    /// step after [`Step::Done`], ends with [`Halt::OutOfOrder`].
    pub fn step(&mut self, reply: Reply) -> Step {
        let default = self.t.default_provider_id;
        match (std::mem::replace(&mut self.stage, Stage::Over), reply) {
            (Stage::Start, Reply::Start) => {
                let p = self.t.project;
                let auto = !p.truthy() || p.get("routing").as_str() == Some("auto");
                let provider = project_provider(p, default);
                if auto && (!provider.truthy() || provider.as_str() == Some(default)) {
                    self.ask(Stage::WantsRoles, Seam::AutoRoles)
                } else {
                    self.ask_provider()
                }
            }
            (Stage::WantsRoles, Reply::AutoRoles(roles)) => {
                self.wants = roles.truthy();
                self.ask_provider()
            }
            (Stage::Provider, Reply::Provider(row)) => {
                self.provider = row;
                if self.wants {
                    return self.ask(Stage::SavedRoles, Seam::AutoRoles);
                }
                self.model = manual_model(self.t.project);
                if !self.model.truthy() && self.on_default() && self.t.manager_enabled {
                    self.ask(Stage::Installed, Seam::ModelsInstalled)
                } else {
                    self.settle()
                }
            }
            (Stage::SavedRoles, Reply::AutoRoles(roles)) => {
                if !roles.truthy() {
                    return self.halt(Halt::Refused(Refusal {
                        status: 400,
                        error: "Auto routing is not configured yet — pick Fast and Smart models in the model popup first.".into(),
                    }));
                }
                self.roles = roles;
                self.ask(Stage::Catalogue, Seam::ServedCatalogue)
            }
            (Stage::Catalogue, Reply::Catalogue(catalogue)) => {
                self.catalogue = catalogue;
                match self.check() {
                    Err(h) => self.halt(h),
                    Ok(Some(model)) => {
                        self.preload_model = model.clone();
                        self.ask(Stage::Preload, Seam::StartPreload(model))
                    }
                    Ok(None) => self.ask(Stage::Classify, Seam::Classify),
                }
            }
            (Stage::Preload, Reply::Preload { started }) => {
                if started {
                    self.preload = Preload::Started;
                }
                self.ask(Stage::Classify, Seam::Classify)
            }
            (Stage::Classify, Reply::Classified(c)) => match self.pick(&c) {
                Err(Thrown) => self.halt(Halt::Thrown),
                Ok(()) => self.settle(),
            },
            (Stage::Installed, Reply::Installed) => {
                self.ask(Stage::LastLoaded, Seam::LastLoadedModel)
            }
            (Stage::LastLoaded, Reply::LastLoaded(model)) => {
                self.model = model;
                self.settle()
            }
            (Stage::Guard, Reply::Catalogue(catalogue)) => {
                match chat_guard(&self.model, &catalogue, self.t.system_roles) {
                    Err(h) => self.halt(h),
                    Ok(()) => self.done(),
                }
            }
            _ => self.halt(Halt::OutOfOrder),
        }
    }

    fn ask(&mut self, stage: Stage, seam: Seam) -> Step {
        self.stage = stage;
        Step::Ask(seam)
    }

    /// `getProvider(wantsAuto ? DEFAULT_PROVIDER_ID : projectProvider || DEFAULT_PROVIDER_ID)`.
    fn ask_provider(&mut self) -> Step {
        let provider = project_provider(self.t.project, self.t.default_provider_id);
        let id = if self.wants || !provider.truthy() {
            JValue::from(self.t.default_provider_id)
        } else {
            provider
        };
        self.ask(Stage::Provider, Seam::Provider(id))
    }

    fn on_default(&self) -> bool {
        is_default(&self.provider, self.t.default_provider_id)
    }

    /// The stale-roles check (Creative is optional: missing, the router's pick stands) and the
    /// pre-load target.
    fn check(&mut self) -> Result<Option<JValue>, Halt> {
        let missing = missing_roles(&self.roles, &self.catalogue)?;
        self.creative_gone = missing.iter().any(|(r, _)| *r == Role::Creative);
        let others: Vec<(Role, JValue)> = missing
            .into_iter()
            .filter(|(r, _)| *r != Role::Creative)
            .collect();
        if let Some(error) = stale_roles_error(&others)? {
            return Err(Halt::Refused(Refusal { status: 409, error }));
        }
        let local = !self.t.compact_only && self.on_default() && self.t.manager_enabled;
        Ok(if local {
            preload_target(&self.t, &self.roles)
        } else {
            None
        })
    }

    /// The pick: a role with no model falls back to Smart (else Fast); a creative prompt moves to
    /// the Creative role when it is served and the move costs no model swap.
    fn pick(&mut self, c: &Classification) -> Result<(), Thrown> {
        let roles = &self.roles;
        let mut role = c.role;
        if !roles.get(role.as_str()).truthy() {
            role = if roles.get("smart").truthy() {
                Role::Smart
            } else {
                Role::Fast
            };
        }
        if !self.creative_gone
            && sampling::creative_route(Some(role.as_str()), self.t.message, roles)
            && creative_move_is_free(roles, role, &self.catalogue)?
        {
            role = Role::Creative;
        }
        let mut decision = c.decision.clone();
        if let JValue::Obj(items) = &mut decision {
            wtf16::set(items, "effectiveRole", JValue::from(role.as_str()));
        }
        let status = match decision.get("status") {
            s if s.truthy() => s.clone(),
            _ => JValue::Null,
        };
        self.model = roles.get(role.as_str()).clone();
        self.resend = resend_record(self.t.resend, role, status);
        self.role = Some(role);
        self.decision = decision;
        if self.preload == Preload::Started && !strict_eq(&self.preload_model, &self.model) {
            self.preload = Preload::Abandoned;
        }
        Ok(())
    }

    /// The 400 for a turn with no model, then the manual guard's catalogue read (#409): a Manual
    /// turn answering the project's own stored model on the local provider. Node's
    /// `project.model === model` is true for the project's own value even when it is an object
    /// (the same reference), and a loaded model is never an object, so values are compared.
    fn settle(&mut self) -> Step {
        if !self.model.truthy() {
            let error = if self.on_default() {
                "no model selected and none loaded — pick one in the model popup".to_string()
            } else {
                let label = self.provider.get("label");
                let name = if label.truthy() {
                    label
                } else {
                    self.provider.get("id")
                };
                match js_json::to_js_string(name) {
                    Ok(name) => {
                        format!("no model selected for {name} — pick one in the model popup")
                    }
                    Err(_) => return self.halt(Halt::Thrown),
                }
            };
            return self.halt(Halt::Refused(Refusal { status: 400, error }));
        }
        let project = self.t.project;
        if !self.wants
            && project.truthy()
            && project.get("model") == &self.model
            && self.on_default()
        {
            return self.ask(Stage::Guard, Seam::ServedCatalogue);
        }
        self.done()
    }

    fn done(&mut self) -> Step {
        Step::Done {
            route: Ok(Routed {
                wants_auto: self.wants,
                project_provider: project_provider(self.t.project, self.t.default_provider_id),
                provider: self.provider.clone(),
                model: self.model.clone(),
                role: self.role,
                decision: self.decision.clone(),
            }),
            preload: self.preload,
            resend: self.resend.clone(),
        }
    }

    fn halt(&mut self, h: Halt) -> Step {
        self.stage = Stage::Over;
        Step::Done {
            route: Err(h),
            preload: self.preload,
            resend: self.resend.clone(),
        }
    }
}

/// `chat-model-kind.cjs` `isChatGenerationModel(name, labels)` without its `/embed|rerank/i` name
/// rule (sbstndalton/noevia#3516: the labels, from the model's metadata, decide). A copy of
/// `noevia-server`'s `model_kind` (a bin this crate cannot depend on) over JS values, with JS
/// trimming and ASCII-only case folding (its regexes are non-Unicode `/i`).
pub fn is_chat_generation_model(
    name: &JValue,
    labels: &JValue,
    system_roles: &HashMap<String, String>,
) -> Result<bool, Thrown> {
    let n = if name.truthy() {
        js_json::to_js_string(name).map_err(|_| Thrown)?
    } else {
        String::new()
    };
    if n.is_empty() || is_system_model(&n, system_roles) {
        return Ok(false);
    }
    if let JValue::Arr(labels) = labels {
        for l in labels {
            if not_chat_label(l)? {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// `model-system.cjs` `isSystemModel(id)` (no model path): the roles file's explicit role decides
/// (`system-routing`, or the persisted legacy value); a name never does (owner order 2026-12-01).
pub fn is_system_model(id: &str, system_roles: &HashMap<String, String>) -> bool {
    /// The legacy spelling of the role in existing roles files (read, never written; noevia#2093).
    const LEGACY_SYSTEM_ROUTING_ROLE: &str = "laya";
    let key = js::trim(id);
    !key.is_empty()
        && system_roles
            .get(key)
            .is_some_and(|role| role == "system-routing" || role == LEGACY_SYSTEM_ROUTING_ROLE)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]
mod fallback_tests {
    use super::*;

    fn row(name: &str, loaded: bool, labels: &[&str]) -> JValue {
        JValue::obj([
            ("name", JValue::from(name)),
            ("loaded", JValue::Bool(loaded)),
            (
                "labels",
                JValue::Arr(labels.iter().map(|l| JValue::from(*l)).collect()),
            ),
        ])
    }

    fn roles(pairs: &[(&str, &str)]) -> JValue {
        JValue::obj(pairs.iter().map(|(k, v)| (*k, JValue::from(*v))))
    }

    fn gone(r: &JValue) -> Vec<(Role, JValue)> {
        let installed = JValue::Arr(vec![row("big", true, &[]), row("quick", false, &[])]);
        missing_roles(r, &installed).unwrap()
    }

    #[test]
    fn a_gone_role_borrows_the_nearest_served_one_first() {
        let cat = JValue::Arr(vec![row("big", true, &[]), row("quick", false, &[])]);
        let r = roles(&[("fast", "old-fast"), ("smart", "big"), ("code", "quick")]);
        let (out, done) = fall_back_stale_roles(&r, &gone(&r), &cat, &HashMap::new()).unwrap();
        assert_eq!(out.get("fast").as_str(), Some("big"));
        assert_eq!(done.len(), 1);
        assert_eq!(done[0].role, Role::Fast);
        assert_eq!(done[0].was, "old-fast");
        // The stored roles are not touched.
        assert_eq!(r.get("fast").as_str(), Some("old-fast"));
    }

    #[test]
    fn with_every_role_gone_the_loaded_chat_model_answers_and_the_order_is_fixed() {
        let cat = JValue::Arr(vec![
            row("zeta", false, &[]),
            row("alpha", false, &[]),
            row("mid", true, &[]),
            row("nomic-embed", true, &["embeddings"]),
        ]);
        let r = roles(&[("fast", "a"), ("smart", "b")]);
        let (out, _) = fall_back_stale_roles(&r, &gone(&r), &cat, &HashMap::new()).unwrap();
        assert_eq!(out.get("fast").as_str(), Some("mid"));
        assert_eq!(out.get("smart").as_str(), Some("mid"));
        // Nothing loaded: the first by name, whatever the catalogue order.
        let cat = JValue::Arr(vec![row("zeta", false, &[]), row("alpha", false, &[])]);
        let (out, _) = fall_back_stale_roles(&r, &gone(&r), &cat, &HashMap::new()).unwrap();
        assert_eq!(out.get("smart").as_str(), Some("alpha"));
    }

    #[test]
    fn vision_prefers_a_vision_model_and_nothing_served_leaves_the_409() {
        let cat = JValue::Arr(vec![
            row("alpha", true, &[]),
            row("see", false, &["vision"]),
        ]);
        let r = roles(&[("smart", "alpha"), ("vision", "old-eyes")]);
        let (out, _) = fall_back_stale_roles(&r, &gone(&r), &cat, &HashMap::new()).unwrap();
        assert_eq!(out.get("vision").as_str(), Some("see"));
        let only_embeddings = JValue::Arr(vec![row("nomic-embed", true, &["embeddings"])]);
        assert!(fall_back_stale_roles(&r, &gone(&r), &only_embeddings, &HashMap::new()).is_none());
    }

    #[test]
    fn vision_with_no_vision_model_is_left_unset_and_the_other_roles_still_fall_back() {
        let cat = JValue::Arr(vec![row("alpha", true, &[]), row("beta", false, &[])]);
        let r = roles(&[
            ("fast", "gone-f"),
            ("smart", "alpha"),
            ("vision", "old-eyes"),
        ]);
        let missing = missing_roles(&r, &cat).unwrap();
        assert_eq!(missing.len(), 2);
        let (out, done) = fall_back_stale_roles(&r, &missing, &cat, &HashMap::new()).unwrap();
        // A text-only model never stands in for Vision, even the one Smart uses.
        assert!(!out.get("vision").truthy(), "{out:?}");
        assert_eq!(out.get("fast").as_str(), Some("alpha"));
        // No note for the unset role: the notes name substitutes only.
        assert_eq!(done.len(), 1);
        assert_eq!(done[0].role, Role::Fast);
        // The stored roles are not touched.
        assert_eq!(r.get("vision").as_str(), Some("old-eyes"));
    }

    #[test]
    fn a_borrowed_vision_model_must_itself_be_a_served_vision_model() {
        let cat = JValue::Arr(vec![
            row("alpha", true, &[]),
            row("see", false, &["vision"]),
        ]);
        let r = roles(&[("smart", "see"), ("vision", "old-eyes")]);
        let (out, _) = fall_back_stale_roles(&r, &gone(&r), &cat, &HashMap::new()).unwrap();
        assert_eq!(out.get("vision").as_str(), Some("see"));
    }

    #[test]
    fn a_failed_or_flagged_model_is_never_chosen_and_one_role_never_blocks_the_rest() {
        let mut bad = row("broken", true, &[]);
        let mut elsewhere = row("away", true, &[]);
        let mut sidecar = row("side", true, &[]);
        if let (JValue::Obj(b), JValue::Obj(e), JValue::Obj(s)) =
            (&mut bad, &mut elsewhere, &mut sidecar)
        {
            b.push(("failed".into(), JValue::Bool(true)));
            e.push(("servedElsewhere".into(), JValue::Bool(true)));
            s.push(("sidecarProtected".into(), JValue::Bool(true)));
        }
        let cat = JValue::Arr(vec![bad, elsewhere, sidecar, row("fine", false, &[])]);
        let r = roles(&[("fast", "a"), ("smart", "b"), ("code", "broken")]);
        let (out, done) = fall_back_stale_roles(&r, &gone(&r), &cat, &HashMap::new()).unwrap();
        for role in ["fast", "smart", "code"] {
            assert_eq!(out.get(role).as_str(), Some("fine"), "{role}");
        }
        assert_eq!(done.len(), 3);
    }

    /// #3505 follow-up: a model that is listed but whose load failed serves nothing, so a role that
    /// names it is gone (and falls back); the same listed model, loadable, is still served.
    #[test]
    fn a_listed_model_whose_load_failed_counts_as_gone() {
        let mut broken = row("broken", false, &[]);
        if let JValue::Obj(b) = &mut broken {
            b.push(("failed".into(), JValue::Bool(true)));
        }
        let cat = JValue::Arr(vec![broken, row("fine", true, &[])]);
        let r = roles(&[("fast", "broken"), ("smart", "fine")]);
        let missing = missing_roles(&r, &cat).unwrap();
        assert_eq!(missing.len(), 1);
        assert_eq!(missing[0].0, Role::Fast);
        assert_eq!(missing[0].1.as_str(), Some("broken"));
        // It falls back to the served model, never to the failed one.
        let (out, done) = fall_back_stale_roles(&r, &missing, &cat, &HashMap::new()).unwrap();
        assert_eq!(out.get("fast").as_str(), Some("fine"));
        assert_eq!(done[0].was, "broken");
        // `failed: false` is a served model.
        let mut ok = row("broken", false, &[]);
        if let JValue::Obj(b) = &mut ok {
            b.push(("failed".into(), JValue::Bool(false)));
        }
        assert!(
            missing_roles(&r, &JValue::Arr(vec![ok, row("fine", true, &[])]))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn a_chats_own_model_is_gone_when_the_catalogue_does_not_serve_it() {
        let mut no_file = row("nofile", false, &[]);
        if let JValue::Obj(b) = &mut no_file {
            b.push(("missingFile".into(), JValue::Bool(true)));
        }
        let mut broken = row("broken", false, &[]);
        if let JValue::Obj(b) = &mut broken {
            b.push(("failed".into(), JValue::Bool(true)));
        }
        let cat = JValue::Arr(vec![row("fine", true, &[]), no_file, broken]);
        assert!(!chat_model_gone(&cat, "fine"));
        assert!(chat_model_gone(&cat, "absent"));
        assert!(chat_model_gone(&cat, "nofile"));
        assert!(chat_model_gone(&cat, "broken"));
        // An unknown catalogue (the engine did not answer) reports nothing gone.
        assert!(!chat_model_gone(&JValue::Null, "absent"));
    }

    #[test]
    fn a_chats_fallback_says_load_failed_only_for_a_listed_model_whose_file_is_there() {
        let mut no_file = row("nofile", false, &[]);
        let mut broken = row("broken", false, &[]);
        let mut broken_no_file = row("both", false, &[]);
        for (r, keys) in [
            (&mut no_file, &["missingFile"][..]),
            (&mut broken, &["failed"][..]),
            (&mut broken_no_file, &["failed", "missingFile"][..]),
        ] {
            if let JValue::Obj(b) = r {
                for k in keys {
                    b.push(((*k).into(), JValue::Bool(true)));
                }
            }
        }
        let cat = JValue::Arr(vec![
            row("fine", true, &[]),
            no_file,
            broken,
            broken_no_file,
        ]);
        assert_eq!(chat_model_fallback_why(&cat, "fine"), None);
        assert_eq!(chat_model_fallback_why(&cat, "broken"), Some("load_failed"));
        assert_eq!(chat_model_fallback_why(&cat, "nofile"), Some("model_gone"));
        assert_eq!(chat_model_fallback_why(&cat, "both"), Some("model_gone"));
        assert_eq!(chat_model_fallback_why(&cat, "absent"), Some("model_gone"));
        assert_eq!(chat_model_fallback_why(&JValue::Null, "absent"), None);
    }

    #[test]
    fn the_chat_fallback_joins_the_role_fallbacks_first() {
        assert_eq!(fallbacks_note_with_chat(&[], None), None);
        let one = fallbacks_note_with_chat(&[], Some(("old", "new", "model_gone"))).unwrap();
        let JValue::Arr(items) = &one else { panic!() };
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].get("role").as_str(), Some("chat"));
        assert_eq!(items[0].get("was").as_str(), Some("old"));
        assert_eq!(items[0].get("now").as_str(), Some("new"));
        assert_eq!(items[0].get("why").as_str(), Some("model_gone"));
        let role = Fallback {
            role: Role::Fast,
            was: "a".into(),
            now: "b".into(),
        };
        let both = fallbacks_note_with_chat(
            std::slice::from_ref(&role),
            Some(("old", "b", "load_failed")),
        )
        .unwrap();
        let JValue::Arr(items) = &both else { panic!() };
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].get("role").as_str(), Some("chat"));
        assert_eq!(items[1].get("role").as_str(), Some("fast"));
        // With no chat model gone it is exactly the roles' note.
        assert_eq!(
            fallbacks_note_with_chat(std::slice::from_ref(&role), None),
            Some(fallbacks_note(std::slice::from_ref(&role)))
        );
    }

    #[test]
    fn the_system_model_of_the_roles_file_is_never_chosen() {
        let cat = JValue::Arr(vec![row("sysmodel", true, &[]), row("zed", false, &[])]);
        let sys = HashMap::from([("sysmodel".to_owned(), "system-routing".to_owned())]);
        let r = roles(&[("fast", "a")]);
        let (out, _) = fall_back_stale_roles(&r, &gone(&r), &cat, &sys).unwrap();
        assert_eq!(out.get("fast").as_str(), Some("zed"));
    }

    #[test]
    fn a_saved_model_that_is_not_a_string_is_noted_as_text() {
        let cat = JValue::Arr(vec![row("only", true, &[])]);
        let r = JValue::obj([("fast", JValue::Num(7.0)), ("smart", JValue::from("only"))]);
        let m = vec![(Role::Fast, JValue::Num(7.0))];
        let (out, done) = fall_back_stale_roles(&r, &m, &cat, &HashMap::new()).unwrap();
        assert_eq!(out.get("fast").as_str(), Some("only"));
        assert_eq!(done[0].was, "7");
        assert_eq!(model_text(&JValue::from("x")), "x");
        assert_eq!(model_text(&JValue::Null), "null");
    }

    #[test]
    fn the_note_says_what_fell_back_and_why() {
        let note = fallbacks_note(&[Fallback {
            role: Role::Smart,
            was: "old".into(),
            now: "big".into(),
        }]);
        let first = match &note {
            JValue::Arr(a) => a.first().unwrap().clone(),
            _ => panic!("not a list"),
        };
        assert_eq!(first.get("role").as_str(), Some("smart"));
        assert_eq!(first.get("was").as_str(), Some("old"));
        assert_eq!(first.get("now").as_str(), Some("big"));
        assert_eq!(first.get("why").as_str(), Some("model_gone"));
    }

    /// sbstndalton/noevia#3516: the name never makes a model an embedding or reranking model; the
    /// labels (from the model metadata) do.
    #[test]
    fn the_labels_decide_never_the_name() {
        let none = HashMap::new();
        let no_labels = JValue::Arr(vec![]);
        for name in ["syn-embed-chat", "syn-Reranker-chat"] {
            assert!(
                matches!(
                    is_chat_generation_model(&JValue::from(name), &no_labels, &none),
                    Ok(true)
                ),
                "{name}"
            );
        }
        let vectors = JValue::Arr(vec![JValue::from("embeddings")]);
        assert!(matches!(
            is_chat_generation_model(&JValue::from("syn-plain"), &vectors, &none),
            Ok(false)
        ));
    }

    /// sbstndalton/noevia#3571: `chat_guard` refuses a served model marked `chatCapable: false`
    /// even when it carries no embedding/reranking labels (e.g. a speculative draft model), while
    /// allowing normal chat-capable models (explicit `true` or omitted) unchanged.
    #[test]
    fn chat_guard_refuses_unlabelled_non_chat_capable_model() {
        let none = HashMap::new();
        let catalogue = JValue::Arr(vec![
            JValue::obj([
                ("name", JValue::from("dspark-unlabelled-draft")),
                ("labels", JValue::Arr(vec![])),
                ("chatCapable", JValue::Bool(false)),
            ]),
            JValue::obj([
                ("name", JValue::from("good-chat-explicit")),
                ("labels", JValue::Arr(vec![])),
                ("chatCapable", JValue::Bool(true)),
            ]),
            JValue::obj([
                ("name", JValue::from("good-chat-default")),
                ("labels", JValue::Arr(vec![])),
            ]),
        ]);
        let refused = chat_guard(&JValue::from("dspark-unlabelled-draft"), &catalogue, &none);
        match refused {
            Err(Halt::Refused(r)) => {
                assert_eq!(r.status, 409);
                assert!(r.error.contains("dspark-unlabelled-draft"), "{}", r.error);
            }
            other => panic!("expected 409 refusal, got {other:?}"),
        }
        assert!(chat_guard(&JValue::from("good-chat-explicit"), &catalogue, &none).is_ok());
        assert!(chat_guard(&JValue::from("good-chat-default"), &catalogue, &none).is_ok());
    }
}

#[cfg(test)]
mod hysteresis_tests_4104 {
    use super::*;

    fn roles_all() -> JValue {
        JValue::obj([
            ("fast", JValue::from("qwen-fast")),
            ("smart", JValue::from("qwen-smart")),
            ("code", JValue::from("qwen-code")),
            ("creative", JValue::from("qwen-creative")),
            ("vision", JValue::from("qwen-vision")),
        ])
    }

    fn row(name: &str, loaded: bool) -> JValue {
        JValue::obj([
            ("name", JValue::from(name)),
            ("loaded", JValue::Bool(loaded)),
            ("labels", JValue::Arr(Vec::new())),
        ])
    }

    fn row_with(name: &str, fields: &[(&str, JValue)]) -> JValue {
        let mut out = vec![
            ("name".to_owned(), JValue::from(name)),
            ("labels".to_owned(), JValue::Arr(Vec::new())),
        ];
        for (k, v) in fields {
            out.push(((*k).to_owned(), v.clone()));
        }
        JValue::Obj(out)
    }

    fn all_tools(_: &str) -> bool {
        true
    }

    #[test]
    fn warm_smart_absorbs_fast_and_never_swaps_down_4104() {
        let roles = roles_all();
        let installed = JValue::Arr(vec![row("qwen-fast", false), row("qwen-smart", true)]);
        let scores = JValue::obj([("fast", JValue::Num(0.95)), ("smart", JValue::Num(0.05))]);
        let turn = HysteresisTurn::simple("Reply with one sentence.", Some(&scores));
        assert_eq!(
            apply_warm_hysteresis(Role::Fast, &roles, &installed, &turn, all_tools),
            Role::Smart
        );
    }

    #[test]
    fn already_warm_role_and_both_warm_keep_chosen_role_4104() {
        let roles = roles_all();
        // Both warm -> chosen role is already warm, so never override (kills M8).
        let both = JValue::Arr(vec![row("qwen-fast", true), row("qwen-smart", true)]);
        let marginal = JValue::obj([("fast", JValue::Num(0.49)), ("smart", JValue::Num(0.51))]);
        let t = HysteresisTurn::simple("hi", Some(&marginal));
        assert_eq!(
            apply_warm_hysteresis(Role::Fast, &roles, &both, &t, all_tools),
            Role::Fast
        );
        assert_eq!(
            apply_warm_hysteresis(Role::Smart, &roles, &both, &t, all_tools),
            Role::Smart
        );
        // fast == smart
        let same = JValue::obj([
            ("fast", JValue::from("qwen-one")),
            ("smart", JValue::from("qwen-one")),
        ]);
        let one = JValue::Arr(vec![row("qwen-one", true)]);
        assert_eq!(
            apply_warm_hysteresis(Role::Fast, &same, &one, &t, all_tools),
            Role::Fast
        );
    }

    #[test]
    fn exact_margin_and_solo_score_boundaries_4104() {
        let roles = roles_all();
        let installed = JValue::Arr(vec![row("qwen-fast", true), row("qwen-smart", false)]);
        // 0.349 < 0.35 -> stay Fast; 0.350 >= 0.35 -> swap Smart (kills M1, M6).
        let below = JValue::obj([("fast", JValue::Num(0.325)), ("smart", JValue::Num(0.674))]);
        assert_eq!(
            apply_warm_hysteresis(
                Role::Smart,
                &roles,
                &installed,
                &HysteresisTurn::simple("Summarize.", Some(&below)),
                all_tools
            ),
            Role::Fast
        );
        let at = JValue::obj([("fast", JValue::Num(0.325)), ("smart", JValue::Num(0.675))]);
        assert_eq!(
            apply_warm_hysteresis(
                Role::Smart,
                &roles,
                &installed,
                &HysteresisTurn::simple("Summarize.", Some(&at)),
                all_tools
            ),
            Role::Smart
        );
        // Solo score (no runner-up): 0.849 < 0.85 -> Fast; 0.850 >= 0.85 -> Smart (kills M2, M7).
        let solo_below = JValue::obj([("smart", JValue::Num(0.849))]);
        assert_eq!(
            apply_warm_hysteresis(
                Role::Smart,
                &roles,
                &installed,
                &HysteresisTurn::simple("Summarize.", Some(&solo_below)),
                all_tools
            ),
            Role::Fast
        );
        let solo_at = JValue::obj([("smart", JValue::Num(0.85))]);
        assert_eq!(
            apply_warm_hysteresis(
                Role::Smart,
                &roles,
                &installed,
                &HysteresisTurn::simple("Summarize.", Some(&solo_at)),
                all_tools
            ),
            Role::Smart
        );
    }

    #[test]
    fn swap_cost_scales_with_model_size_gb_4104() {
        let roles = roles_all();
        // Small 4 GB Smart model (~16.9 s swap) -> margin clamped to 0.15; 0.16 margin swaps.
        let small_smart = JValue::Arr(vec![
            row("qwen-fast", true),
            row_with(
                "qwen-smart",
                &[
                    ("loaded", JValue::Bool(false)),
                    ("sizeGb", JValue::Num(4.0)),
                ],
            ),
        ]);
        let margin_16 = JValue::obj([("fast", JValue::Num(0.42)), ("smart", JValue::Num(0.58))]);
        assert_eq!(
            apply_warm_hysteresis(
                Role::Smart,
                &roles,
                &small_smart,
                &HysteresisTurn::simple("Summarize.", Some(&margin_16)),
                all_tools
            ),
            Role::Smart
        );
        // Huge 40 GB Smart model (~97 s swap) -> margin clamped to 0.50; 0.40 margin stays Fast.
        let huge_smart = JValue::Arr(vec![
            row("qwen-fast", true),
            row_with(
                "qwen-smart",
                &[
                    ("loaded", JValue::Bool(false)),
                    ("sizeGb", JValue::Num(40.0)),
                ],
            ),
        ]);
        let margin_40 = JValue::obj([("fast", JValue::Num(0.30)), ("smart", JValue::Num(0.70))]);
        assert_eq!(
            apply_warm_hysteresis(
                Role::Smart,
                &roles,
                &huge_smart,
                &HysteresisTurn::simple("Summarize.", Some(&margin_40)),
                all_tools
            ),
            Role::Fast
        );
    }

    #[test]
    fn three_option_scores_compare_against_runner_up_4104() {
        let roles = roles_all();
        let installed = JValue::Arr(vec![
            row("qwen-fast", true),
            row("qwen-smart", false),
            row("qwen-code", false),
        ]);
        // {fast: 0.10, code: 0.40, smart: 0.50}: smart beats runner-up code by only 0.10 -> stay Fast.
        let skewed = JValue::obj([
            ("fast", JValue::Num(0.10)),
            ("code", JValue::Num(0.40)),
            ("smart", JValue::Num(0.50)),
        ]);
        assert_eq!(
            apply_warm_hysteresis(
                Role::Smart,
                &roles,
                &installed,
                &HysteresisTurn::simple("Summarize.", Some(&skewed)),
                all_tools
            ),
            Role::Fast
        );
        // {fast: 0.20, code: 0.15, smart: 0.65}: smart beats runner-up fast by 0.45 >= 0.35 -> swap Smart.
        let clear = JValue::obj([
            ("fast", JValue::Num(0.20)),
            ("code", JValue::Num(0.15)),
            ("smart", JValue::Num(0.65)),
        ]);
        assert_eq!(
            apply_warm_hysteresis(
                Role::Smart,
                &roles,
                &installed,
                &HysteresisTurn::simple("Summarize.", Some(&clear)),
                all_tools
            ),
            Role::Smart
        );
    }

    #[test]
    fn capability_gates_prevent_context_high_n_ctx_and_tool_traps_4104() {
        let roles = roles_all();
        // 1. contextProfile: "high" where Smart has -long and warm Fast lacks -long -> never demote.
        let high_cat = JValue::Arr(vec![
            row("qwen-fast", true),
            row_with(
                "qwen-smart",
                &[
                    ("loaded", JValue::Bool(false)),
                    ("longVariant", JValue::from("qwen-smart-long")),
                    ("longLoaded", JValue::Bool(false)),
                ],
            ),
        ]);
        let high_turn = HysteresisTurn {
            context_high: true,
            ..HysteresisTurn::simple("Summarize.", None)
        };
        assert_eq!(
            apply_warm_hysteresis(Role::Smart, &roles, &high_cat, &high_turn, all_tools),
            Role::Smart
        );

        // 2. contextProfile: "high" where base Fast is loaded but has unloaded fast-long -> Fast is NOT warm!
        let fast_base_only = JValue::Arr(vec![
            row_with(
                "qwen-fast",
                &[
                    ("loaded", JValue::Bool(true)),
                    ("longVariant", JValue::from("qwen-fast-long")),
                    ("longLoaded", JValue::Bool(false)),
                ],
            ),
            row_with(
                "qwen-smart",
                &[
                    ("loaded", JValue::Bool(false)),
                    ("longVariant", JValue::from("qwen-smart-long")),
                    ("longLoaded", JValue::Bool(false)),
                ],
            ),
        ]);
        assert_eq!(
            apply_warm_hysteresis(Role::Smart, &roles, &fast_base_only, &high_turn, all_tools),
            Role::Smart
        );

        // 3. longLoaded: true on Smart is recognized as warm.
        let long_warm = JValue::Arr(vec![
            row("qwen-fast", false),
            row_with(
                "qwen-smart",
                &[
                    ("loaded", JValue::Bool(false)),
                    ("longVariant", JValue::from("qwen-smart-long")),
                    ("longLoaded", JValue::Bool(true)),
                ],
            ),
        ]);
        assert_eq!(
            apply_warm_hysteresis(Role::Fast, &roles, &long_warm, &high_turn, all_tools),
            Role::Smart
        );

        // 4. Large history/files exceeding warm Fast n_ctx -> never demote Smart -> Fast.
        let small_ctx_fast = JValue::Arr(vec![
            row_with(
                "qwen-fast",
                &[
                    ("loaded", JValue::Bool(true)),
                    ("nCtx", JValue::Num(8192.0)),
                ],
            ),
            row_with(
                "qwen-smart",
                &[
                    ("loaded", JValue::Bool(false)),
                    ("nCtx", JValue::Num(32768.0)),
                ],
            ),
        ]);
        let big_input = HysteresisTurn {
            estimated_input_tokens: 7000,
            ..HysteresisTurn::simple("Summarize the contradictions.", None)
        };
        assert_eq!(
            apply_warm_hysteresis(Role::Smart, &roles, &small_ctx_fast, &big_input, all_tools),
            Role::Smart
        );

        // 5. Tools needed: warm model lacking tool support never traps the turn (both directions).
        let tools_turn = HysteresisTurn {
            needs_tools: true,
            ..HysteresisTurn::simple("Check my calendar.", None)
        };
        let fast_warm = JValue::Arr(vec![row("qwen-fast", true), row("qwen-smart", false)]);
        assert_eq!(
            apply_warm_hysteresis(Role::Smart, &roles, &fast_warm, &tools_turn, |m| m
                != "qwen-fast"),
            Role::Smart
        );
        let smart_warm = JValue::Arr(vec![row("qwen-fast", false), row("qwen-smart", true)]);
        assert_eq!(
            apply_warm_hysteresis(Role::Fast, &roles, &smart_warm, &tools_turn, |m| m
                != "qwen-smart"),
            Role::Fast
        );
    }

    #[test]
    fn loading_state_and_fallback_llm_classifier_and_code_anti_oscillation_4104() {
        let roles = roles_all();
        // 1. Smart is currently "loading" -> treat as warm so Turn 2 doesn't evict the in-progress load.
        let loading_smart = JValue::Arr(vec![
            row("qwen-fast", false),
            row_with(
                "qwen-smart",
                &[
                    ("loaded", JValue::Bool(false)),
                    ("loading", JValue::Bool(true)),
                ],
            ),
        ]);
        assert_eq!(
            apply_warm_hysteresis(
                Role::Fast,
                &roles,
                &loading_smart,
                &HysteresisTurn::simple("hi", None),
                all_tools
            ),
            Role::Smart
        );

        // 2. Fallback LLM classifier verdict (when System One is unavailable) is respected.
        let fast_warm = JValue::Arr(vec![row("qwen-fast", true), row("qwen-smart", false)]);
        let llm_turn = HysteresisTurn {
            llm_classified: true,
            ..HysteresisTurn::simple("Compare these two treaties.", None)
        };
        assert_eq!(
            apply_warm_hysteresis(Role::Smart, &roles, &fast_warm, &llm_turn, all_tools),
            Role::Smart
        );

        // 3. Multi-turn Code <-> Fast anti-oscillation: warm Code absorbs short follow-up.
        let code_warm = JValue::Arr(vec![
            row("qwen-fast", false),
            row("qwen-smart", false),
            row("qwen-code", true),
        ]);
        assert_eq!(
            apply_warm_hysteresis(
                Role::Fast,
                &roles,
                &code_warm,
                &HysteresisTurn::simple("What does line 3 mean?", None),
                all_tools
            ),
            Role::Code
        );
        // Creative & Vision pass through untouched.
        assert_eq!(
            apply_warm_hysteresis(
                Role::Creative,
                &roles,
                &code_warm,
                &HysteresisTurn::simple("Write a poem.", None),
                all_tools
            ),
            Role::Creative
        );
        assert_eq!(
            apply_warm_hysteresis(
                Role::Vision,
                &roles,
                &code_warm,
                &HysteresisTurn::simple("Describe this image.", None),
                all_tools
            ),
            Role::Vision
        );
    }

    #[test]
    fn fail_open_on_unknown_catalogue_malformed_labels_non_finite_scores_and_non_chat_filters_4104()
    {
        let roles = roles_all();
        // Router unreachable (JValue::Null) -> fail open.
        assert_eq!(
            apply_warm_hysteresis(
                Role::Smart,
                &roles,
                &JValue::Null,
                &HysteresisTurn::simple("hi", None),
                all_tools
            ),
            Role::Smart
        );
        // Malformed labels (not an array) -> Err(Thrown) -> fail open.
        let bad_labels = JValue::Arr(vec![JValue::obj([
            ("name", JValue::from("qwen-fast")),
            ("loaded", JValue::Bool(true)),
            ("labels", JValue::from("not-an-array")),
        ])]);
        assert_eq!(
            apply_warm_hysteresis(
                Role::Smart,
                &roles,
                &bad_labels,
                &HysteresisTurn::simple("hi", None),
                all_tools
            ),
            Role::Smart
        );
        // Non-finite scores (NaN / Infinity) do not trigger swap.
        let fast_warm = JValue::Arr(vec![row("qwen-fast", true), row("qwen-smart", false)]);
        let nan_scores =
            JValue::obj([("fast", JValue::Num(0.1)), ("smart", JValue::Num(f64::NAN))]);
        assert_eq!(
            apply_warm_hysteresis(
                Role::Smart,
                &roles,
                &fast_warm,
                &HysteresisTurn::simple("hi", Some(&nan_scores)),
                all_tools
            ),
            Role::Fast
        );
        let inf_scores = JValue::obj([
            ("fast", JValue::Num(0.1)),
            ("smart", JValue::Num(f64::INFINITY)),
        ]);
        assert_eq!(
            apply_warm_hysteresis(
                Role::Smart,
                &roles,
                &fast_warm,
                &HysteresisTurn::simple("hi", Some(&inf_scores)),
                all_tools
            ),
            Role::Fast
        );
        // Filtered non-chat / system / remote / sidecarProtected / chatCapable:false entries never count as warm.
        let filtered = JValue::Arr(vec![
            row_with(
                "qwen-fast",
                &[
                    ("loaded", JValue::Bool(true)),
                    ("system", JValue::Bool(true)),
                ],
            ),
            row_with(
                "qwen-smart",
                &[
                    ("loaded", JValue::Bool(true)),
                    ("servedElsewhere", JValue::Bool(true)),
                ],
            ),
            row_with(
                "qwen-code",
                &[
                    ("loaded", JValue::Bool(true)),
                    ("sidecarProtected", JValue::Bool(true)),
                ],
            ),
            JValue::obj([
                ("name", JValue::from("rerank-1")),
                ("loaded", JValue::Bool(true)),
                ("labels", JValue::Arr(vec![JValue::from("reranker")])),
            ]),
            row_with(
                "ocr-1",
                &[
                    ("loaded", JValue::Bool(true)),
                    ("chatCapable", JValue::Bool(false)),
                ],
            ),
        ]);
        assert_eq!(
            apply_warm_hysteresis(
                Role::Smart,
                &roles,
                &filtered,
                &HysteresisTurn::simple("hi", None),
                all_tools
            ),
            Role::Smart
        );
    }

    #[test]
    fn clamp_bands_size_gb_edges_and_large_n_ctx_overflow_safety_4104() {
        let roles = roles_all();
        // Lower clamp band (kills M2): sizeGb=4.0 -> swap_secs=16.89 -> unclamped margin=0.0985,
        // clamped to SWAP_MARGIN_MIN=0.15. Margin 0.12 (in (0.0985, 0.15)) MUST stay Fast.
        let small_smart = JValue::Arr(vec![
            row("qwen-fast", true),
            row_with(
                "qwen-smart",
                &[
                    ("loaded", JValue::Bool(false)),
                    ("sizeGb", JValue::Num(4.0)),
                ],
            ),
        ]);
        let margin_12 = JValue::obj([("fast", JValue::Num(0.44)), ("smart", JValue::Num(0.56))]);
        assert_eq!(
            apply_warm_hysteresis(
                Role::Smart,
                &roles,
                &small_smart,
                &HysteresisTurn::simple("Summarize.", Some(&margin_12)),
                all_tools
            ),
            Role::Fast,
            "margin 0.12 < lower clamp 0.15 must stay on warm Fast"
        );
        // Upper clamp band (kills M2): sizeGb=40.0 -> swap_secs=96.89 -> unclamped margin=0.565,
        // clamped to SWAP_MARGIN_MAX=0.50. Margin 0.52 (in (0.50, 0.565)) MUST swap to Smart.
        let huge_smart = JValue::Arr(vec![
            row("qwen-fast", true),
            row_with(
                "qwen-smart",
                &[
                    ("loaded", JValue::Bool(false)),
                    ("sizeGb", JValue::Num(40.0)),
                ],
            ),
        ]);
        let margin_52 = JValue::obj([("fast", JValue::Num(0.24)), ("smart", JValue::Num(0.76))]);
        assert_eq!(
            apply_warm_hysteresis(
                Role::Smart,
                &roles,
                &huge_smart,
                &HysteresisTurn::simple("Summarize.", Some(&margin_52)),
                all_tools
            ),
            Role::Smart,
            "margin 0.52 >= upper clamp 0.50 must swap to Smart"
        );
        // L2: sizeGb edge inputs (0.0, negative, NaN, Infinity) fall back to role defaults.
        for bad in [0.0, -4.0, f64::NAN, f64::INFINITY] {
            let r = row_with("qwen-smart", &[("sizeGb", JValue::Num(bad))]);
            assert_eq!(
                estimated_swap_secs(Role::Smart, Some(&r)),
                DEFAULT_SMART_SWAP_SECS
            );
        }
        assert_eq!(swap_margin_for_secs(0.0), SWAP_MARGIN_MIN);
        assert_eq!(swap_margin_for_secs(-5.0), SWAP_MARGIN_MIN);
        assert_eq!(swap_margin_for_secs(f64::NAN), SWAP_MARGIN_MIN);
        assert_eq!(swap_margin_for_secs(f64::INFINITY), SWAP_MARGIN_MIN);
        // L1: huge nCtx saturates safely without panicking or wrapping in `(c_ctx * 3) / 4`.
        let huge_ctx = JValue::Arr(vec![
            row_with(
                "qwen-fast",
                &[("loaded", JValue::Bool(true)), ("nCtx", JValue::Num(1e20))],
            ),
            row("qwen-smart", false),
        ]);
        assert_eq!(
            apply_warm_hysteresis(
                Role::Smart,
                &roles,
                &huge_ctx,
                &HysteresisTurn::simple("Summarize.", None),
                all_tools
            ),
            Role::Fast
        );
    }

    #[test]
    fn large_context_unknown_n_ctx_and_wants_smart_and_code_arm_4104() {
        let roles = roles_all();
        let fast_warm = JValue::Arr(vec![
            row("qwen-fast", true),
            row("qwen-smart", false),
            row("qwen-code", false),
        ]);
        // Kills M6 (unknown nCtx + estimated_input_tokens > LARGE_CONTEXT_TOKENS):
        // blocks both Smart -> Fast and Code -> Fast (M3).
        let big_unknown = HysteresisTurn {
            estimated_input_tokens: LARGE_CONTEXT_TOKENS + 500,
            ..HysteresisTurn::simple("Summarize the attached report.", None)
        };
        assert_eq!(
            apply_warm_hysteresis(Role::Smart, &roles, &fast_warm, &big_unknown, all_tools),
            Role::Smart
        );
        assert_eq!(
            apply_warm_hysteresis(Role::Code, &roles, &fast_warm, &big_unknown, all_tools),
            Role::Code
        );

        // Kills M11: router::wants_smart escalates Smart against warm Fast even with marginal scores.
        let marginal = JValue::obj([("fast", JValue::Num(0.42)), ("smart", JValue::Num(0.58))]);
        assert_eq!(
            apply_warm_hysteresis(
                Role::Smart,
                &roles,
                &fast_warm,
                &HysteresisTurn::simple(
                    "Debug and refactor this distributed lock algorithm step-by-step.",
                    Some(&marginal),
                ),
                all_tools
            ),
            Role::Smart
        );

        // Kills M9: full Role::Code arm against warm Fast and warm Smart.
        let borderline_code =
            JValue::obj([("fast", JValue::Num(0.45)), ("code", JValue::Num(0.55))]);
        assert_eq!(
            apply_warm_hysteresis(
                Role::Code,
                &roles,
                &fast_warm,
                &HysteresisTurn::simple("Check this snippet.", Some(&borderline_code)),
                all_tools
            ),
            Role::Fast,
            "borderline Code score (0.10 < 0.2625) must stay on warm Fast"
        );
        let strong_code = JValue::obj([("fast", JValue::Num(0.20)), ("code", JValue::Num(0.80))]);
        assert_eq!(
            apply_warm_hysteresis(
                Role::Code,
                &roles,
                &fast_warm,
                &HysteresisTurn::simple("Check this snippet.", Some(&strong_code)),
                all_tools
            ),
            Role::Code,
            "strong Code score (0.60 >= 0.2625) must swap to Code"
        );
        assert_eq!(
            apply_warm_hysteresis(
                Role::Code,
                &roles,
                &fast_warm,
                &HysteresisTurn::simple(
                    "Fix this:\n```rust\nfn main() {}\n```",
                    Some(&borderline_code)
                ),
                all_tools
            ),
            Role::Code,
            "explicit wants_code signal against warm Fast swaps to Code"
        );
        let llm_code = HysteresisTurn {
            llm_classified: true,
            ..HysteresisTurn::simple("Check this snippet.", None)
        };
        assert_eq!(
            apply_warm_hysteresis(Role::Code, &roles, &fast_warm, &llm_code, all_tools),
            Role::Code
        );
        // Warm Smart absorbs borderline Code turn.
        let smart_warm = JValue::Arr(vec![
            row("qwen-fast", false),
            row("qwen-smart", true),
            row("qwen-code", false),
        ]);
        let borderline_smart_code =
            JValue::obj([("smart", JValue::Num(0.45)), ("code", JValue::Num(0.55))]);
        assert_eq!(
            apply_warm_hysteresis(
                Role::Code,
                &roles,
                &smart_warm,
                &HysteresisTurn::simple("Check this snippet.", Some(&borderline_smart_code)),
                all_tools
            ),
            Role::Smart
        );

        // H4: warm Code is NOT evicted by wants_smart code keywords on borderline Smart turns.
        let code_warm = JValue::Arr(vec![
            row("qwen-fast", false),
            row("qwen-smart", false),
            row("qwen-code", true),
        ]);
        let borderline_code_smart = JValue::obj([
            ("code", JValue::Num(0.45)),
            ("smart", JValue::Num(0.50)),
            ("fast", JValue::Num(0.05)),
        ]);
        assert_eq!(
            apply_warm_hysteresis(
                Role::Smart,
                &roles,
                &code_warm,
                &HysteresisTurn::simple(
                    "Can you debug and refactor this SQL migration function?",
                    Some(&borderline_code_smart),
                ),
                all_tools
            ),
            Role::Code,
            "warm Code must not oscillate to Smart on code keywords with borderline score"
        );
    }

    #[test]
    fn h1_long_loaded_is_not_warm_when_context_high_false_and_m2_failed_excluded_4104() {
        let roles = roles_all();
        // H1: qwen-fast-long is loaded, base qwen-fast is unloaded, context_high == false.
        // Must NOT demote Smart -> Fast (which would cold-swap to unloaded base qwen-fast).
        let fast_long_only = JValue::Arr(vec![
            row_with(
                "qwen-fast",
                &[
                    ("loaded", JValue::Bool(false)),
                    ("longVariant", JValue::from("qwen-fast-long")),
                    ("longLoaded", JValue::Bool(true)),
                ],
            ),
            row("qwen-smart", false),
        ]);
        assert_eq!(
            apply_warm_hysteresis(
                Role::Smart,
                &roles,
                &fast_long_only,
                &HysteresisTurn::simple("Summarize.", None),
                all_tools
            ),
            Role::Smart
        );
        // Same in reverse: qwen-smart-long loaded with context_high == false must NOT upgrade Fast -> Smart.
        let smart_long_only = JValue::Arr(vec![
            row("qwen-fast", false),
            row_with(
                "qwen-smart",
                &[
                    ("loaded", JValue::Bool(false)),
                    ("longVariant", JValue::from("qwen-smart-long")),
                    ("longLoaded", JValue::Bool(true)),
                ],
            ),
        ]);
        assert_eq!(
            apply_warm_hysteresis(
                Role::Fast,
                &roles,
                &smart_long_only,
                &HysteresisTurn::simple("hi", None),
                all_tools
            ),
            Role::Fast
        );
        // M2: loading row with failed:true or missingFile:true must NOT count as warm.
        let failed_loading = JValue::Arr(vec![
            row("qwen-fast", false),
            row_with(
                "qwen-smart",
                &[
                    ("loaded", JValue::Bool(false)),
                    ("loading", JValue::Bool(true)),
                    ("failed", JValue::Bool(true)),
                ],
            ),
        ]);
        assert_eq!(
            apply_warm_hysteresis(
                Role::Fast,
                &roles,
                &failed_loading,
                &HysteresisTurn::simple("hi", None),
                all_tools
            ),
            Role::Fast
        );
        let missing_loading = JValue::Arr(vec![
            row("qwen-fast", false),
            row_with(
                "qwen-smart",
                &[
                    ("loaded", JValue::Bool(false)),
                    ("loading", JValue::Bool(true)),
                    ("missingFile", JValue::Bool(true)),
                ],
            ),
        ]);
        assert_eq!(
            apply_warm_hysteresis(
                Role::Fast,
                &roles,
                &missing_loading,
                &HysteresisTurn::simple("hi", None),
                all_tools
            ),
            Role::Fast
        );
    }

    #[test]
    fn apply_warm_hysteresis_queries_long_variant_for_tools_when_context_high_4154() {
        use std::cell::RefCell;

        let roles = JValue::obj([
            ("fast", JValue::from("qwen-fast")),
            ("smart", JValue::from("qwen-smart")),
        ]);
        let cat_long_warm = JValue::Arr(vec![
            row_with(
                "qwen-fast",
                &[
                    ("loaded", JValue::Bool(false)),
                    ("longVariant", JValue::from("qwen-fast-long")),
                    ("longLoaded", JValue::Bool(true)),
                ],
            ),
            row_with(
                "qwen-smart",
                &[
                    ("loaded", JValue::Bool(false)),
                    ("longVariant", JValue::from("qwen-smart-long")),
                    ("longLoaded", JValue::Bool(false)),
                ],
            ),
        ]);
        let high_tools_turn = HysteresisTurn {
            context_high: true,
            needs_tools: true,
            ..HysteresisTurn::simple("Check my notes.", None)
        };
        let queried = RefCell::new(Vec::<String>::new());
        let picked =
            apply_warm_hysteresis(Role::Smart, &roles, &cat_long_warm, &high_tools_turn, |m| {
                queried.borrow_mut().push(m.to_owned());
                // Base id allows tools, `-long` id rejects them.
                m != "qwen-fast-long"
            });
        assert_eq!(picked, Role::Smart);
        assert_eq!(
            queried.borrow().as_slice(),
            ["qwen-fast-long"],
            "context_high tool check must query the longVariant id, not the base id"
        );

        // When context_high is true and candidate has no longVariant, fall back to base id.
        let cat_no_long = JValue::Arr(vec![row("qwen-fast", true), row("qwen-smart", false)]);
        queried.borrow_mut().clear();
        let picked_no_long =
            apply_warm_hysteresis(Role::Smart, &roles, &cat_no_long, &high_tools_turn, |m| {
                queried.borrow_mut().push(m.to_owned());
                m != "qwen-fast"
            });
        assert_eq!(picked_no_long, Role::Smart);
        assert_eq!(queried.borrow().as_slice(), ["qwen-fast"]);

        // When context_high is false, even with a longVariant present, query the base id.
        let low_tools_turn = HysteresisTurn {
            context_high: false,
            needs_tools: true,
            ..HysteresisTurn::simple("Check my notes.", None)
        };
        let cat_base_warm = JValue::Arr(vec![
            row_with(
                "qwen-fast",
                &[
                    ("loaded", JValue::Bool(true)),
                    ("longVariant", JValue::from("qwen-fast-long")),
                    ("longLoaded", JValue::Bool(false)),
                ],
            ),
            row("qwen-smart", false),
        ]);
        queried.borrow_mut().clear();
        let picked_low =
            apply_warm_hysteresis(Role::Smart, &roles, &cat_base_warm, &low_tools_turn, |m| {
                queried.borrow_mut().push(m.to_owned());
                m != "qwen-fast"
            });
        assert_eq!(picked_low, Role::Smart);
        assert_eq!(queried.borrow().as_slice(), ["qwen-fast"]);
    }
}
