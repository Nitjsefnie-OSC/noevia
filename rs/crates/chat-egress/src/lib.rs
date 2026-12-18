//! One pure per-call tool egress gate and cloud hold for a chat turn (#844 PR-A): what noevia-core
//! `server/chat.cjs` decides for every tool call and every tool result of a turn that answers
//! through an external provider or a cloud route, so the native executor can run those turns.
//! chat-turn's executor runs it (PR-B: `chat_turn::egress`, behind noevia-server's `NOEVIA_RUST_CHAT_EGRESS`), with
//! [`TurnEgress::build`] classifying the runtime tool catalogue (#887 R1).
//!
//! # The per-call gate ([`check_call`]), in Node's order
//!
//! chat.cjs `egressToolRefusal(userId, name, rawArgs)` (`:1071-1075`), asked after the
//! tool-exchange checks and the oversized-call refusal and before the account's tool policy
//! (`:2534`), and on the pre-run path before anything runs (`:1934`):
//!
//! | # | When | Verdict | Text |
//! |---|---|---|---|
//! | 1 | ungranted cloud route (`routeTarget.route === 'cloud' && hybridUngranted`) and the tool reads private data (`isPrivateTool`: `read_project_file`, or offered by a box off `CLOUD_SAFE_BOXES`: Diary, Nextcloud, Drive, MCP, project sources…) | refuse | P1 ([`private_data_refusal`]) |
//! | 1b | ungranted cloud route and the name is unknown to the turn's catalogue (not private, not offered by any box) | refuse | P1. **Named difference:** Node lets it through (unknown is not private); Rust refuses (Overseer decision 2, 2026-12-03) |
//! | 2 | the provider is not external (not `external:true`, not `chatgpt-oauth`, not a trial-terms host, and known to be none of these) and no cloud route | allow | |
//! | 3 | `diary_*` on an external provider or cloud route | refuse | E1 (provider-egress) |
//! | 4 | `nc_webdav_*` there, and the Diary folder cannot be worked out (no storage connection, no `corpusRoot`, a non-ASCII or non-inert connection) | refuse | E2 |
//! | 5 | `nc_webdav_*` there: unreadable arguments, a file by id, a search with no folder, no path, a path in the Diary folder, a folder containing it | refuse | E3-E7 |
//! | 6 | anything else | allow | |
//!
//! Rows 2-6 are [`provider_egress::tool_refusal`], the crate core's `dav-parse.wasm` runs for
//! `provider-egress.cjs`, so Node and Rust share one source of truth. A cloud route's row is sent
//! as external (`{ ...routeTarget.row, external: true }`, chat.cjs `:1045`), an unknown answer is
//! external ([`provider_egress::external_strict`]), and the frame's own `external` verdict can only
//! add refusals. The audit on any refusal is `tool.denied` with reason [`AUDIT_REASON`]. The
//! stream-guard schema check `evaluateToolCall` runs first in Node is off in code with no schema
//! registered (#516) and is not ported (its hook point is before row 2). Node's fault text (the
//! wasm faulting) has no Rust counterpart: the crate cannot fault.
//!
//! # The cloud hold ([`TurnEgress::hold`], [`CloudHold`])
//!
//! chat.cjs `holdForCloud` (`:1032-1044`, #779 F2, #1592): on a cloud route only (granted or not;
//! not a plain external row), the first tool result that is a `diary[_-]` tool's or that
//! routing-modes' pre-rules flag (the health rule only for a tool that is not positively public) is
//! held and ends the exchange; nothing after it is checked again. Moved here from chat-prepare
//! ([`pre_rules`]), which re-exports it.
//!
//! # Fail closed
//!
//! An unknown external answer is external; no storage projection closes storage (E2); an unknown
//! tool on an ungranted cloud route is refused (P1); [`cloud_allowed`] is false without a cloud
//! routing verdict.
//!
//! Recorded in `tests/fixtures/node-egress-gate.v1.json`, written by `tests/record_egress_gate.cjs`
//! from chat.cjs's own lines at `tests/oracle-core.ref` with the real `provider-egress.cjs` and
//! `dav-parse.wasm`. One named difference (row 1b), marked in the fixture.

#![forbid(unsafe_code)]

use std::collections::BTreeSet;

pub mod pre_rules;

pub use pre_rules::{pre_rule, tool_result_flag, CloudHold, Held};
pub use prompt_framing::json::Value;
pub use provider_egress::{Provider, Storage};

/// The audit reason of a refused call (`tool.denied`, chat.cjs `:2536`), for P1 and E1-E7 alike.
pub const AUDIT_REASON: &str = "external-provider-diary";

/// tools-mode.cjs `PRIVATE_CORE_TOOLS`: private even though its box (`core`) is cloud-safe.
pub const PRIVATE_CORE_TOOLS: [&str; 1] = ["read_project_file"];

/// tools-mode.cjs `CLOUD_SAFE_BOXES`: the boxes that read no private data (every other box does).
pub const CLOUD_SAFE_BOXES: [&str; 4] = ["core", "web-search", "web-crawl", "offline-wikipedia"];

/// tools-mode.cjs `HEALTH_PUBLIC_BOXES`: the boxes whose tools are positively public for the hold's health rule.
pub const HEALTH_PUBLIC_BOXES: [&str; 2] = ["web-search", "offline-wikipedia"];

/// tools-mode.cjs `isPrivateDataBox(id)`.
pub fn is_private_data_box(id: &str) -> bool {
    !CLOUD_SAFE_BOXES.contains(&id)
}

/// The toolboxes known to read none of the owner's own data (L38 F8). Everything else is personal
/// ([`is_personal_box`] denies by default), so a box added later is kept out of everyday chats until someone
/// classifies it here on purpose. `core` is the clock and a project's own attached sources; `project-docs` is only
/// the documents the person attached to the project they are working in; the rest is public data.
pub const NON_PERSONAL_BOXES: [&str; 5] = [
    "core",
    "project-docs",
    "web-search",
    "web-crawl",
    "offline-wikipedia",
];

/// The toolboxes known to read the owner's own data: the Diary, the storage files box and Google Drive (the
/// connector), and every `nextcloud-*` box (mail, calendar, tasks, notes, contacts, files, talk, tables, deck,
/// collectives, news, cookbook). Listed so a test can tell a classified box from an unclassified one; the answer
/// itself is [`is_personal_box`].
pub const PERSONAL_BOXES: [&str; 3] = ["diary", "storage-files", "gdrive"];

/// Personal is narrower than private ([`is_private_data_box`], "anything not cloud-safe", which guards what may
/// leave the box): a personal box is one an everyday chat is never offered unless the person chose it.
/// Deny by default: every id outside [`NON_PERSONAL_BOXES`] is personal, including a third-party server the
/// person installed (those are only ever offered on an explicit pick anyway).
pub fn is_personal_box(id: &str) -> bool {
    !NON_PERSONAL_BOXES.contains(&id)
}

/// The tools of the [`NON_PERSONAL_BOXES`], and an assistant's own page save: what they return is not the
/// person's own data. noevia-server's toolbox manifest test holds this list to the boxes it names.
pub const NON_PERSONAL_TOOLS: [&str; 14] = [
    "get_current_time",
    "read_project_file",
    "space_page_save",
    "project_list_files",
    "project_read_file",
    "project_search",
    "project_create_file",
    "project_append_file",
    "project_replace_text",
    "tavily_search",
    "tavily_extract",
    "tavily_research",
    "tavily_crawl",
    "tavily_map",
];

/// Whether tool `name` belongs to a personal box. Deny by default, as [`is_personal_box`]: a tool not named in
/// [`NON_PERSONAL_TOOLS`] is one (every `nextcloud-*`, storage, Drive, Diary and third-party tool).
pub fn is_personal_tool(name: &str) -> bool {
    !NON_PERSONAL_TOOLS.contains(&name)
}

/// Whether `id` is one of the boxes this file names on purpose ([`NON_PERSONAL_BOXES`], [`PERSONAL_BOXES`], a
/// `nextcloud-*` box). A curated box that is none of them has not been classified: its test fails.
pub fn is_classified_box(id: &str) -> bool {
    NON_PERSONAL_BOXES.contains(&id) || PERSONAL_BOXES.contains(&id) || id.starts_with("nextcloud-")
}

/// The system note an ungranted cloud route gets when private tools were taken off it
/// (`privateStripped`, chat.cjs `:2176`).
pub const PRIVATE_TOOLS_NOTE: &str = "Tools that read the person's own files, Nextcloud or Google Drive are not available in this reply. If the task needs them, say so and suggest switching this chat to a local model. Do not guess at file contents.";

/// The routing verdict of a turn (`routeTarget`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Route {
    /// No route target: routing modes did not choose (the turn's own provider answers).
    #[default]
    None,
    /// `route: 'local'`.
    Local,
    /// `route: 'cloud'`; `hybrid_ungranted`: `hybridUngranted === true` (no allowCloud, remembered
    /// or user-choice grant).
    Cloud { hybrid_ungranted: bool },
}

/// What the executor knows of a turn's egress, from the frame core (or native prepare) builds
/// before the cut.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TurnEgress {
    /// The frame says the provider is external. [`check_call`] also works it out itself from the
    /// provider row and the route; any of them makes the turn external.
    pub external: bool,
    /// The routing verdict.
    pub route: Route,
    /// `privateStripped`: private toolboxes were taken off this ungranted cloud route.
    pub private_stripped: bool,
    /// Names chat.cjs `isPrivateTool` marks (over `allToolboxes()`).
    pub private_tools: BTreeSet<String>,
    /// Names chat.cjs `isPublicTool` marks (positively public, for the hold's health rule).
    pub public_tools: BTreeSet<String>,
    /// Every name the turn's toolbox catalogue (`allToolboxes()`) offers. A name in none of the
    /// three sets is unknown, and refused on an ungranted cloud route.
    pub known_tools: BTreeSet<String>,
}

/// The gate's answer for one tool call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    /// Not run: `text` is the tool result the model and the user see; `audit` the `tool.denied`
    /// reason ([`AUDIT_REASON`]).
    Refuse {
        text: String,
        audit: &'static str,
    },
}

impl Verdict {
    pub fn refused(&self) -> bool {
        matches!(self, Verdict::Refuse { .. })
    }
}

impl TurnEgress {
    /// `routeTarget?.route === 'cloud'`.
    pub fn cloud_route(&self) -> bool {
        matches!(self.route, Route::Cloud { .. })
    }

    /// chat.cjs `cloudUngranted()`.
    pub fn cloud_ungranted(&self) -> bool {
        matches!(
            self.route,
            Route::Cloud {
                hybrid_ungranted: true
            }
        )
    }

    /// chat.cjs `isPrivateTool(name)`, with the core reader always private.
    pub fn is_private(&self, name: &str) -> bool {
        PRIVATE_CORE_TOOLS.contains(&name) || self.private_tools.contains(name)
    }

    /// chat.cjs `isPublicTool(name)`; never true for a private name.
    pub fn is_public(&self, name: &str) -> bool {
        !self.is_private(name) && self.public_tools.contains(name)
    }

    /// Offered by the turn's catalogue (or classified by the frame at all).
    pub fn is_known(&self, name: &str) -> bool {
        self.known_tools.contains(name) || self.is_private(name) || self.public_tools.contains(name)
    }

    /// chat.cjs `holdForCloud(name, text)` for this turn: `Some` when this result is held.
    pub fn hold(&self, hold: &mut CloudHold, name: &str, text: &str) -> Option<Held> {
        hold.hold(self.cloud_route(), name, text, self.is_public(name))
    }

    /// The private-tools system note this turn's rounds carry ([`PRIVATE_TOOLS_NOTE`]), if any.
    pub fn system_note(&self) -> Option<&'static str> {
        (self.cloud_ungranted() && self.private_stripped).then_some(PRIVATE_TOOLS_NOTE)
    }
}

/// P1 (chat.cjs `:1072-1073`): a private-data tool on an ungranted cloud route.
pub fn private_data_refusal(name: &str) -> String {
    format!("ERROR: {name} reads private data and is not available while this chat answers through a cloud model. It was not run. Do not retry it; tell the user they can switch this chat to a local model.")
}

/// chat.cjs `egressToolRefusal(userId, name, rawArgs)` (see the crate doc for the order).
///
/// `provider`: the projection provider-egress.cjs `providerProjection` makes of the turn's row (a
/// cloud route's row as is: it is forced external here). `raw_args`: the call's arguments as the
/// host has them (a string is parsed, `''` as `{}`). `storage`: the account's storage connection's
/// projection (`storageProjection(authService.getStorage(userId))`, no credentials), `None` when
/// there is no user or no connection, which closes storage to an external provider.
pub fn check_call(
    egress: &TurnEgress,
    provider: Option<&Provider>,
    name: &str,
    raw_args: &Value,
    storage: Option<&Storage>,
) -> Verdict {
    if egress.cloud_ungranted() && (egress.is_private(name) || !egress.is_known(name)) {
        return refuse(private_data_refusal(name));
    }
    let forced;
    let provider = if egress.external || egress.cloud_route() {
        forced = Provider {
            external: true,
            ..provider.cloned().unwrap_or_default()
        };
        Some(&forced)
    } else {
        provider
    };
    if policy_leaves::diary_scope::is_diary_tool(name) && provider_egress::external_strict(provider)
    {
        let label = match provider {
            Some(p) if !p.label.is_empty() => String::from_utf16_lossy(&p.label),
            _ => "an external provider".to_string(),
        };
        return refuse(format!(
            "ERROR: {name} is not available with {label}: Diary content is never sent to an external provider."
        ));
    }
    let name: Vec<u16> = name.encode_utf16().collect();
    match provider_egress::tool_refusal(provider, &name, raw_args, storage) {
        Some(text) => refuse(String::from_utf16_lossy(&text)),
        None => Verdict::Allow,
    }
}

fn refuse(text: String) -> Verdict {
    Verdict::Refuse {
        text,
        audit: AUDIT_REASON,
    }
}

/// May a model round of this turn go to a cloud model at all (for the slot router's cloud
/// overflow, autorouter PR2)? Only when routing chose a cloud route for it (granted or not: an
/// ungranted route's private tools are refused by [`check_call`] and its results held). A local
/// route (a private or sensitive turn) or no routing verdict is never cloud (fail closed).
pub fn cloud_allowed(egress: &TurnEgress) -> bool {
    egress.cloud_route()
}

/// The egress facts core (or native prepare) puts in the hand-off frame (`prepared.egress`, #844 PR-B):
/// the routing verdict, whether private toolboxes were taken off an ungranted cloud route, and the tool
/// names core classified over its own `allToolboxes()`. The executor never trusts these alone: see
/// [`TurnEgress::build`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Frame {
    /// `routeTarget.route === 'cloud'`.
    pub route_cloud: bool,
    /// `routeTarget.hybridUngranted === true` (only on a cloud route).
    pub hybrid_ungranted: bool,
    /// chat.cjs `privateStripped`.
    pub private_stripped: bool,
    /// chat.cjs `isPrivateTool` over `allToolboxes()`.
    pub private_tools: Vec<String>,
    /// chat.cjs `isPublicTool` over `allToolboxes()`.
    pub public_tools: Vec<String>,
}

/// One box of the runtime tool catalogue (core `allToolboxes()`): its id and the names its tools carry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogueBox<'a> {
    pub id: &'a str,
    pub tools: Vec<&'a str>,
}

/// The catalogue's classification of every tool name it offers, as chat.cjs's classifiers answer it
/// (#887 R1): `private` is `isPrivateTool` (a `PRIVATE_CORE_TOOLS` name or one any private-data box offers),
/// `public` is `isPublicToolName` (offered by a `HEALTH_PUBLIC_BOXES` box and by no private-data box, never
/// empty or a core private tool), `known` every name some box offers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Classified {
    pub private: BTreeSet<String>,
    pub public: BTreeSet<String>,
    pub known: BTreeSet<String>,
}

/// Classifies the catalogue's tools (see [`Classified`]).
pub fn classify(boxes: &[CatalogueBox<'_>]) -> Classified {
    let mut out = Classified::default();
    out.private
        .extend(PRIVATE_CORE_TOOLS.iter().map(|n| (*n).to_string()));
    let in_private_box = |name: &str| {
        boxes
            .iter()
            .any(|b| is_private_data_box(b.id) && b.tools.contains(&name))
    };
    for b in boxes {
        for name in &b.tools {
            out.known.insert((*name).to_string());
            if is_private_data_box(b.id) {
                out.private.insert((*name).to_string());
            }
        }
    }
    for b in boxes.iter().filter(|b| HEALTH_PUBLIC_BOXES.contains(&b.id)) {
        for name in &b.tools {
            if !name.is_empty() && !PRIVATE_CORE_TOOLS.contains(name) && !in_private_box(name) {
                out.public.insert((*name).to_string());
            }
        }
    }
    out
}

/// Why no [`TurnEgress`] could be built: the turn is then not run (fail closed, never "refuse everything").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuildError {
    /// The runtime catalogue offers no tool at all (not read, or empty): `known_tools` would be empty.
    NoCatalogue,
    /// The frame says an ungranted hybrid route that is not a cloud route.
    BadFrame,
}

impl TurnEgress {
    /// The executor's egress for a turn (#844 PR-B, #887 R1): the classification comes from the runtime
    /// catalogue `boxes` ([`classify`]); where the frame's own lists disagree, the stricter answer wins (a name
    /// either side calls private is private; a name is public only when both call it public and it is not
    /// private). `external`: the cut's verdict on the row ([`provider_egress::external_strict`]; a cloud route's
    /// row is forced external by [`check_call`] anyway). An empty catalogue is [`BuildError::NoCatalogue`]: a
    /// turn is never run with an empty `known_tools`, which would refuse every tool on an ungranted route.
    pub fn build(
        frame: &Frame,
        external: bool,
        boxes: &[CatalogueBox<'_>],
    ) -> Result<TurnEgress, BuildError> {
        if frame.hybrid_ungranted && !frame.route_cloud {
            return Err(BuildError::BadFrame);
        }
        let c = classify(boxes);
        if c.known.is_empty() {
            return Err(BuildError::NoCatalogue);
        }
        let mut private_tools = c.private;
        private_tools.extend(frame.private_tools.iter().cloned());
        let public_tools = c
            .public
            .into_iter()
            .filter(|n| frame.public_tools.contains(n) && !private_tools.contains(n))
            .collect();
        Ok(TurnEgress {
            external,
            route: if frame.route_cloud {
                Route::Cloud {
                    hybrid_ungranted: frame.hybrid_ungranted,
                }
            } else {
                Route::None
            },
            private_stripped: frame.private_stripped,
            private_tools,
            public_tools,
            known_tools: c.known,
        })
    }

    /// A turn that answers off this box: an external provider or a cloud route (chat.cjs `offBoxTurn` for the
    /// turns this gate runs): no auto-title.
    pub fn off_box(&self) -> bool {
        self.external || self.cloud_route()
    }

    /// Built from a catalogue (`known_tools` not empty): the executor re-checks it before the first round.
    pub fn ready(&self) -> bool {
        !self.known_tools.is_empty()
    }
}

#[cfg(test)]
mod personal_tests {
    use super::*;

    /// L38 F8: the personal set is the Diary, storage, Drive and every Nextcloud box, and no public box.
    #[test]
    fn personal_boxes_are_exactly_the_owners_own_data() {
        for id in [
            "diary",
            "storage-files",
            "gdrive",
            "nextcloud-mail",
            "nextcloud-mail-send",
            "nextcloud-calendar",
            "nextcloud-calendar-admin",
            "nextcloud-files",
            "nextcloud-notes",
            "nextcloud-contacts",
            "nextcloud-tasks",
            "nextcloud-deck-workflow",
            "nextcloud-cookbook",
        ] {
            assert!(is_personal_box(id), "{id}");
        }
        for id in [
            "core",
            "web-search",
            "web-crawl",
            "offline-wikipedia",
            "project-docs",
        ] {
            assert!(!is_personal_box(id), "{id}");
        }
    }

    /// L38 F8 (T2 finding 4): an id nobody classified is personal, so a future box that reads personal data
    /// without the `nextcloud-` prefix is never offered in an everyday chat by default.
    #[test]
    fn an_unclassified_box_is_personal_by_default() {
        for id in ["brain-notes", "photos", "mail", "some-mcp-server", ""] {
            assert!(is_personal_box(id), "{id:?}");
            assert!(!is_classified_box(id), "{id:?}");
        }
        for id in ["core", "diary", "gdrive", "nextcloud-deck"] {
            assert!(is_classified_box(id), "{id}");
        }
    }

    /// Every cloud-safe box is public data, so none of them may be personal.
    #[test]
    fn no_cloud_safe_box_is_personal() {
        for id in CLOUD_SAFE_BOXES {
            assert!(!is_personal_box(id), "{id}");
        }
    }
}
