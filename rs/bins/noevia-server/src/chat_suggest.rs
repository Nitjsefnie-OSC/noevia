//! Whether a chat turn may suggest a fact for its project's memory (`NOEVIA_MEMORY_SUGGEST`, off by default;
//! docs/memory-suggestions.md). What happens to a suggestion afterwards is server-projects `suggested`.
//!
//! A kept line goes into every later chat of the project, so nobody but the person may have a hand in it. The rule is
//! about everything the model has in front of it, not about one turn: if any of it is foreign, the tool is not offered.
//!
//! - [`may_offer`]: what the turn itself brings. A project of the person's own, without files, folders or pictures; no
//!   skill, no code tasks; no tool of an outside server, whose description is foreign text, too, and none of the Diary.
//! - [`his_chat`]: the chat so far, as it is stored, with what was cut from it (blocking). One foreign entry marks the chat
//!   for good ([`mark`]), as a Diary tool does; so does every tool that runs. Whatever cannot be read counts as foreign.
//!
//! Turns that core prepares, scheduled runs, workflows, the gateway and Novie's tab never come here.

use crate::tool_runner;
use chat_prepare::toolboxes::Toolbox;
use chat_turn::native::SUGGEST_FACT;
use js_json::JValue;
use server_projects::{store, suggested, transcript};
use std::path::{Path, PathBuf};

/// Off by default; `1` or `true` turns it on.
pub const SWITCH: &str = "NOEVIA_MEMORY_SUGGEST";
/// The flag in `GET /api/features`.
pub const FLAG: &str = "memorySuggest";

const MARKS: &str = "foreign-chats";

/// Whether a text holds a password or a key.
pub(crate) fn secret(text: &str) -> bool {
    autorouter::memory_identity::contains_secret(text)
}

fn mark_file(user_dir: &Path, chat: &str) -> PathBuf {
    user_dir.join(MARKS).join(suggested::hash_of(chat))
}

/// Something foreign was, or is about to be, in front of the model in this chat. Never taken back.
pub(crate) fn mark(user_dir: &Path, chat: &str) {
    use std::os::unix::fs::OpenOptionsExt;
    let set = || -> std::io::Result<()> {
        store::create_dirs_below(user_dir, &user_dir.join(MARKS))?;
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(mark_file(user_dir, chat))
            .map(drop)
    };
    if let Err(e) = set() {
        eprintln!("memory suggestions: a chat's mark could not be written ({})", e.kind());
    }
}

fn marked(user_dir: &Path, chat: &str) -> bool {
    match std::fs::metadata(mark_file(user_dir, chat)) {
        Ok(_) => true,
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

/// Whether everything in the stored chat is the person's or the model's own (blocking).
pub(crate) fn his_chat(data: &Path, user: &str, chat: &str) -> bool {
    let Ok(dir) = store::user_dir(data, user) else {
        return false;
    };
    if chat.is_empty() || marked(&dir, chat) || tool_runner::diary_marked(&dir, chat) {
        return false;
    }
    if crate::chat_graph::used_diary(data, user, chat) {
        return false;
    }
    let found = transcript::read(data, user, chat).and_then(|c| {
        let now = match &c.history {
            JValue::Arr(entries) => entries.iter().any(suggested::foreign),
            _ => true,
        };
        Ok(now || transcript::archive_any(data, user, chat, suggested::foreign)?)
    });
    match found {
        Ok(false) => transcript::intact(data, user, chat) && !imported(&dir, chat),
        Ok(true) => {
            mark(&dir, chat);
            false
        }
        Err(_) => false,
    }
}

/// Whether the chat was brought in from a file (server-projects `import`). Its messages have no time and are foreign by
/// that alone; this also counts for one that has gone on here since.
fn imported(dir: &Path, chat: &str) -> bool {
    match std::fs::read_to_string(dir.join("imported-chats.json")) {
        Ok(text) => serde_json::from_str::<serde_json::Value>(&text).map_or(true, |v| {
            v["chats"]
                .as_object()
                .is_none_or(|all| all.values().any(|c| c["chat"] == chat))
        }),
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

/// What a turn brings, besides the chat so far.
pub(crate) struct Turn<'a> {
    pub body: &'a JValue,
    pub project: Option<&'a JValue>,
    /// `account-memory.json` as read.
    pub memory: &'a JValue,
    pub tools: &'a [JValue],
    pub boxes: &'a [Toolbox],
    pub code_tasks: usize,
}

pub(crate) enum Offer {
    /// Nothing here speaks against it; the stored chat is still to be asked ([`his_chat`]).
    Ask,
    /// Not in this turn.
    No,
    /// And not in this chat any more: something foreign is in front of the model.
    Foreign,
}

fn none(v: &JValue) -> bool {
    v.is_nullish() || matches!(v, JValue::Arr(items) if items.is_empty())
}

pub(crate) fn may_offer(turn: &Turn<'_>) -> Offer {
    let Some(project) = turn.project else {
        return Offer::No;
    };
    let foreign_history = match turn.body.get("history") {
        JValue::Arr(entries) => entries.iter().any(suggested::foreign_in_turn),
        h => !h.is_nullish(),
    };
    if foreign_history
        || turn.code_tasks > 0
        || !["files", "assets", "sourceFolders"].iter().all(|k| none(project.get(k)))
        || !none(turn.body.get("turnImageIds"))
    {
        return Offer::Foreign;
    }
    // Only an ordinary new message says so: not one that is sent again, edited, or a "go on".
    let asked = turn.body.get("suggestMemory") == &JValue::Bool(true);
    let used = turn.memory.get("useProjectMemories").truthy();
    if !asked || !used || turn.body.get("uiAnswer").truthy() || !turn.tools.iter().all(|t| ours(t, turn.boxes)) {
        return Offer::No;
    }
    Offer::Ask
}

/// Whether an offered tool is this server's own and not one of the Diary. A name no box is known for is not.
fn ours(tool: &JValue, boxes: &[Toolbox]) -> bool {
    let Some(name) = tool.get("function").get("name").as_str() else {
        return false;
    };
    if name == "more_tools" {
        return false;
    }
    !crate::chat_graph::is_diary_tool(name)
        && boxes.iter().any(|b| {
            b.is_in_app() && b.offers(name)
        })
}

/// The offered tools with `suggest_project_fact` as the server's own: any other tool of that name is left out always.
pub(crate) fn offer(tools: &mut Vec<JValue>, on: bool) {
    tools.retain(|t| t.get("function").get("name").as_str() != Some(SUGGEST_FACT));
    if on {
        tools.push(chat_turn::native::suggest_fact_tool());
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use js_json::wtf16;

    fn answer(body: &str, project: &str, memory: &str, tools: &str, code_tasks: usize) -> &'static str {
        let p = |t: &str| wtf16::parse(t).unwrap();
        let (body, project, memory) = (p(body), p(project), p(memory));
        let JValue::Arr(tools) = p(tools) else {
            unreachable!()
        };
        match may_offer(&Turn {
            body: &body,
            project: (!project.is_nullish()).then_some(&project),
            memory: &memory,
            tools: &tools,
            boxes: &[],
            code_tasks,
        }) {
            Offer::Ask => "ask",
            Offer::No => "no",
            Offer::Foreign => "foreign",
        }
    }

    #[test]
    fn what_a_turn_brings() {
        const BODY: &str = r#"{"message":"Hi","suggestMemory":true,"history":[{"role":"user","content":"a"},{"role":"assistant","content":"b"}]}"#;
        const PROJECT: &str = r#"{"id":"p1","files":[],"assets":[]}"#;
        const ON: &str = r#"{"useProjectMemories":true}"#;
        assert_eq!(answer(BODY, PROJECT, ON, "[]", 0), "ask");
        assert_eq!(answer(BODY, "null", ON, "[]", 0), "no");
        assert_eq!(answer(BODY, PROJECT, r#"{"useProjectMemories":false}"#, "[]", 0), "no");
        assert_eq!(answer(&BODY.replace("true", "\"true\""), PROJECT, ON, "[]", 0), "no");
        assert_eq!(answer(&BODY.replace("\"suggestMemory\":true,", ""), PROJECT, ON, "[]", 0), "no");
        assert_eq!(answer(BODY, PROJECT, ON, r#"[{"function":{"name":"web_search"}}]"#, 0), "no");
        assert_eq!(answer(BODY, PROJECT, ON, "[]", 1), "foreign");
        for p in [
            r#"{"id":"p1","files":[{"name":"a.md"}]}"#,
            r#"{"id":"p1","assets":[{"id":"x"}]}"#,
            r#"{"id":"p1","sourceFolders":["Notes"]}"#,
            r#"{"id":"p1","files":"odd"}"#,
        ] {
            assert_eq!(answer(BODY, p, ON, "[]", 0), "foreign", "{p}");
        }
        for b in [
            BODY.replace(r#""content":"b""#, r#""content":"b","sources":[{"name":"x"}]"#),
            BODY.replace(r#""role":"assistant""#, r#""role":"tool""#),
            BODY.replace(r#""message":"Hi""#, r#""message":"Hi","turnImageIds":["i"]"#),
        ] {
            assert_eq!(answer(&b, PROJECT, ON, "[]", 0), "foreign", "{b}");
        }
    }

    #[test]
    fn passwords_and_keys_are_known() {
        assert!(secret("The key is ghp_1234567890abcdefghijklmnopqrstuvwxyzAB"));
        assert!(!secret("Cooks for four, one of them without fish."));
    }

    #[test]
    fn a_mark_stays_and_a_chat_that_cannot_be_read_is_not_his() {
        let root = tempfile::tempdir().unwrap();
        let user = "01234567-89ab-4cde-8fab-0123456789ab";
        let dir = root.path().join("users").join(user);
        std::fs::create_dir_all(dir.join("chat-history")).unwrap();
        assert!(his_chat(root.path(), user, "c1"), "a new chat");
        mark(&dir, "c1");
        assert!(!his_chat(root.path(), user, "c1"));
        assert!(!his_chat(root.path(), user, ""));
        assert!(!his_chat(root.path(), "../x", "c2"));
        std::fs::write(
            dir.join("imported-chats.json"),
            r#"{"version":1,"chats":{"id:1":{"chat":"c3","hash":"h"}}}"#,
        )
        .unwrap();
        assert!(his_chat(root.path(), user, "c2") && !his_chat(root.path(), user, "c3"));
        std::fs::write(dir.join("imported-chats.json"), "{").unwrap();
        assert!(!his_chat(root.path(), user, "c2"));
    }
}
