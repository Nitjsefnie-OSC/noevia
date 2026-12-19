//! noevia-rs#994 / #4031: the runtime identity and bound-tool capability block of the system
//! prompt, built from data at request time and kept in sync with the FINAL per-request tool list.
//!
//! Single Rust source of truth shared between `chat-prepare` (initial turn preparation) and
//! `chat-turn` (per-round final request sync after template rejection, prefetch drops, and
//! `more_tools` widening). Node twin: `core/server/runtime-identity.cjs`.

use std::sync::OnceLock;

use js_json::JValue;
use regex::Regex;

/// The assistant name.
pub const ASSISTANT: &str = "Novie";

/// Anchor line immediately preceding the per-request tool capability block.
pub const IDENTITY_ANCHOR: &str =
    "When the owner states a fact about their own setup, believe it.\n";

/// Where the model answering this turn runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServedBy<'a> {
    /// The local engine (optionally named in Settings -> Inference machines).
    Local { machine: Option<&'a str> },
    /// A configured provider row (optionally labelled).
    Provider { label: Option<&'a str> },
}

/// Metadata extracted from a single bound tool schema for capability grounding (#4031).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundTool {
    pub name: String,
    pub category: Option<String>,
    pub description: Option<String>,
}

impl BoundTool {
    pub fn named(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            category: None,
            description: None,
        }
    }
}

/// What the block is built from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Runtime<'a> {
    /// The served model identifier, if known.
    pub model: Option<&'a str>,
    /// Where that model runs.
    pub served_by: ServedBy<'a>,
    /// The turn offers the model at least one tool.
    pub tools_offered: bool,
    /// Structured metadata for the tools bound for this turn (derived from the offered tool list, #4031).
    pub bound_tools: &'a [BoundTool],
}

/// The behaviour line for a turn that offers tools (#994 F2, #4031).
pub const TOOLS_LINE: &str = "You have only the tools explicitly provided in this turn. When an answer depends on current events, facts you are unsure about, or anything a provided tool can look up, use the tools first, without asking for permission. Do not argue about facts you can check: check them, then answer. If a check proves you wrong, say so once and move on. When you need multiple independent read or search calls, emit them together in one turn so they can run in parallel. Unless a tool provided in this turn does it, do not claim you can run code, execute shell commands, or access files on the owner's computer. Never claim a tool that is not provided, and never invent tool calls or results.";

/// The capability boundary for a turn that offers no tools (#4031).
pub const NO_TOOLS_LINE: &str = "No tools are available in this turn, so you cannot open anything beyond what is shown in this conversation. Do not claim you can run code, execute shell commands, access other files on the owner's computer, or search the web, and never invent tool results.";

/// Explicit capability boundary appended when tools are bound for this turn, none of which could
/// plausibly execute code or shell commands (#4031).
pub const NO_CODE_EXEC_LINE: &str = "No code-execution or shell tool is bound for this turn: you can write code, but you cannot execute code, run tests, or run shell commands.";

/// Code policy / ACP categories whose tools can execute code, run shell/OS commands, or edit workspace code.
const EXEC_CATEGORIES: &[&str] = &[
    "shell",
    "os_actions",
    "edit",
    "edit_workspace",
    "execute",
    "execute_command",
    "code_execution",
    "code_exec",
    "terminal",
    "run_command",
];

/// Declared non-execution categories whose tools do not execute code or shell commands.
const NON_EXEC_CATEGORIES: &[&str] = &[
    "read",
    "read_workspace",
    "read_repository",
    "search",
    "fetch",
    "think",
    "network",
    "web",
    "storage",
    "calendar",
    "contacts",
    "notes",
    "memory",
    "time",
    "diary",
    "none",
    "switch_mode",
];

/// Name tokens that indicate an uncategorized tool (e.g. admin MCP) could plausibly execute code,
/// shell commands, scripts, or a REPL. Fails toward honesty rather than relying on a fixed name list.
const PLAUSIBLE_EXEC_TOKENS: &[&str] = &[
    "exec",
    "execute",
    "execution",
    "executor",
    "runner",
    "shell",
    "bash",
    "zsh",
    "sh",
    "cmd",
    "command",
    "commands",
    "terminal",
    "tty",
    "pty",
    "repl",
    "interpreter",
    "python",
    "python3",
    "py",
    "node",
    "nodejs",
    "deno",
    "bun",
    "ruby",
    "perl",
    "powershell",
    "pwsh",
    "eval",
    "script",
    "scripts",
    "subprocess",
    "sandbox",
    "jupyter",
    "notebook",
    "compile",
    "compiler",
];

/// Verbs that indicate execution only when paired with an execution target token (so benign tools
/// like `run_report` or `run_summary` do not over-match, while `VMRun` / `run_code` do).
const EXEC_ACTION_VERBS: &[&str] = &["run", "spawn", "launch"];
const EXEC_ACTION_TARGETS: &[&str] = &[
    "code",
    "vm",
    "container",
    "docker",
    "test",
    "tests",
    "process",
    "program",
    "binary",
    "cli",
    "js",
    "javascript",
    "ts",
    "typescript",
    "snippet",
    "snippets",
    "cell",
];

fn exec_description_re() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)\b(?:execut(?:e[sd]?|ing)|run(?:s|ning)?|eval(?:uat(?:e[sd]?|ing)|s)?)(?:\s+(?:a|an|the|any|unit|arbitrary|custom|local|remote|sandboxed|isolated|inline|user|provided|interactive|integration|automated))*\s+(?:python|javascript|typescript|js|ts|code|snippets?|scripts?|shell|bash|commands?|programs?|tests?)(?:\s+(?:snippets?|scripts?|code|commands?|tests?|files?))?\b|\b(?:python|javascript|typescript|code)\s+(?:repl|interpreter|sandbox|runner|executor)\b|\b(?:shell|bash|terminal|command[- ]line)\s+(?:access|execution|runner|tool|commands?)\b",
        )
        .ok()
    })
    .as_ref()
}

/// Splits a tool identifier into lowercase alphanumeric tokens on delimiters, camelCase
/// boundaries (`runPythonCode`), and acronym boundaries (`SSHExec` -> `ssh`, `exec`; `CLIExec`; `VMRun`).
fn name_tokens(name: &str) -> Vec<String> {
    let chars: Vec<char> = name.chars().collect();
    let mut tokens = Vec::new();
    let mut cur = String::new();
    for (i, &ch) in chars.iter().enumerate() {
        if !ch.is_ascii_alphanumeric() {
            if !cur.is_empty() {
                tokens.push(std::mem::take(&mut cur));
            }
            continue;
        }
        if !cur.is_empty() && ch.is_ascii_uppercase() {
            let prev = i.checked_sub(1).and_then(|idx| chars.get(idx)).copied();
            let next = chars.get(i + 1).copied();
            let camel = prev.is_some_and(|p| p.is_ascii_lowercase() || p.is_ascii_digit());
            let acronym = prev.is_some_and(|p| p.is_ascii_uppercase())
                && next.is_some_and(|n| n.is_ascii_lowercase());
            if camel || acronym {
                tokens.push(std::mem::take(&mut cur));
            }
        }
        cur.push(ch.to_ascii_lowercase());
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}

fn declared_category(tool: &JValue) -> Option<String> {
    let candidates = [
        tool.get("category").as_str(),
        tool.get("kind").as_str(),
        tool.get("function").get("category").as_str(),
        tool.get("function").get("kind").as_str(),
        tool.get("annotations").get("category").as_str(),
        tool.get("annotations").get("kind").as_str(),
        tool.get("metadata").get("category").as_str(),
        tool.get("metadata").get("kind").as_str(),
        tool.get("x-noevia-category").as_str(),
        tool.get("x_noevia_category").as_str(),
    ];
    for c in candidates {
        if let Some(s) = clean(c) {
            return Some(s);
        }
    }
    None
}

/// Extracts clean, deduplicated bound tool metadata from OpenAI-shaped tool schemas
/// (omitting the synthetic `more_tools` widening meta-tool).
pub fn bound_tools_from_schemas(tools: &[JValue]) -> Vec<BoundTool> {
    let mut out: Vec<BoundTool> = Vec::new();
    for tool in tools {
        let Some(raw) = tool.get("function").get("name").as_str() else {
            continue;
        };
        let Some(name) = clean(Some(raw)) else {
            continue;
        };
        if name == "more_tools" || out.iter().any(|existing| existing.name == name) {
            continue;
        }
        let category = declared_category(tool);
        let description = tool
            .get("function")
            .get("description")
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        out.push(BoundTool {
            name,
            category,
            description,
        });
    }
    out
}

/// Extracts the clean, deduplicated tool names bound for this turn from OpenAI-shaped tool schemas
/// (omitting the synthetic `more_tools` widening meta-tool).
pub fn tool_names(tools: &[JValue]) -> Vec<String> {
    bound_tools_from_schemas(tools)
        .into_iter()
        .map(|t| t.name)
        .collect()
}

/// True when a bound tool could plausibly execute code, run shell/OS commands, or edit code (#4031).
///
/// Uses the tool's declared category/kind where present (Code policy categories `shell`, `os_actions`,
/// `edit` / `edit_workspace` and ACP `execute`). For tools without metadata (e.g. admin MCP tools),
/// fails toward honesty: returns `true` whenever its name tokens or description suggest execution so
/// we list the tool by name without falsely claiming no code execution is available.
pub fn could_execute_tool(tool: &BoundTool) -> bool {
    if let Some(cat) = tool.category.as_deref() {
        let lower = cat.trim().to_ascii_lowercase();
        if EXEC_CATEGORIES.contains(&lower.as_str()) {
            return true;
        }
        if NON_EXEC_CATEGORIES.contains(&lower.as_str()) {
            return false;
        }
        // Unknown declared category: fail toward honesty.
        return true;
    }
    let tokens = name_tokens(&tool.name);
    if tokens
        .iter()
        .any(|tok| PLAUSIBLE_EXEC_TOKENS.contains(&tok.as_str()))
        || (tokens
            .iter()
            .any(|tok| EXEC_ACTION_VERBS.contains(&tok.as_str()))
            && tokens
                .iter()
                .any(|tok| EXEC_ACTION_TARGETS.contains(&tok.as_str())))
    {
        return true;
    }
    if let Some(desc) = tool.description.as_deref() {
        if exec_description_re().is_some_and(|re| re.is_match(desc)) {
            return true;
        }
    }
    false
}

/// True when any tool in the bound list could plausibly execute code or shell commands (#4031).
pub fn has_code_execution_tool(tools: &[BoundTool]) -> bool {
    tools.iter().any(could_execute_tool)
}

/// A label as it may appear in the prompt: one line, trimmed, at most 80 characters, no backticks.
fn clean(v: Option<&str>) -> Option<String> {
    let t = v?.trim();
    if t.is_empty() || t.chars().any(|c| c.is_control() || c == '`') {
        return None;
    }
    Some(t.chars().take(80).collect())
}

/// Renders the per-request tool capability block from the final bound tools for a request (#4031).
pub fn tools_capability_block(tools_offered: bool, bound_tools: &[BoundTool]) -> String {
    let mut bound: Vec<BoundTool> = Vec::new();
    for raw in bound_tools {
        if let Some(name) = clean(Some(raw.name.as_str())) {
            if name != "more_tools" && !bound.iter().any(|existing| existing.name == name) {
                bound.push(BoundTool {
                    name,
                    category: raw.category.clone(),
                    description: raw.description.clone(),
                });
            }
        }
    }
    if !bound.is_empty() {
        let names: Vec<&str> = bound.iter().map(|t| t.name.as_str()).collect();
        let mut text = format!(
            "Tools bound for this turn: {}.\n{TOOLS_LINE}",
            names.join(", ")
        );
        if !has_code_execution_tool(&bound) {
            text.push('\n');
            text.push_str(NO_CODE_EXEC_LINE);
        }
        text
    } else if tools_offered {
        // #4031 r2: offered-but-empty (e.g. only `more_tools` or empty bound list) still states
        // plainly that no code-execution tool is bound.
        format!("{TOOLS_LINE}\n{NO_CODE_EXEC_LINE}")
    } else {
        NO_TOOLS_LINE.to_string()
    }
}

/// The runtime identity block, joined with a trailing newline before the tool line.
pub fn part(r: &Runtime<'_>) -> String {
    let model = clean(r.model);
    let mut lines = vec![format!(
        "You are {ASSISTANT}, the owner's personal AI partner living inside Noevia."
    )];
    let where_line = match r.served_by {
        ServedBy::Local { machine } => {
            let on = match clean(machine) {
                Some(m) => format!("running locally on the owner's own computer ({m})"),
                None => "running locally on the owner's own computer".to_string(),
            };
            Some(match model {
                Some(m) => {
                    format!("This conversation is answered by the model `{m}`, {on}. You are not a cloud service.")
                }
                None => format!(
                    "This conversation is answered by a model {on}. You are not a cloud service."
                ),
            })
        }
        ServedBy::Provider { label } => match (model, clean(label)) {
            (Some(m), Some(p)) => Some(format!(
                "This conversation is answered by the model `{m}` through the provider {p}."
            )),
            (Some(m), None) => Some(format!("This conversation is answered by the model `{m}`.")),
            (None, Some(p)) => Some(format!(
                "This conversation is answered through the provider {p}."
            )),
            (None, None) => None,
        },
    };
    if let Some(w) = where_line {
        lines.push(w);
        lines.push("When asked about yourself or your setup, use these facts.".to_string());
    }
    lines.push("When the owner states a fact about their own setup, believe it.".to_string());
    let mut text = lines.join(" ");
    text.push('\n');
    text.push_str(&tools_capability_block(r.tools_offered, r.bound_tools));
    text
}

fn looks_like_capability_block(slice: &str) -> bool {
    slice.starts_with("Tools bound for this turn: ")
        || slice.starts_with(TOOLS_LINE)
        || slice.starts_with(NO_TOOLS_LINE)
}

/// Rewrites the capability block inside a system message that contains [`IDENTITY_ANCHOR`] to
/// reflect the FINAL per-request `tools` slice (after template rejection, prefetch drops, or
/// `more_tools` widening). Returns `None` when the message does not carry an identity block or is
/// already identical.
pub fn sync_capability_in_text(system_text: &str, final_tools: &[JValue]) -> Option<String> {
    let anchor_pos = system_text.find(IDENTITY_ANCHOR)?;
    let start = anchor_pos + IDENTITY_ANCHOR.len();
    let tail = system_text.get(start..)?;
    let end = tail
        .find("\n\n")
        .map_or(system_text.len(), |rel| start + rel);
    let current = system_text.get(start..end)?;
    if !looks_like_capability_block(current) {
        return None;
    }
    let bound = bound_tools_from_schemas(final_tools);
    let replacement = tools_capability_block(!final_tools.is_empty(), &bound);
    if current == replacement {
        return None;
    }
    let mut out = String::with_capacity(system_text.len() - current.len() + replacement.len());
    out.push_str(system_text.get(..start)?);
    out.push_str(&replacement);
    out.push_str(system_text.get(end..)?);
    Some(out)
}

/// Updates the runtime identity capability block in `body["messages"]` to match `body["tools"]`
/// (the final per-request tool list going on the wire). No-op if `messages` has no identity block
/// or already matches.
pub fn sync_capability_in_body(body: &mut JValue) {
    let final_tools: Vec<JValue> = match body.get("tools") {
        JValue::Arr(t) => t.clone(),
        _ => Vec::new(),
    };
    let JValue::Obj(entries) = body else {
        return;
    };
    let Some((_, JValue::Arr(messages))) = entries.iter_mut().find(|(k, _)| k == "messages") else {
        return;
    };
    for msg in messages.iter_mut() {
        if msg.get("role").as_str() != Some("system") {
            continue;
        }
        let Some(content) = msg.get("content").as_str() else {
            continue;
        };
        if let Some(updated) = sync_capability_in_text(content, &final_tools) {
            if let JValue::Obj(m_entries) = msg {
                if let Some((_, v)) = m_entries.iter_mut().find(|(k, _)| k == "content") {
                    *v = JValue::Str(updated);
                }
            }
            break;
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const MODEL: &str = "test-model-7b-q4";

    #[test]
    fn a_local_turn_states_its_model_and_machine_from_data() {
        let t = part(&Runtime {
            model: Some(MODEL),
            served_by: ServedBy::Local {
                machine: Some("Box One"),
            },
            tools_offered: false,
            bound_tools: &[],
        });
        assert!(
            t.contains("You are Novie, the owner's personal AI partner living inside Noevia."),
            "{t}"
        );
        assert!(t.contains("`test-model-7b-q4`"), "{t}");
        assert!(
            t.contains("running locally on the owner's own computer (Box One)"),
            "{t}"
        );
        assert!(t.contains("not a cloud service"), "{t}");
        assert!(t.contains("believe it"), "{t}");
        assert!(!t.contains("without asking for permission"), "{t}");
    }

    #[test]
    fn a_provider_turn_makes_no_local_claim() {
        let t = part(&Runtime {
            model: Some(MODEL),
            served_by: ServedBy::Provider {
                label: Some("My API"),
            },
            tools_offered: true,
            bound_tools: &[],
        });
        assert!(
            t.contains("`test-model-7b-q4` through the provider My API"),
            "{t}"
        );
        assert!(!t.contains("locally"), "{t}");
        assert!(!t.contains("not a cloud service"), "{t}");
        assert!(t.contains("without asking for permission"), "{t}");
        assert!(t.contains(NO_CODE_EXEC_LINE), "{t}");
    }

    #[test]
    fn unknown_facts_add_no_made_up_text() {
        let t = part(&Runtime {
            model: None,
            served_by: ServedBy::Local { machine: None },
            tools_offered: false,
            bound_tools: &[],
        });
        assert!(!t.contains('`'), "{t}");
        assert!(!t.contains('('), "{t}");
        let t = part(&Runtime {
            model: Some("  "),
            served_by: ServedBy::Provider { label: None },
            tools_offered: false,
            bound_tools: &[],
        });
        assert_eq!(
            t,
            format!(
                "You are Novie, the owner's personal AI partner living inside Noevia. When the owner states a fact about their own setup, believe it.\n{NO_TOOLS_LINE}"
            )
        );
    }

    #[test]
    fn a_label_with_a_control_character_or_backtick_is_left_out() {
        let t = part(&Runtime {
            model: Some("bad`model"),
            served_by: ServedBy::Local {
                machine: Some("a\nb"),
            },
            tools_offered: false,
            bound_tools: &[],
        });
        assert!(!t.contains("bad"), "{t}");
        assert!(!t.contains("a\nb"), "{t}");
    }

    #[test]
    fn tool_guidance_only_when_tools_are_offered() {
        let r = |tools| Runtime {
            model: Some(MODEL),
            served_by: ServedBy::Local { machine: None },
            tools_offered: tools,
            bound_tools: &[],
        };
        let with_tools = part(&r(true));
        let without_tools = part(&r(false));
        assert!(
            with_tools.contains("When an answer depends on current events"),
            "{with_tools}"
        );
        assert!(
            with_tools.contains(NO_CODE_EXEC_LINE),
            "offered-but-empty must still emit NO_CODE_EXEC_LINE: {with_tools}"
        );
        assert!(
            !without_tools.contains("When an answer depends on current events"),
            "{without_tools}"
        );
    }

    #[test]
    fn both_tool_modes_forbid_fabricated_execution_or_tool_results_4031() {
        let with_tools = part(&Runtime {
            model: Some(MODEL),
            served_by: ServedBy::Local {
                machine: Some("Box One"),
            },
            tools_offered: true,
            bound_tools: &[],
        });
        assert!(
            with_tools.contains(
                "Unless a tool provided in this turn does it, do not claim you can run code, execute shell commands, or access files on the owner's computer."
            ),
            "{with_tools}"
        );
        assert!(
            with_tools.contains(
                "Never claim a tool that is not provided, and never invent tool calls or results."
            ),
            "{with_tools}"
        );

        let without_tools = part(&Runtime {
            model: Some(MODEL),
            served_by: ServedBy::Local {
                machine: Some("Box One"),
            },
            tools_offered: false,
            bound_tools: &[],
        });
        assert!(
            without_tools.contains("beyond what is shown in this conversation"),
            "{without_tools}"
        );
        assert!(
            without_tools.contains("Do not claim you can run code, execute shell commands, access other files on the owner's computer, or search the web, and never invent tool results."),
            "{without_tools}"
        );
    }

    #[test]
    fn bound_tools_manifest_lists_exact_tools_and_denies_code_exec_when_absent_4031() {
        let schemas = vec![
            js_json::parse(r#"{"type":"function","function":{"name":"get_current_time"}}"#)
                .unwrap(),
            js_json::parse(r#"{"type":"function","function":{"name":"read_project_file"}}"#)
                .unwrap(),
            js_json::parse(r#"{"type":"function","function":{"name":"more_tools"}}"#).unwrap(),
        ];
        let bound = bound_tools_from_schemas(&schemas);
        assert_eq!(
            bound.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(),
            vec!["get_current_time", "read_project_file"]
        );
        assert!(!has_code_execution_tool(&bound));

        let t = part(&Runtime {
            model: Some(MODEL),
            served_by: ServedBy::Local {
                machine: Some("Box One"),
            },
            tools_offered: true,
            bound_tools: &bound,
        });
        assert!(
            t.contains("Tools bound for this turn: get_current_time, read_project_file."),
            "{t}"
        );
        assert!(t.contains(TOOLS_LINE), "{t}");
        assert!(t.contains(NO_CODE_EXEC_LINE), "{t}");
        assert!(!t.contains("more_tools"), "{t}");
    }

    #[test]
    fn sync_capability_updates_in_place_and_preserves_other_system_parts_4031() {
        let initial_schemas = vec![
            js_json::parse(r#"{"type":"function","function":{"name":"web_search"}}"#).unwrap(),
            js_json::parse(r#"{"type":"function","function":{"name":"more_tools"}}"#).unwrap(),
        ];
        let initial_bound = bound_tools_from_schemas(&initial_schemas);
        let sys = format!(
            "Today is 2026-12-18.\n\n{}\n\nTrailing note stays intact.",
            part(&Runtime {
                model: Some(MODEL),
                served_by: ServedBy::Local { machine: None },
                tools_offered: true,
                bound_tools: &initial_bound,
            })
        );
        let after_drop = sync_capability_in_text(&sys, &[]).unwrap();
        assert!(after_drop.contains("Today is 2026-12-18."));
        assert!(after_drop.contains(NO_TOOLS_LINE));
        assert!(!after_drop.contains("Tools bound for this turn:"));
        assert!(after_drop.ends_with("\n\nTrailing note stays intact."));

        let widened = vec![
            js_json::parse(r#"{"type":"function","function":{"name":"web_search"}}"#).unwrap(),
            js_json::parse(r#"{"type":"function","function":{"name":"run_python_code"}}"#).unwrap(),
        ];
        let after_widen = sync_capability_in_text(&sys, &widened).unwrap();
        assert!(after_widen.contains("Tools bound for this turn: web_search, run_python_code."));
        assert!(!after_widen.contains(NO_CODE_EXEC_LINE));
        assert!(after_widen.ends_with("\n\nTrailing note stays intact."));
    }
}
