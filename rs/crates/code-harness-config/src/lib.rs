//! The harness's own configuration files, ported from noevia-core `server/code-harness-config.cjs`
//! (spec-agent-execution §3).
//!
//! A coding harness takes its permissions and its model endpoint from files it treats as
//! authoritative, so noevia writes those files before the agent exists: the gate (every edit,
//! command and fetch asks) and the one endpoint and model it may use. A harness whose permissions
//! cannot be pinned is refused.
//!
//! - [`config_for`]: the `opencode.json` object of the `opencode` harness.
//! - [`pin_files_for`]: every file a harness needs, relative to the task's working directory
//!   ([`Base::Cwd`]) or its private home ([`Base::Home`]), byte for byte what Node writes (key
//!   order, two-space pretty printing, number formatting, the embedded gate scripts), or the
//!   refusal (status 409 and Node's message) for codex, unknown harnesses, a missing model and an
//!   endpoint that is not `http(s)://`.
//! - [`write_harness_config`] / [`write_pinned`]: the symlink-safe write (no link in any directory
//!   component, no link or directory at the target, a fresh `O_CREAT|O_EXCL` file mode `0o600`,
//!   new directories mode `0o700`) and the hand-over to the harness user through an injectable
//!   [`Handover`] ([`Chown`] in production), all through directory descriptors: the root is
//!   opened without following a link, and the file is handed over before the directories made for it.
//! - [`cwd_pin_paths`]: the pinned paths that land in the working tree and must never be committed.
//! - [`PinOptions::denied`] (#4089): the Code categories a person set to Never, which each harness is
//!   given as its own denial where it has one (opencode `permission`, claude-code `deny`, qwen-code
//!   `tools.exclude`, the pi and deepseek gates). The deepseek gate answers `ask` for everything
//!   but plain reads, so Never on commands, edits and the network is refused on the ask path, and
//!   a Never on reading takes the reads off its no-ask list. An empty list writes exactly what Node
//!   writes. What no harness can deny is caught by the session's backstop after the call has run
//!   (see the coverage table in `docs/spec-agent-execution.md`).
//!
//! Proved against fixtures recorded from the Node module (`tools/gen-fixtures.cjs`, replayed by
//! `tests/fixtures.rs`). Inputs are Rust strings, so the lone UTF-16 surrogates a JS string can
//! hold are not representable; every other input behaves as in Node, including JS `trim()`
//! (which strips U+FEFF but not U+0085, unlike `str::trim`). Token limits are `f64`: Node also
//! accepts strings or `null` there (written as given into the JSON files, `0` in the YAML patch),
//! which this port cannot express; its only caller passes numbers or nothing.
//!
//! Regenerating: `node tools/gen-fixtures.cjs <noevia-core>/server` rewrites
//! `tests/fixtures/code-harness-config.v1.json` (deterministic; the sha256 of the Node source it
//! exercised is in the fixture's `source` field; the recorder runs without root, stubbing the
//! `fchown` hand-over and fixing the umask, as its header says). Synthetic inputs only.
//!
//! Named differences from Node (see the `write` module): `no-proc` (Node refuses a host without
//! `/proc/self/fd`; this port walks with `openat` and needs no `/proc`) and `typed-errors` (a
//! Node `fs` error is a [`PinError::Io`] with Node's syscall name, a path component Node cannot
//! spell is [`PinError::NotAComponent`]). The directory walk and the hand-over by descriptor
//! (the file first, then the directories made for it, innermost first) are Node's own since
//! noevia-core#367, and replayed from the fixture. The JSON files cannot fail to serialise in
//! practice; if one did, the result is a 500 refusal rather than an empty file.
//!
//! Two Node behaviours are kept on purpose and covered by the
//! fixture: a missing working directory is refused with the same "needs a private home directory"
//! message as a missing home, and a later file's refusal leaves the earlier files written (the
//! `claude-code` harness writes its working-tree file before it finds the home missing).
#![forbid(unsafe_code)]

mod gates;
mod registry;
#[cfg(unix)]
mod write;

pub use registry::{entry, Entry, API_KEY, CLI_LOGIN, LOCAL, REGISTRY};
pub use gates::{dsh_gate_for, pi_gate_for, DSH_GATE, PI_GATE};
use js_json::JValue;
#[cfg(unix)]
pub use write::{
    write_harness_config, write_pinned, Chown, Handover, Owner, PinError, Record, WriteRequest,
};

/// Every action class asks; there is no "never ask" (`PERMISSION`).
pub const PERMISSION: [(&str, &str); 3] = [("edit", "ask"), ("bash", "ask"), ("webfetch", "ask")];
/// The `claude-code` harness's `ask` rules (`EDIT_TOOLS`).
pub const EDIT_TOOLS: [&str; 6] = [
    "Edit",
    "Write",
    "NotebookEdit",
    "Bash",
    "WebFetch",
    "WebSearch",
];
/// The `pi` harness tools that are plain reads, still confined to the working directory by the gate.
pub const PI_READ_TOOLS: [&str; 4] = ["read", "grep", "find", "ls"];
/// The `deepseek` harness tools that do not ask: plain reads and its own to-do/goal bookkeeping.
pub const DSH_NO_ASK_TOOLS: [&str; 6] = [
    "read",
    "read_image",
    "glob",
    "grep",
    "todo_write",
    "get_goal",
];
/// Shipped `deepseek` harness profile entries the patch disables (telemetry, hosted services,
/// self-configuration, repository-supplied instructions and skills).
pub const DSH_DISABLED: [&str; 12] = [
    "session-telemetry-otel",
    "session-log-deepseek",
    "web-search-deepseek",
    "llm-deepseek",
    "deepseek-account",
    "plugin-manager",
    "config-editor",
    "settings",
    "agent-instructions",
    "skill-filesystem",
    "tool-skill",
    "skill",
];

/// The default context and output token limits (Node's parameter defaults).
pub const DEFAULT_CONTEXT_TOKENS: f64 = 32768.0;
pub const DEFAULT_OUTPUT_TOKENS: f64 = 4096.0;

/// How long pi waits for the first byte of an answer, and between two (`PI_IDLE_MS`; its own default is 5
/// minutes). A request may stand in the engine's queue, and the Code relay gives up after 30 minutes
/// (`code_engine_relay::REQUEST_TIMEOUT`): pi must wait longer than that (noevia#4659).
pub const PI_IDLE_MS: f64 = 31.0 * 60.0 * 1000.0;

/// The status Node attaches to every refusal here.
pub const CONFLICT: u16 = 409;

/// What a task asks to be pinned. `None` and `Some("")` behave alike for the strings (Node's
/// `String(v || '')` and `apiKey || 'none'`); `None` tokens take the defaults.
#[derive(Clone, Copy, Default, PartialEq)]
pub struct PinOptions<'a> {
    pub harness: Option<&'a str>,
    pub model: Option<&'a str>,
    pub engine: Option<&'a str>,
    pub api_key: Option<&'a str>,
    pub context_tokens: Option<f64>,
    pub output_tokens: Option<f64>,
    /// The Code categories (`read_workspace`, `edit_workspace`, `shell`, `network`,
    /// `read_outside_workspace`, `mcp_tools`, `os_actions`) the person set to Never: pinned as the
    /// harness's own denials where it has them. Empty: the files are Node's, byte for byte.
    pub denied: &'a [&'a str],
}

const REDACTED: &str = "<redacted>";

impl std::fmt::Debug for PinOptions<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PinOptions")
            .field("harness", &self.harness)
            .field("model", &self.model)
            .field("engine", &self.engine)
            .field("api_key", &self.api_key.map(|_| REDACTED))
            .field("context_tokens", &self.context_tokens)
            .field("output_tokens", &self.output_tokens)
            .field("denied", &self.denied)
            .finish()
    }
}

/// A refusal: Node's `Error` with a `status`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub status: u16,
    pub message: String,
}

impl Refusal {
    fn conflict(message: impl Into<String>) -> Self {
        Self {
            status: CONFLICT,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Refusal {}

/// Where a pinned file is placed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Base {
    /// The task's working directory.
    Cwd,
    /// The task's private HOME.
    Home,
}

impl Base {
    pub fn as_str(self) -> &'static str {
        match self {
            Base::Cwd => "cwd",
            Base::Home => "home",
        }
    }
}

/// One pinned file. Its `Debug` leaves out the content, which can carry the engine key.
#[derive(Clone, PartialEq, Eq)]
pub struct PinFile {
    pub base: Base,
    pub path: &'static str,
    pub content: String,
}

/// Every file a harness needs pinned, and what the job event records about it. The permission is
/// always [`PERMISSION`] ([`permission_json`]).
#[derive(Clone, PartialEq, Eq)]
pub struct Pinned {
    pub harness: &'static str,
    pub files: Vec<PinFile>,
    pub model: String,
    pub endpoint: String,
}

/// The `opencode` harness's config: the file name and its JSON object (its `Debug` leaves the
/// object, which carries the engine key, out).
#[derive(Clone, PartialEq)]
pub struct OpencodeConfig {
    pub name: &'static str,
    pub json: JValue,
}

impl std::fmt::Debug for PinFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PinFile")
            .field("base", &self.base)
            .field("path", &self.path)
            .field("content", &format_args!("<{} bytes>", self.content.len()))
            .finish()
    }
}

impl std::fmt::Debug for Pinned {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pinned")
            .field("harness", &self.harness)
            .field("files", &self.files)
            .field("model", &self.model)
            .field("endpoint", &self.endpoint)
            .finish()
    }
}

impl std::fmt::Debug for OpencodeConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpencodeConfig")
            .field("name", &self.name)
            .field("json", &REDACTED)
            .finish()
    }
}

/// [`PERMISSION`] as a fresh JSON object.
pub fn permission_json() -> JValue {
    JValue::obj(PERMISSION.iter().map(|(k, v)| (*k, JValue::from(*v))))
}

fn never(denied: &[&str], category: &str) -> bool {
    denied.contains(&category)
}

/// The `opencode` `permission` object with the categories the person set to Never denied
/// (`read`, `glob`, `grep`, `list`; `external_directory`; `edit`; `bash`; `webfetch`,
/// `websearch`, `codesearch`). With nothing denied this is [`permission_json`]. The keys are the
/// pinned OpenCode 1.18.31's own permission schema (`read`, `edit`, `glob`, `grep`, `list`, `bash`,
/// `task`, `external_directory`, `todowrite`, `question`, `webfetch`, `websearch`, `lsp`,
/// `doom_loop`, `skill`, and any other tool name as a key of its own); `codesearch` is not a tool
/// of 1.18.31, and is denied only so a later version's tool of that name is refused too.
pub fn permission_json_for(denied: &[&str]) -> JValue {
    let mut items: Vec<(&str, &str)> = PERMISSION.to_vec();
    let mut set = |key: &'static str| match items.iter_mut().find(|(k, _)| *k == key) {
        Some(entry) => entry.1 = "deny",
        None => items.push((key, "deny")),
    };
    if never(denied, "edit_workspace") {
        set("edit");
    }
    if never(denied, "shell") {
        set("bash");
    }
    if never(denied, "network") {
        for key in ["webfetch", "websearch", "codesearch"] {
            set(key);
        }
    }
    if never(denied, "read_workspace") {
        for key in ["read", "glob", "grep", "list"] {
            set(key);
        }
    }
    if never(denied, "read_outside_workspace") {
        set("external_directory");
    }
    JValue::obj(items.into_iter().map(|(k, v)| (k, JValue::from(v))))
}

/// Whether the harness's own config (or gate) refuses a call of this category when the person
/// set it to Never (#4089): what [`pin_files_for`] writes for `denied`. A call of such a pair that
/// ends `failed` with no refused request is the harness's own refusal; one of any other pair that
/// ran without asking and failed afterwards may already have had its effect.
///
/// The deepseek gate answers `ask` and noevia refuses on that path, so for it nothing is denied in
/// config; claude-code has no deny of its own for reading outside the workspace, qwen-code none
/// for that and for connected tools, opencode none for connected tools, pi none for the network
/// or connected tools (it has no such tools).
pub fn config_denies(harness: &str, category: &str) -> bool {
    match harness {
        "opencode" => matches!(
            category,
            "read_workspace" | "read_outside_workspace" | "edit_workspace" | "shell" | "network"
        ),
        "claude-code" => matches!(
            category,
            "read_workspace" | "edit_workspace" | "shell" | "network" | "mcp_tools"
        ),
        "qwen-code" => matches!(
            category,
            "read_workspace" | "edit_workspace" | "shell" | "network"
        ),
        "pi" => matches!(
            category,
            "read_workspace" | "read_outside_workspace" | "edit_workspace" | "shell"
        ),
        _ => false,
    }
}

/// The claude-code tool names a Never category is denied as.
fn claude_denials(denied: &[&str]) -> Vec<&'static str> {
    let mut out = Vec::new();
    if never(denied, "read_workspace") {
        out.extend(["Read", "Glob", "Grep"]);
    }
    if never(denied, "edit_workspace") {
        out.extend(["Edit", "Write", "NotebookEdit"]);
    }
    if never(denied, "shell") {
        out.push("Bash");
    }
    if never(denied, "network") {
        out.extend(["WebFetch", "WebSearch"]);
    }
    out
}

/// The qwen-code tool names (`tools.exclude`) a Never category is excluded as, checked against the
/// pinned Qwen Code 0.24.3 package: the names are `ToolNames` in `chunks/chunk-RSWOFJBY.js:12-50`
/// (`read_file`, `list_directory`, `glob`, `grep_search`, `edit`, `write_file`, `notebook_edit`,
/// `run_shell_command`, `monitor`, `web_fetch`, `web_search`). The old grep name `search_file_content` is
/// only a legacy alias (`ToolNamesMigration`, `chunk-RSWOFJBY.js:155`), `read_many_files` and
/// `google_web_search` are not tools of this version. `tools.exclude` is read as `permissions.deny`
/// rules (`migrateLegacyPermissions`, `chunks/chunk-EVNJAS37.js:1248`), which match a tool by its
/// canonical name and aliases (`chunks/chunk-LWQKWO5I.js:146962`).
fn qwen_exclusions(denied: &[&str]) -> Vec<&'static str> {
    let mut out = Vec::new();
    if never(denied, "read_workspace") {
        out.extend(["read_file", "list_directory", "glob", "grep_search"]);
    }
    if never(denied, "edit_workspace") {
        out.extend(["edit", "write_file", "notebook_edit"]);
    }
    if never(denied, "shell") {
        out.extend(["run_shell_command", "monitor"]);
    }
    if never(denied, "network") {
        out.extend(["web_fetch", "web_search"]);
    }
    out
}

/// JavaScript's `String.prototype.trim()`: WhiteSpace and LineTerminator code points.
pub fn js_trim(s: &str) -> &str {
    s.trim_matches(|c: char| {
        matches!(
            c,
            '\u{9}'
                | '\u{a}'
                | '\u{b}'
                | '\u{c}'
                | '\u{d}'
                | ' '
                | '\u{a0}'
                | '\u{1680}'
                | '\u{2000}'
                ..='\u{200a}'
                    | '\u{2028}'
                    | '\u{2029}'
                    | '\u{202f}'
                    | '\u{205f}'
                    | '\u{3000}'
                    | '\u{feff}'
        )
    })
}

/// `Number(x) | 0` (ECMAScript ToInt32).
pub fn to_int32(x: f64) -> i32 {
    if !x.is_finite() {
        return 0;
    }
    let two32 = 4_294_967_296.0_f64;
    let m = x.trunc().rem_euclid(two32);
    let signed = if m >= 2_147_483_648.0 { m - two32 } else { m };
    // In range by construction: an integer in [-2^31, 2^31).
    signed as i32
}

fn unpinnable(id: &str) -> Refusal {
    let shown = if id.is_empty() { "unnamed" } else { id };
    Refusal::conflict(format!(
        "noevia cannot pin the permissions of the {shown} harness, so it will not run it."
    ))
}

const NO_MODEL: &str = "A coding task needs a model; none is loaded or chosen.";
const NO_ENDPOINT: &str = "This server has no model endpoint for coding tasks.";
const CODEX: &str = "noevia cannot pin the permissions of the codex harness (its commands run without asking inside its own sandbox), so it will not run it.";

fn is_http(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

fn api_key_or_none(key: Option<&str>) -> &str {
    match key {
        Some(k) if !k.is_empty() => k,
        _ => "none",
    }
}

fn trimmed(v: Option<&str>) -> &str {
    js_trim(v.unwrap_or(""))
}

/// The `opencode` harness's `opencode.json` (`configFor`). Any harness id other than `opencode`
/// (after trimming) is refused; then a missing model; then an engine that is not `http(s)://`.
/// The engine is used as given (trimmed), not normalised to `/v1`.
pub fn config_for(o: &PinOptions<'_>) -> Result<OpencodeConfig, Refusal> {
    let id = trimmed(o.harness);
    if id != "opencode" {
        return Err(unpinnable(id));
    }
    let name = trimmed(o.model);
    let base_url = trimmed(o.engine);
    if name.is_empty() {
        return Err(Refusal::conflict(NO_MODEL));
    }
    if !is_http(base_url) {
        return Err(Refusal::conflict(NO_ENDPOINT));
    }
    let context = o.context_tokens.unwrap_or(DEFAULT_CONTEXT_TOKENS);
    let output = o.output_tokens.unwrap_or(DEFAULT_OUTPUT_TOKENS);
    let model_entry = JValue::obj([
        ("name", JValue::from(name)),
        ("tool_call", JValue::Bool(true)),
        (
            "limit",
            JValue::obj([
                ("context", JValue::Num(context)),
                ("output", JValue::Num(output)),
            ]),
        ),
    ]);
    let local = JValue::obj([
        ("npm", JValue::from("@ai-sdk/openai-compatible")),
        ("name", JValue::from("noevia engine")),
        (
            "options",
            JValue::obj([
                ("baseURL", JValue::from(base_url)),
                ("apiKey", JValue::from(api_key_or_none(o.api_key))),
            ]),
        ),
        ("models", JValue::obj([(name, model_entry)])),
    ]);
    let model = format!("local/{name}");
    let json = JValue::obj([
        ("$schema", JValue::from("https://opencode.ai/config.json")),
        ("autoupdate", JValue::Bool(false)),
        ("share", JValue::from("disabled")),
        ("provider", JValue::obj([("local", local)])),
        ("model", JValue::from(model.as_str())),
        ("small_model", JValue::from(model)),
        ("permission", permission_json_for(o.denied)),
    ]);
    Ok(OpencodeConfig {
        name: "opencode.json",
        json,
    })
}

/// The model name and the `/v1` endpoint (`endpointFor`): trailing slashes dropped, `/v1`
/// appended unless already there.
fn endpoint_for(o: &PinOptions<'_>) -> Result<(String, String), Refusal> {
    let name = trimmed(o.model);
    let base_url = trimmed(o.engine).trim_end_matches('/');
    if name.is_empty() {
        return Err(Refusal::conflict(NO_MODEL));
    }
    if !is_http(base_url) {
        return Err(Refusal::conflict(NO_ENDPOINT));
    }
    let endpoint = if base_url.ends_with("/v1") {
        base_url.to_owned()
    } else {
        format!("{base_url}/v1")
    };
    Ok((name.to_owned(), endpoint))
}

fn strings(items: &[&str]) -> JValue {
    JValue::Arr(items.iter().map(|s| JValue::from(*s)).collect())
}

/// The `claude-code` harness's security settings (`claudeSecuritySettings`): bypass and auto modes
/// off, every edit, command and fetch asks, MCP tools denied, sandboxed commands not
/// auto-approved, hooks and hosted connectors and syncs off.
pub fn claude_security_settings() -> JValue {
    claude_security_settings_for(&[])
}

/// [`claude_security_settings`] with the tools of the categories the person set to Never added to
/// `deny` (which wins over `ask`).
pub fn claude_security_settings_for(denied: &[&str]) -> JValue {
    let mut deny = vec!["mcp__*"];
    deny.extend(claude_denials(denied));
    JValue::obj([
        (
            "permissions",
            JValue::obj([
                ("defaultMode", JValue::from("default")),
                ("disableBypassPermissionsMode", JValue::from("disable")),
                ("disableAutoMode", JValue::from("disable")),
                ("blockReadsOutsideWorkingDirectories", JValue::Bool(true)),
                ("allow", JValue::Arr(Vec::new())),
                ("deny", strings(&deny)),
                ("ask", strings(&EDIT_TOOLS)),
            ]),
        ),
        (
            "sandbox",
            JValue::obj([("autoAllowBashIfSandboxed", JValue::Bool(false))]),
        ),
        ("disableAllHooks", JValue::Bool(true)),
        ("disableClaudeAiConnectors", JValue::Bool(true)),
        ("syncClaudeAiSkills", JValue::Bool(false)),
        ("syncClaudeAiPlugins", JValue::Bool(false)),
    ])
}

fn claude_settings(name: &str, base_url: &str, api_key: Option<&str>, denied: &[&str]) -> JValue {
    let mut items = match claude_security_settings_for(denied) {
        JValue::Obj(items) => items,
        _ => Vec::new(),
    };
    // The harness appends /v1/messages itself.
    let base = base_url.strip_suffix("/v1").unwrap_or(base_url);
    items.push((
        "env".to_owned(),
        JValue::obj([
            ("ANTHROPIC_BASE_URL", JValue::from(base)),
            ("ANTHROPIC_API_KEY", JValue::from(api_key_or_none(api_key))),
            ("ANTHROPIC_MODEL", JValue::from(name)),
            ("DISABLE_AUTOUPDATER", JValue::from("1")),
            ("DISABLE_UPDATES", JValue::from("1")),
            (
                "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC",
                JValue::from("1"),
            ),
            ("DISABLE_TELEMETRY", JValue::from("1")),
        ]),
    ));
    JValue::Obj(items)
}

/// `JSON.stringify(String(v))`, which YAML reads as a double-quoted scalar.
fn q(s: &str) -> String {
    let mut out = String::new();
    js_json::quote(s, &mut out);
    out
}

/// The `deepseek` harness profile patch, as YAML (`dshPatch`). Every string goes through JSON
/// quoting; the token limits through `Number(x) | 0`.
pub fn dsh_patch(
    name: &str,
    base_url: &str,
    api_key: Option<&str>,
    context_tokens: f64,
    output_tokens: f64,
) -> String {
    let mut lines: Vec<String> = [
        "# Written by noevia for this task. Replaces nothing but the entries it names.",
        "- id: llm-pi-ai",
        "  config:",
        "    providers:",
        "      noevia:",
        "        displayName: \"noevia engine\"",
        "        api: openai-completions",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    lines.push(format!("        baseURL: {}", q(base_url)));
    if let Some(key) = api_key.filter(|k| !k.is_empty()) {
        lines.push("        headers:".to_owned());
        lines.push(format!(
            "          Authorization: {}",
            q(&format!("Bearer {key}"))
        ));
    }
    lines.push("        models:".to_owned());
    lines.push(format!("          - id: {}", q(name)));
    lines.push(format!("            name: {}", q(name)));
    lines.push(format!(
        "            contextWindow: {}",
        to_int32(context_tokens)
    ));
    lines.push(format!(
        "            maxTokens: {}",
        to_int32(output_tokens)
    ));
    lines.push("            reasoningEfforts: false".to_owned());
    for entry in ["agent-default-model", "acp"] {
        lines.push(format!("- id: {entry}"));
        lines.push("  config:".to_owned());
        lines.push("    provider: noevia".to_owned());
        lines.push(format!("    model: {}", q(name)));
    }
    for line in [
        "- id: approval",
        "  config:",
        "    policy: ask",
        "- id: sandbox-policy",
        "  config:",
        "    mode: workspace-write",
        "    workspaceRoot: !!js process.cwd()",
    ] {
        lines.push(line.to_owned());
    }
    for id in DSH_DISABLED {
        lines.push(format!("- id: {id}"));
        lines.push("  disabled: true".to_owned());
    }
    for line in [
        "- insert:",
        "    - id: noevia-gate",
        "      name: ./noevia-gate.mjs",
    ] {
        lines.push(line.to_owned());
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// `JSON.stringify(value, null, 2) + '\n'`. Every value here is an object, so this does not fail;
/// if it ever did, the task is refused rather than given an empty file.
fn json_file(v: &JValue) -> Result<String, Refusal> {
    let mut out = js_json::stringify_pretty(v).ok_or_else(|| Refusal {
        status: 500,
        message: "The harness configuration could not be written as JSON.".to_owned(),
    })?;
    out.push('\n');
    Ok(out)
}

/// Every file a harness needs pinned (`pinFilesFor`). Harness ids are trimmed and exact
/// (`opencode`, `claude-code`, `qwen-code`, `pi`, `deepseek`); `codex` and every other id are
/// refused before the model and endpoint are looked at.
pub fn pin_files_for(o: &PinOptions<'_>) -> Result<Pinned, Refusal> {
    let id = trimmed(o.harness);
    let context = o.context_tokens.unwrap_or(DEFAULT_CONTEXT_TOKENS);
    let output = o.output_tokens.unwrap_or(DEFAULT_OUTPUT_TOKENS);
    let file = |base, path, content| PinFile {
        base,
        path,
        content,
    };
    match id {
        "opencode" => {
            let config = config_for(o)?;
            let model = config
                .json
                .get("model")
                .as_str()
                .unwrap_or_default()
                .to_owned();
            let endpoint = config
                .json
                .get("provider")
                .get("local")
                .get("options")
                .get("baseURL")
                .as_str()
                .unwrap_or_default()
                .to_owned();
            Ok(Pinned {
                harness: "opencode",
                files: vec![file(Base::Cwd, config.name, json_file(&config.json)?)],
                model,
                endpoint,
            })
        }
        "claude-code" => {
            let (name, endpoint) = endpoint_for(o)?;
            let settings = json_file(&claude_settings(&name, &endpoint, o.api_key, o.denied))?;
            Ok(Pinned {
                harness: "claude-code",
                files: vec![
                    file(Base::Cwd, ".claude/settings.local.json", settings.clone()),
                    file(Base::Home, ".claude/settings.json", settings),
                ],
                model: name,
                endpoint,
            })
        }
        "codex" => Err(Refusal::conflict(CODEX)),
        "qwen-code" => {
            let (name, endpoint) = endpoint_for(o)?;
            let settings = json_file(&JValue::obj([
                ("tools", {
                    let mut tools = vec![("approvalMode", JValue::from("default"))];
                    let exclude = qwen_exclusions(o.denied);
                    if !exclude.is_empty() {
                        tools.push(("exclude", strings(&exclude)));
                    }
                    JValue::obj(tools)
                }),
                (
                    "security",
                    JValue::obj([(
                        "auth",
                        JValue::obj([("selectedType", JValue::from("openai"))]),
                    )]),
                ),
                (
                    "model",
                    JValue::obj([
                        ("name", JValue::from(name.as_str())),
                        (
                            "generationConfig",
                            JValue::obj([("contextWindowSize", JValue::Num(context))]),
                        ),
                    ]),
                ),
                (
                    "modelProviders",
                    JValue::obj([(
                        "openai",
                        JValue::Arr(vec![JValue::obj([
                            ("id", JValue::from(name.as_str())),
                            ("name", JValue::from(name.as_str())),
                            ("baseUrl", JValue::from(endpoint.as_str())),
                            ("envKey", JValue::from("NOEVIA_ENGINE_KEY")),
                        ])]),
                    )]),
                ),
                (
                    "env",
                    JValue::obj([(
                        "NOEVIA_ENGINE_KEY",
                        JValue::from(api_key_or_none(o.api_key)),
                    )]),
                ),
                (
                    "general",
                    JValue::obj([("enableAutoUpdate", JValue::Bool(false))]),
                ),
                (
                    "privacy",
                    JValue::obj([("usageStatisticsEnabled", JValue::Bool(false))]),
                ),
            ]))?;
            Ok(Pinned {
                harness: "qwen-code",
                files: vec![
                    file(Base::Cwd, ".qwen/settings.json", settings.clone()),
                    file(Base::Home, ".qwen/settings.json", settings),
                ],
                model: name,
                endpoint,
            })
        }
        "pi" => {
            let (name, endpoint) = endpoint_for(o)?;
            let models = JValue::obj([(
                "providers",
                JValue::obj([(
                    "noevia",
                    JValue::obj([
                        ("baseUrl", JValue::from(endpoint.as_str())),
                        ("api", JValue::from("openai-completions")),
                        ("apiKey", JValue::from(api_key_or_none(o.api_key))),
                        (
                            "models",
                            JValue::Arr(vec![JValue::obj([
                                ("id", JValue::from(name.as_str())),
                                ("name", JValue::from(name.as_str())),
                                ("contextWindow", JValue::Num(context)),
                                ("maxTokens", JValue::Num(output)),
                                ("reasoning", JValue::Bool(false)),
                                ("input", strings(&["text"])),
                            ])]),
                        ),
                    ]),
                )]),
            )]);
            let settings = JValue::obj([
                ("defaultProvider", JValue::from("noevia")),
                ("defaultModel", JValue::from(name.as_str())),
                ("defaultProjectTrust", JValue::from("never")),
                ("enableInstallTelemetry", JValue::Bool(false)),
                ("httpIdleTimeoutMs", JValue::Num(PI_IDLE_MS)),
            ]);
            Ok(Pinned {
                harness: "pi",
                files: vec![
                    file(Base::Home, ".pi/agent/models.json", json_file(&models)?),
                    file(Base::Home, ".pi/agent/settings.json", json_file(&settings)?),
                    file(
                        Base::Home,
                        ".pi/agent/extensions/noevia-gate.js",
                        pi_gate_for(o.denied),
                    ),
                ],
                model: name,
                endpoint,
            })
        }
        "deepseek" => {
            let (name, endpoint) = endpoint_for(o)?;
            let patch = dsh_patch(&name, &endpoint, o.api_key, context, output);
            Ok(Pinned {
                harness: "deepseek",
                files: vec![
                    file(Base::Home, ".dsh/profiles/acp/cordis.patch.yml", patch),
                    file(
                        Base::Home,
                        ".dsh/profiles/acp/noevia-gate.mjs",
                        dsh_gate_for(o.denied),
                    ),
                ],
                model: name,
                endpoint,
            })
        }
        other => Err(unpinnable(other)),
    }
}

/// The pinned files a harness writes into the working tree, which must never be committed
/// (`cwdPinPaths`); empty for a harness that is refused.
pub fn cwd_pin_paths(harness: Option<&str>) -> Vec<&'static str> {
    let probe = PinOptions {
        harness,
        model: Some("m"),
        engine: Some("http://engine.invalid/v1"),
        ..PinOptions::default()
    };
    match pin_files_for(&probe) {
        Ok(p) => p
            .files
            .iter()
            .filter(|f| f.base == Base::Cwd)
            .map(|f| f.path)
            .collect(),
        Err(_) => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used)]
    use super::*;

    #[test]
    fn gates_embed_the_tool_lists() {
        let pi = js_json::stringify(&strings(&PI_READ_TOOLS)).unwrap_or_default();
        assert!(PI_GATE.contains(&format!("const READ = new Set({pi});\n")));
        let dsh = js_json::stringify(&strings(&DSH_NO_ASK_TOOLS)).unwrap_or_default();
        assert!(DSH_GATE.contains(&format!("const NO_ASK = new Set({dsh});\n")));
    }

    #[allow(clippy::panic)]
    fn pinned_with(harness: &str, denied: &[&str]) -> Pinned {
        pin_files_for(&PinOptions {
            harness: Some(harness),
            model: Some("m"),
            engine: Some("http://engine.invalid/v1"),
            denied,
            ..PinOptions::default()
        })
        .unwrap_or_else(|e| panic!("{harness}: {e}"))
    }

    #[allow(clippy::panic)]
    fn file_text<'a>(p: &'a Pinned, path: &str) -> &'a str {
        p.files
            .iter()
            .find(|f| f.path == path)
            .map(|f| f.content.as_str())
            .unwrap_or_else(|| panic!("no {path}"))
    }

    #[test]
    fn nothing_denied_writes_exactly_what_it_always_did() {
        for harness in ["opencode", "claude-code", "qwen-code", "pi", "deepseek"] {
            assert_eq!(pinned_with(harness, &[]), pinned_with(harness, &[]));
        }
        let pi = pinned_with("pi", &[]);
        assert_eq!(
            file_text(&pi, ".pi/agent/extensions/noevia-gate.js"),
            PI_GATE
        );
        let opencode = pinned_with("opencode", &[]);
        assert!(file_text(&opencode, "opencode.json").contains("\"permission\": {\n    \"edit\": \"ask\",\n    \"bash\": \"ask\",\n    \"webfetch\": \"ask\"\n  }"));
    }

    #[test]
    fn opencode_is_given_each_never_as_a_deny() {
        let all = [
            "read_workspace",
            "edit_workspace",
            "shell",
            "network",
            "read_outside_workspace",
        ];
        let p = pinned_with("opencode", &all);
        let text = file_text(&p, "opencode.json");
        for line in [
            "\"edit\": \"deny\"",
            "\"bash\": \"deny\"",
            "\"webfetch\": \"deny\"",
            "\"websearch\": \"deny\"",
            "\"read\": \"deny\"",
            "\"glob\": \"deny\"",
            "\"grep\": \"deny\"",
            "\"list\": \"deny\"",
            "\"external_directory\": \"deny\"",
        ] {
            assert!(text.contains(line), "{line}");
        }
        assert!(
            !text.contains("\"ask\""),
            "nothing is left at ask once every category is Never"
        );
        // One category denies only its own tools.
        let one = pinned_with("opencode", &["shell"]);
        let text = file_text(&one, "opencode.json");
        assert!(
            text.contains("\"bash\": \"deny\"")
                && text.contains("\"edit\": \"ask\"")
                && !text.contains("\"read\"")
        );
    }

    #[test]
    fn claude_code_is_given_each_never_as_a_deny_rule() {
        let p = pinned_with(
            "claude-code",
            &["read_workspace", "edit_workspace", "shell", "network"],
        );
        for path in [".claude/settings.local.json", ".claude/settings.json"] {
            let text = file_text(&p, path);
            for tool in [
                "mcp__*",
                "Read",
                "Glob",
                "Grep",
                "Edit",
                "Write",
                "NotebookEdit",
                "Bash",
                "WebFetch",
                "WebSearch",
            ] {
                let deny = text
                    .split("\"deny\"")
                    .nth(1)
                    .and_then(|s| s.split(']').next())
                    .unwrap_or_default();
                assert!(
                    deny.contains(&format!("\"{tool}\"")),
                    "{path}: {tool} in deny"
                );
            }
        }
        let one = pinned_with("claude-code", &[]);
        let deny = file_text(&one, ".claude/settings.json")
            .split("\"deny\"")
            .nth(1)
            .and_then(|s| s.split(']').next())
            .unwrap_or_default()
            .to_owned();
        assert!(
            deny.contains("mcp__*") && !deny.contains("Bash"),
            "no category denied: only the MCP rule"
        );
    }

    #[test]
    fn qwen_code_is_given_each_never_as_an_exclusion() {
        let p = pinned_with(
            "qwen-code",
            &["shell", "read_workspace", "network", "edit_workspace"],
        );
        for path in [".qwen/settings.json"] {
            let text = file_text(&p, path);
            for tool in [
                "run_shell_command",
                "read_file",
                "glob",
                "grep_search",
                "list_directory",
                "edit",
                "write_file",
                "notebook_edit",
                "monitor",
                "web_fetch",
                "web_search",
            ] {
                assert!(text.contains(&format!("\"{tool}\"")), "{tool}");
            }
            // The names Qwen Code 0.24.3 does not have are not written.
            for gone in [
                "search_file_content",
                "read_many_files",
                "google_web_search",
            ] {
                assert!(!text.contains(gone), "{gone}");
            }
        }
        assert!(
            !file_text(&pinned_with("qwen-code", &[]), ".qwen/settings.json").contains("exclude")
        );
    }

    #[test]
    fn the_pi_gate_blocks_each_never_before_anything_can_ask() {
        let p = pinned_with("pi", &["shell", "read_workspace", "read_outside_workspace"]);
        let gate = file_text(&p, ".pi/agent/extensions/noevia-gate.js");
        assert!(
            gate.contains("const DENY = new Set([\"read\",\"grep\",\"find\",\"ls\",\"bash\"]);")
        );
        assert!(gate.contains("const DENY_OUTSIDE = true;"));
        assert!(gate.contains("if (DENY.has(event.toolName)) return { block: true"));
        assert!(
            gate.find("if (DENY.has").unwrap_or(usize::MAX)
                < gate.find("ctx.ui.confirm").unwrap_or(0),
            "refused before it asks"
        );
        // The rest of the gate is untouched.
        assert!(
            gate.contains("export default function (pi)") && gate.contains("noevia refusal reason")
        );
        assert_eq!(
            pi_gate_for(&["network", "os_actions", "mcp_tools"]),
            PI_GATE,
            "categories pi has no tool for leave the gate alone"
        );
    }

    #[test]
    fn config_denies_names_the_pairs_the_pinned_files_deny() {
        assert!(config_denies("opencode", "shell"));
        assert!(config_denies("claude-code", "mcp_tools"));
        assert!(!config_denies("opencode", "mcp_tools"));
        assert!(!config_denies("qwen-code", "read_outside_workspace"));
        assert!(!config_denies("deepseek", "shell"));
        assert!(!config_denies("unknown", "shell"));
        // Every pair it says is denied really changes a pinned file.
        for harness in ["opencode", "claude-code", "qwen-code", "pi"] {
            for category in [
                "read_workspace",
                "edit_workspace",
                "shell",
                "network",
                "read_outside_workspace",
                "mcp_tools",
            ] {
                let changed = pinned_with(harness, &[category]) != pinned_with(harness, &[]);
                // claude-code's `mcp__*` is denied with nothing set to Never.
                let always = harness == "claude-code" && category == "mcp_tools";
                assert_eq!(
                    config_denies(harness, category),
                    changed || always,
                    "{harness} {category}"
                );
            }
        }
    }

    #[test]
    fn deepseek_gate_asks_for_a_read_outside_the_workspace() {
        // #4220: a plain read is only plain inside the working directory.
        assert!(DSH_GATE.contains(
            "if (NO_ASK.has(exec.name) && (!READ.has(exec.name) || readConfined(exec))) return next();"
        ));
        assert!(DSH_GATE.contains("const READ = new Set([\"read\",\"read_image\",\"glob\",\"grep\"]);"));
        // Every variant keeps the confinement, so a read the person left on Ask still asks outside.
        for denied in [["read_workspace"], ["read_outside_workspace"]] {
            assert!(dsh_gate_for(&denied).contains("readConfined(exec)"));
        }
    }

    /// Runs a gate with Node against a real directory tree (a link that leads out of the workspace
    /// included) and a driver that asks it about calls. There is no skipping: without `node` the test
    /// fails, so a green run always means the gate was run.
    fn run_gate_in_node(name: &str, gate: &str, driver: &str) {
        let node = ["node", "/usr/bin/node", "/usr/local/bin/node"]
            .into_iter()
            .find(|n| {
                std::process::Command::new(n)
                    .arg("--version")
                    .output()
                    .is_ok_and(|o| o.status.success())
            })
            .unwrap_or_else(|| panic!("the {name} gate test needs `node` on the PATH and found none"));
        let dir = std::env::temp_dir().join(format!(
            "noevia-{name}-gate-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("gate.mjs"), gate).unwrap();
        std::fs::write(dir.join("driver.mjs"), driver).unwrap();
        let out = std::process::Command::new(node)
            .arg("driver.mjs")
            .arg(&dir)
            .current_dir(&dir)
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let said = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(
            out.status.success() && said.trim() == "ok",
            "{said}{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// The DeepSeek gate, run: every read that can leave the workspace asks, a plain read inside does
    /// not (#4220).
    #[test]
    fn the_deepseek_gate_run_in_node_asks_for_every_read_that_can_leave_the_workspace() {
        run_gate_in_node("deepseek", DSH_GATE, DSH_GATE_DRIVER);
    }

    /// The pi gate, run: every read that pi would open outside the workspace asks, spelled any way pi
    /// accepts (a leading `@`, a `file://` URL, `~`, a link), and one inside does not (#4226).
    #[test]
    fn the_pi_gate_run_in_node_asks_for_every_read_that_can_leave_the_workspace() {
        run_gate_in_node("pi", PI_GATE, PI_GATE_DRIVER);
    }

    const DSH_GATE_DRIVER: &str = r##"
import fs from 'node:fs';
import path from 'node:path';
import * as g from './gate.mjs';
const root = fs.realpathSync(process.argv[2]);
const ws = path.join(root, 'ws');
fs.mkdirSync(path.join(ws, 'src'), { recursive: true });
fs.mkdirSync(path.join(root, 'outside', 'inner'), { recursive: true });
fs.writeFileSync(path.join(root, 'outside', 'secret.txt'), 'x');
fs.writeFileSync(path.join(ws, 'a.txt'), 'x');
fs.symlinkSync(path.join(root, 'outside', 'inner'), path.join(ws, 'out'));
let handler;
g.apply({ on: (_, fn) => { handler = fn; } });
const run = async (name, args) => handler({ name, arguments: args, agent: { session: { header: { cwd: ws } } } }, async () => 'pass');
const cases = [
  ['read', { file_path: 'a.txt' }, 'pass'],
  ['read', { file_path: path.join(ws, 'src', 'x') }, 'pass'],
  ['read', { file_path: '/etc/hosts' }, 'ask'],
  ['read', { file_path: '../outside/secret.txt' }, 'ask'],
  ['read', { file_path: '~/x' }, 'ask'],
  ['read', { file_path: 'out/x' }, 'ask'],
  // The link is followed first, then `..` goes up from where it leads: text-folding would have called this inside.
  ['read', { file_path: 'out/../secret.txt' }, 'ask'],
  ['read_image', { file_path: 'out/../secret.txt' }, 'ask'],
  ['grep', { pattern: 'x', path: 'out/..' }, 'ask'],
  ['glob', { pattern: '*', path: 'out/..' }, 'ask'],
  ['glob', { pattern: 'out/../*' }, 'ask'],
  ['glob', { pattern: '{/etc,src}/*' }, 'ask'],
  ['grep', { pattern: 'x', include: '../*' }, 'ask'],
  ['grep', { pattern: '/etc/passwd' }, 'pass'],
  ['grep', { pattern: 'x', path: 'src' }, 'pass'],
  ['glob', { pattern: '**/*.js' }, 'pass'],
  ['read', { file_path: 5 }, 'ask'],
  ['write', { file_path: 'a.txt', content: 'x' }, 'ask'],
  ['mystery', {}, 'ask'],
  ['todo_write', {}, 'pass'],
  // DeepSeek's file backend does not read `@` or `file:` as anything: they are file names under the workspace.
  ['read', { file_path: '@/etc/passwd' }, 'pass'],
  ['read', { file_path: 'file:///etc/passwd' }, 'pass'],
];
let bad = 0;
for (const [name, args, want] of cases) {
  const r = await run(name, args);
  const got = r === 'pass' ? 'pass' : r.kind;
  if (got !== want) { bad += 1; console.log('BAD', name, JSON.stringify(args), 'got', got, 'wanted', want); }
}
console.log(bad ? 'FAILED' : 'ok');
"##;

    /// pi's own spelling of a path (`utils/paths.js` in pi 0.87.0: a leading `@` is dropped, `~` is the home
    /// directory, a `file://` URL is the file it names, unusual spaces are spaces) is what the gate must
    /// judge. `..` is folded as text by pi, so the gate folds it as text too.
    const PI_GATE_DRIVER: &str = r##"
import fs from 'node:fs';
import path from 'node:path';
const root = fs.realpathSync(process.argv[2]);
const ws = path.join(root, 'ws');
fs.mkdirSync(path.join(ws, 'src'), { recursive: true });
fs.mkdirSync(path.join(root, 'outside', 'inner'), { recursive: true });
fs.writeFileSync(path.join(root, 'outside', 'secret.txt'), 'x');
fs.writeFileSync(path.join(ws, 'a.txt'), 'x');
fs.symlinkSync(path.join(root, 'outside', 'inner'), path.join(ws, 'out'));
// Links planted under the other names pi's read tool tries when a file is missing (path-utils.js resolveReadPath).
for (const name of ['a\u2019b', 'shot\u202fPM.d', 'e\u0301', 'e\u0301\u2019']) {
  fs.symlinkSync(path.join(root, 'outside', 'inner'), path.join(ws, name));
}
process.chdir(ws);
const g = await import('./gate.mjs');
let handler;
g.default({ on: (_, fn) => { handler = fn; } });
const run = async (toolName, input) => {
  let asked = false;
  const ctx = { hasUI: true, ui: { confirm: async () => { asked = true; return false; }, input: async () => '' } };
  const r = await handler({ toolName, toolCallId: 'c', input }, ctx);
  return asked ? 'ask' : (r === undefined ? 'pass' : 'block');
};
const out = path.join(root, 'outside', 'secret.txt');
const cases = [
  ['read', { path: 'a.txt' }, 'pass'],
  ['read', { path: 'src/x' }, 'pass'],
  ['read', { path: path.join(ws, 'a.txt') }, 'pass'],
  ['read', { path: '/etc/hosts' }, 'ask'],
  ['read', { path: '../outside/secret.txt' }, 'ask'],
  ['read', { path: '~/x' }, 'ask'],
  ['read', { path: '~' }, 'ask'],
  ['read', { path: 'out/x' }, 'ask'],
  // pi folds a `..` as text before it opens anything, so this is the workspace's own file; the gate agrees.
  ['read', { path: 'out/../a.txt' }, 'pass'],
  // A leading @ is dropped by pi.
  ['read', { path: '@/etc/passwd' }, 'ask'],
  ['read', { path: '@' + out }, 'ask'],
  ['read', { path: '@../outside/secret.txt' }, 'ask'],
  ['read', { path: '@~/x' }, 'ask'],
  ['read', { path: '@out/x' }, 'ask'],
  ['read', { path: '@a.txt' }, 'pass'],
  ['read', { path: '@src/x' }, 'pass'],
  // Only one @ is dropped: the rest is a file name under the workspace.
  ['read', { path: '@@/etc/passwd' }, 'pass'],
  // A file:// URL is the file it names, percent-decoded.
  ['read', { path: 'file:///etc/passwd' }, 'ask'],
  ['read', { path: 'file://localhost/etc/passwd' }, 'ask'],
  ['read', { path: 'file:///%65tc/passwd' }, 'ask'],
  ['read', { path: '@file:///etc/passwd' }, 'ask'],
  ['read', { path: 'file://' + out }, 'ask'],
  ['read', { path: 'file://' + ws + '/%2e%2e/outside/secret.txt' }, 'ask'],
  ['read', { path: 'file://' + ws + '/out/x' }, 'ask'],
  ['read', { path: 'file://' + path.join(ws, 'a.txt') }, 'pass'],
  ['read', { path: 'file://' + ws + '/src/%61.txt' }, 'pass'],
  // A URL that cannot be turned into a path (encoded slash, a host) is not told, so it asks.
  ['read', { path: 'file:///%2Fetc%2Fpasswd' }, 'ask'],
  ['read', { path: 'file://example.com/etc/passwd' }, 'ask'],
  ['read', { path: 'file://' }, 'ask'],
  // pi's test for a URL is case-sensitive: this is a file name.
  ['read', { path: 'FILE:///etc/passwd' }, 'pass'],
  // Unusual spaces are spaces to pi, and a file name after that.
  ['read', { path: '\u00a0/etc/passwd' }, 'pass'],
  ['read', { path: '\u3000@/etc/passwd' }, 'pass'],
  // pi opens the first of these that exists: the plain name, then ' AM.'/' PM.' with a narrow no-break space,
  // NFD, the curly apostrophe, NFD with the curly apostrophe. A link under any of them leads out.
  ['read', { path: "a'b/secret.txt" }, 'ask'],
  ['read', { path: 'file://' + ws + "/a'b/secret.txt" }, 'ask'],
  ['read', { path: '@' + ws + "/a'b/secret.txt" }, 'ask'],
  ['read', { path: 'shot PM.d/secret.txt' }, 'ask'],
  ['read', { path: '\u00e9/secret.txt' }, 'ask'],
  ['read', { path: "\u00e9'/secret.txt" }, 'ask'],
  ['read', { path: "e\u0301'/secret.txt" }, 'ask'],
  ['read', { path: "a'c/x" }, 'pass'],
  ['read', { path: 'shot PM.dd/x' }, 'pass'],
  ['read', { path: "src/it's.txt" }, 'pass'],
  ['grep', { pattern: 'x', path: '@/etc' }, 'ask'],
  ['find', { pattern: '*', path: 'file:///etc' }, 'ask'],
  ['ls', { path: '@' + root }, 'ask'],
  ['ls', { path: '@src' }, 'pass'],
  ['grep', { pattern: 'x', path: 'src' }, 'pass'],
  ['find', { pattern: '/etc/*' }, 'ask'],
  ['find', { pattern: '../*' }, 'ask'],
  ['read', { path: 5 }, 'ask'],
  ['write', { path: 'a.txt', content: 'x' }, 'ask'],
  ['bash', { command: 'ls' }, 'ask'],
  ['mystery', {}, 'ask'],
];
let bad = 0;
for (const [name, args, want] of cases) {
  const got = await run(name, args);
  if (got !== want) { bad += 1; console.log('BAD', name, JSON.stringify(args), 'got', got, 'wanted', want); }
}
console.log(bad ? 'FAILED' : 'ok');
"##;

    #[test]
    fn deepseek_gate_is_left_alone_unless_a_read_is_never() {
        // Commands, edits and the network already ask in its gate.
        assert_eq!(
            pinned_with("deepseek", &["shell", "edit_workspace", "network"]),
            pinned_with("deepseek", &[])
        );
        assert_eq!(dsh_gate_for(&[]), DSH_GATE);
        for denied in [["read_workspace"], ["read_outside_workspace"]] {
            let gate = dsh_gate_for(&denied);
            assert!(
                gate.contains("const NO_ASK = new Set([\"todo_write\",\"get_goal\"]);"),
                "{gate}"
            );
            // The read tools stay named in the gate (its confinement list) but no longer skip asking.
            assert!(!gate.contains("const NO_ASK = new Set([\"read\""), "{gate}");
            assert_ne!(
                pinned_with("deepseek", &denied),
                pinned_with("deepseek", &[])
            );
        }
    }

    #[test]
    fn to_int32_wraps_like_js() {
        assert_eq!(to_int32(2_147_483_653.0), -2_147_483_643);
        assert_eq!(to_int32(4_294_967_297.0), 1);
        assert_eq!(to_int32(-1.5), -1);
        assert_eq!(to_int32(f64::NAN), 0);
        assert_eq!(to_int32(1e21), -559_939_584);
    }

    #[test]
    fn js_trim_is_not_str_trim() {
        assert_eq!(js_trim("\u{feff} a \u{3000}"), "a");
        assert_eq!(js_trim("\u{85}a"), "\u{85}a");
    }
}
