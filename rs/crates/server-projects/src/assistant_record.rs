//! noevia#4088: what an assistant's saved conversation keeps of its tool calls. The conversation is kept, so it
//! holds no copy of what a personal toolbox returned or was given (the Diary, mail, files, Drive, any server the
//! person connected): each such call is stored as a reference (the tool and the ids it was asked for). The
//! assistant's own answer stays. A later run reads the data again through the tool, and what was deleted
//! meanwhile is not there to read.

use chat_egress::is_personal_tool;
use js_json::{wtf16, JValue};

/// Every assistant's chat id starts with this (server-specialists `backing::CHAT_PREFIX`).
pub const ASSISTANT_CHAT_PREFIX: &str = "specialist-chat-";
/// Set on a saved reply that used a personal tool, and on its conversation's file.
pub const DERIVED: &str = "personalDerived";
/// The keys a list of tool calls goes under.
const CALL_LISTS: [&str; 4] = ["toolCalls", "tool_calls", "tools", "toolInvocations"];
/// Nesting past this is left out rather than kept unread.
const DEPTH: usize = 64;

pub fn is_assistant_chat(chat: &str) -> bool {
    chat.starts_with(ASSISTANT_CHAT_PREFIX)
}

fn call_name(call: &JValue) -> Option<&str> {
    call.get("name")
        .as_str()
        .or_else(|| call.get("toolName").as_str())
        .or_else(|| call.get("function").get("name").as_str())
}

/// An entry of a call list that is kept as a reference: a personal tool's, or one carrying a result under no
/// name at all.
fn is_personal_call(call: &JValue) -> bool {
    match call_name(call) {
        Some(name) => is_personal_tool(name),
        None => ["result", "output", "content"]
            .iter()
            .any(|k| call.get(k).truthy()),
    }
}

fn is_tool_message(v: &JValue) -> bool {
    matches!(v.get("role").as_str(), Some("tool" | "function"))
}

/// The ids of the calls anywhere in `v` to a tool that is not personal, so a `tool` message that only names
/// its call can be kept.
fn public_call_ids(v: &JValue, depth: usize, out: &mut Vec<String>) {
    if depth > DEPTH {
        return;
    }
    match v {
        JValue::Arr(items) => {
            for item in items {
                public_call_ids(item, depth + 1, out);
            }
        }
        JValue::Obj(fields) => {
            if !is_tool_message(v) && call_name(v).is_some_and(|n| !is_personal_tool(n)) {
                let id = v
                    .get("id")
                    .as_str()
                    .or_else(|| v.get("toolCallId").as_str());
                out.extend(id.map(str::to_owned));
            }
            for (_, value) in fields {
                public_call_ids(value, depth + 1, out);
            }
        }
        _ => {}
    }
}

/// Whether argument `key` says which item (a page, a day, a message, a file), rather than what is in it.
fn is_id_key(key: &str) -> bool {
    matches!(
        key,
        "id" | "month" | "date" | "day" | "year" | "page" | "path"
    ) || key.ends_with("_id")
        || key.ends_with("Id")
}

/// The ids among a call's arguments (JSON text or an object). Anything that could be prose is left out.
fn ids_of(args: &JValue) -> Vec<(String, JValue)> {
    let parsed = args.as_str().and_then(|t| wtf16::parse(t).ok());
    let JValue::Obj(fields) = parsed.as_ref().unwrap_or(args) else {
        return Vec::new();
    };
    let plain = |s: &str| {
        !s.is_empty()
            && s.len() <= 128
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "_-:./".contains(c))
    };
    fields
        .iter()
        .filter(|(key, value)| {
            is_id_key(key)
                && match value {
                    JValue::Str(s) => plain(s),
                    JValue::Num(n) => n.is_finite(),
                    _ => false,
                }
        })
        .cloned()
        .collect()
}

/// The words stored in place of a personal call's result.
fn line(name: &str, ids: &[(String, JValue)]) -> String {
    let how = match name {
        n if !n.starts_with("diary_") => "personal data, not kept",
        n if n.ends_with("append") => "added to Diary",
        _ => "read from Diary",
    };
    let mut out = format!("{how} ({name}");
    for (key, value) in ids {
        let value = match value {
            JValue::Str(s) => s.clone(),
            other => wtf16::stringify(other).unwrap_or_default(),
        };
        out.push_str(&format!(", {key} {value}"));
    }
    out.push(')');
    out
}

/// `args` cut to its ids, as the same kind of value it was.
fn only_ids(args: &JValue) -> JValue {
    let kept = JValue::Obj(ids_of(args));
    match args {
        JValue::Str(_) => JValue::Str(wtf16::stringify(&kept).unwrap_or_default()),
        _ => kept,
    }
}

/// One personal call as a reference.
fn reference(call: &JValue) -> JValue {
    let JValue::Obj(fields) = call else {
        return JValue::Null;
    };
    let name = call_name(call).unwrap_or("tool");
    let args = [
        call.get("args"),
        call.get("arguments"),
        call.get("function").get("arguments"),
    ]
    .into_iter()
    .find(|a| a.truthy())
    .cloned()
    .unwrap_or(JValue::Null);
    let text = JValue::Str(line(name, &ids_of(&args)));
    let kept = fields.iter().filter_map(|(key, value)| {
        let value = match key.as_str() {
            "name" | "toolName" | "id" | "toolCallId" | "type" | "status" | "applied" | "index" => {
                value.clone()
            }
            "args" | "arguments" => only_ids(value),
            "result" | "output" | "content" => text.clone(),
            "function" => JValue::obj([
                ("name", value.get("name").clone()),
                ("arguments", only_ids(value.get("arguments"))),
            ]),
            _ => return None,
        };
        Some((key.clone(), value))
    });
    JValue::Obj(kept.collect())
}

/// `v` with every personal call and result in it replaced by its reference. A message that made such a call
/// also loses its thinking and its sources, which quote what was read, and is marked [`DERIVED`].
fn redact(v: &JValue, public: &[String], depth: usize) -> JValue {
    if depth > DEPTH {
        return JValue::Null;
    }
    match v {
        JValue::Arr(items) => {
            JValue::Arr(items.iter().map(|i| redact(i, public, depth + 1)).collect())
        }
        JValue::Obj(fields) => {
            // A tool's answer: kept only when it says, or its call says, a tool that is not personal.
            let answers = is_tool_message(v)
                && match call_name(v) {
                    Some(name) => is_personal_tool(name),
                    None => !v
                        .get("tool_call_id")
                        .as_str()
                        .is_some_and(|id| public.iter().any(|p| p == id)),
                };
            let mut used = false;
            let mut out: Vec<(String, JValue)> = fields
                .iter()
                .map(|(key, value)| {
                    let value = match value {
                        JValue::Str(_) | JValue::Arr(_) | JValue::Obj(_)
                            if answers && key == "content" =>
                        {
                            JValue::Str(line(call_name(v).unwrap_or("tool"), &[]))
                        }
                        JValue::Arr(list) if CALL_LISTS.contains(&key.as_str()) => JValue::Arr(
                            list.iter()
                                .map(|call| {
                                    if is_personal_call(call) {
                                        used = true;
                                        reference(call)
                                    } else {
                                        redact(call, public, depth + 1)
                                    }
                                })
                                .collect(),
                        ),
                        other => redact(other, public, depth + 1),
                    };
                    (key.clone(), value)
                })
                .collect();
            if used {
                out.retain(|(k, _)| !matches!(k.as_str(), "reasoning" | "narration" | "sources"));
                wtf16::set(&mut out, DERIVED, JValue::Bool(true));
            }
            JValue::Obj(out)
        }
        other => other.clone(),
    }
}

/// An assistant's messages as its conversation keeps them; every other chat's are left as they are.
pub fn keep_references(chat: &str, history: &mut [JValue]) {
    if !is_assistant_chat(chat) {
        return;
    }
    let mut public = Vec::new();
    for message in history.iter() {
        public_call_ids(message, 0, &mut public);
    }
    for message in history.iter_mut() {
        *message = redact(message, &public, 0);
    }
}

/// [`keep_references`] for one message (a partial reply).
pub fn keep_reference(chat: &str, message: &JValue) -> JValue {
    let mut one = [message.clone()];
    keep_references(chat, &mut one);
    let [kept] = one;
    kept
}

/// Whether any message here is marked [`DERIVED`].
pub fn derived(history: &[JValue]) -> bool {
    fn marked(v: &JValue, depth: usize) -> bool {
        depth <= DEPTH
            && match v {
                JValue::Arr(items) => items.iter().any(|i| marked(i, depth + 1)),
                JValue::Obj(fields) => fields.iter().any(|(k, value)| {
                    (k == DERIVED && value == &JValue::Bool(true)) || marked(value, depth + 1)
                }),
                _ => false,
            }
    }
    history.iter().any(|m| marked(m, 0))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::transcript::{self, Base, Origin};

    const CHAT: &str = "specialist-chat-qa";
    const USER: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";

    fn list(text: &str) -> Vec<JValue> {
        match wtf16::parse(text).unwrap() {
            JValue::Arr(items) => items,
            other => panic!("not a list: {other:?}"),
        }
    }

    fn text(history: &[JValue]) -> String {
        wtf16::stringify(&JValue::Arr(history.to_vec())).unwrap()
    }

    /// One tool of each personal box, and two of a server the person connected.
    const PERSONAL: [(&str, &str); 19] = [
        ("diary", "diary_read_month"),
        ("storage-files", "storage_read_file"),
        ("gdrive", "drive_search"),
        ("nextcloud-notes", "nc_notes_get_note"),
        ("nextcloud-calendar", "nc_calendar_list_events"),
        ("nextcloud-tasks", "nc_calendar_list_todos"),
        ("nextcloud-files", "nc_webdav_read_file"),
        ("nextcloud-sharing", "nc_share_list"),
        ("nextcloud-mail", "nc_mail_get_message"),
        ("nextcloud-contacts", "nc_contacts_list_contacts"),
        ("nextcloud-talk", "talk_get_messages"),
        ("nextcloud-tables", "nc_tables_read_table"),
        ("nextcloud-deck", "deck_get_card"),
        ("nextcloud-collectives", "collectives_get_page"),
        ("nextcloud-news", "nc_news_get_item"),
        ("nextcloud-cookbook", "nc_cookbook_get_recipe"),
        ("a third-party server", "acme_lookup"),
        ("a third-party server", "mcp__acme__read"),
        ("no name at all", ""),
    ];

    #[test]
    fn what_each_personal_box_returns_is_never_kept() {
        for (boxed, tool) in PERSONAL {
            let shapes = format!(
                r#"[
                {{"role":"assistant","content":"The answer.","reasoning":"CANARY thought","sources":[{{"file":"x","snippet":"CANARY snippet"}}],
                  "toolCalls":[{{"name":"{tool}","args":"{{\"message_id\":7,\"q\":\"CANARY query\"}}","result":"CANARY result","status":"done","target":"CANARY target"}}]}},
                {{"role":"assistant","content":"","tool_calls":[{{"id":"c1","type":"function","function":{{"name":"{tool}","arguments":"{{\"path\":\"/a/b.md\",\"text\":\"CANARY argument\"}}"}}}}]}},
                {{"role":"tool","tool_call_id":"c1","content":"CANARY by id"}},
                {{"role":"tool","name":"{tool}","content":[{{"type":"text","text":"CANARY parts"}}]}},
                {{"role":"assistant","content":"ok","branches":[{{"tail":[{{"role":"assistant","content":"b",
                  "toolInvocations":[{{"toolName":"{tool}","args":{{"text":"CANARY branch"}},"result":"CANARY echoed"}}]}}]}}]}}
                ]"#
            );
            let mut history = list(&shapes);
            keep_references(CHAT, &mut history);
            let kept = text(&history);
            assert!(!kept.contains("CANARY"), "{boxed}: {kept}");
            for there in [
                "The answer.",
                "message_id 7",
                r#"\"path\":\"/a/b.md\""#,
                "\"personalDerived\":true",
            ] {
                assert!(kept.contains(there), "{boxed}, {there}: {kept}");
            }
            assert!(derived(&history), "{boxed}");
            let mut again = history.clone();
            keep_references(CHAT, &mut again);
            assert_eq!(text(&again), kept, "{boxed}");
        }
    }

    #[test]
    fn a_diary_reference_says_it_was_read_from_the_diary() {
        let mut history = list(
            r#"[{"role":"assistant","content":"x","toolCalls":[{"name":"diary_read_month","args":"{\"month\":\"2026-12\"}","result":"log"},{"name":"diary_append","args":"{\"text\":\"words\"}","result":"ok"}]}]"#,
        );
        keep_references(CHAT, &mut history);
        let kept = text(&history);
        assert!(
            kept.contains("read from Diary (diary_read_month, month 2026-12)")
                && kept.contains("added to Diary (diary_append)"),
            "{kept}"
        );
    }

    /// The non-personal boxes' tools, every other chat, and what is not a tool call are left as they are.
    #[test]
    fn what_is_not_personal_is_left_as_it_is() {
        let public = r#"[
            {"role":"user","content":"q","attachments":[{"name":"diary_2020.pdf","content":"attached"}]},
            {"role":"assistant","content":"x","reasoning":"why","sources":[{"file":"f"}],"toolCalls":[
              {"name":"tavily_search","args":"{\"query\":\"beans\"}","result":"web result"},
              {"name":"project_read_file","args":"{}","result":"project text"},
              {"name":"get_current_time","result":"noon"}]},
            {"role":"assistant","content":"","tool_calls":[{"id":"p1","type":"function","function":{"name":"tavily_extract","arguments":"{}"}}]},
            {"role":"tool","tool_call_id":"p1","content":"page text"}
        ]"#;
        let mut history = list(public);
        keep_references(CHAT, &mut history);
        assert_eq!(text(&history), text(&list(public)));
        assert!(!derived(&history));
        let personal = r#"[{"role":"assistant","content":"x","toolCalls":[{"name":"nc_mail_get_message","result":"mail"}]}]"#;
        let mut history = list(personal);
        keep_references("chat-qa", &mut history);
        assert_eq!(text(&history), text(&list(personal)));
    }

    #[test]
    fn the_saved_conversation_holds_the_reply_and_no_personal_data_and_is_marked() {
        let dir = tempfile::tempdir().unwrap();
        let account = dir.path().join("users").join(USER);
        std::fs::create_dir_all(&account).unwrap();
        let asked = list(r#"[{"role":"user","content":"what did I plant?"}]"#);
        let reply = list(
            r#"[{"role":"assistant","content":"You planted beans.","toolCalls":[{"name":"diary_read_today","args":"{}","result":"CANARY log","status":"done"}]}]"#,
        )
        .remove(0);
        for (chat, keeps_it) in [(CHAT, false), ("chat-qa", true)] {
            transcript::write_as(
                dir.path(),
                USER,
                chat,
                &asked,
                &Base::Absent,
                None,
                Origin::Turn,
            )
            .unwrap();
            transcript::append_if_last(dir.path(), USER, chat, "what did I plant?", &reply)
                .unwrap();
            let file = account.join(format!("history-{chat}.json"));
            let saved = std::fs::read_to_string(&file).unwrap();
            assert!(saved.contains("You planted beans."), "{saved}");
            assert_eq!(saved.contains("CANARY"), keeps_it, "{saved}");
            assert_eq!(saved.contains("personalDerived"), !keeps_it, "{saved}");
            // The mark stays with the conversation when the reply that earned it is gone.
            transcript::write_as(
                dir.path(),
                USER,
                chat,
                &asked,
                &Base::Any,
                None,
                Origin::Turn,
            )
            .unwrap();
            let saved = std::fs::read_to_string(&file).unwrap();
            assert_eq!(saved.contains("personalDerived"), !keeps_it, "{saved}");
        }
    }
}
