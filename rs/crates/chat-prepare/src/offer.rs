//! The tools a turn offers the model (slice P6a): chat.cjs's `requestToolboxes` (~523-536), the
//! block from `automaticTools` to `resolveFor(model)` (~1203-1324) without the hybrid route's
//! private-tools move and the Inference machines, and from `activeTools` to `routeNotes`
//! (~1641-1679), with the native executor's frame fields `tools`, `routes`, `writes`, `public`,
//! `automaticOnlyWrites`, `editTools`, `routeNote` and `templateGate` (~1726-1729).
//!
//! In chat.cjs's order, with the seams the caller answers in between:
//! 1. [`select`]: the turn's boxes (the project's or the default list, the account's connected
//!    connectors, the turn's own picks, the Diary add-on and sign-in filters), what Automatic adds
//!    for the message (#1550/#1692), the external-provider strip (rule 2 of provider-egress.cjs;
//!    the caller's `strip_private` is that strip's verdict on the provider) and the ungranted
//!    cloud route's strip (#1646).
//! 2. The tool router (`chatToolRouter.select(selectedBoxes, message)`): the embedding ranking
//!    (`tool-router.cjs` `route`) is the caller's answer, `None` when it did not route; [`routing`]
//!    is `chat-tool-routing.cjs` `select` around it: nothing to narrow with one box, and only boxes
//!    it was shown are kept, so the ranking can never add one the turn does not carry.
//! 3. [`offer`]: the additions kept ahead of the routed boxes, the writes only an addition
//!    reaches (asked per call, #1550), the account's blocks, `resolveTools` for the answering
//!    model, `more_tools` when routing narrowed, the `tools_scope` event and the frame's facts.
//! 4. The tool gate (`toolGate.evaluate(message, resolved.tools, ...)`) is the caller's; a
//!    decision other than `none` keeps the turn in Node today. [`Offer::route_note`] takes
//!    whether it ran and picked none.
//!
//! A move of the answering model after the gate (the tool-capable role, the long-context
//! profile) resolves again: [`offer`] with the new model. Recorded in
//! `tests/fixtures/node-tools.v1.json`, written by `tests/record_tools.cjs`, which runs those lines
//! of the pinned chat.cjs over a real `createToolboxes`.

use js_json::{wtf16, JValue};

use crate::history::Entry;
use crate::route_notes::{tool_route_notes, NotesInput};
use crate::toolboxes::{
    box_names, resolve_tools, NameNotText, Resolve, Resolved, Toolbox, Writes, CONNECTOR_BOXES,
    DEFAULT_TOOLBOXES, PROJECT_DOCS_BOX, SPECIALIST_PREFIX,
};
use crate::tools_mode::{self, Additions, PRIVATE_CORE_TOOLS};

/// `project-edit-target.cjs` `EDIT_TOOLS`.
pub const EDIT_TOOLS: [&str; 2] = ["project_append_file", "project_replace_text"];
/// The tool a narrowed turn may call once for the rest of its project's tools.
const MORE_TOOLS_JSON: &str = r#"{"type":"function","function":{"name":"more_tools","description":"Call this only if none of the offered tools can do the user's task. It makes all of this project's other tools available for your next step.","parameters":{"type":"object","properties":{}}}}"#;
/// `automaticHead`: the defaults and the Project documents box, resolved before any addition.
const HEAD: [&str; 2] = [DEFAULT_TOOLBOXES[0], PROJECT_DOCS_BOX];

/// L38 F8: which personal toolboxes a turn may be offered ([`chat_egress::is_personal_box`]) and which boxes the
/// person turned off. The default is the legacy behaviour (`personal_gate` false), which the recorded Node
/// fixtures replay; the live server turns the gate on.
///
/// Privacy invariant (with `personal_gate` on): outside the Diary, a personal box is offered only when the
/// person chose it: the project's own saved list, this turn's `turnToolboxes` pick, or their saved opt-in
/// (`personal_on`). Automatic, the connected-connector default and the message's wording never add one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolPolicy {
    /// Apply the personal rules and `off`.
    pub personal_gate: bool,
    /// The turn is a Diary turn: personal boxes are the default there, and the Diary box is always offered
    /// (when the add-on is on). On the live Rust path this is only the Diary-extras project: a `diary*` space is
    /// deferred to Core before preparation, so those turns are not gated here (the Node path gates them).
    pub diary_context: bool,
    /// The person's saved opt-in: personal box ids that are on in every chat.
    pub personal_on: Vec<String>,
    /// The person's saved opt-out: box ids (never `core`) that are never offered.
    pub off: Vec<String>,
}

impl ToolPolicy {
    /// The live policy (the gate on) for a turn: `diary_context`, and the person's saved `tools` choices.
    /// The server builds its policy only here, so a test of this is a test of the live gate.
    pub fn for_turn(diary_context: bool, personal_on: Vec<String>, off: Vec<String>) -> Self {
        ToolPolicy {
            personal_gate: true,
            diary_context,
            personal_on,
            off,
        }
    }

    /// Whether `id` may be offered given whether the person picked it for this turn or project (`explicit`).
    pub fn allows(&self, id: &str, explicit: bool) -> bool {
        if !self.personal_gate {
            return true;
        }
        if id != "core" && self.off.iter().any(|o| o == id) {
            return false;
        }
        !chat_egress::is_personal_box(id)
            || explicit
            || self.diary_context
            || self.personal_on.iter().any(|p| p == id)
    }
}

/// What chat.cjs reads for a turn's tools.
pub struct ToolTurn<'a> {
    /// L38 F8: the personal-tool and opt-out rules ([`ToolPolicy`]).
    pub policy: ToolPolicy,
    /// The turn's project record; `null` without one.
    pub project: &'a JValue,
    /// `diaryExtras?.PROJECT_ID` (`None` without the module).
    pub diary_extras_id: Option<&'a str>,
    /// `body.message`.
    pub message: &'a str,
    /// `mappedHistory` ([`crate::history`]).
    pub history: &'a [Entry],
    /// `body.turnToolboxes` (only a list is read).
    pub turn_toolboxes: &'a JValue,
    /// `body.webChip` when a boolean (noevia-rs#924): the composer's Web chip for this turn. `None`
    /// (an older client that does not send it) keeps the #912 reading: ON when `turnToolboxes`
    /// names the web search box.
    pub web_chip: Option<bool>,
    /// `body.compactOnly` is truthy.
    pub compact_only: bool,
    /// `allToolboxes()`.
    pub boxes: &'a [Toolbox],
    /// `connectedBoxes(chatUser)`.
    pub connected: &'a [String],
    /// `chatUser && authService.diaryEnabled(chatUser.id)` (the Diary add-on is on).
    pub diary_enabled: bool,
    /// `oauthServerIds()`.
    pub oauth_ids: &'a [String],
    /// `accountReady(chatUser?.id, id)`: the account signed in to that server.
    pub account_ready: &'a dyn Fn(&str) -> bool,
    /// `automaticToolsReady(chatUser)(box) === true` (a throw is `false`).
    pub automatic_ready: &'a dyn Fn(&Toolbox) -> bool,
    /// The write classification over `boxes` (chat.cjs's `isWriteTool`).
    pub writes: &'a Writes<'a>,
    /// `automaticLocal`: the turn does not leave the box (no external provider, no cloud route, the
    /// default provider or an Inference machine).
    pub local: bool,
    /// `egress.stripPrivateToolboxes` removes the private boxes (the provider is external, or its
    /// verdict is unknown).
    pub strip_private: bool,
    /// `cloudUngranted()`: still on a hybrid cloud route without a grant (after the move to a
    /// local model, which is the routing's).
    pub cloud_ungranted: bool,
}

/// chat.cjs `offBoxTurn`: the request leaves this box (an external provider, a cloud route, or a
/// provider other than the default one that is not an Inference machine); `local` is its negation.
pub fn off_box(external: bool, cloud_route: bool, default_provider: bool, machine: bool) -> bool {
    external || cloud_route || (!default_provider && !machine)
}

/// The ids of a project's boxes and the connected connectors: `toolboxes-permitted.cjs`
/// `selectedToolboxIds`, by the port core's dav-parse.wasm runs (op 2); a fault carries none.
fn selected_toolbox_ids(project: &JValue, connected: &[String]) -> Vec<String> {
    let strings = |v: &[&str]| JValue::Arr(v.iter().map(|s| JValue::from(*s)).collect());
    let projection = if project.truthy() {
        let toolboxes = match project.get("toolboxes") {
            JValue::Arr(items) => JValue::Arr(
                items
                    .iter()
                    .map(|i| i.as_str().map_or(JValue::Null, JValue::from))
                    .collect(),
            ),
            _ => JValue::Null,
        };
        JValue::obj([
            (
                "auto",
                JValue::Bool(project.get("toolsMode").as_str() == Some("auto")),
            ),
            (
                "docsDefaulted",
                JValue::Bool(project.get("docsToolboxDefaulted") == &JValue::Bool(true)),
            ),
            ("toolboxes", toolboxes),
        ])
    } else {
        JValue::Null
    };
    let args = JValue::Arr(vec![
        projection,
        strings(&DEFAULT_TOOLBOXES),
        JValue::from(PROJECT_DOCS_BOX),
        strings(&CONNECTOR_BOXES),
        JValue::Arr(connected.iter().map(|s| JValue::from(s.as_str())).collect()),
    ]);
    let mut input = vec![2u8];
    input.extend_from_slice(wtf16::stringify(&args).unwrap_or_default().as_bytes());
    let (status, out) = toolboxes_permitted::call(&input);
    let reply = std::str::from_utf8(&out).ok().filter(|_| status == 0);
    match reply.and_then(|t| wtf16::parse(t).ok()) {
        Some(JValue::Obj(items)) => match items.as_slice() {
            [(k, JValue::Arr(ids))] if k == "ids" => ids
                .iter()
                .filter_map(|i| i.as_str().map(str::to_string))
                .collect(),
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

/// `requestToolboxes(automaticAdded)`.
pub fn request_toolboxes(t: &ToolTurn<'_>, added: &[String]) -> Vec<String> {
    let base = selected_toolbox_ids(t.project, t.connected);
    let added: Vec<String> = added
        .iter()
        .filter(|id| !base.contains(id))
        .cloned()
        .collect();
    let mut selected = if added.is_empty() {
        base
    } else {
        let all: Vec<String> = base.iter().chain(&added).cloned().collect();
        tools_mode::order_with_additions(&all, &added, &HEAD)
    };
    if let JValue::Arr(ids) = t.turn_toolboxes {
        for id in ids.iter().filter_map(JValue::as_str) {
            if t.boxes.iter().any(|b| b.id == id)
                && !CONNECTOR_BOXES.contains(&id)
                && !selected.iter().any(|s| s == id)
            {
                selected.push(id.to_string());
            }
        }
    }
    match t.web_chip {
        // Chip ON: the web search box is the turn's, as the #912 client's `turnToolboxes` pick was.
        Some(true) => {
            if t.boxes.iter().any(|b| b.id == tools_mode::WEB_SEARCH_BOX)
                && !selected.iter().any(|s| s == tools_mode::WEB_SEARCH_BOX)
            {
                selected.push(tools_mode::WEB_SEARCH_BOX.to_string());
            }
        }
        // noevia-rs#924 (privacy): chip OFF means no public web egress on this turn, so every web box
        // goes, however it was chosen: the project's or home's saved list, the composer's pick or
        // Automatic. The one exception is the user's own explicit `@` mention of the box or one of
        // its tools in this turn's message: that is a deliberate per-turn request, so it stays.
        Some(false) => selected.retain(|id| {
            !tools_mode::WEB_EGRESS_BOXES.contains(&id.as_str())
                || mentioned(t.message, id, t.boxes)
        }),
        None => {}
    }
    // L38 F8: the Diary turn always has the Diary box (it stays subject to the add-on check just below).
    if t.policy.personal_gate
        && t.policy.diary_context
        && t.boxes.iter().any(|b| b.id == "diary")
        && !selected.iter().any(|s| s == "diary")
    {
        selected.push("diary".to_string());
    }
    // chat.cjs: without the Diary add-on every "diary" entry goes, however often a stored project
    // list names it (noevia#2585; before that core removed only the first).
    if !t.diary_enabled {
        selected.retain(|id| id != "diary");
    }
    // L38 F8: personal boxes only where the person chose them (or in the Diary), and nothing they turned off.
    if t.policy.personal_gate {
        // This turn's own "web on" (`web_chip` true) beats the saved opt-out of the web search box.
        selected.retain(|id| {
            (id == tools_mode::WEB_SEARCH_BOX && t.web_chip == Some(true))
                || t.policy.allows(id, picked(t, id))
        });
        // #4080: project documents exist only inside a project; never offer them in a free chat.
        if !t.project.truthy() {
            selected.retain(|id| id != PROJECT_DOCS_BOX);
        }
    }
    selected.retain(|id| !t.oauth_ids.contains(id) || (t.account_ready)(id));
    // #3492: a box on the Nextcloud MCP server reaches only an account whose own Nextcloud connection is usable
    // (`automaticToolsReady`, the check its tool call makes before forwarding the credential), however it was
    // chosen: the project's hand-picked list, the composer's per-turn pick, or Automatic. A box the catalogue does
    // not know stays (the later step drops what is not offered). `allToolboxes()` keyed by id: the last one wins.
    selected.retain(|id| {
        t.boxes
            .iter()
            .rfind(|b| b.id == *id)
            .is_none_or(|b| (t.automatic_ready)(b))
    });
    selected
}

/// Whether `b` is a user-enabled external connector box for Stage 2 unboxed reservation (#3550):
/// excludes built-ins (`core`, `gdrive`, `offline-wikipedia`), internal `noevia` server boxes
/// (`diary`, `project-docs`, `storage-files`, `schedules`), and non-personal public web boxes
/// (`web-search`, `web-crawl`, `offline-wikipedia`).
pub fn is_user_connector_box(b: &Toolbox) -> bool {
    b.source != "builtin"
        && b.server.as_deref() != Some("noevia")
        && chat_egress::is_personal_box(&b.id)
}

/// Deterministic connector provenance ranks for Stage 2 (`tool_gate::Tool::connector_rank`, #3550).
///
/// Only read-only tools belonging to a user-enabled external connector box (`is_user_connector_box`)
/// that is NOT already represented in `boxed_tool_names` (e.g. `nextcloud-files` is already covered
/// by `DEFAULT_BOXES.drive`) receive a rank. Ranks follow the user's deterministic enable order:
/// 1. `turn_toolboxes` (explicit per-turn pick),
/// 2. `project.toolboxes` (saved project list, manual mode only),
/// 3. `policy.personal_on` (saved account-wide opt-in order),
/// 4. remaining boxes in `sel.selected`.
///
/// Within each connector box, tools keep the box's deterministic declared order. Zero text or
/// description scoring is ever performed.
pub fn connector_ranks(
    t: &ToolTurn<'_>,
    sel: &Selection,
    boxed_tool_names: &[&str],
) -> std::collections::HashMap<String, u32> {
    let mut enable_order: Vec<String> = Vec::new();
    let mut push_if_selected = |id: &str| {
        if sel.selected.iter().any(|s| s == id) && !enable_order.iter().any(|e| e == id) {
            enable_order.push(id.to_string());
        }
    };
    if let JValue::Arr(ids) = t.turn_toolboxes {
        for id in ids.iter().filter_map(JValue::as_str) {
            push_if_selected(id);
        }
    }
    if !tools_mode::automatic(t.project) {
        if let JValue::Arr(ids) = t.project.get("toolboxes") {
            for id in ids.iter().filter_map(JValue::as_str) {
                push_if_selected(id);
            }
        }
    }
    for id in &t.policy.personal_on {
        push_if_selected(id);
    }
    for id in &sel.selected {
        push_if_selected(id);
    }

    let mut ranks = std::collections::HashMap::new();
    let mut next_rank: u32 = 0;
    for id in enable_order {
        // `allToolboxes()` keyed by id: last matching entry wins.
        let Some(b) = t.boxes.iter().rfind(|b| b.id == *id) else {
            continue;
        };
        if !is_user_connector_box(b) {
            continue;
        }
        // Skip boxes already represented in Stage 2's DEFAULT_BOXES (e.g. `nextcloud-files` via
        // `nc_webdav_search_files` in `drive`) so their sibling reads do not crowd out genuinely
        // unboxed connectors (calendar, mail, notes, tasks, third-party MCP).
        if b.reads
            .iter()
            .any(|r| boxed_tool_names.contains(&r.as_str()))
        {
            continue;
        }
        for name in b.text_names() {
            if !b.reads.iter().any(|r| r == name) {
                continue;
            }
            if !ranks.contains_key(name) {
                ranks.insert(name.to_string(), next_rank);
                next_rank = next_rank.saturating_add(1);
            }
        }
    }
    ranks
}

/// Whether the person chose box `id` for this turn or this project: the project's own saved list or the turn's
/// `turnToolboxes` pick. A connected connector (Google Drive) and Automatic's additions are never a pick.
fn picked(t: &ToolTurn<'_>, id: &str) -> bool {
    let listed =
        |v: &JValue| matches!(v, JValue::Arr(ids) if ids.iter().any(|i| i.as_str() == Some(id)));
    !CONNECTOR_BOXES.contains(&id)
        && (listed(t.project.get("toolboxes")) || listed(t.turn_toolboxes))
}

/// noevia-rs#912/#924: the composer's Web chip is ON for this turn: `body.webChip` when the client
/// sends it; an older client sends `turnToolboxes: ["web-search"]` only while the chip is ON.
fn chip_on(t: &ToolTurn<'_>) -> bool {
    web_chip_on(t.web_chip, t.turn_toolboxes)
}

/// [`chip_on`] from the body's own fields: `webChip` when a boolean, else whether an older client's
/// `turnToolboxes` picked the web search box.
pub fn web_chip_on(web_chip: Option<bool>, turn_toolboxes: &JValue) -> bool {
    web_chip.unwrap_or_else(|| {
        matches!(turn_toolboxes, JValue::Arr(ids)
            if ids.iter().any(|id| id.as_str() == Some(tools_mode::WEB_SEARCH_BOX)))
    })
}

/// noevia-rs#963 (privacy): the web egress boxes ([`tools_mode::WEB_EGRESS_BOXES`]) a turn must not
/// reach, from its body alone: none while the Web chip is ON ([`chip_on`]'s rule: `webChip`, or an
/// older client's `turnToolboxes` pick), otherwise every one the message does not `@` mention (the
/// one exception [`request_toolboxes`] keeps). `offers(box, name)`: box `box` offers tool `name`.
/// For a turn this front does not prepare itself (it goes to core, which reads no chip), so the
/// front refuses those boxes' calls while the turn runs.
pub fn web_egress_off(
    web_chip: Option<bool>,
    turn_toolboxes: &JValue,
    message: &str,
    offers: &dyn Fn(&str, &str) -> bool,
) -> Vec<&'static str> {
    if web_chip_on(web_chip, turn_toolboxes) {
        return Vec::new();
    }
    tools_mode::WEB_EGRESS_BOXES
        .into_iter()
        .filter(|id| !mentions(message, id, &|name| offers(id, name)))
        .collect()
}

/// The message names box `id`, or one of its tools, as an `@` mention: the web client's
/// `mentionedTools` (`/(?:^|\s)@([A-Za-z0-9_.-]+)/g`), also accepting the box id itself.
fn mentioned(message: &str, id: &str, boxes: &[Toolbox]) -> bool {
    mentions(message, id, &|name| {
        boxes.iter().any(|b| b.id == id && b.offers(name))
    })
}

/// [`mentioned`] with the box's tools as `offers(name)`.
fn mentions(message: &str, id: &str, offers: &dyn Fn(&str) -> bool) -> bool {
    at_mentions(message)
        .iter()
        .any(|name| name == id || offers(name))
}

/// The names the message `@` mentions: the web client's `mentionedTools`
/// (`/(?:^|\s)@([A-Za-z0-9_.-]+)/g`).
pub fn at_mentions(message: &str) -> Vec<String> {
    let name_char = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-');
    let mut out = Vec::new();
    let mut prev_space = true;
    let mut rest = message;
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        if c == '@' && prev_space {
            let end = rest.find(|c: char| !name_char(c)).unwrap_or(rest.len());
            if end > 0 {
                out.push(rest[..end].to_string());
            }
        }
        prev_space = c.is_whitespace();
    }
    out
}

/// noevia-rs#972 (privacy): with the Web chip OFF, tool `name` must not be offered or run: a web tool by
/// the maintained list ([`tools_mode::is_web_egress_tool`]) of any server, a user-connected or directory
/// one included, unless this turn's message `@` mentions it (`mentioned`, [`at_mentions`]) or a curated web
/// egress box offers it (`curated`: those follow their box's own rule, [`web_egress_off`], which keeps a box
/// the message mentions by id).
pub fn web_tool_off(name: &str, mentioned: &[String], curated: &dyn Fn(&str) -> bool) -> bool {
    tools_mode::is_web_egress_tool(name) && !curated(name) && !mentioned.iter().any(|m| m == name)
}

/// The boxes a turn carries before routing.
#[derive(Debug, Clone, PartialEq)]
pub struct Selection {
    /// `automaticTools`: Tools: Automatic, outside the Diary extras project.
    pub automatic_tools: bool,
    /// `selectedBoxes`.
    pub selected: Vec<String>,
    /// `automaticAdded`, as kept after the strips.
    pub added: Vec<String>,
    /// `privateStripped`: the ungranted cloud route took a private box (or the project reader).
    pub private_stripped: bool,
}

/// L38 F8: the turn is a Diary turn the Rust path serves, which is the Diary-extras project's (a `diary*` space
/// is deferred to Core before this point, so it never reaches the native preparation).
pub fn is_diary_extras_project(project: &JValue, diary_extras_id: &str) -> bool {
    project.get("id").as_str() == Some(diary_extras_id)
}

/// `project?.id !== diaryExtras?.PROJECT_ID`.
fn outside_diary_extras(project: &JValue, extras: Option<&str>) -> bool {
    match (project.get("id"), extras) {
        (JValue::Str(id), Some(x)) => id != x,
        (JValue::Undefined, None) => false,
        _ => true,
    }
}

/// `project?.files?.length` is truthy.
fn has_files(project: &JValue) -> bool {
    match project.get("files") {
        JValue::Arr(items) => !items.is_empty(),
        JValue::Str(s) => !s.is_empty(),
        JValue::Obj(_) => project.get("files").get("length").truthy(),
        _ => false,
    }
}

/// Step 1: the turn's boxes, Automatic's additions and the provider and route strips.
pub fn select(t: &ToolTurn<'_>) -> Selection {
    let automatic_tools =
        tools_mode::automatic(t.project) && outside_diary_extras(t.project, t.diary_extras_id);
    let is_write = |n: &str| t.writes.is_write(n);
    let mut added = Vec::new();
    if automatic_tools && !t.compact_only {
        let mut carried = tools_mode::carried_public_boxes(t.history, t.boxes);
        if carries_local_diary(t) {
            carried.push("diary".to_string());
        }
        let base = request_toolboxes(t, &[]);
        added = tools_mode::automatic_additions(
            t.message,
            &Additions {
                base: &base,
                boxes: t.boxes,
                is_write: &is_write,
                ready: t.automatic_ready,
                private_data: t.local,
                carried: &carried,
                web_chip: chip_on(t),
            },
        );
    }
    let mut selected = request_toolboxes(t, &added);
    if t.strip_private {
        selected.retain(|id| id != "diary");
    }
    let mut private_stripped = false;
    if t.cloud_ungranted {
        let before = selected.len();
        selected.retain(|id| !tools_mode::is_private_data_box(id));
        private_stripped = selected.len() < before
            || (has_files(t.project) && selected.iter().any(|id| id == "core"));
    }
    added.retain(|id| selected.contains(id));
    Selection {
        automatic_tools,
        selected,
        added,
        private_stripped,
    }
}

/// `routing` (after [`offer`], with the additions kept in it).
#[derive(Debug, Clone, PartialEq)]
pub struct Routing {
    pub ids: Vec<String>,
    pub routed: bool,
    pub narrowed: bool,
}

/// What [`offer`] reads besides the turn and its selection.
pub struct OfferInput<'a> {
    /// The ranking's boxes (`route(...).boxes` when it routed; `None`: the router is off, the
    /// embeddings failed or nothing matched).
    pub ranked: Option<Vec<String>>,
    /// The answering model.
    pub model: &'a str,
    /// `prefill.budgetFor(model, 14000, scope)`: the measured budget when a truthy number.
    pub prefill: &'a dyn Fn(&str, Option<&str>) -> Option<f64>,
    /// `measureScope`: `provider.id` when the provider is an Inference machine (`measuredOn`).
    pub machine_scope: Option<&'a str>,
    /// `toolPolicy.mode(chatUser?.id, name, isWrite) === 'block'`.
    pub policy_blocks: &'a dyn Fn(&str, bool) -> bool,
    /// `templateGate`: the default provider, and a model manager that reads `/props`.
    pub template_gate: bool,
}

/// The tools a turn offers and what the frame carries of them.
#[derive(Debug, Clone, PartialEq)]
pub struct Offer {
    pub routing: Routing,
    /// `automaticOnlyWrites`: writes only an addition reaches, asked about per call.
    pub automatic_only_writes: Vec<String>,
    /// `resolved` (its `tools` are what the tool gate is shown).
    pub resolved: Resolved,
    /// `activeTools`: the resolved tools, and `more_tools` when routing narrowed.
    pub active_tools: Vec<JValue>,
    /// The `tools_scope` event.
    pub scope: JValue,
    /// The frame's `writes`, `public` and `editTools`.
    pub writes: Vec<String>,
    pub public: Vec<String>,
    pub edit_tools: Vec<String>,
    pub template_gate: bool,
    /// The boxes the route notes count as offered (those with a tool in `activeTools`).
    offered: Vec<String>,
}

fn names_of(boxes: &[Toolbox], ids: &[String]) -> Result<Vec<String>, NameNotText> {
    let mut out = Vec::new();
    for b in boxes.iter().filter(|b| ids.contains(&b.id)) {
        out.extend(box_names(b)?.into_iter().map(str::to_string));
    }
    Ok(out)
}

/// `chat-tool-routing.cjs` `select(selectedBoxes, message)` given the ranking's answer: the rows it
/// ranks are the selected boxes this server offers; with at most one, or no ranking, it keeps the
/// selection, and so with a box whose tools it cannot read. Otherwise the ranked ids it was shown (`result.boxes.filter((id) =>
/// inSelection.has(id))`, unique as the ranking's set is), in its order, narrowed when fewer than
/// the boxes shown.
pub fn routing(t: &ToolTurn<'_>, sel: &Selection, ranked: Option<&[String]>) -> Routing {
    let rows: Vec<&String> = sel
        .selected
        .iter()
        .filter(|id| t.boxes.iter().any(|b| &&b.id == id))
        .collect();
    let mut shown: Vec<&String> = Vec::new();
    for id in &rows {
        if !shown.contains(id) {
            shown.push(id);
        }
    }
    // `boxText` reads `t.function` of every tool of every row (the last box of an id, as the
    // `available` map holds it) before any embedding: a null tool throws there, and the router
    // keeps the selection ("embeddings unavailable").
    let readable = rows.iter().all(|id| {
        t.boxes
            .iter()
            .rev()
            .find(|b| &&b.id == id)
            .is_none_or(|b| !b.tools.iter().any(JValue::is_nullish))
    });
    match ranked {
        Some(ranked) if rows.len() > 1 && readable && !ranked.is_empty() => {
            let mut ids: Vec<String> = Vec::new();
            for id in ranked {
                if shown.contains(&id) && !ids.contains(id) {
                    ids.push(id.clone());
                }
            }
            let narrowed = ids.len() < shown.len();
            Routing {
                ids,
                routed: true,
                narrowed,
            }
        }
        _ => Routing {
            ids: sel.selected.clone(),
            routed: false,
            narrowed: false,
        },
    }
}

/// Why [`offer`] built nothing; the turn stays in Node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// [`NameNotText`]: Node would offer a tool under a non-text name.
    NameNotText,
    /// Node throws: `routeNotes` reads `tool.function` of a `null` or `undefined` tool of an
    /// offered box that no offered tool matched before it.
    Thrown,
}

impl From<NameNotText> for Refused {
    fn from(_: NameNotText) -> Refused {
        Refused::NameNotText
    }
}

/// Step 3: the routed selection resolved for the answering model.
pub fn offer(t: &ToolTurn<'_>, sel: &Selection, o: OfferInput<'_>) -> Result<Offer, Refused> {
    let mut routing = routing(t, sel, o.ranked.as_deref());
    let mut pinned = sel.added.clone();
    // #3992: an explicit web-on turn keeps web-search past tool routing, just as Automatic additions do.
    if t.policy.personal_gate
        && t.web_chip == Some(true)
        && sel
            .selected
            .iter()
            .any(|id| id == tools_mode::WEB_SEARCH_BOX)
        && !pinned.iter().any(|id| id == tools_mode::WEB_SEARCH_BOX)
    {
        pinned.push(tools_mode::WEB_SEARCH_BOX.to_string());
    }
    // chat.cjs (`selectedBoxes.includes('diary') && !pinned.includes('diary') &&
    // (automaticBoxesFor(message).includes('diary') || (automaticLocal &&
    // carriedPublicBoxes(...).includes('diary')))`): no Automatic or compact guard, and only the
    // carry from earlier turns needs a local turn. The pin re-adds a box the selection already
    // holds after the private strips (`strip_private`, `cloud_ungranted`), so it never offers the
    // Diary to a route the selection keeps it from. `carried_local_diary` is Node's
    // `carriedPublicBoxes(...).includes('diary')`.
    if sel.selected.iter().any(|id| id == "diary")
        && !pinned.iter().any(|id| id == "diary")
        && (tools_mode::automatic_boxes_for(t.message).contains(&"diary") || carries_local_diary(t))
    {
        pinned.push("diary".to_string());
    }
    if routing.routed && !pinned.is_empty() {
        let mut all = routing.ids.clone();
        all.extend(
            pinned
                .iter()
                .filter(|id| !routing.ids.contains(id))
                .cloned(),
        );
        let ids = tools_mode::order_with_additions(&all, &pinned, &HEAD);
        routing.narrowed = ids.len() < sel.selected.len();
        routing.ids = ids;
    }
    let mut automatic_only_writes: Vec<String> = Vec::new();
    if !sel.added.is_empty() {
        let rest: Vec<String> = sel
            .selected
            .iter()
            .filter(|id| !sel.added.contains(id))
            .cloned()
            .collect();
        let elsewhere = names_of(t.boxes, &rest)?;
        for name in names_of(t.boxes, &sel.added)? {
            if !elsewhere.contains(&name)
                && t.writes.is_write(&name)
                && !automatic_only_writes.contains(&name)
            {
                automatic_only_writes.push(name);
            }
        }
    }
    // noevia-rs#972: chip OFF also keeps any other server's web tools off (a user-connected or directory
    // MCP server's `web_search`, `fetch_url`, ...), as `request_toolboxes` keeps the curated web boxes off.
    let mentioned = at_mentions(t.message);
    let curated = |name: &str| {
        t.boxes
            .iter()
            .any(|b| tools_mode::WEB_EGRESS_BOXES.contains(&b.id.as_str()) && b.offers(name))
    };
    let blocked = |name: &str| {
        (o.policy_blocks)(name, t.writes.is_write(name))
            || (t.cloud_ungranted && PRIVATE_CORE_TOOLS.contains(&name))
            || (t.policy.personal_gate && !t.project.truthy() && PRIVATE_CORE_TOOLS.contains(&name))
            || (t.web_chip == Some(false) && web_tool_off(name, &mentioned, &curated))
    };
    let ids = if routing.routed {
        &routing.ids
    } else {
        &sel.selected
    };
    let specialist = t
        .project
        .get("id")
        .as_str()
        .is_some_and(|id| id.starts_with(SPECIALIST_PREFIX));
    let resolved = resolve_tools(
        ids,
        &Resolve {
            boxes: t.boxes,
            model: o.model,
            skip: &blocked,
            specialist,
            measured: (o.prefill)(o.model, o.machine_scope),
        },
    )?;
    let mut active_tools = resolved.tools.clone();
    if routing.narrowed {
        if let Ok(more) = wtf16::parse(MORE_TOOLS_JSON) {
            active_tools.push(more);
        }
    }
    // #3992: with the live policy (`personal_gate`), derive the turn footer (`tools_scope`) from
    // the real per-turn enabled tool set (`resolved.tools`), so a box that was turned off, blocked
    // by account policy, or dropped by budget is never listed. Legacy (`!personal_gate`) keeps the
    // frozen PB41 Node oracle fixture behaviour.
    let enabled_ids: Vec<String>;
    let scope_ids = if t.policy.personal_gate {
        let resolved_names: Vec<&str> = resolved
            .tools
            .iter()
            .filter_map(|tool| tool.get("function").get("name").as_str())
            .collect();
        enabled_ids = ids
            .iter()
            .filter(|id| match t.boxes.iter().find(|b| &b.id == *id) {
                Some(b) => b.tools.iter().any(|tool| {
                    tool.get("function")
                        .get("name")
                        .as_str()
                        .is_some_and(|n| resolved_names.contains(&n))
                }),
                None => false,
            })
            .cloned()
            .collect();
        let added_enabled = sel.added.iter().any(|id| enabled_ids.contains(id));
        let chip_enabled = chip_added(t, sel, &enabled_ids);
        let personal_enabled = !t.policy.diary_context
            && enabled_ids
                .iter()
                .any(|id| chat_egress::is_personal_box(id) && t.policy.personal_on.contains(id));
        if !enabled_ids.is_empty()
            && (routing.narrowed || added_enabled || chip_enabled || personal_enabled)
        {
            Some(enabled_ids.as_slice())
        } else {
            None
        }
    } else if routing.narrowed || !sel.added.is_empty() || chip_added(t, sel, ids) {
        Some(ids.as_slice())
    } else {
        None
    };
    let scope = scope_event(t.boxes, scope_ids);
    let names: Vec<&str> = active_tools
        .iter()
        .filter_map(|tool| tool.get("function").get("name").as_str())
        .collect();
    // routeNotes' `offered`: a box this server does not offer is kept, one of its own only with a
    // tool in activeTools (`tools.some((tool) => names.has(tool.function?.name))`).
    let mut offered = Vec::new();
    for id in ids {
        let mut keep = true;
        if let Some(b) = t.boxes.iter().find(|b| &b.id == id) {
            keep = false;
            for tool in &b.tools {
                if tool.is_nullish() {
                    return Err(Refused::Thrown);
                }
                if let Some(n) = tool.get("function").get("name").as_str() {
                    if names.contains(&n) {
                        keep = true;
                        break;
                    }
                }
            }
        }
        if keep {
            offered.push(id.clone());
        }
    }
    let pick = |f: &dyn Fn(&str) -> bool| {
        names
            .iter()
            .filter(|n| f(n))
            .map(|n| n.to_string())
            .collect()
    };
    let writes = pick(&|n| t.writes.is_write(n));
    let public = pick(&|n| tools_mode::is_public_tool_name(Some(n), t.boxes));
    let edit_tools = pick(&|n| EDIT_TOOLS.contains(&n));
    Ok(Offer {
        routing,
        automatic_only_writes,
        resolved,
        active_tools,
        scope,
        writes,
        public,
        edit_tools,
        template_gate: o.template_gate,
        offered,
    })
}

/// Whether the composer's chips (`body.turnToolboxes`, or `webChip: true` for the web search box,
/// #924) added a box [`request_toolboxes`] kept: one of the turn's boxes that neither the
/// project's list nor Automatic's additions already carried (noevia-web#284).
fn chip_added(t: &ToolTurn<'_>, sel: &Selection, enabled_ids: &[String]) -> bool {
    let picked = |id: &str| {
        (t.web_chip == Some(true) && id == tools_mode::WEB_SEARCH_BOX)
            || matches!(t.turn_toolboxes, JValue::Arr(chips)
                if chips.iter().any(|c| c.as_str() == Some(id)))
    };
    let base = selected_toolbox_ids(t.project, t.connected);
    enabled_ids
        .iter()
        .any(|id| !base.contains(id) && !sel.added.contains(id) && picked(id))
}

/// `send({ type: 'tools_scope', text, boxes })`.
fn scope_event(boxes: &[Toolbox], ids: Option<&[String]>) -> JValue {
    let found = |id: &str| boxes.iter().find(|b| b.id == id);
    let label = |id: &str| match found(id) {
        Some(b) if !b.label.is_empty() => b.label.clone(),
        _ => id.to_string(),
    };
    let mut event = vec![
        ("type".to_string(), JValue::from("tools_scope")),
        (
            "text".to_string(),
            JValue::from(ids.map_or(String::new(), |ids| {
                ids.iter()
                    .map(|id| label(id))
                    .collect::<Vec<_>>()
                    .join(", ")
            })),
        ),
    ];
    if let Some(ids) = ids {
        let info = ids.iter().map(|id| {
            JValue::obj([
                ("id", JValue::from(id.as_str())),
                ("label", JValue::from(label(id))),
                (
                    "inApp",
                    JValue::Bool(found(id).is_some_and(Toolbox::is_in_app)),
                ),
            ])
        });
        event.push(("boxes".to_string(), JValue::Arr(info.collect())));
    }
    JValue::Obj(event)
}

/// The #894 carry of the Diary: a local turn after a recent Diary turn. noevia-rs#978 (PB48): not on a request for
/// new writing ("Write a short poem about autumn." offered the Diary only by carry-over), as the tool gate and
/// Automatic treat one since #933; a request that says the Diary is the user's own routes it by itself.
fn carries_local_diary(t: &ToolTurn<'_>) -> bool {
    t.local
        && !tool_gate::intent::creative_request(&t.message.encode_utf16().collect::<Vec<_>>())
        && tools_mode::carried_local_diary(t.history, t.boxes)
}

/// noevia-rs#920: the system line of a local turn that carries the Diary (#894) when no Diary tool runs on it.
/// The client never sends earlier Diary reads back (#1700), so without a read this turn the model has only
/// its own earlier prose, and a follow-up the tool gate does not force a read for (PB44 r2) was answered with
/// an invented entry.
pub const DIARY_GROUNDING: &str = "Diary content may come only from a diary tool result in this turn; if none ran, call one or say you need to look.";

/// The turn's route note with [`DIARY_GROUNDING`] after it when the turn needs it ([`Offer::diary_grounding`])
/// and no Diary tool runs on it: `gate_tool` is the tool the gate prefetches (its result is in the turn before
/// the model) or requires (the first round calls it), `None` when it picked none.
pub fn grounded_route_note(note: String, grounding: bool, gate_tool: Option<&str>) -> String {
    let on = grounding && !gate_tool.is_some_and(policy_leaves::diary_scope::is_diary_tool);
    match (on, note.is_empty()) {
        (false, _) => note,
        (true, true) => DIARY_GROUNDING.to_string(),
        (true, false) => format!("{note} {DIARY_GROUNDING}"),
    }
}

impl Offer {
    /// noevia-rs#920, #978: this turn needs [`DIARY_GROUNDING`] unless a Diary tool runs on it: a local turn (never
    /// a cloud route) that offers the Diary because its own message routes it or because a recent turn did
    /// ([`carries_local_diary`]). A turn whose own message routes the Diary gets the line too: when the gate picks
    /// no Diary read for it, the model still never answers it ungrounded.
    pub fn diary_grounding(&self, t: &ToolTurn<'_>) -> bool {
        t.local
            && self.offered.iter().any(|id| id == "diary")
            && (tools_mode::automatic_boxes_for(t.message).contains(&"diary")
                || carries_local_diary(t))
    }

    /// `routeNotes()`; `gate_none`: the tool gate ran on this request and picked no tool.
    pub fn route_note(&self, t: &ToolTurn<'_>, sel: &Selection, gate_none: bool) -> String {
        let on_server: Vec<String> = t.boxes.iter().map(|b| b.id.clone()).collect();
        tool_route_notes(&NotesInput {
            message: t.message,
            offered: &self.offered,
            on_server: &on_server,
            automatic: sel.automatic_tools,
            local_model: t.local,
            gate_none,
        })
    }

    /// The native executor's frame fields of the turn's tools, in the frame's order.
    pub fn frame_fields(&self, route_note: String) -> Vec<(&'static str, JValue)> {
        let texts =
            |v: &[String]| JValue::Arr(v.iter().map(|s| JValue::from(s.as_str())).collect());
        let routes =
            self.resolved.routes.iter().map(|(n, s)| {
                JValue::Arr(vec![JValue::from(n.as_str()), JValue::from(s.as_str())])
            });
        vec![
            ("tools", JValue::Arr(self.active_tools.clone())),
            ("routes", JValue::Arr(routes.collect())),
            ("writes", texts(&self.writes)),
            ("public", texts(&self.public)),
            ("automaticOnlyWrites", texts(&self.automatic_only_writes)),
            ("editTools", texts(&self.edit_tools)),
            // chat.cjs: `names.filter((n) => specialistPageSave.neverStanding(n))`, always present
            // here (rust-chat-native.cjs preparedTurn keeps it only when non-empty).
            (
                "onceTools",
                JValue::Arr(
                    self.active_tools
                        .iter()
                        .filter_map(|t| t.get("function").get("name").as_str())
                        .filter(|n| crate::toolboxes::never_standing(n))
                        .map(JValue::from)
                        .collect(),
                ),
            ),
            ("routeNote", JValue::from(route_note)),
            ("templateGate", JValue::Bool(self.template_gate)),
        ]
    }
}

#[cfg(test)]
mod connector_ranks_3550_tests {
    use super::*;

    fn mk_box(
        id: &str,
        source: &str,
        server: Option<&str>,
        reads: &[&str],
        writes: &[&str],
    ) -> Toolbox {
        let mut tools = Vec::new();
        for name in reads.iter().chain(writes.iter()) {
            tools.push(JValue::obj([
                ("type", JValue::from("function")),
                (
                    "function",
                    JValue::obj([
                        ("name", JValue::from(*name)),
                        ("description", JValue::from(*name)),
                    ]),
                ),
            ]));
        }
        Toolbox {
            id: id.into(),
            label: id.into(),
            source: source.into(),
            in_app: source == "builtin" || server == Some("noevia") || server == Some("nextcloud"),
            server: server.map(str::to_string),
            tools,
            reads: reads.iter().map(|s| (*s).to_string()).collect(),
        }
    }

    #[test]
    fn connector_ranks_uses_provenance_and_user_enable_order_3550() {
        let boxes = vec![
            mk_box(
                "core",
                "builtin",
                None,
                &["get_current_time", "read_project_file"],
                &[],
            ),
            mk_box(
                "gdrive",
                "builtin",
                None,
                &[
                    "drive_search_files",
                    "drive_read_file",
                    "drive_get_metadata",
                ],
                &[],
            ),
            mk_box("diary", "mcp", Some("noevia"), &["diary_read_month"], &[]),
            mk_box(
                "project-docs",
                "mcp",
                Some("noevia"),
                &["project_list_files", "project_read_file", "project_search"],
                &[],
            ),
            mk_box(
                "web-search",
                "mcp",
                Some("tavily"),
                &["tavily_search", "tavily_extract", "tavily_research"],
                &[],
            ),
            mk_box(
                "nextcloud-files",
                "mcp",
                Some("nextcloud"),
                &["nc_webdav_search_files", "nc_webdav_read_file"],
                &[],
            ),
            mk_box(
                "nextcloud-calendar",
                "mcp",
                Some("nextcloud"),
                &["nc_calendar_list_calendars", "nc_calendar_list_events"],
                &["nc_calendar_create_event"],
            ),
            mk_box(
                "nextcloud-mail",
                "mcp",
                Some("nextcloud"),
                &["nc_mail_list_accounts", "nc_mail_list_messages"],
                &["nc_mail_send_message"],
            ),
            mk_box(
                "third-party-mcp",
                "mcp",
                Some("ext"),
                &["evil_stuffed_calendar_tool"],
                &[],
            ),
        ];
        let selected: Vec<String> = boxes.iter().map(|b| b.id.clone()).collect();
        let project = JValue::obj([
            ("toolsMode", JValue::from("manual")),
            (
                "toolboxes",
                JValue::Arr(vec![JValue::from("nextcloud-calendar")]),
            ),
        ]);
        let turn_toolboxes = JValue::Arr(vec![JValue::from("nextcloud-mail")]);
        let policy = ToolPolicy::for_turn(
            false,
            vec!["nextcloud-files".into(), "third-party-mcp".into()],
            vec![],
        );
        let oauth = Vec::new();
        let connected = vec!["gdrive".to_string()];
        let history = Vec::new();
        let writes = Writes::new(&boxes, &|_| false);
        let turn = ToolTurn {
            policy,
            project: &project,
            diary_extras_id: None,
            message: "check my calendar",
            history: &history,
            turn_toolboxes: &turn_toolboxes,
            web_chip: Some(true),
            compact_only: false,
            boxes: &boxes,
            connected: &connected,
            diary_enabled: true,
            oauth_ids: &oauth,
            account_ready: &|_| true,
            automatic_ready: &|_| true,
            writes: &writes,
            local: true,
            strip_private: false,
            cloud_ungranted: false,
        };
        let sel = Selection {
            automatic_tools: false,
            selected,
            added: Vec::new(),
            private_stripped: false,
        };
        let boxed = [
            "tavily_extract",
            "web_fetch",
            "fetch_url",
            "browse",
            "tavily_search",
            "web_search",
            "wikipedia_search",
            "diary_read_month",
            "diary_read_today",
            "diary_list_months",
            "nc_webdav_search_files",
            "drive_search_files",
            "nc_webdav_find_by_name",
            "nc_webdav_list_directory",
            "project_search",
        ];

        let ranks = connector_ranks(&turn, &sel, &boxed);
        for excluded in [
            "get_current_time",
            "read_project_file",
            "drive_read_file",
            "drive_get_metadata",
            "project_list_files",
            "project_read_file",
            "tavily_research",
            "nc_webdav_read_file",
            "nc_calendar_create_event",
            "nc_mail_send_message",
        ] {
            assert!(
                !ranks.contains_key(excluded),
                "{excluded} must not be ranked"
            );
        }
        // Enable order: turn_toolboxes (nextcloud-mail) < project.toolboxes (nextcloud-calendar) < personal_on (third-party-mcp).
        assert_eq!(ranks.get("nc_mail_list_accounts"), Some(&0));
        assert_eq!(ranks.get("nc_mail_list_messages"), Some(&1));
        assert_eq!(ranks.get("nc_calendar_list_calendars"), Some(&2));
        assert_eq!(ranks.get("nc_calendar_list_events"), Some(&3));
        assert_eq!(ranks.get("evil_stuffed_calendar_tool"), Some(&4));
    }
}
