//! Governed tool resolution, policy enforcement, and execution bridge for Agents task runs
//! (noevia#4238).
//!
//! Security boundaries enforced here (all fail-closed):
//! - **Admin switch**: callers invoke this bridge ONLY when `server_agents::Admin::task_tools_enabled`
//!   is `true` (default ON per owner decision on #4245; admin can disable at any time).
//! - **Strict read-only allowlist**: only explicitly named read-only tools from `core`,
//!   `project-docs`, opt-in `storage-files` (when `storage_tools_call::offered()`), and
//!   account-permitted `web-search` (`tavily_search`, `tavily_extract`, `tavily_research`) are ever
//!   offered or executed. No write tools are ever offered or executed (`write = false` everywhere).
//! - **Diary unreachable (copied from existing tool bridge rules, never invented)**:
//!   - Diary tool names: [`crate::chat_graph::is_diary_tool`] (same rule as `tool_runner.rs`).
//!   - Diary spaces/projects: [`crate::chat_graph::is_diary_space`] +
//!     [`chat_prepare::retrieval::diary_project`] (same rule as `tool_runner.rs` `diary_scope`).
//!   - Diary/Brain paths in arguments: [`crate::brain_path_deny::brain_path_refusal`] with
//!     `local_turn = Some(false)` (same rule as `mcp_call.rs` for non-local/untrusted calls).
//!   - Storage tools: [`crate::storage_tools_call::answer`] unconditionally passes the connection's
//!     Diary `corpus_root` as `skip` and refuses storage-root Diary or non-WebDAV connections.
//!   - `ToolPolicy::for_turn(false, ...)` always keeps `diary_context = false` and `diary_enabled = false`.
//! - **Fail-closed policy reads**: any failure reading `tool_policies`, `ToolPrefs`, or MCP
//!   directory/readiness state fails closed (offers nothing on resolve; refuses the call with no
//!   approval card on execution).
//! - **Approval display integrity**: approval cards show the owner the FULL pretty-printed
//!   arguments (Diary-checked, printable, capped at [`APPROVAL_ARG_MAX_CHARS`]); if arguments
//!   cannot be shown in full, the call is DENIED instead of opening a card. Run logs stay redacted.
//! - **Workspace scoping**: project/file tools run strictly under the owning account's own
//!   `user_dir` and non-Diary `project_id`, after verifying the account is active.

use crate::agents_runner::BoxFut;
use chat_prepare::offer::ToolPolicy;
use chat_prepare::toolboxes::{self, Toolbox};
use chat_prepare::tools_mode::WEB_SEARCH_BOX;
use code_actions::policy as code_policy;
use js_json::{wtf16, JValue};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

/// Built-in read-only tools allowed in the `core` box.
pub const CORE_READ_TOOLS: &[&str] = &["get_current_time", "read_project_file"];
/// In-app read-only project tools allowed in the `project-docs` box.
pub const PROJECT_DOCS_READ_TOOLS: &[&str] =
    &["project_list_files", "project_read_file", "project_search"];
/// In-app read-only storage tools allowed in the `storage-files` box (personal, opt-in only).
pub const STORAGE_FILES_READ_TOOLS: &[&str] = &[
    "storage_list_folder",
    "storage_read_file",
    "storage_find_files",
];
/// Pinned read-only web-search tools allowed in the `web-search` box (review finding 3).
pub const WEB_SEARCH_READ_TOOLS: &[&str] = &["tavily_search", "tavily_extract", "tavily_research"];
/// Hard cap on tool result characters returned to the model (matches `tool_dispatch::TOOL_RESULT_CAP`).
pub const MAX_TOOL_RESULT_CHARS: usize = tool_dispatch::TOOL_RESULT_CAP;
/// Maximum pretty-printed argument characters shown on an owner-only approval card (review finding 1).
/// Calls whose pretty-printed arguments exceed this cap are DENIED rather than partially displayed.
pub const APPROVAL_ARG_MAX_CHARS: usize = 2048;
/// Built-in on-demand tool discovery meta-tool name (decision 10b / follow-up to #4245).
pub const FIND_TOOLS_NAME: &str = "find_tools";
/// Hard cap on the number of tool schemas returned/added per `find_tools` call.
pub const MAX_FIND_TOOLS_RESULTS: usize = 8;
/// Default number of matches returned when `max_results` is omitted.
pub const DEFAULT_FIND_TOOLS_RESULTS: usize = 5;
/// Hard cap on `find_tools` query length (prevents prompt/CPU abuse).
pub const MAX_FIND_TOOLS_QUERY_CHARS: usize = 200;
/// Maximum number of search tokens evaluated from one `find_tools` query.
const MAX_FIND_TOOLS_TOKENS: usize = 10;

/// Native schemas for the read-only in-app `project-docs` tools that Rust answers directly even
/// when external MCP discovery is not configured.
const NATIVE_PROJECT_DOCS_JSON: &str = r#"[
  {
    "type": "function",
    "function": {
      "name": "project_list_files",
      "description": "List the files attached to this task's project.",
      "parameters": { "type": "object", "properties": {}, "required": [] }
    }
  },
  {
    "type": "function",
    "function": {
      "name": "project_read_file",
      "description": "Read one project file by its listed name (or file name, if unique). Use offset to continue a long file.",
      "parameters": {
        "type": "object",
        "properties": {
          "name": { "type": "string" },
          "offset": { "type": "integer", "minimum": 0 },
          "startPage": { "type": "integer", "minimum": 1 },
          "endPage": { "type": "integer", "minimum": 1 }
        },
        "required": ["name"]
      }
    }
  }
]"#;

/// Exact copy of the tool bridge's Diary tool-name check (`tool_runner.rs` -> `chat_graph::is_diary_tool`).
pub fn is_diary_tool(name: &str) -> bool {
    crate::chat_graph::is_diary_tool(name)
}

/// Exact copy of `tool_runner.rs` `diary_scope`: a Diary space (`/diary/i` prefix) or Diary project
/// (`cowork-diary-extras` / Diary chat context project, fail-closed on parse error).
pub fn is_diary_project(id: &str) -> bool {
    crate::chat_graph::is_diary_space(id)
        || chat_prepare::retrieval::diary_project(&JValue::from(id)).unwrap_or(true)
}

/// Exact copy of the tool bridge's Diary/Brain argument path check (`brain_path_deny::brain_path_refusal`
/// with `local_turn = Some(false)`) plus top-level `spaceId`/`projectId` Diary-scope checks.
pub fn diary_arg_refusal(user_dir: Option<&Path>, args: &JValue) -> Option<&'static str> {
    if let Some(msg) = crate::brain_path_deny::brain_path_refusal(Some(false), user_dir, args) {
        return Some(msg);
    }
    for key in ["spaceId", "space_id", "projectId", "project_id"] {
        if let Some(val) = args.get(key).as_str() {
            if !val.is_empty() && is_diary_project(val) {
                return Some(crate::brain_path_deny::REFUSAL);
            }
        }
    }
    None
}

/// Strict visibly-printable character allowlist for approval card display (review r2 finding 2).
///
/// Allows ONLY printable ASCII (`\x20-\x7E`), JSON pretty-print newline (`\n`), and Unicode
/// visibly printable characters in General Categories `L`, `M`, `N`, `P`, and `S`, while rejecting
/// every `Default_Ignorable_Code_Point`, `Variation_Selector`, Hangul filler (`U+115F`, `U+1160`,
/// `U+3164`, `U+FFA0`), and Braille Pattern Blank (`U+2800`). Any other character (`Cc`, `Cf`,
/// `Cs`, `Co`, `Cn`, `Zl`, `Zp`, non-ASCII `Zs`, tag characters `U+E0000..=U+E007F`, variation
/// selectors `U+FE00..=U+FE0F` / `U+E0100..=U+E01EF`, `U+2060..=U+2064`, `U+00AD`, `U+034F`,
/// `U+180E`, etc.) fails this check so the call is DENIED instead of opening a misleading card.
fn is_visibly_printable_approval_text(pretty: &str) -> bool {
    static ALLOWED: std::sync::OnceLock<Option<regex::Regex>> = std::sync::OnceLock::new();
    static INVISIBLE: std::sync::OnceLock<Option<regex::Regex>> = std::sync::OnceLock::new();
    let Some(allowed) = ALLOWED
        .get_or_init(|| regex::Regex::new(r"^[\x20-\x7E\n\p{L}\p{M}\p{N}\p{P}\p{S}]*$").ok())
        .as_ref()
    else {
        return false;
    };
    let Some(invisible) = INVISIBLE
        .get_or_init(|| {
            regex::Regex::new(
                r"[\p{Default_Ignorable_Code_Point}\p{Variation_Selector}\u{115F}\u{1160}\u{3164}\u{FFA0}\u{2800}]",
            )
            .ok()
        })
        .as_ref()
    else {
        return false;
    };
    allowed.is_match(pretty) && !invisible.is_match(pretty)
}

/// Formats the FULL pretty-printed JSON arguments for an owner-only approval card (review finding 1).
///
/// If the arguments cannot be displayed in full (Diary hit, unprintable/bidi control characters,
/// unserializable JSON, or longer than [`APPROVAL_ARG_MAX_CHARS`]), returns `Err(...)` so the
/// caller DENIES the tool call instead of opening a card that hides part of what is being approved.
pub fn format_approval_card_args(
    tool: &str,
    args: &JValue,
    user_dir: Option<&Path>,
) -> Result<String, &'static str> {
    if is_diary_tool(tool) {
        return Err("Diary tools are not available in agent runs.");
    }
    if diary_arg_refusal(user_dir, args).is_some() {
        return Err("That folder is private and cannot be used in agent runs.");
    }
    let Some(val) = jvalue_to_serde(args) else {
        return Err("Tool call arguments could not be formatted for approval; tool call denied.");
    };
    let Ok(pretty) = serde_json::to_string_pretty(&val) else {
        return Err("Tool call arguments could not be formatted for approval; tool call denied.");
    };
    if crate::agents_routes::touches_diary(Some(tool), Some(&pretty)) {
        return Err("That folder is private and cannot be used in agent runs.");
    }
    if !is_visibly_printable_approval_text(&pretty) {
        return Err(
            "Tool call arguments contain invisible or unprintable characters and cannot be shown in full; tool call denied.",
        );
    }
    if pretty.chars().count() > APPROVAL_ARG_MAX_CHARS {
        return Err(
            "Tool call arguments exceed the approval display limit and cannot be shown in full; tool call denied.",
        );
    }
    Ok(pretty)
}

/// How a resolved task tool is executed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolExecKind {
    CurrentTime,
    ReadProjectFile,
    InappProjectRead,
    StorageRead,
    McpRead { server: String },
}

/// Routing and governance metadata for one offered task tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolRoute {
    pub name: String,
    pub box_id: String,
    pub exec: ToolExecKind,
    /// `code_actions::policy` category governing this tool (`None` for the pure server clock).
    pub code_category: Option<&'static str>,
}

/// The resolved governed tool set for one task run.
#[derive(Debug, Clone, Default)]
pub struct ResolvedTaskTools {
    /// OpenAI-compatible function tool schemas, deterministically sorted by `(box_id, name)`.
    pub schemas: Vec<Value>,
    /// Allowed tool routes keyed by tool name.
    pub routes: HashMap<String, ToolRoute>,
    /// Scoped non-Diary project id for this task (always `None` if omitted or Diary).
    pub project_id: Option<String>,
}

impl ResolvedTaskTools {
    pub fn is_empty(&self) -> bool {
        self.schemas.is_empty()
    }
}

/// Whether `route` belongs to the small always-loaded core initial tool set (`core` box:
/// `get_current_time`, `read_project_file`). All other allowlisted boxes (`project-docs`,
/// `storage-files`, `web-search`) are loaded on demand via [`FIND_TOOLS_NAME`].
pub fn is_core_initial_tool(route: &ToolRoute) -> bool {
    route.box_id == "core"
}

/// OpenAI function schema for the built-in [`FIND_TOOLS_NAME`] meta-tool.
pub fn find_tools_schema() -> Value {
    serde_json::json!({
        "type": "function",
        "function": {
            "name": FIND_TOOLS_NAME,
            "description": "Search additional read-only tools available in this run's allowlist by keyword (name or description) and add matching tools for the rest of the run.",
            "parameters": {
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Short keyword query describing the capability you need (e.g. 'web search', 'extract url', 'project files', 'storage folder')."
                    },
                    "max_results": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_FIND_TOOLS_RESULTS,
                        "description": "Maximum number of matching tools to return and add (default 5, max 8)."
                    }
                },
                "required": ["query"],
                "additionalProperties": false
            }
        }
    })
}

/// Tracks which tools from a run's [`ResolvedTaskTools`] allowlist are currently loaded into the
/// model's active tool list. Preserves prompt-prefix cache stability (Seam 3) by keeping the small
/// initial core set + `find_tools` at the front and appending newly discovered tools in load order.
#[derive(Debug, Clone)]
pub struct ToolSession {
    loaded_order: Vec<String>,
    loaded_set: HashSet<String>,
}

impl ToolSession {
    /// Starts a session with ONLY the small `core` tool set from `resolved` loaded.
    pub fn new(resolved: &ResolvedTaskTools) -> Self {
        let mut loaded_order = Vec::new();
        let mut loaded_set = HashSet::new();
        for schema in &resolved.schemas {
            let Some(name) = schema.pointer("/function/name").and_then(Value::as_str) else {
                continue;
            };
            if is_diary_tool(name) || name == FIND_TOOLS_NAME {
                continue;
            }
            if let Some(route) = resolved.routes.get(name) {
                if is_core_initial_tool(route) && loaded_set.insert(name.to_owned()) {
                    loaded_order.push(name.to_owned());
                }
            }
        }
        Self {
            loaded_order,
            loaded_set,
        }
    }

    pub fn is_loaded(&self, name: &str) -> bool {
        self.loaded_set.contains(name)
    }

    /// Adds a tool to the active session ONLY if it is in `resolved.routes`, is not a Diary tool,
    /// and is not already loaded. Returns `true` when newly added.
    pub fn add(&mut self, name: &str, resolved: &ResolvedTaskTools) -> bool {
        if is_diary_tool(name) || name == FIND_TOOLS_NAME {
            return false;
        }
        if !resolved.routes.contains_key(name) {
            return false;
        }
        if self.loaded_set.insert(name.to_owned()) {
            self.loaded_order.push(name.to_owned());
            true
        } else {
            false
        }
    }

    /// Returns the deterministic `tools` schema array to send to the model on the current round:
    /// initial core tools (in `resolved` order), followed by `find_tools`, followed by any deferred
    /// tools discovered via `find_tools` (in first-loaded order).
    pub fn active_schemas(&self, resolved: &ResolvedTaskTools) -> Vec<Value> {
        if resolved.is_empty() {
            return Vec::new();
        }
        let by_name: HashMap<&str, &Value> = resolved
            .schemas
            .iter()
            .filter_map(|sc| {
                let name = sc.pointer("/function/name").and_then(Value::as_str)?;
                Some((name, sc))
            })
            .collect();
        let mut out = Vec::with_capacity(self.loaded_order.len() + 1);
        let mut core_count = 0usize;
        for name in &self.loaded_order {
            if let Some(route) = resolved.routes.get(name) {
                if is_core_initial_tool(route) {
                    if let Some(sc) = by_name.get(name.as_str()) {
                        out.push((*sc).clone());
                        core_count += 1;
                    }
                }
            }
        }
        out.push(find_tools_schema());
        for name in self.loaded_order.iter().skip(core_count) {
            if let Some(sc) = by_name.get(name.as_str()) {
                out.push((*sc).clone());
            }
        }
        out
    }
}

/// Outcome of one [`search_allowlisted_tools`] invocation.
#[derive(Debug, Clone)]
pub struct FindToolsOutcome {
    pub matches: Vec<Value>,
    pub added: Vec<String>,
    pub is_diary: bool,
    pub message: Option<String>,
}

fn is_find_tools_stopword(word: &str) -> bool {
    matches!(
        word,
        "or" | "and"
            | "not"
            | "the"
            | "for"
            | "from"
            | "where"
            | "select"
            | "union"
            | "drop"
            | "table"
            | "null"
            | "true"
            | "false"
            | "in"
            | "on"
            | "to"
            | "of"
            | "at"
            | "by"
            | "an"
            | "as"
            | "is"
            | "it"
            | "be"
            | "with"
            | "into"
    )
}

fn split_alnum_words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    for ch in text.chars() {
        if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                cur.push(lc);
            }
        } else if !cur.is_empty() {
            words.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    words
}

fn is_diary_query(query: &str) -> bool {
    if crate::agents_routes::touches_diary(None, Some(query)) {
        return true;
    }
    split_alnum_words(query)
        .iter()
        .any(|w| matches!(w.as_str(), "diary" | "diaries" | "brain" | "corpus"))
}

/// Checks whether `route` is still currently permitted under the live policy snapshot (mirroring
/// [`decide_tool_call`]'s fail-closed gates without executing or opening an approval card).
fn route_is_live_discoverable(route: &ToolRoute, live: &LivePolicy) -> bool {
    if is_diary_tool(&route.name)
        || route.name == FIND_TOOLS_NAME
        || !is_box_allowed_for_tasks(&route.box_id)
        || !is_tool_allowlisted_in_box(&route.box_id, &route.name)
    {
        return false;
    }
    let Some(tool_policies) = live.tool_policies.as_ref() else {
        return false;
    };
    let effective_live_prefs = match live.prefs.as_ref() {
        Some(p) => p.clone(),
        None => {
            if route.box_id == WEB_SEARCH_BOX || route.box_id == "storage-files" {
                return false;
            }
            server_account::ToolPrefs {
                personal: Vec::new(),
                off: vec![WEB_SEARCH_BOX.to_owned(), "storage-files".to_owned()],
            }
        }
    };
    if route.box_id == "storage-files" && !live.storage_tools_offered {
        return false;
    }
    let live_box_policy = ToolPolicy::for_turn(
        false,
        effective_live_prefs.personal,
        effective_live_prefs.off,
    );
    let explicitly_picked = live.project_toolboxes.iter().any(|p| p == &route.box_id);
    if !live_box_policy.allows(&route.box_id, explicitly_picked) {
        return false;
    }
    if let ToolExecKind::McpRead { ref server } = route.exec {
        if !server_credentials_ready(
            &route.box_id,
            Some(server.as_str()),
            live.server_auth.as_ref(),
            &live.signed_in_servers,
            &live.key_ready_servers,
        ) {
            return false;
        }
    }
    let stored = tool_policies.get(&route.name).map(|m| units(m));
    if policy_leaves::mode(stored.as_deref(), false) == policy_leaves::Mode::Block {
        return false;
    }
    if let (Some(cat), code_policy::Known::Profile(profile)) =
        (route.code_category, &live.code_policy)
    {
        if profile.mode(cat) == code_policy::Mode::Never {
            return false;
        }
    }
    true
}

/// Searches ONLY the run's resolved allowlist (`resolved`) filtered through the live policy
/// snapshot (`live`), validates/sanitizes `query`, and adds any matched tools to `session` for the
/// remainder of the run. Never discovers non-allowlisted tools, Diary tools, disabled-in-prefs
/// tools, or web/storage tools when preferences are unreadable.
pub fn search_allowlisted_tools(
    args: &JValue,
    resolved: &ResolvedTaskTools,
    live: &LivePolicy,
    session: &mut ToolSession,
) -> FindToolsOutcome {
    let raw_query = match args.get("query").as_str() {
        Some(q) => q.trim(),
        None => {
            return FindToolsOutcome {
                matches: Vec::new(),
                added: Vec::new(),
                is_diary: false,
                message: Some(
                    "Provide a short keyword query (e.g. 'web search', 'project files', 'storage')."
                        .to_owned(),
                ),
            };
        }
    };
    if raw_query.is_empty() {
        return FindToolsOutcome {
            matches: Vec::new(),
            added: Vec::new(),
            is_diary: false,
            message: Some(
                "Provide a short keyword query (e.g. 'web search', 'project files', 'storage')."
                    .to_owned(),
            ),
        };
    }
    if is_diary_query(raw_query) {
        return FindToolsOutcome {
            matches: Vec::new(),
            added: Vec::new(),
            is_diary: true,
            message: Some("Diary tools are not available in agent runs.".to_owned()),
        };
    }
    if !is_visibly_printable_approval_text(raw_query)
        || raw_query.chars().count() > MAX_FIND_TOOLS_QUERY_CHARS
    {
        return FindToolsOutcome {
            matches: Vec::new(),
            added: Vec::new(),
            is_diary: false,
            message: Some(
                "Invalid search query; provide short plain-text keywords only.".to_owned(),
            ),
        };
    }

    let max_results = match args.get("max_results") {
        JValue::Num(n) if n.is_finite() && *n >= 1.0 => (1..=MAX_FIND_TOOLS_RESULTS)
            .rev()
            .find(|&k| *n >= f64::from(u8::try_from(k).unwrap_or(1)))
            .unwrap_or(1),
        _ => DEFAULT_FIND_TOOLS_RESULTS,
    };

    let mut tokens: Vec<String> = Vec::new();
    for word in split_alnum_words(raw_query) {
        if word.chars().count() < 2 || is_find_tools_stopword(&word) {
            continue;
        }
        if !tokens.contains(&word) {
            tokens.push(word);
            if tokens.len() >= MAX_FIND_TOOLS_TOKENS {
                break;
            }
        }
    }
    if tokens.is_empty() {
        return FindToolsOutcome {
            matches: Vec::new(),
            added: Vec::new(),
            is_diary: false,
            message: Some("No matching tools found in this run's allowlist.".to_owned()),
        };
    }

    let query_lower = raw_query.to_lowercase();
    let mut scored: Vec<(u32, usize, &str, &Value)> = Vec::new();

    for (idx, schema) in resolved.schemas.iter().enumerate() {
        let Some(name) = schema.pointer("/function/name").and_then(Value::as_str) else {
            continue;
        };
        let Some(route) = resolved.routes.get(name) else {
            continue;
        };
        if !route_is_live_discoverable(route, live) {
            continue;
        }
        let desc = schema
            .pointer("/function/description")
            .and_then(Value::as_str)
            .unwrap_or("");
        let name_words = split_alnum_words(name);
        let box_words = split_alnum_words(&route.box_id);
        let desc_words = split_alnum_words(desc);

        let mut score: u32 = 0;
        if name.eq_ignore_ascii_case(&query_lower) {
            score = score.saturating_add(100);
        }
        for tok in &tokens {
            let allow_prefix = tok.chars().count() >= 3;
            let hit_word = |words: &[String]| {
                words
                    .iter()
                    .any(|w| w == tok || (allow_prefix && w.starts_with(tok.as_str())))
            };
            if hit_word(&name_words) {
                score = score.saturating_add(20);
            } else if hit_word(&box_words) {
                score = score.saturating_add(12);
            } else if hit_word(&desc_words) {
                score = score.saturating_add(5);
            }
        }
        if score > 0 {
            scored.push((score, idx, name, schema));
        }
    }

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.truncate(max_results);

    let mut matches = Vec::with_capacity(scored.len());
    let mut added = Vec::new();
    for (_, _, name, schema) in scored {
        if session.add(name, resolved) {
            added.push(name.to_owned());
        }
        matches.push(schema.clone());
    }
    let message = if matches.is_empty() {
        Some("No matching tools found in this run's allowlist.".to_owned())
    } else {
        None
    };
    FindToolsOutcome {
        matches,
        added,
        is_diary: false,
        message,
    }
}

/// Live governance snapshot read right before each tool call AND again after an approval
/// decision (review findings 2 and 4). Any `None` field fails closed.
#[derive(Debug, Clone)]
pub struct LivePolicy {
    /// `None` when `tool_policies` could not be read from SQLite -> refuses every call (no card).
    pub tool_policies: Option<HashMap<String, String>>,
    pub code_policy: code_policy::Known,
    /// `None` when the account or workspace preferences could not be read -> fails closed.
    pub prefs: Option<server_account::ToolPrefs>,
    /// Whether `storage-files` tools are currently offered on this front.
    pub storage_tools_offered: bool,
    /// `None` when MCP directory/readiness state could not be read -> fails closed for MCP boxes.
    pub server_auth: Option<HashMap<String, bool>>,
    pub signed_in_servers: HashSet<String>,
    pub key_ready_servers: HashSet<String>,
    /// Explicit toolbox list of the scoped project (empty if none or unscoped).
    pub project_toolboxes: Vec<String>,
}

impl Default for LivePolicy {
    /// Fails closed on every check until populated by a verified read.
    fn default() -> Self {
        Self {
            tool_policies: None,
            code_policy: code_policy::Known::Unreadable,
            prefs: None,
            storage_tools_offered: false,
            server_auth: None,
            signed_in_servers: HashSet::new(),
            key_ready_servers: HashSet::new(),
            project_toolboxes: Vec::new(),
        }
    }
}

/// Result of evaluating governance for a single tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolDecision {
    Allow,
    Ask { reason: String },
    Deny { message: String, is_diary: bool },
}

/// Pure inputs to [`resolve_task_tools`].
#[derive(Debug, Clone)]
pub struct ResolveInput {
    pub boxes: Vec<Toolbox>,
    pub writes: HashSet<String>,
    /// `None` when `account-preferences.json` could not be read or parsed -> fail closed with web search
    /// and storage tools OFF for that run (review r2 finding 3).
    pub prefs: Option<server_account::ToolPrefs>,
    /// `None` when `tool_policies` could not be read -> fails closed (offers zero tools).
    pub tool_policies: Option<HashMap<String, String>>,
    pub code_policy: code_policy::Known,
    pub template_allows_tools: bool,
    pub storage_tools_offered: bool,
    /// `None` when MCP directory/readiness could not be read -> fails closed for MCP boxes.
    pub server_auth: Option<HashMap<String, bool>>,
    pub signed_in_servers: HashSet<String>,
    pub key_ready_servers: HashSet<String>,
    /// Optional project id bound to this task's channel (Diary ids are stripped).
    pub project_id: Option<String>,
    /// Optional explicit toolbox ids saved on the scoped project.
    pub project_toolboxes: Vec<String>,
}

/// Native read-only `project-docs` fallback toolbox when MCP discovery did not supply one.
pub fn native_project_docs_box() -> Option<Toolbox> {
    let JValue::Arr(tools) = wtf16::parse(NATIVE_PROJECT_DOCS_JSON).ok()? else {
        return None;
    };
    Some(Toolbox {
        id: toolboxes::PROJECT_DOCS_BOX.to_owned(),
        label: "Project documents".to_owned(),
        source: "builtin".to_owned(),
        in_app: true,
        server: Some("noevia".to_owned()),
        tools,
        reads: vec![
            "project_list_files".to_owned(),
            "project_read_file".to_owned(),
        ],
    })
}

fn code_category_for(box_id: &str, name: &str) -> Option<&'static str> {
    if name == tool_dispatch::CURRENT_TIME {
        return None;
    }
    match box_id {
        "core" | "project-docs" | "storage-files" => Some("read_workspace"),
        WEB_SEARCH_BOX => Some("network"),
        _ => Some("mcp_tools"),
    }
}

fn exec_kind_for(box_id: &str, name: &str, server: Option<&str>) -> Option<ToolExecKind> {
    match (box_id, name) {
        ("core", "get_current_time") => Some(ToolExecKind::CurrentTime),
        ("core", "read_project_file") => Some(ToolExecKind::ReadProjectFile),
        ("project-docs", "project_list_files" | "project_read_file" | "project_search") => {
            Some(ToolExecKind::InappProjectRead)
        }
        ("storage-files", "storage_list_folder" | "storage_read_file" | "storage_find_files") => {
            Some(ToolExecKind::StorageRead)
        }
        (WEB_SEARCH_BOX, name) if WEB_SEARCH_READ_TOOLS.contains(&name) => {
            Some(ToolExecKind::McpRead {
                server: server?.to_owned(),
            })
        }
        _ => None,
    }
}

fn is_box_allowed_for_tasks(box_id: &str) -> bool {
    matches!(
        box_id,
        "core" | "project-docs" | "storage-files" | WEB_SEARCH_BOX
    )
}

fn is_tool_allowlisted_in_box(box_id: &str, name: &str) -> bool {
    match box_id {
        "core" => CORE_READ_TOOLS.contains(&name),
        "project-docs" => PROJECT_DOCS_READ_TOOLS.contains(&name),
        "storage-files" => STORAGE_FILES_READ_TOOLS.contains(&name),
        WEB_SEARCH_BOX => WEB_SEARCH_READ_TOOLS.contains(&name),
        _ => false,
    }
}

fn server_credentials_ready(
    box_id: &str,
    server: Option<&str>,
    server_auth: Option<&HashMap<String, bool>>,
    signed_in_servers: &HashSet<String>,
    key_ready_servers: &HashSet<String>,
) -> bool {
    let Some(auth) = server_auth else {
        // Unreadable directory/readiness state fails closed for external MCP servers.
        return false;
    };
    if let Some(srv) = server {
        if let Some(&is_oauth) = auth.get(srv) {
            let ready = if is_oauth {
                signed_in_servers.contains(srv)
            } else {
                key_ready_servers.contains(srv)
            };
            if !ready {
                return false;
            }
        }
    }
    if let Some(&is_oauth) = auth.get(box_id) {
        let ready = if is_oauth {
            signed_in_servers.contains(box_id)
        } else {
            key_ready_servers.contains(box_id)
        };
        if !ready {
            return false;
        }
    }
    true
}

fn jvalue_to_serde(v: &JValue) -> Option<Value> {
    let raw = wtf16::stringify(v)?;
    serde_json::from_str(&raw).ok()
}

fn units(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

/// Resolves the governed read-only tool set for a task run using the same account/policy rules
/// as chat turns, excluding all Diary tools/projects and all write tools. Fails closed when
/// `tool_policies` cannot be read (review finding 2).
pub fn resolve_task_tools(input: &ResolveInput) -> ResolvedTaskTools {
    if !input.template_allows_tools {
        return ResolvedTaskTools::default();
    }
    let Some(tool_policies) = input.tool_policies.as_ref() else {
        return ResolvedTaskTools::default();
    };
    let project_id = input
        .project_id
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty() && !is_diary_project(p))
        .map(str::to_owned);

    // L38 F8 live personal-tools gate: diary_context is ALWAYS false in agent runs.
    let effective_prefs = match input.prefs.as_ref() {
        Some(p) => p.clone(),
        None => server_account::ToolPrefs {
            personal: Vec::new(),
            off: vec![WEB_SEARCH_BOX.to_owned(), "storage-files".to_owned()],
        },
    };
    let policy = ToolPolicy::for_turn(false, effective_prefs.personal, effective_prefs.off);

    let mut entries: Vec<(String, String, Value, ToolRoute)> = Vec::new();
    let mut seen_names: HashSet<String> = HashSet::new();

    for b in &input.boxes {
        if b.id == "diary" || crate::chat_graph::is_diary_space(&b.id) {
            continue;
        }
        if !is_box_allowed_for_tasks(&b.id) {
            continue;
        }
        if b.id == "storage-files" && !input.storage_tools_offered {
            continue;
        }
        let explicitly_picked = input.project_toolboxes.iter().any(|p| p == &b.id);
        if !policy.allows(&b.id, explicitly_picked) {
            continue;
        }
        // Per-account MCP credential readiness check (matches toolbox_routes.rs:258; fails closed
        // for non-in-app MCP boxes when directory/readiness state could not be read).
        if b.id == WEB_SEARCH_BOX
            && !server_credentials_ready(
                &b.id,
                b.server.as_deref(),
                input.server_auth.as_ref(),
                &input.signed_in_servers,
                &input.key_ready_servers,
            )
        {
            continue;
        }

        for tool in &b.tools {
            let Ok(Some(name)) = toolboxes::tool_name(tool) else {
                continue;
            };
            if is_diary_tool(name) {
                continue;
            }
            if !is_tool_allowlisted_in_box(&b.id, name) {
                continue;
            }
            // Read-only invariant: must be declared in `reads`, not in `writes`, never a never-standing write.
            let is_read = b.reads.iter().any(|r| r == name)
                && !input.writes.contains(name)
                && !toolboxes::never_standing(name);
            if !is_read {
                continue;
            }
            // Per-tool policy: blocked tools are never offered.
            let stored = tool_policies.get(name).map(|m| units(m));
            if policy_leaves::mode(stored.as_deref(), false) == policy_leaves::Mode::Block {
                continue;
            }
            // Code policy: Never-blocked categories are never offered.
            let code_cat = code_category_for(&b.id, name);
            if let (Some(cat), code_policy::Known::Profile(profile)) =
                (code_cat, &input.code_policy)
            {
                if profile.mode(cat) == code_policy::Mode::Never {
                    continue;
                }
            }
            let Some(exec) = exec_kind_for(&b.id, name, b.server.as_deref()) else {
                continue;
            };
            let Some(schema) = jvalue_to_serde(tool) else {
                continue;
            };
            if !seen_names.insert(name.to_owned()) {
                continue;
            }
            let route = ToolRoute {
                name: name.to_owned(),
                box_id: b.id.clone(),
                exec,
                code_category: code_cat,
            };
            entries.push((b.id.clone(), name.to_owned(), schema, route));
        }
    }

    // Deterministic ordering by (box_id, tool_name) for prompt-prefix stability.
    entries.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut schemas = Vec::with_capacity(entries.len());
    let mut routes = HashMap::with_capacity(entries.len());
    for (_, name, schema, route) in entries {
        schemas.push(schema);
        routes.insert(name, route);
    }

    ResolvedTaskTools {
        schemas,
        routes,
        project_id,
    }
}

/// Evaluates whether a single model-requested tool call may run, must pause for approval, or
/// must be refused. Called LIVE right before asking/executing AND again after an approval decision
/// with a fresh [`LivePolicy`] snapshot (review findings 2 and 4).
///
/// Task approval setting (`ask` vs `auto`, review finding 7): intended behaviour matches chat —
/// read-only reads follow their Code policy / `tool_policies` category defaults (`read_workspace`
/// allowed unless set to `ask`/`never`; `network` always asks unless `never`), and `auto` never
/// skips a required approval.
pub fn decide_tool_call(
    name: &str,
    args: &JValue,
    user_dir: Option<&Path>,
    raw_project_id: Option<&str>,
    resolved: &ResolvedTaskTools,
    live: &LivePolicy,
    approval_mode: &str,
) -> ToolDecision {
    // 1. Unconditional Diary refusal (never even opens an approval card).
    if is_diary_tool(name) {
        return ToolDecision::Deny {
            message: "ERROR: Diary tools are not available in agent runs.".to_owned(),
            is_diary: true,
        };
    }
    if let Some(msg) = diary_arg_refusal(user_dir, args) {
        return ToolDecision::Deny {
            message: format!("ERROR: {msg}"),
            is_diary: true,
        };
    }
    if raw_project_id.is_some_and(|p| !p.trim().is_empty() && is_diary_project(p)) {
        return ToolDecision::Deny {
            message: "ERROR: Diary projects are not reachable from agent runs.".to_owned(),
            is_diary: true,
        };
    }

    // 2. Allowlist check (fail-closed for unknown, unoffered, or write tools).
    let Some(route) = resolved.routes.get(name) else {
        return ToolDecision::Deny {
            message: format!("ERROR: tool \"{name}\" is not enabled for this run."),
            is_diary: false,
        };
    };

    // 3. Live per-tool policy store check — FAIL CLOSED when unreadable (review finding 2).
    let Some(tool_policies) = live.tool_policies.as_ref() else {
        return ToolDecision::Deny {
            message: "ERROR: tool permissions could not be read; tool call refused.".to_owned(),
            is_diary: false,
        };
    };

    // 4. Live account prefs (fail closed for web-search & storage-files when unreadable, review r2
    //    finding 3), storage switch, and MCP credential readiness (review finding 4).
    let effective_live_prefs = match live.prefs.as_ref() {
        Some(p) => p.clone(),
        None => {
            if route.box_id == WEB_SEARCH_BOX || route.box_id == "storage-files" {
                return ToolDecision::Deny {
                    message: "ERROR: account tool settings could not be read; web search and storage tools are disabled."
                        .to_owned(),
                    is_diary: false,
                };
            }
            server_account::ToolPrefs {
                personal: Vec::new(),
                off: vec![WEB_SEARCH_BOX.to_owned(), "storage-files".to_owned()],
            }
        }
    };
    if route.box_id == "storage-files" && !live.storage_tools_offered {
        return ToolDecision::Deny {
            message: format!("ERROR: \"{name}\" is no longer enabled."),
            is_diary: false,
        };
    }
    let live_box_policy = ToolPolicy::for_turn(
        false,
        effective_live_prefs.personal,
        effective_live_prefs.off,
    );
    let explicitly_picked = live.project_toolboxes.iter().any(|p| p == &route.box_id);
    if !live_box_policy.allows(&route.box_id, explicitly_picked) {
        return ToolDecision::Deny {
            message: format!("ERROR: \"{name}\" is disabled in your tool settings."),
            is_diary: false,
        };
    }
    if let ToolExecKind::McpRead { server } = &route.exec {
        if !server_credentials_ready(
            &route.box_id,
            Some(server.as_str()),
            live.server_auth.as_ref(),
            &live.signed_in_servers,
            &live.key_ready_servers,
        ) {
            return ToolDecision::Deny {
                message: format!("ERROR: \"{name}\" is not connected for this account."),
                is_diary: false,
            };
        }
    }

    // 5. Per-tool policy (`tool_policies` via `policy_leaves::mode`).
    let stored = tool_policies.get(name).map(|m| units(m));
    let tool_mode = policy_leaves::mode(stored.as_deref(), false);
    if tool_mode == policy_leaves::Mode::Block {
        return ToolDecision::Deny {
            message: format!("ERROR: \"{name}\" is blocked by your tool permissions."),
            is_diary: false,
        };
    }
    let tool_asks = tool_mode == policy_leaves::Mode::Ask;

    // 6. Code policy (`code_actions::policy::apply`).
    let (code_asks, code_reason) = match route.code_category {
        Some(cat) => {
            let base = if cat == "read_workspace" {
                code_policy::Base::Allow
            } else {
                code_policy::Base::Ask
            };
            let call = code_policy::Call {
                categories: &[cat],
                readable: true,
                simple: true,
                standable: true,
            };
            match code_policy::apply(base, &call, &live.code_policy) {
                code_policy::Outcome::Deny(why) => {
                    return ToolDecision::Deny {
                        message: format!("ERROR: {why}"),
                        is_diary: false,
                    };
                }
                code_policy::Outcome::Ask => {
                    (true, format!("Code policy requires approval for {cat}"))
                }
                code_policy::Outcome::Allow => (false, String::new()),
            }
        }
        None => (false, String::new()),
    };

    // 7. Approval mode: intended behaviour matches chat; `auto` never skips a required approval.
    let _ = approval_mode;
    if tool_asks || code_asks {
        let reason = if tool_asks {
            format!("Tool permission for {name} requires approval")
        } else {
            code_reason
        };
        return ToolDecision::Ask { reason };
    }

    ToolDecision::Allow
}

/// Output of executing a single governed tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolOutput {
    pub text: String,
    pub failed: bool,
}

impl ToolOutput {
    pub fn ok(text: String) -> Self {
        Self {
            text: truncate_chars(&text, MAX_TOOL_RESULT_CHARS),
            failed: false,
        }
    }

    pub fn err(text: String) -> Self {
        Self {
            text: truncate_chars(&text, MAX_TOOL_RESULT_CHARS),
            failed: true,
        }
    }
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_owned()
    } else {
        let mut out: String = s.chars().take(max_chars).collect();
        out.push_str("\n[truncated]");
        out
    }
}

/// Host seam for resolving and executing governed task tools (wired to [`AppToolHost`] in prod
/// and mockable in unit tests).
pub trait ToolHost: Send + Sync {
    fn resolve<'a>(
        &'a self,
        user: &'a str,
        model: &'a str,
        project_id: Option<&'a str>,
    ) -> BoxFut<'a, ResolvedTaskTools>;

    fn policy_snapshot<'a>(
        &'a self,
        user: &'a str,
        project_id: Option<&'a str>,
    ) -> BoxFut<'a, LivePolicy>;

    fn user_dir(&self, user: &str) -> Option<PathBuf>;

    fn execute<'a>(
        &'a self,
        user: &'a str,
        route: &'a ToolRoute,
        project_id: Option<&'a str>,
        args: JValue,
        stopped: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> BoxFut<'a, ToolOutput>;
}

/// Live server implementation of [`ToolHost`], holding a weak reference to [`crate::App`] so
/// shutdown is never blocked by a background task.
pub struct AppToolHost(pub Weak<crate::App>);

fn load_tool_policies_blocking(app: &crate::App, user: &str) -> Option<HashMap<String, String>> {
    let writer = app.writes.writer().ok()?;
    let rows = writer
        .read(|r| {
            r.rows(
                "SELECT tool, mode FROM tool_policies WHERE user_id=?1",
                [user],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )
        })
        .ok()?;
    Some(rows.into_iter().collect())
}

fn load_mcp_readiness_blocking(
    app: &crate::App,
    user: &str,
) -> (
    Option<HashMap<String, bool>>,
    HashSet<String>,
    HashSet<String>,
) {
    match &app.mcp {
        Some(mcp) => {
            let Ok(rows) = mcp.dir_rows(app) else {
                return (None, HashSet::new(), HashSet::new());
            };
            let Ok(ready) = mcp.ready_for(app, user) else {
                return (None, HashSet::new(), HashSet::new());
            };
            let auth = rows
                .into_iter()
                .filter(|r| r.oauth || r.personal)
                .map(|r| (r.id, r.oauth))
                .collect::<HashMap<_, _>>();
            (Some(auth), ready.signed_in, ready.keys)
        }
        None => (Some(HashMap::new()), HashSet::new(), HashSet::new()),
    }
}

fn read_project_toolboxes(data_dir: &Path, user: &str, project_id: &str) -> Option<Vec<String>> {
    if is_diary_project(project_id) {
        return None;
    }
    let dir = server_projects::store::user_dir(data_dir, user).ok()?;
    let projects = server_projects::store::read(&dir).ok()?;
    let found = server_projects::store::find(&projects, project_id)?;
    let list = match found.get("toolboxes") {
        JValue::Arr(items) => items
            .iter()
            .filter_map(|i| i.as_str().map(str::to_owned))
            .collect(),
        _ => Vec::new(),
    };
    Some(list)
}

fn extract_mcp_result_text(v: &JValue) -> (String, bool) {
    let is_error = v.get("isError").as_bool() == Some(true);
    let text = match v.get("content") {
        JValue::Arr(parts) => parts
            .iter()
            .filter_map(|p| p.get("text").as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    };
    let failed = is_error || text.starts_with("ERROR: ") || text.starts_with("ERROR from tool: ");
    (text, failed)
}

impl ToolHost for AppToolHost {
    fn resolve<'a>(
        &'a self,
        user: &'a str,
        model: &'a str,
        project_id: Option<&'a str>,
    ) -> BoxFut<'a, ResolvedTaskTools> {
        Box::pin(async move {
            let Some(app) = self.0.upgrade() else {
                return ResolvedTaskTools::default();
            };
            let template_allows_tools = crate::chat_prepare_native::template_allows_tools(model);
            if !template_allows_tools {
                return ResolvedTaskTools::default();
            }

            // Load the live catalogue (same path as chat turns), falling back to built-in `core`
            // and native read-only `project-docs` when MCP discovery is not active.
            let cat = crate::chat_prepare_native::load_full_catalogue(&app).await;
            let (mut boxes, writes) = match cat {
                Some(c) => (c.boxes, c.writes),
                None => (Vec::new(), HashSet::new()),
            };
            if !boxes.iter().any(|b| b.id == "core") {
                if let Some(core) = toolboxes::core_box() {
                    boxes.push(core);
                }
            }
            if !boxes.iter().any(|b| b.id == toolboxes::PROJECT_DOCS_BOX) {
                if let Some(docs) = native_project_docs_box() {
                    boxes.push(docs);
                }
            }

            let app_b = Arc::clone(&app);
            let user_b = user.to_owned();
            let pid_b = project_id.map(str::to_owned);
            let gathered = tokio::task::spawn_blocking(move || {
                let data_dir = app_b.config.data_dir.as_deref()?;
                if !crate::project_file_read::account_active(data_dir, &user_b) {
                    return None;
                }
                let user_dir = server_projects::store::user_dir(data_dir, &user_b).ok()?;
                let prefs = server_account::try_tool_prefs(&user_dir);
                // Fail closed when `tool_policies` cannot be read (review finding 2).
                let tool_policies = load_tool_policies_blocking(&app_b, &user_b)?;
                let code_policy = crate::code_policy_routes::load(&app_b, &user_b);
                let (server_auth, signed_in_servers, key_ready_servers) =
                    load_mcp_readiness_blocking(&app_b, &user_b);
                let (verified_pid, project_toolboxes) = match pid_b.as_deref() {
                    Some(pid) if !pid.trim().is_empty() && !is_diary_project(pid) => {
                        match read_project_toolboxes(data_dir, &user_b, pid) {
                            Some(tbs) => (Some(pid.to_owned()), tbs),
                            None => (None, Vec::new()),
                        }
                    }
                    _ => (None, Vec::new()),
                };
                #[cfg(feature = "rust-storage-browse")]
                let storage_tools_offered = crate::storage_tools_call::offered();
                #[cfg(not(feature = "rust-storage-browse"))]
                let storage_tools_offered = false;

                Some((
                    prefs,
                    tool_policies,
                    code_policy,
                    storage_tools_offered,
                    server_auth,
                    signed_in_servers,
                    key_ready_servers,
                    verified_pid,
                    project_toolboxes,
                ))
            })
            .await
            .ok()
            .flatten();

            let Some((
                prefs,
                tool_policies,
                code_policy,
                storage_tools_offered,
                server_auth,
                signed_in_servers,
                key_ready_servers,
                verified_pid,
                project_toolboxes,
            )) = gathered
            else {
                return ResolvedTaskTools::default();
            };

            resolve_task_tools(&ResolveInput {
                boxes,
                writes,
                prefs,
                tool_policies: Some(tool_policies),
                code_policy,
                template_allows_tools,
                storage_tools_offered,
                server_auth,
                signed_in_servers,
                key_ready_servers,
                project_id: verified_pid,
                project_toolboxes,
            })
        })
    }

    fn policy_snapshot<'a>(
        &'a self,
        user: &'a str,
        project_id: Option<&'a str>,
    ) -> BoxFut<'a, LivePolicy> {
        Box::pin(async move {
            let Some(app) = self.0.upgrade() else {
                return LivePolicy::default();
            };
            let user_b = user.to_owned();
            let pid_b = project_id.map(str::to_owned);
            tokio::task::spawn_blocking(move || {
                let Some(data_dir) = app.config.data_dir.as_deref() else {
                    return LivePolicy::default();
                };
                if !crate::project_file_read::account_active(data_dir, &user_b) {
                    return LivePolicy::default();
                }
                let prefs = server_projects::store::user_dir(data_dir, &user_b)
                    .ok()
                    .and_then(|dir| server_account::try_tool_prefs(&dir));
                let tool_policies = load_tool_policies_blocking(&app, &user_b);
                let code_policy = crate::code_policy_routes::load(&app, &user_b);
                let (server_auth, signed_in_servers, key_ready_servers) =
                    load_mcp_readiness_blocking(&app, &user_b);
                let project_toolboxes = pid_b
                    .as_deref()
                    .filter(|p| !p.trim().is_empty() && !is_diary_project(p))
                    .and_then(|p| read_project_toolboxes(data_dir, &user_b, p))
                    .unwrap_or_default();
                #[cfg(feature = "rust-storage-browse")]
                let storage_tools_offered = crate::storage_tools_call::offered();
                #[cfg(not(feature = "rust-storage-browse"))]
                let storage_tools_offered = false;

                LivePolicy {
                    tool_policies,
                    code_policy,
                    prefs,
                    storage_tools_offered,
                    server_auth,
                    signed_in_servers,
                    key_ready_servers,
                    project_toolboxes,
                }
            })
            .await
            .unwrap_or_default()
        })
    }

    fn user_dir(&self, user: &str) -> Option<PathBuf> {
        let app = self.0.upgrade()?;
        let data_dir = app.config.data_dir.as_deref()?;
        server_projects::store::user_dir(data_dir, user).ok()
    }

    fn execute<'a>(
        &'a self,
        user: &'a str,
        route: &'a ToolRoute,
        project_id: Option<&'a str>,
        args: JValue,
        stopped: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> BoxFut<'a, ToolOutput> {
        Box::pin(async move {
            let Some(app) = self.0.upgrade() else {
                return ToolOutput::err("ERROR: server unavailable.".to_owned());
            };
            // Defense in depth: re-check Diary rules at the executor boundary.
            if is_diary_tool(&route.name) {
                return ToolOutput::err(
                    "ERROR: Diary tools are not available in agent runs.".to_owned(),
                );
            }
            if project_id.is_some_and(|p| !p.trim().is_empty() && is_diary_project(p)) {
                return ToolOutput::err(
                    "ERROR: Diary projects are not reachable from agent runs.".to_owned(),
                );
            }
            let udir = self.user_dir(user);
            if let Some(msg) = diary_arg_refusal(udir.as_deref(), &args) {
                return ToolOutput::err(format!("ERROR: {msg}"));
            }

            match &route.exec {
                ToolExecKind::CurrentTime => {
                    let Some(data_dir) = app.config.data_dir.clone() else {
                        return ToolOutput::err("ERROR: data directory unavailable.".to_owned());
                    };
                    let user_b = user.to_owned();
                    let now_ms = crate::identity::now_ms() as f64;
                    tokio::task::spawn_blocking(move || {
                        if !crate::project_file_read::account_active(&data_dir, &user_b) {
                            return ToolOutput::err(
                                "ERROR: that account no longer exists".to_owned(),
                            );
                        }
                        let zone = crate::chat_prepare_shadow::server_time_zone();
                        match current_time::run(&args, now_ms, &zone) {
                            Ok(text) => ToolOutput::ok(text),
                            Err(text) => ToolOutput::err(text),
                        }
                    })
                    .await
                    .unwrap_or_else(|_| ToolOutput::err("ERROR: tool execution failed.".to_owned()))
                }
                ToolExecKind::ReadProjectFile => {
                    let Some(data_dir) = app.config.data_dir.clone() else {
                        return ToolOutput::err("ERROR: data directory unavailable.".to_owned());
                    };
                    let user_b = user.to_owned();
                    let pid_b = project_id.map(str::to_owned);
                    tokio::task::spawn_blocking(move || {
                        if !crate::project_file_read::account_active(&data_dir, &user_b) {
                            return ToolOutput::err(
                                "ERROR: that account no longer exists".to_owned(),
                            );
                        }
                        let (dir, project) = match pid_b.as_deref() {
                            Some(id) if !is_diary_project(id) => {
                                let ctx = server_projects::Ctx {
                                    data_dir: &data_dir,
                                    user_id: &user_b,
                                    switch: server_store::RustProjects::owned(),
                                    now_ms: crate::identity::now_ms(),
                                };
                                match server_projects::originals::project(ctx, id) {
                                    Ok((dir, Some(p))) => (dir, Some(p)),
                                    _ => {
                                        return ToolOutput::err(
                                            "ERROR: project not found.".to_owned(),
                                        )
                                    }
                                }
                            }
                            _ => match server_projects::store::user_dir(&data_dir, &user_b) {
                                Ok(dir) => (dir, None),
                                Err(_) => {
                                    return ToolOutput::err(
                                        "ERROR: workspace unavailable.".to_owned(),
                                    )
                                }
                            },
                        };
                        if !dir.is_dir() {
                            return ToolOutput::err("ERROR: workspace unavailable.".to_owned());
                        }
                        match server_projects::file_read::read_project_file(
                            &dir,
                            project.as_ref(),
                            &args,
                        ) {
                            server_projects::file_read::Outcome::Done(r) => {
                                if r.failed {
                                    ToolOutput::err(r.text)
                                } else {
                                    ToolOutput::ok(r.text)
                                }
                            }
                            server_projects::file_read::Outcome::Core => ToolOutput::err(
                                "ERROR: file could not be read in this run.".to_owned(),
                            ),
                        }
                    })
                    .await
                    .unwrap_or_else(|_| ToolOutput::err("ERROR: tool execution failed.".to_owned()))
                }
                ToolExecKind::InappProjectRead => {
                    // First try direct Rust read for `project_list_files` / `project_read_file`.
                    if matches!(
                        route.name.as_str(),
                        "project_list_files" | "project_read_file"
                    ) {
                        if let Some(data_dir) = app.config.data_dir.clone() {
                            let user_b = user.to_owned();
                            let pid_b = project_id.map(str::to_owned);
                            let name_b = route.name.clone();
                            let args_b = args.clone();
                            let native = tokio::task::spawn_blocking(move || {
                                crate::project_file_read::inapp_answer(
                                    &data_dir,
                                    &user_b,
                                    pid_b.as_deref(),
                                    &name_b,
                                    &args_b,
                                    |u| crate::project_file_read::account_active(&data_dir, u),
                                )
                            })
                            .await
                            .ok()
                            .flatten();
                            if let Some(val) = native {
                                let (text, failed) = extract_mcp_result_text(&val);
                                return if failed {
                                    ToolOutput::err(text)
                                } else {
                                    ToolOutput::ok(text)
                                };
                            }
                        }
                    }
                    // Otherwise (e.g. `project_search`), run via the in-app MCP server (read-only).
                    execute_mcp_read(&app, user, "noevia", &route.name, project_id, args, stopped)
                        .await
                }
                ToolExecKind::StorageRead => {
                    #[cfg(feature = "rust-storage-browse")]
                    {
                        if !crate::storage_tools_call::offered() {
                            return ToolOutput::err(
                                "ERROR: storage tools are not enabled.".to_owned(),
                            );
                        }
                        let app_b = Arc::clone(&app);
                        let user_b = user.to_owned();
                        let name_b = route.name.clone();
                        let res = crate::egress::spawn_blocking_in_context(move || {
                            // write = false unconditionally; Diary corpus_root unconditionally skipped.
                            crate::storage_tools_call::answer(
                                &app_b, &user_b, &name_b, &args, false,
                            )
                        })
                        .await
                        .ok()
                        .flatten();
                        match res {
                            Some(val) => {
                                let (text, failed) = extract_mcp_result_text(&val);
                                if failed {
                                    ToolOutput::err(text)
                                } else {
                                    ToolOutput::ok(text)
                                }
                            }
                            None => ToolOutput::err(
                                "ERROR: storage tool could not be executed.".to_owned(),
                            ),
                        }
                    }
                    #[cfg(not(feature = "rust-storage-browse"))]
                    {
                        let _ = stopped;
                        ToolOutput::err("ERROR: storage tools are not available.".to_owned())
                    }
                }
                ToolExecKind::McpRead { server } => {
                    execute_mcp_read(&app, user, server, &route.name, project_id, args, stopped)
                        .await
                }
            }
        })
    }
}

#[cfg(feature = "rust-storage-reads")]
async fn execute_mcp_read(
    app: &Arc<crate::App>,
    user: &str,
    server: &str,
    name: &str,
    project_id: Option<&str>,
    args: JValue,
    stopped: Arc<dyn Fn() -> bool + Send + Sync>,
) -> ToolOutput {
    let Some(mcp) = app.mcp.as_ref() else {
        return ToolOutput::err("ERROR: MCP tools are unavailable right now.".to_owned());
    };
    let req = crate::mcp_call::Request {
        user: user.to_owned(),
        workspace_user: Some(user.to_owned()),
        server: server.to_owned(),
        name: name.to_owned(),
        arguments: args,
        project: project_id.map(str::to_owned),
        edit_target: None,
        write: false,
        nextcloud: None,
        write_fence: None,
        // Always non-local so `brain_path_deny::brain_path_refusal` enforces Diary/Brain guards.
        local_turn: Some(false),
        time_zone: None,
    };
    match crate::mcp_call::call_native(app, mcp, &req, None, stopped).await {
        crate::mcp_call::NativeCall::Answer(ans) => {
            if ans.text.starts_with("ERROR: ")
                || ans.text.starts_with("ERROR calling ")
                || ans.text.starts_with("ERROR from tool: ")
            {
                ToolOutput::err(ans.text)
            } else {
                ToolOutput::ok(ans.text)
            }
        }
        crate::mcp_call::NativeCall::Fenced => {
            ToolOutput::err("ERROR: tool call was refused at the permission fence.".to_owned())
        }
        crate::mcp_call::NativeCall::Unavailable => {
            ToolOutput::err("ERROR: MCP tool execution is unavailable right now.".to_owned())
        }
    }
}

#[cfg(not(feature = "rust-storage-reads"))]
async fn execute_mcp_read(
    _app: &Arc<crate::App>,
    _user: &str,
    _server: &str,
    _name: &str,
    _project_id: Option<&str>,
    _args: JValue,
    _stopped: Arc<dyn Fn() -> bool + Send + Sync>,
) -> ToolOutput {
    ToolOutput::err("ERROR: MCP tools are unavailable in this build.".to_owned())
}

/// Formats a safe, redacted summary of tool arguments for `run_events` and run step labels.
/// Never leaks raw secrets or Diary strings.
pub fn safe_tool_arg_summary(tool: &str, raw_args: &str) -> String {
    let (_, safe_arg, is_diary) =
        crate::agents_routes::redact_tool_entry(Some(tool), Some(raw_args));
    if is_diary {
        return "Diary (hidden)".to_owned();
    }
    safe_arg.unwrap_or_default()
}

/// Convenience helper for building a `JValue` object from a raw OpenAI tool arguments string or value.
pub fn parse_tool_arguments(raw: Option<&Value>) -> Result<(String, JValue), String> {
    let raw_str = match raw {
        None | Some(Value::Null) => "{}".to_owned(),
        Some(Value::String(s)) if s.trim().is_empty() => "{}".to_owned(),
        Some(Value::String(s)) => s.clone(),
        Some(v @ Value::Object(_)) => v.to_string(),
        Some(_) => return Err("ERROR: tool arguments must be a JSON object.".to_owned()),
    };
    let parsed = wtf16::parse(&raw_str)
        .map_err(|_| "ERROR: tool arguments were not valid JSON.".to_owned())?;
    if !parsed.is_object() {
        return Err("ERROR: tool arguments must be a JSON object.".to_owned());
    }
    Ok((raw_str, parsed))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn mk_box(id: &str, server: Option<&str>, tools: &[(&str, bool)]) -> Toolbox {
        let mut tool_vals = Vec::new();
        let mut reads = Vec::new();
        for (name, is_read) in tools {
            let v = wtf16::parse(&format!(
                r#"{{"type":"function","function":{{"name":"{name}","description":"test","parameters":{{"type":"object","properties":{{}}}}}}}}"#
            ))
            .unwrap();
            tool_vals.push(v);
            if *is_read {
                reads.push((*name).to_owned());
            }
        }
        Toolbox {
            id: id.to_owned(),
            label: id.to_owned(),
            source: if server.is_some() { "mcp" } else { "builtin" }.to_owned(),
            in_app: server.is_none() || server == Some("noevia"),
            server: server.map(str::to_owned),
            tools: tool_vals,
            reads,
        }
    }

    fn ok_live(
        tool_policies: HashMap<String, String>,
        code_policy: code_policy::Known,
    ) -> LivePolicy {
        LivePolicy {
            tool_policies: Some(tool_policies),
            code_policy,
            prefs: Some(server_account::ToolPrefs::default()),
            storage_tools_offered: true,
            server_auth: Some(HashMap::new()),
            signed_in_servers: HashSet::new(),
            key_ready_servers: HashSet::new(),
            project_toolboxes: Vec::new(),
        }
    }

    fn base_input() -> ResolveInput {
        ResolveInput {
            boxes: vec![
                toolboxes::core_box().unwrap(),
                mk_box(
                    "project-docs",
                    Some("noevia"),
                    &[
                        ("project_list_files", true),
                        ("project_read_file", true),
                        ("project_search", true),
                        ("project_create_file", false),
                        ("project_append_file", false),
                        ("project_replace_text", false),
                    ],
                ),
                mk_box(
                    "diary",
                    Some("noevia"),
                    &[
                        ("diary_read_today", true),
                        ("diary_read_month", true),
                        ("diary_list_months", true),
                        ("diary_append", false),
                    ],
                ),
                mk_box(
                    "web-search",
                    Some("tavily"),
                    &[
                        ("tavily_search", true),
                        ("tavily_extract", true),
                        ("tavily_research", true),
                        ("tavily_crawl", true),
                        ("tavily_map", true),
                        ("unexpected_web_tool", true),
                    ],
                ),
                mk_box(
                    "storage-files",
                    Some("noevia"),
                    &[
                        ("storage_list_folder", true),
                        ("storage_read_file", true),
                        ("storage_find_files", true),
                        ("storage_write_file", false),
                        ("storage_delete_file", false),
                    ],
                ),
                mk_box(
                    "nextcloud-mail",
                    Some("nextcloud"),
                    &[("nc_mail_list_messages", true)],
                ),
            ],
            writes: HashSet::from([
                "project_create_file".to_owned(),
                "project_append_file".to_owned(),
                "project_replace_text".to_owned(),
                "diary_append".to_owned(),
                "storage_write_file".to_owned(),
                "storage_delete_file".to_owned(),
            ]),
            prefs: Some(server_account::ToolPrefs::default()),
            tool_policies: Some(HashMap::new()),
            code_policy: code_policy::Known::Profile(code_policy::Profile::default()),
            template_allows_tools: true,
            storage_tools_offered: true,
            server_auth: Some(HashMap::new()),
            signed_in_servers: HashSet::new(),
            key_ready_servers: HashSet::new(),
            project_id: Some("proj-alpha".to_owned()),
            project_toolboxes: Vec::new(),
        }
    }

    #[test]
    fn resolves_governed_readonly_tools_pins_web_search_and_never_exposes_diary_or_writes() {
        let resolved = resolve_task_tools(&base_input());
        let names: Vec<&str> = resolved
            .schemas
            .iter()
            .filter_map(|s| s.pointer("/function/name").and_then(Value::as_str))
            .collect();
        // Finding 3: web-search is pinned strictly to tavily_search, tavily_extract, tavily_research.
        assert_eq!(
            names,
            vec![
                "get_current_time",
                "read_project_file",
                "project_list_files",
                "project_read_file",
                "project_search",
                "tavily_extract",
                "tavily_research",
                "tavily_search",
            ]
        );
        assert!(!resolved.routes.contains_key("tavily_crawl"));
        assert!(!resolved.routes.contains_key("tavily_map"));
        assert!(!resolved.routes.contains_key("unexpected_web_tool"));
        assert!(!resolved.routes.contains_key("diary_read_today"));
        assert!(!resolved.routes.contains_key("diary_append"));
        assert!(!resolved.routes.contains_key("project_create_file"));
        assert!(!resolved.routes.contains_key("storage_list_folder"));
        assert!(!resolved.routes.contains_key("nc_mail_list_messages"));
    }

    #[test]
    fn member_without_web_search_does_not_get_web_search_tools() {
        // Case 1: account opted web-search off in preferences.
        let mut inp = base_input();
        inp.prefs
            .as_mut()
            .unwrap()
            .off
            .push("web-search".to_owned());
        let r = resolve_task_tools(&inp);
        assert!(!r.routes.contains_key("tavily_search"));
        assert!(!r.routes.contains_key("tavily_extract"));
        assert!(!r.routes.contains_key("tavily_research"));
        assert!(r.routes.contains_key("get_current_time"));

        // Case 2: Code policy sets network to Never (block).
        let mut inp2 = base_input();
        inp2.code_policy = code_policy::Known::Profile(code_policy::Profile::from_rows([(
            "code:network",
            "block",
        )]));
        let r2 = resolve_task_tools(&inp2);
        assert!(!r2.routes.contains_key("tavily_search"));

        // Case 3: tavily server requires a personal key and this member has none.
        let mut inp3 = base_input();
        inp3.server_auth
            .as_mut()
            .unwrap()
            .insert("tavily".to_owned(), false);
        let r3 = resolve_task_tools(&inp3);
        assert!(!r3.routes.contains_key("tavily_search"));

        // Case 4: per-tool block in tool_policies.
        let mut inp4 = base_input();
        inp4.tool_policies
            .as_mut()
            .unwrap()
            .insert("tavily_search".to_owned(), "block".to_owned());
        let r4 = resolve_task_tools(&inp4);
        assert!(!r4.routes.contains_key("tavily_search"));
        assert!(r4.routes.contains_key("tavily_extract"));
    }

    #[test]
    fn unreadable_tool_policies_fails_closed_at_resolve_and_decide() {
        // Finding 2: unreadable tool_policies at resolve -> zero tools offered.
        let mut inp = base_input();
        inp.tool_policies = None;
        assert!(resolve_task_tools(&inp).is_empty());

        // Finding 2: unreadable tool_policies at decide -> DENY (no Ask card), even for get_current_time.
        let resolved = resolve_task_tools(&base_input());
        let broken_live = LivePolicy {
            tool_policies: None,
            code_policy: code_policy::Known::Profile(code_policy::Profile::default()),
            prefs: Some(server_account::ToolPrefs::default()),
            storage_tools_offered: true,
            server_auth: Some(HashMap::new()),
            signed_in_servers: HashSet::new(),
            key_ready_servers: HashSet::new(),
            project_toolboxes: Vec::new(),
        };
        for tool in ["get_current_time", "read_project_file", "tavily_search"] {
            let dec = decide_tool_call(
                tool,
                &JValue::Obj(Vec::new()),
                None,
                Some("proj-alpha"),
                &resolved,
                &broken_live,
                "ask",
            );
            assert!(
                matches!(
                    dec,
                    ToolDecision::Deny {
                        is_diary: false,
                        ..
                    }
                ),
                "unreadable tool_policies must DENY {tool}, got {dec:?}"
            );
        }
    }

    #[test]
    fn live_prefs_and_credentials_revocation_denies_subsequent_or_approved_calls() {
        // Finding 4: prefs.off or MCP sign-out / key removal mid-run immediately denies.
        let resolved = resolve_task_tools(&base_input());
        let mut live = ok_live(
            HashMap::new(),
            code_policy::Known::Profile(code_policy::Profile::default()),
        );
        live.prefs
            .as_mut()
            .unwrap()
            .off
            .push("web-search".to_owned());
        let dec = decide_tool_call(
            "tavily_search",
            &wtf16::parse(r#"{"query":"rust"}"#).unwrap(),
            None,
            Some("proj-alpha"),
            &resolved,
            &live,
            "ask",
        );
        assert!(matches!(
            dec,
            ToolDecision::Deny {
                is_diary: false,
                ..
            }
        ));

        // Key removed / signed out from tavily mid-run.
        let mut live2 = ok_live(
            HashMap::new(),
            code_policy::Known::Profile(code_policy::Profile::default()),
        );
        live2
            .server_auth
            .as_mut()
            .unwrap()
            .insert("tavily".to_owned(), false);
        let dec2 = decide_tool_call(
            "tavily_search",
            &wtf16::parse(r#"{"query":"rust"}"#).unwrap(),
            None,
            Some("proj-alpha"),
            &resolved,
            &live2,
            "ask",
        );
        assert!(matches!(
            dec2,
            ToolDecision::Deny {
                is_diary: false,
                ..
            }
        ));
    }

    #[test]
    fn approval_card_formats_full_args_and_denies_over_cap_diary_or_unprintable() {
        // Finding 1: long URL under cap is shown in FULL (never redacted to [1 hidden fields]).
        let url = format!(
            "https://example.org/extract?payload={}",
            "synthetic_project_text_".repeat(18)
        );
        assert!(url.len() > 400 && url.len() < APPROVAL_ARG_MAX_CHARS);
        let args = wtf16::parse(&format!(r#"{{"urls":["{url}"]}}"#)).unwrap();
        let shown = format_approval_card_args("tavily_extract", &args, None).unwrap();
        assert!(
            shown.contains(&url),
            "card must show full URL verbatim: {shown}"
        );

        // Over APPROVAL_ARG_MAX_CHARS -> Err (caller denies instead of opening a partial card).
        let huge_url = format!(
            "https://example.org/?d={}",
            "a".repeat(APPROVAL_ARG_MAX_CHARS + 50)
        );
        let huge_args = wtf16::parse(&format!(r#"{{"urls":["{huge_url}"]}}"#)).unwrap();
        assert!(format_approval_card_args("tavily_extract", &huge_args, None).is_err());

        // Review r2 finding 2: ASCII-smuggling tag characters after normal query -> DENIED.
        let tag_smuggle: String = "rust borrow checker"
            .chars()
            .chain(
                "secret_project_data"
                    .bytes()
                    .map(|b| char::from_u32(0xE0000 + u32::from(b)).unwrap()),
            )
            .collect();
        let tag_args = JValue::obj([("query", JValue::from(tag_smuggle.as_str()))]);
        assert!(
            format_approval_card_args("tavily_search", &tag_args, None).is_err(),
            "Unicode tag characters (U+E0000-E007F) must be denied"
        );

        // Variation selectors, Default_Ignorable, Hangul fillers, Cf/Co/Cn/Zl/Zp, non-ASCII Zs -> DENIED.
        for (label, bad_char) in [
            ("variation selector VS16", '\u{FE0F}'),
            ("variation selector supplement", '\u{E0100}'),
            ("Mongolian FVS1", '\u{180B}'),
            ("word joiner U+2060", '\u{2060}'),
            ("invisible times U+2062", '\u{2062}'),
            ("soft hyphen U+00AD", '\u{00AD}'),
            ("combining grapheme joiner U+034F", '\u{034F}'),
            ("Mongolian vowel separator U+180E", '\u{180E}'),
            ("Hangul choseong filler U+115F", '\u{115F}'),
            ("Hangul jungseong filler U+1160", '\u{1160}'),
            ("Hangul filler U+3164", '\u{3164}'),
            ("Halfwidth Hangul filler U+FFA0", '\u{FFA0}'),
            ("RLO bidi override U+202E", '\u{202E}'),
            ("ZWSP U+200B", '\u{200B}'),
            ("BOM U+FEFF", '\u{FEFF}'),
            ("Private Use Co U+E000", '\u{E000}'),
            ("Unassigned Cn U+0378", '\u{0378}'),
            ("Line separator Zl U+2028", '\u{2028}'),
            ("Paragraph separator Zp U+2029", '\u{2029}'),
            ("NBSP Zs U+00A0", '\u{00A0}'),
            ("Ideographic space Zs U+3000", '\u{3000}'),
            ("Braille blank U+2800", '\u{2800}'),
        ] {
            let s = format!("rust borrow checker{bad_char}tail");
            let bad_args = JValue::obj([("query", JValue::from(s.as_str()))]);
            assert!(
                format_approval_card_args("tavily_search", &bad_args, None).is_err(),
                "{label} must be denied"
            );
        }

        // Normal accented Latin, CJK, Greek/Cyrillic, and ordinary emoji -> ALLOWED.
        for ok_query in [
            "café résumé naïve über Łódź",
            "日本語テスト 中文 한국어",
            "Ελληνικά Кириллица",
            "rust borrow checker 🦀🔍✅",
        ] {
            let ok_args = JValue::obj([("query", JValue::from(ok_query))]);
            let formatted = format_approval_card_args("tavily_search", &ok_args, None);
            assert!(
                formatted.is_ok(),
                "expected {ok_query:?} to be allowed, got: {formatted:?}"
            );
            assert!(formatted.unwrap().contains(ok_query));
        }

        // Diary hit -> Err (denied).
        let diary_args =
            wtf16::parse(r#"{"urls":["https://example.org/?p=/var/lib/noevia-diary"]}"#).unwrap();
        assert!(format_approval_card_args("tavily_extract", &diary_args, None).is_err());
    }

    #[test]
    fn unreadable_preferences_fail_closed_with_web_search_and_storage_off() {
        // Review r2 finding 3: prefs == None -> web-search and storage-files OFF at resolve and decide.
        let mut input = base_input();
        input.prefs = None;
        input.project_toolboxes = vec!["storage-files".to_owned(), "web-search".to_owned()];
        let resolved = resolve_task_tools(&input);
        assert!(
            !resolved.routes.contains_key("tavily_search"),
            "web-search must be OFF when prefs are unreadable"
        );
        assert!(
            !resolved.routes.contains_key("storage_list_folder"),
            "storage-files must be OFF when prefs are unreadable"
        );
        assert!(
            resolved.routes.contains_key("get_current_time"),
            "core tools remain available"
        );

        // Even against an already-resolved route table, live prefs == None denies web & storage.
        let mut full_input = base_input();
        full_input
            .prefs
            .as_mut()
            .unwrap()
            .personal
            .push("storage-files".to_owned());
        let full_resolved = resolve_task_tools(&full_input);
        assert!(full_resolved.routes.contains_key("tavily_search"));
        assert!(full_resolved.routes.contains_key("storage_list_folder"));

        let mut live_unreadable = ok_live(
            HashMap::new(),
            code_policy::Known::Profile(code_policy::Profile::default()),
        );
        live_unreadable.prefs = None;

        let dec_web = decide_tool_call(
            "tavily_search",
            &wtf16::parse(r#"{"query":"rust"}"#).unwrap(),
            None,
            Some("proj-alpha"),
            &full_resolved,
            &live_unreadable,
            "ask",
        );
        assert!(matches!(
            dec_web,
            ToolDecision::Deny {
                is_diary: false,
                ..
            }
        ));

        let dec_storage = decide_tool_call(
            "storage_list_folder",
            &JValue::Obj(Vec::new()),
            None,
            Some("proj-alpha"),
            &full_resolved,
            &live_unreadable,
            "ask",
        );
        assert!(matches!(
            dec_storage,
            ToolDecision::Deny {
                is_diary: false,
                ..
            }
        ));
    }

    #[test]
    fn diary_tools_and_diary_paths_and_diary_projects_are_always_refused() {
        let resolved = resolve_task_tools(&base_input());
        let live = ok_live(
            HashMap::new(),
            code_policy::Known::Profile(code_policy::Profile::default()),
        );
        for name in [
            "diary_read_today",
            "diary-read-month",
            "mcp__noevia__diary_list_months",
            "noevia_diary:search",
            "DIARY_append",
        ] {
            let dec = decide_tool_call(
                name,
                &JValue::Obj(Vec::new()),
                None,
                Some("proj-alpha"),
                &resolved,
                &live,
                "ask",
            );
            assert!(
                matches!(dec, ToolDecision::Deny { is_diary: true, .. }),
                "{name} -> {dec:?}"
            );
        }

        // Diary path argument to a non-Diary tool is refused via brain_path_deny.
        for bad_args in [
            r#"{"name":"diary/2026-12.md"}"#,
            r#"{"name":"cowork-diary-extras/entry.md"}"#,
            r#"{"name":"%64iary/2026-12.md"}"#,
            r#"{"spaceId":"diary"}"#,
            r#"{"projectId":"cowork-diary-extras"}"#,
        ] {
            let parsed = wtf16::parse(bad_args).unwrap();
            let dec = decide_tool_call(
                "read_project_file",
                &parsed,
                None,
                Some("proj-alpha"),
                &resolved,
                &live,
                "ask",
            );
            assert!(
                matches!(dec, ToolDecision::Deny { is_diary: true, .. }),
                "{bad_args} -> {dec:?}"
            );
        }

        // Diary project id on the task itself is stripped at resolve and refused at execution.
        let mut diary_inp = base_input();
        diary_inp.project_id = Some("cowork-diary-extras".to_owned());
        let diary_res = resolve_task_tools(&diary_inp);
        assert_eq!(diary_res.project_id, None);
        let dec = decide_tool_call(
            "read_project_file",
            &wtf16::parse(r#"{"name":"notes.md"}"#).unwrap(),
            None,
            Some("cowork-diary-extras"),
            &diary_res,
            &live,
            "ask",
        );
        assert!(matches!(dec, ToolDecision::Deny { is_diary: true, .. }));
    }

    #[test]
    fn code_policy_and_tool_policies_govern_allow_ask_and_deny() {
        let resolved = resolve_task_tools(&base_input());
        let default_live = ok_live(
            HashMap::new(),
            code_policy::Known::Profile(code_policy::Profile::default()),
        );
        assert_eq!(
            decide_tool_call(
                "read_project_file",
                &wtf16::parse(r#"{"name":"notes.md"}"#).unwrap(),
                None,
                Some("proj-alpha"),
                &resolved,
                &default_live,
                "ask",
            ),
            ToolDecision::Allow
        );
        assert!(matches!(
            decide_tool_call(
                "tavily_search",
                &wtf16::parse(r#"{"query":"rust"}"#).unwrap(),
                None,
                Some("proj-alpha"),
                &resolved,
                &default_live,
                "ask",
            ),
            ToolDecision::Ask { .. }
        ));

        let ask_read = ok_live(
            HashMap::new(),
            code_policy::Known::Profile(code_policy::Profile::from_rows([(
                "code:read_workspace",
                "ask",
            )])),
        );
        assert!(matches!(
            decide_tool_call(
                "read_project_file",
                &wtf16::parse(r#"{"name":"notes.md"}"#).unwrap(),
                None,
                Some("proj-alpha"),
                &resolved,
                &ask_read,
                "ask",
            ),
            ToolDecision::Ask { .. }
        ));

        // Unreadable Code policy (with readable tool_policies) fails closed to Ask for workspace reads.
        let unreadable_code = ok_live(HashMap::new(), code_policy::Known::Unreadable);
        assert!(matches!(
            decide_tool_call(
                "read_project_file",
                &wtf16::parse(r#"{"name":"notes.md"}"#).unwrap(),
                None,
                Some("proj-alpha"),
                &resolved,
                &unreadable_code,
                "ask",
            ),
            ToolDecision::Ask { .. }
        ));
    }

    #[test]
    fn opted_in_storage_files_offers_only_reads_never_writes() {
        let mut inp = base_input();
        inp.prefs
            .as_mut()
            .unwrap()
            .personal
            .push("storage-files".to_owned());
        let r = resolve_task_tools(&inp);
        assert!(r.routes.contains_key("storage_list_folder"));
        assert!(r.routes.contains_key("storage_read_file"));
        assert!(r.routes.contains_key("storage_find_files"));
        assert!(!r.routes.contains_key("storage_write_file"));
        assert!(!r.routes.contains_key("storage_delete_file"));
    }
    #[test]
    fn find_tools_starts_with_core_only_and_never_discovers_non_allowlisted_or_diary_tools() {
        let mut inp = base_input();
        inp.prefs
            .as_mut()
            .unwrap()
            .personal
            .push("storage-files".to_owned());
        let resolved = resolve_task_tools(&inp);
        let live = ok_live(
            HashMap::new(),
            code_policy::Known::Profile(code_policy::Profile::default()),
        );
        let mut live_with_storage = live.clone();
        live_with_storage
            .prefs
            .as_mut()
            .unwrap()
            .personal
            .push("storage-files".to_owned());

        let mut session = ToolSession::new(&resolved);
        let initial_names: Vec<String> = session
            .active_schemas(&resolved)
            .iter()
            .filter_map(|sc| {
                sc.pointer("/function/name")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .collect();
        assert!(
            initial_names.contains(&"get_current_time".to_owned()),
            "{initial_names:?}"
        );
        assert!(
            initial_names.contains(&"read_project_file".to_owned()),
            "{initial_names:?}"
        );
        assert!(
            initial_names.contains(&FIND_TOOLS_NAME.to_owned()),
            "{initial_names:?}"
        );
        assert!(
            !initial_names.contains(&"tavily_search".to_owned()),
            "web-search must be deferred: {initial_names:?}"
        );
        assert!(
            !initial_names.contains(&"storage_list_folder".to_owned()),
            "storage-files must be deferred: {initial_names:?}"
        );
        assert!(
            !initial_names.contains(&"project_list_files".to_owned()),
            "project-docs must be deferred: {initial_names:?}"
        );

        let mut probe_session = ToolSession::new(&resolved);
        for forbidden_q in [
            "nextcloud",
            "tavily_crawl",
            "tavily_map",
            "unexpected_web_tool",
            "project_create_file",
            "storage_write_file",
            "storage_delete_file",
            "execute_command",
            "edit_file",
        ] {
            let args = JValue::obj([("query", JValue::from(forbidden_q))]);
            let out =
                search_allowlisted_tools(&args, &resolved, &live_with_storage, &mut probe_session);
            for sc in &out.matches {
                let n = sc
                    .pointer("/function/name")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                assert!(
                    resolved.routes.contains_key(n)
                        && n != "nextcloud_list"
                        && n != "tavily_crawl"
                        && n != "tavily_map"
                        && n != "unexpected_web_tool"
                        && n != "project_create_file"
                        && n != "storage_write_file"
                        && n != "storage_delete_file",
                    "forbidden tool {n} leaked for query {forbidden_q}"
                );
            }
            assert!(!probe_session.is_loaded("nextcloud_list"));
            assert!(!probe_session.is_loaded("tavily_crawl"));
            assert!(!probe_session.is_loaded("tavily_map"));
            assert!(!probe_session.is_loaded("unexpected_web_tool"));
            assert!(!probe_session.is_loaded("project_create_file"));
            assert!(!probe_session.is_loaded("storage_write_file"));
        }

        for diary_q in [
            "diary",
            "diary_search",
            "diary_append",
            "/var/lib/noevia-diary",
            "brain",
        ] {
            let args = JValue::obj([("query", JValue::from(diary_q))]);
            let out = search_allowlisted_tools(&args, &resolved, &live_with_storage, &mut session);
            assert!(
                out.matches.is_empty(),
                "Diary query {diary_q:?} must return 0 matches"
            );
            assert!(out.added.is_empty());
            assert!(
                out.is_diary,
                "Diary query {diary_q:?} must be flagged is_diary"
            );
            assert!(!session.is_loaded("diary_search"));
            assert!(!session.is_loaded("diary_append"));
        }

        // Defense-in-depth: even if a Diary tool were somehow present in ResolvedTaskTools,
        // ToolSession and search_allowlisted_tools still refuse to load or return it.
        let mut tampered = resolved.clone();
        tampered.schemas.push(serde_json::json!({
            "type": "function",
            "function": { "name": "diary_search", "description": "Search diary entries", "parameters": { "type": "object" } }
        }));
        tampered.routes.insert(
            "diary_search".to_owned(),
            ToolRoute {
                name: "diary_search".to_owned(),
                box_id: "core".to_owned(),
                exec: ToolExecKind::CurrentTime,
                code_category: None,
            },
        );
        let mut tampered_sess = ToolSession::new(&tampered);
        assert!(!tampered_sess.is_loaded("diary_search"));
        assert!(!tampered_sess.add("diary_search", &tampered));
        let tampered_out = search_allowlisted_tools(
            &JValue::obj([("query", JValue::from("entries search"))]),
            &tampered,
            &live_with_storage,
            &mut tampered_sess,
        );
        assert!(
            !tampered_out
                .matches
                .iter()
                .any(|sc| sc.pointer("/function/name").and_then(Value::as_str)
                    == Some("diary_search")),
            "defense-in-depth must never return diary_search"
        );
        assert!(!tampered_sess.is_loaded("diary_search"));

        let web_args = JValue::obj([("query", JValue::from("web search"))]);
        let web_out =
            search_allowlisted_tools(&web_args, &resolved, &live_with_storage, &mut session);
        assert!(
            web_out.added.iter().any(|n| n == "tavily_search"),
            "{:?}",
            web_out.added
        );
        assert!(session.is_loaded("tavily_search"));
        let after_names: Vec<String> = session
            .active_schemas(&resolved)
            .iter()
            .filter_map(|sc| {
                sc.pointer("/function/name")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .collect();
        assert_eq!(&after_names[..initial_names.len()], &initial_names[..]);
        assert!(after_names.contains(&"tavily_search".to_owned()));
    }

    #[test]
    fn find_tools_respects_prefs_off_and_unreadable_prefs_fail_closed() {
        let mut inp_off = base_input();
        inp_off
            .prefs
            .as_mut()
            .unwrap()
            .off
            .push("web-search".to_owned());
        let resolved_off = resolve_task_tools(&inp_off);
        let mut live_off = ok_live(
            HashMap::new(),
            code_policy::Known::Profile(code_policy::Profile::default()),
        );
        live_off
            .prefs
            .as_mut()
            .unwrap()
            .off
            .push("web-search".to_owned());
        let mut sess_off = ToolSession::new(&resolved_off);
        let out = search_allowlisted_tools(
            &JValue::obj([("query", JValue::from("tavily web extract"))]),
            &resolved_off,
            &live_off,
            &mut sess_off,
        );
        assert!(
            out.matches.is_empty(),
            "prefs.off web-search must not be found: {:?}",
            out.matches
        );
        assert!(!sess_off.is_loaded("tavily_search"));

        let mut full_inp = base_input();
        full_inp
            .prefs
            .as_mut()
            .unwrap()
            .personal
            .push("storage-files".to_owned());
        let full_resolved = resolve_task_tools(&full_inp);
        // Mid-run prefs.off change on an already-resolved allowlist also blocks find_tools.
        let mut sess_mid_off = ToolSession::new(&full_resolved);
        let mid_off_res = search_allowlisted_tools(
            &JValue::obj([("query", JValue::from("tavily web extract"))]),
            &full_resolved,
            &live_off,
            &mut sess_mid_off,
        );
        assert!(
            mid_off_res.matches.is_empty(),
            "mid-run prefs.off must block discovery: {:?}",
            mid_off_res.matches
        );
        assert!(!sess_mid_off.is_loaded("tavily_search"));
        let mut live_unreadable = ok_live(
            HashMap::new(),
            code_policy::Known::Profile(code_policy::Profile::default()),
        );
        live_unreadable.prefs = None;
        let mut sess_unreadable = ToolSession::new(&full_resolved);

        let web_res = search_allowlisted_tools(
            &JValue::obj([("query", JValue::from("tavily web extract"))]),
            &full_resolved,
            &live_unreadable,
            &mut sess_unreadable,
        );
        assert!(
            web_res.matches.is_empty(),
            "unreadable prefs must block web-search discovery: {:?}",
            web_res.matches
        );
        assert!(!sess_unreadable.is_loaded("tavily_search"));

        let stor_res = search_allowlisted_tools(
            &JValue::obj([("query", JValue::from("storage folder"))]),
            &full_resolved,
            &live_unreadable,
            &mut sess_unreadable,
        );
        assert!(
            stor_res.matches.is_empty(),
            "unreadable prefs must block storage-files discovery: {:?}",
            stor_res.matches
        );
        assert!(!sess_unreadable.is_loaded("storage_list_folder"));

        let mut unreadable_inp = base_input();
        unreadable_inp.prefs = None;
        unreadable_inp.project_toolboxes =
            vec!["storage-files".to_owned(), "web-search".to_owned()];
        let unreadable_resolved = resolve_task_tools(&unreadable_inp);
        let mut sess_u2 = ToolSession::new(&unreadable_resolved);
        let out_u2 = search_allowlisted_tools(
            &JValue::obj([("query", JValue::from("tavily storage web"))]),
            &unreadable_resolved,
            &live_unreadable,
            &mut sess_u2,
        );
        assert!(out_u2.matches.is_empty());
        assert!(!sess_u2.is_loaded("tavily_search"));
        assert!(!sess_u2.is_loaded("storage_list_folder"));
    }

    #[test]
    fn find_tools_empty_and_hostile_queries_return_nothing_unsafe() {
        let mut inp = base_input();
        inp.prefs
            .as_mut()
            .unwrap()
            .personal
            .push("storage-files".to_owned());
        let resolved = resolve_task_tools(&inp);
        let mut live = ok_live(
            HashMap::new(),
            code_policy::Known::Profile(code_policy::Profile::default()),
        );
        live.prefs
            .as_mut()
            .unwrap()
            .personal
            .push("storage-files".to_owned());
        let mut session = ToolSession::new(&resolved);

        let missing_res =
            search_allowlisted_tools(&JValue::Obj(Vec::new()), &resolved, &live, &mut session);
        assert!(missing_res.matches.is_empty());
        assert!(missing_res.added.is_empty());

        let tag_smuggle: String = "web search"
            .chars()
            .chain(
                "secret"
                    .bytes()
                    .map(|b| char::from_u32(0xE0000 + u32::from(b)).unwrap()),
            )
            .collect();
        let huge_query = "web ".repeat(200);
        for hostile in [
            "",
            "   \t\n  ",
            "*",
            ".*",
            "%",
            "???",
            "' OR 1=1--",
            "SELECT * FROM tool_policies WHERE 1=1",
            "../../../var/lib/noevia-diary",
            "../../etc/passwd",
            "<script>alert(1)</script>",
            "web\u{202E}search",
            &tag_smuggle,
            &huge_query,
        ] {
            let args = JValue::obj([
                ("query", JValue::from(hostile)),
                ("max_results", JValue::Num(9999.0)),
            ]);
            let out = search_allowlisted_tools(&args, &resolved, &live, &mut session);
            assert!(
                out.matches.is_empty(),
                "hostile/empty query {hostile:?} must return 0 matches, got: {:?}",
                out.matches
            );
            assert!(out.added.is_empty());
        }
        assert!(!session.is_loaded("tavily_search"));
        assert!(!session.is_loaded("storage_list_folder"));
    }
}
