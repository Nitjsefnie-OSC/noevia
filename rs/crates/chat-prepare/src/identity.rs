//! noevia-rs#994: the runtime identity block of the system prompt, built from data at request time.
//!
//! Without it a local model fills the gap from its training data and may claim to be a hosted cloud
//! model. The block states only what the turn's own data says: the assistant's name, the served model
//! id of this turn, and where it is answered (the local engine and its machine label, or a provider
//! row's label). Nothing here names a model, a card or a vendor; a fact the caller does not know is
//! left out, never made up. When the turn offers tools, a short line asks the model to use them
//! before arguing about facts it can check.

/// The assistant's name.
pub const ASSISTANT: &str = "Noevia";

/// Where the turn is answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServedBy<'a> {
    /// The local engine on the owner's own machine; its label from the inference machines settings.
    Local { machine: Option<&'a str> },
    /// A provider row (a cloud API); its label as the owner named it.
    Provider { label: Option<&'a str> },
}

use js_json::JValue;

/// What the block is built from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Runtime<'a> {
    /// The served model id of this turn (after routing and any move).
    pub model: Option<&'a str>,
    pub served_by: ServedBy<'a>,
    /// The turn offers the model at least one tool.
    pub tools_offered: bool,
    /// Exact names of the tools bound for this turn (derived from the offered tool list, #4031).
    pub bound_tools: &'a [String],
}

/// The behaviour line for a turn that offers tools (#994 F2, #4031).
pub const TOOLS_LINE: &str = "You have only the tools explicitly provided in this turn. When an answer depends on current events, facts you are unsure about, or anything a provided tool can look up, use the tools first, without asking for permission. Do not argue about facts you can check: check them, then answer. If a check proves you wrong, say so once and move on. When you need multiple independent read or search calls, emit them together in one turn so they can run in parallel. Unless a tool provided in this turn does it, do not claim you can run code, execute shell commands, or access files on the owner's computer. Never claim a tool that is not provided, and never invent tool calls or results.";

/// The capability boundary for a turn that offers no tools (#4031).
pub const NO_TOOLS_LINE: &str = "No tools are available in this turn, so you cannot open anything beyond what is shown in this conversation. Do not claim you can run code, execute shell commands, access other files on the owner's computer, or search the web, and never invent tool results.";

/// Explicit capability boundary appended when tools are bound for this turn, none of which executes
/// code or shell commands (#4031).
pub const NO_CODE_EXEC_LINE: &str = "No code-execution or shell tool is bound for this turn: you can write code, but you cannot execute code, run tests, or run shell commands.";

/// Extracts the clean, deduplicated tool names bound for this turn from OpenAI-shaped tool schemas
/// (omitting the synthetic `more_tools` widening meta-tool).
pub fn tool_names(tools: &[JValue]) -> Vec<String> {
    let mut out = Vec::new();
    for tool in tools {
        let Some(raw) = tool.get("function").get("name").as_str() else {
            continue;
        };
        let Some(name) = clean(Some(raw)) else {
            continue;
        };
        if name == "more_tools" || out.iter().any(|existing| existing == &name) {
            continue;
        }
        out.push(name);
    }
    out
}

/// True when the bound tool list includes a code-execution or shell tool (#4031).
pub fn has_code_execution_tool(names: &[String]) -> bool {
    const EXACT: &[&str] = &[
        "execute_code",
        "run_code",
        "run_python",
        "python",
        "python_exec",
        "code_exec",
        "code_interpreter",
        "shell",
        "exec",
        "bash",
        "sh",
        "run_command",
        "run_shell",
        "shell_exec",
        "terminal",
    ];
    const SUFFIXES: &[&str] = &[
        "_execute_code",
        "_run_code",
        "_run_python",
        "_python_exec",
        "_code_exec",
        "_run_command",
        "_run_shell",
        "_shell_exec",
    ];
    names.iter().any(|raw| {
        let lower = raw.trim().to_ascii_lowercase();
        EXACT.contains(&lower.as_str()) || SUFFIXES.iter().any(|s| lower.ends_with(s))
    })
}

/// A label as it may appear in the prompt: one line, trimmed, at most 80 characters, no backticks.
fn clean(v: Option<&str>) -> Option<String> {
    let t = v?.trim();
    if t.is_empty() || t.chars().any(|c| c.is_control() || c == '`') {
        return None;
    }
    Some(t.chars().take(80).collect())
}

/// The block's text (never empty: the name line is always there).
pub fn part(r: &Runtime<'_>) -> String {
    let model = clean(r.model);
    let mut lines = vec![format!(
        "You are {ASSISTANT}, the owner's personal assistant."
    )];
    let where_line = match r.served_by {
        ServedBy::Local { machine } => {
            let on = match clean(machine) {
                Some(m) => format!("running locally on the owner's own computer ({m})"),
                None => "running locally on the owner's own computer".to_string(),
            };
            Some(match &model {
                Some(id) => format!("This conversation is answered by the model `{id}`, {on}. You are not a cloud service."),
                None => format!("This conversation is answered by a model {on}. You are not a cloud service."),
            })
        }
        ServedBy::Provider { label } => match (&model, clean(label)) {
            (Some(id), Some(p)) => Some(format!(
                "This conversation is answered by the model `{id}` through the provider {p}."
            )),
            (Some(id), None) => Some(format!(
                "This conversation is answered by the model `{id}`."
            )),
            (None, Some(p)) => Some(format!(
                "This conversation is answered through the provider {p}."
            )),
            (None, None) => None,
        },
    };
    if let Some(l) = where_line {
        lines.push(l);
        lines.push("When asked about yourself or your setup, use these facts.".to_string());
    }
    lines.push("When the owner states a fact about their own setup, believe it.".to_string());
    let mut text = lines.join(" ");
    text.push('\n');
    let mut bound: Vec<String> = Vec::new();
    for raw in r.bound_tools {
        if let Some(name) = clean(Some(raw.as_str())) {
            if name != "more_tools" && !bound.iter().any(|existing| existing == &name) {
                bound.push(name);
            }
        }
    }
    if !bound.is_empty() {
        text.push_str(&format!(
            "Tools bound for this turn: {}.\n",
            bound.join(", ")
        ));
        text.push_str(TOOLS_LINE);
        if !has_code_execution_tool(&bound) {
            text.push('\n');
            text.push_str(NO_CODE_EXEC_LINE);
        }
    } else if r.tools_offered {
        text.push_str(TOOLS_LINE);
    } else {
        text.push_str(NO_TOOLS_LINE);
    }
    text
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
        assert!(t.contains("You are Noevia"), "{t}");
        assert!(t.contains("`test-model-7b-q4`"), "{t}");
        assert!(
            t.contains("locally on the owner's own computer (Box One)"),
            "{t}"
        );
        assert!(t.contains("believe it"), "{t}");
        assert!(!t.contains(TOOLS_LINE), "{t}");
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
        assert!(!t.to_lowercase().contains("local"), "{t}");
        assert!(!t.contains("not a cloud service"), "{t}");
        assert!(t.contains(TOOLS_LINE), "{t}");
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
        assert!(t.contains("answered by a model running locally"), "{t}");
        let t = part(&Runtime {
            model: Some("  "),
            served_by: ServedBy::Provider { label: None },
            tools_offered: false,
            bound_tools: &[],
        });
        assert_eq!(
            t,
            format!(
                "You are Noevia, the owner's personal assistant. When the owner states a fact about their own setup, believe it.\n{NO_TOOLS_LINE}"
            )
        );
        assert!(!t.contains("model"), "{t}");
    }

    #[test]
    fn a_label_with_a_control_character_or_backtick_is_left_out() {
        let t = part(&Runtime {
            model: Some("bad`id"),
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
        assert!(with_tools.contains("without asking for permission"));
        assert!(with_tools.contains("can run in parallel"));
        assert!(with_tools.contains(TOOLS_LINE));
        assert!(!with_tools.contains(NO_TOOLS_LINE));
        assert!(!without_tools.contains("without asking for permission"));
        assert!(!without_tools.contains("can run in parallel"));
        assert!(!without_tools.contains(TOOLS_LINE));
        assert!(without_tools.contains(NO_TOOLS_LINE));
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
                "Unless a tool provided in this turn does it, do not claim you can run code"
            ),
            "{with_tools}"
        );
        assert!(
            with_tools.contains("Never claim a tool that is not provided"),
            "{with_tools}"
        );
        assert!(
            with_tools.contains("never invent tool calls or results"),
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
            without_tools.contains("Do not claim you can run code"),
            "{without_tools}"
        );
        assert!(
            without_tools.contains("never invent tool results"),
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
        let names = tool_names(&schemas);
        assert_eq!(names, vec!["get_current_time", "read_project_file"]);
        assert!(!has_code_execution_tool(&names));

        let t = part(&Runtime {
            model: Some(MODEL),
            served_by: ServedBy::Local {
                machine: Some("Box One"),
            },
            tools_offered: true,
            bound_tools: &names,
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
    fn bound_tools_manifest_omits_no_code_exec_line_only_when_code_tool_is_bound_4031() {
        let names = vec!["get_current_time".to_string(), "execute_code".to_string()];
        assert!(has_code_execution_tool(&names));
        let t = part(&Runtime {
            model: Some(MODEL),
            served_by: ServedBy::Local { machine: None },
            tools_offered: true,
            bound_tools: &names,
        });
        assert!(
            t.contains("Tools bound for this turn: get_current_time, execute_code."),
            "{t}"
        );
        assert!(
            !t.contains(NO_CODE_EXEC_LINE),
            "must derive from actual bound list, not hard-code absence: {t}"
        );
    }
}
