//! Whether all that a yes would allow is in the question. The page offers no "Allow" where something
//! is missing (web `question-model.ts` `isWhole`); the server holds the same rule, so that a yes from
//! anywhere else is refused too. A call that says of itself only its name (`other` in ACP: a read of pi
//! outside the folder, a connected tool of opencode) comes as a command without a command: no yes.
//!
//! The rule is the page's for a server that lists every change (noevia#4626), which this one does. The
//! Planner's plan and a finished change are judged by the page alone: what they name lies beside them.

use js_json::JValue;

/// Every text anywhere in `v`.
fn texts<'a>(v: &'a JValue, out: &mut Vec<&'a str>) {
    match v {
        JValue::Str(t) => out.push(t),
        JValue::Arr(items) => items.iter().for_each(|x| texts(x, out)),
        JValue::Obj(items) => items.iter().for_each(|(_, x)| texts(x, out)),
        _ => {}
    }
}

fn list(v: &JValue) -> &[JValue] {
    match v {
        JValue::Arr(items) => items,
        _ => &[],
    }
}

/// `(path, texts)` of a change that is all there.
fn change(c: &JValue) -> Option<(&str, [Option<&str>; 2])> {
    let path = c.get("path").as_str().filter(|p| !p.is_empty())?;
    let new = c.get("newText").as_str()?;
    let old = match c.get("oldText") {
        JValue::Null => None,
        v => Some(v.as_str()?),
    };
    let uncut = |k: &str| *c.get(k) == JValue::Bool(false);
    (uncut("oldCut") && uncut("newCut")).then_some((path, [old, Some(new)]))
}

/// A list of edits in the call of which one lacks a text: nobody can say what it would do.
fn edits_lack_text(request: &JValue) -> bool {
    let JValue::Arr(edits) = request.get("arguments").get("edits") else {
        return false;
    };
    let lacks = |edit: &JValue| {
        if !edit.is_object() {
            return true;
        }
        let (old, new) = (edit.get("oldText"), edit.get("newText"));
        let named = *old != JValue::Undefined || *new != JValue::Undefined;
        let mut said = Vec::new();
        texts(edit, &mut said);
        (named && (old.as_str().is_none() || new.as_str().is_none()))
            || said.iter().all(|t| t.is_empty())
    };
    request.get("action").as_str() == Some("edit_file")
        && (edits.is_empty() || edits.iter().any(lacks))
}

/// Whether the question holds everything a yes to it would allow.
pub fn whole(request: &JValue) -> bool {
    let action = request.get("action").as_str().unwrap_or("");
    match action {
        "" => return false,
        "review_change" | "approve_plan" => return true,
        _ => {}
    }
    let notes = request.get("notes");
    let noted = match notes {
        JValue::Undefined | JValue::Null => true,
        JValue::Arr(notes) => notes
            .iter()
            .all(|n| n.get("text").as_str().is_some() && *n.get("cut") == JValue::Bool(false)),
        _ => false,
    };
    if !noted || edits_lack_text(request) {
        return false;
    }
    let JValue::Arr(changes) = request.get("changes") else {
        return false;
    };
    if request.get("changesTotal").as_num() != Some(changes.len() as f64) {
        return false;
    }
    let Some(changes) = changes.iter().map(change).collect::<Option<Vec<_>>>() else {
        return false;
    };
    let paths: Vec<&str> = list(request.get("paths"))
        .iter()
        .filter_map(JValue::as_str)
        .filter(|p| !p.is_empty())
        .collect();
    let mut said = Vec::new();
    texts(request.get("arguments"), &mut said);
    let said: Vec<&str> = said.into_iter().filter(|t| !t.is_empty()).collect();
    // A file that no change names, beside changes: the call must name it, and hold more than names and
    // those changes.
    let others: Vec<&str> = paths
        .iter()
        .copied()
        .filter(|p| !changes.is_empty() && !changes.iter().any(|(path, _)| path == p))
        .collect();
    if !others.is_empty() {
        let named = others.iter().all(|p| said.iter().any(|t| t.contains(p)));
        let known = |t: &str| {
            paths.contains(&t)
                || changes
                    .iter()
                    .any(|(path, both)| *path == t || both.contains(&Some(t)))
        };
        if !named || said.iter().all(|t| known(t)) {
            return false;
        }
    }
    let command = request
        .get("command")
        .as_str()
        .is_some_and(|c| !c.is_empty());
    let titled = request.get("title").as_str().is_some_and(|t| !t.is_empty());
    match action {
        "edit_file" => !changes.is_empty() || said.iter().any(|t| !paths.contains(t)),
        "execute_command" | "install_dependency" => command,
        "delete" => command || !paths.is_empty() || !changes.is_empty(),
        _ => command || !changes.is_empty() || !paths.is_empty() || !said.is_empty() || titled,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use js_json::wtf16;

    fn is_whole(request: &str) -> bool {
        whole(&wtf16::parse(request).unwrap())
    }

    #[test]
    fn a_yes_needs_all_of_the_question() {
        let none = r#""changes":[],"changesTotal":0"#;
        let edit = |cut: bool, total: u8| {
            format!(
                r#"{{"action":"edit_file","paths":["a.md"],"arguments":null,"changes":[{{"path":"a.md","oldText":null,"newText":"x","oldCut":false,"newCut":{cut}}}],"changesTotal":{total}}}"#
            )
        };
        for (request, want) in [
            (
                format!(r#"{{"action":"execute_command","command":"npm test",{none}}}"#),
                true,
            ),
            // pi's read outside the folder and opencode's connected tool: only a name.
            (
                format!(
                    r#"{{"action":"execute_command","command":"","title":"ls outside the workspace","arguments":{{"path":"/etc"}},{none}}}"#
                ),
                false,
            ),
            (
                format!(r#"{{"action":"install_dependency","command":"","title":"x",{none}}}"#),
                false,
            ),
            (edit(false, 1), true),
            (edit(true, 1), false),
            (edit(false, 2), false),
            // An edit that stands only in the call itself, as pi sends it; one that names a file and no text.
            (
                format!(
                    r#"{{"action":"edit_file","paths":["a.md"],"arguments":{{"path":"a.md","content":"x"}},{none}}}"#
                ),
                true,
            ),
            (
                format!(
                    r#"{{"action":"edit_file","paths":["a.md"],"arguments":{{"path":"a.md"}},{none}}}"#
                ),
                false,
            ),
            (
                format!(
                    r#"{{"action":"edit_file","paths":["a.md"],"arguments":{{"path":"a.md","edits":[{{"oldText":"x"}}]}},{none}}}"#
                ),
                false,
            ),
            (
                format!(r#"{{"action":"delete","command":"","paths":["a.md"],{none}}}"#),
                true,
            ),
            (
                format!(r#"{{"action":"delete","command":"","paths":[],"title":"x",{none}}}"#),
                false,
            ),
            (
                format!(
                    r#"{{"action":"network","command":"","title":"fetch","arguments":{{"url":"https://example.com"}},{none}}}"#
                ),
                true,
            ),
            (
                format!(
                    r#"{{"action":"network","title":"fetch","notes":[{{"text":"x","cut":true}}],{none}}}"#
                ),
                false,
            ),
            (
                r#"{"action":"execute_command","command":"npm test"}"#.to_string(),
                false,
            ),
            (r#"{"action":"review_change"}"#.to_string(), true),
        ] {
            assert_eq!(is_whole(&request), want, "{request}");
        }
    }
}
