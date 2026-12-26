//! The closed list of addresses and what each one answers. The projects are read by server-projects `door_read`; the
//! code tasks' changes and the questions that wait are added here, where they live.

use crate::{code_routes, project_routes, App};
use js_json::{wtf16, JValue};
use serde_json::{json, Value};
use server_projects::door_read::{By, Got, No, Piece, Reader};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::OwnedSemaphorePermit;

/// A place for reading. Whatever reads holds it to its end, also when nobody waits for the answer any more.
type Place = Option<Arc<OwnedSemaphorePermit>>;

pub const PREFIX: &str = "/api/novie/v1";
/// Characters of text in one answer, and pieces in it. What is left comes with `next`.
const PAGE_BYTES: usize = 1 << 20;
const PAGE_PIECES: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    Projects,
    Project(String),
    Item(String, String),
    Code,
    Task(String),
    Waiting,
}

impl Ask {
    /// Exactly the addresses of the list, as sent.
    pub fn of(path: &str) -> Option<Ask> {
        let rest = path.strip_prefix(PREFIX)?.strip_prefix('/')?;
        let name = |raw: &str| {
            let id = server_projects::js::decode_uri_component(raw)?;
            let good = (1..=128).contains(&id.len())
                && id.bytes().any(|b| b != b'.')
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b));
            good.then_some(id)
        };
        match rest.split('/').collect::<Vec<_>>().as_slice() {
            ["projects"] => Some(Ask::Projects),
            ["projects", p] => Some(Ask::Project(name(p)?)),
            ["projects", p, "items", i] => Some(Ask::Item(name(p)?, name(i)?)),
            ["code"] => Some(Ask::Code),
            ["code", t] => Some(Ask::Task(name(t)?)),
            ["waiting"] => Some(Ask::Waiting),
            _ => None,
        }
    }

    /// The word for the log. Never anything she sent.
    pub fn kind(&self) -> &'static str {
        match self {
            Ask::Projects => "projects",
            Ask::Project(_) => "project",
            Ask::Code => "code",
            Ask::Task(_) => "code_task",
            Ask::Waiting => "waiting",
            Ask::Item(_, item) => match item.as_str() {
                "goal" => "goal",
                "instructions" => "instructions",
                "memory" => "memory",
                i if i.starts_with("doc:") => "document",
                i if i.starts_with("chat:") => "chat",
                _ => "other",
            },
        }
    }
}

/// What was read, and the project it is in, for the log.
pub struct Read {
    pub got: Got,
    pub project: Option<String>,
}

/// Runs `f` with the reader of the one account, off the async threads.
async fn with_reader<T: Send + 'static>(
    app: &Arc<App>,
    user: &str,
    place: &Place,
    f: impl FnOnce(&Reader<'_>) -> Result<T, No> + Send + 'static,
) -> Result<T, No> {
    let (app, user, place) = (Arc::clone(app), user.to_owned(), place.clone());
    tokio::task::spawn_blocking(move || {
        let _place = place;
        let data_dir: PathBuf = app.config.data_dir.clone().ok_or(No::Unavailable)?;
        let diary = project_routes::diary_folder(&app, &user).ok_or(No::Unavailable)?;
        let used = |chat: &str| crate::chat_graph::used_diary(&data_dir, &user, chat);
        let used_in = |chat: &str, history: &JValue| {
            crate::chat_graph::used_diary_in(&data_dir, &user, chat, history)
        };
        f(&Reader {
            data_dir: &data_dir,
            user: &user,
            diary: &diary,
            used_diary: &used,
            used_diary_in: &used_in,
        })
    })
    .await
    .unwrap_or(Err(No::Unavailable))
}

/// Names of his projects, for the log he sees.
pub async fn names(app: &Arc<App>, user: &str) -> Result<Vec<(String, String)>, No> {
    with_reader(app, user, &None, |r| r.names()).await
}

/// Reads. `alone`: `place` is every place there is. On a refusal the project comes along when it is one of his.
pub async fn read(
    app: &Arc<App>,
    user: &str,
    ask: Ask,
    diary_on: bool,
    alone: bool,
    place: OwnedSemaphorePermit,
) -> Result<Read, (No, Option<String>)> {
    let place = &Some(Arc::new(place));
    let nowhere = |no| (no, None);
    match ask {
        Ask::Projects => with_reader(app, user, place, |r| r.projects())
            .await
            .map(|got| Read { got, project: None })
            .map_err(nowhere),
        Ask::Project(p) => {
            let project = Some(p.clone());
            with_reader(app, user, place, move |r| r.parts(&p))
                .await
                .map(|got| Read { got, project })
                .map_err(nowhere)
        }
        Ask::Item(p, item) => {
            let project = p.clone();
            with_reader(app, user, place, move |r| {
                r.item(&p, &item, diary_on, alone)
            })
            .await
            .map(|got| Read {
                got,
                project: Some(project.clone()),
            })
            .map_err(|no| (no, (no == No::DiaryOff).then_some(project)))
        }
        Ask::Code if !code_on(app).await => Ok(Read {
            got: nothing(),
            project: None,
        }),
        Ask::Code => with_reader(app, user, place, |r| r.code())
            .await
            .map(|got| Read { got, project: None })
            .map_err(nowhere),
        Ask::Task(_) if !code_on(app).await => Err(nowhere(No::Missing)),
        Ask::Task(t) => task(app, user, t, place).await.map_err(nowhere),
        Ask::Waiting => waiting(app, user, place).await.map_err(nowhere),
    }
}

fn nothing() -> Got {
    Got {
        pieces: Vec::new(),
        diary: false,
    }
}

async fn code_on(app: &Arc<App>) -> bool {
    let app = Arc::clone(app);
    tokio::task::spawn_blocking(move || {
        code_routes::feature(&app, server_features::Feature::CodeHarness)
    })
    .await
    .unwrap_or(false)
}

/// The question code task `task` waits with, if it does, and its card: asked by the running task (`facts`), or written
/// down in its journal (`waits`). Its words quote files and commands, so they are nobody's.
fn question<'c>(
    facts: &'c JValue,
    task: &str,
    waits: Option<&'c JValue>,
) -> Option<(Piece, &'c JValue)> {
    let card = match facts.get("approvals").get(task) {
        JValue::Undefined => waits?,
        card => card,
    };
    let piece = Piece::new(card.get("id").as_str()?, "question", By::Foreign).state("waiting");
    let piece = match card.get("action").as_str() {
        Some(action) => piece.title(action),
        None => piece,
    };
    Some((piece, card))
}

async fn task(app: &Arc<App>, user: &str, id: String, place: &Place) -> Result<Read, No> {
    let task = id.clone();
    let (project, mut pieces, waits) =
        with_reader(app, user, place, move |r| r.code_task(&task)).await?;
    let dir = app.config.data_dir.clone().ok_or(No::Unavailable)?;
    let facts = code_routes::facts(app, &dir, user)
        .await
        .ok_or(No::Unavailable)?;
    if let Some((piece, card)) = question(&facts, &id, waits.as_ref()) {
        pieces.push(piece.text(&wtf16::stringify_pretty(card).unwrap_or_default()));
    }
    let permit = Arc::clone(&app.code_changes_reads)
        .try_acquire_owned()
        .map_err(|_| No::Unavailable)?;
    let service = code_routes::service(app);
    let (user, of, place) = (user.to_owned(), project.clone(), place.clone());
    let changes = tokio::task::spawn_blocking(move || {
        let _held = (permit, place);
        let dir = server_projects::store::user_dir(&dir, &user).ok()?;
        service.changes(dir.to_str()?, &of, &id).ok()
    })
    .await
    .ok()
    .flatten();
    if let Some(JValue::Arr(files)) = changes.as_ref().map(|c| c.get("files")) {
        for (i, f) in files.iter().enumerate() {
            let piece = Piece::new(format!("change-{}", i + 1), "change", By::Foreign)
                .title(f.get("path").as_str().unwrap_or(""))
                .text(f.get("patch").as_str().unwrap_or(""));
            pieces.push(if f.get("truncated").truthy() {
                piece.state("cut")
            } else {
                piece
            });
        }
    }
    Ok(Read {
        got: Got {
            pieces,
            diary: false,
        },
        project: Some(project),
    })
}

/// What waits for his yes: in code tasks, and in the chats of his projects. Goals are not in it yet.
async fn waiting(app: &Arc<App>, user: &str, place: &Place) -> Result<Read, No> {
    let mut pieces = Vec::new();
    if code_on(app).await {
        let dir = app.config.data_dir.clone().ok_or(No::Unavailable)?;
        let facts = code_routes::facts(app, &dir, user)
            .await
            .ok_or(No::Unavailable)?;
        let tasks = with_reader(app, user, place, |r| r.code_with_questions()).await?;
        for (t, waits) in tasks {
            if let Some((mut piece, _)) = question(&facts, &t.id, waits.as_ref()) {
                let action = piece.title.take().unwrap_or_default();
                let of = t.title.unwrap_or_default();
                pieces.push(piece.title(&format!("{action}: {of}")));
            }
        }
    }
    let (registry, his) = (Arc::clone(app), user.to_owned());
    pieces.extend(
        with_reader(app, user, place, move |r| {
            let mut found = Vec::new();
            for (_, chat) in r.project_chats()? {
                let open = registry
                    .approvals
                    .open_in(&his, &chat)
                    .map_err(|_| No::Unavailable)?;
                if open.is_empty() {
                    continue;
                }
                let diary = r.is_diary_chat(&chat);
                for q in open {
                    let piece = Piece::new(q.id, "question", By::Foreign);
                    let tool = q
                        .card
                        .as_ref()
                        .and_then(|c| c.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or(q.kind.name());
                    found.push(if diary {
                        piece.state("diary")
                    } else {
                        piece.state("waiting").title(tool)
                    });
                }
            }
            Ok(found)
        })
        .await?,
    );
    Ok(Read {
        got: Got {
            pieces,
            diary: false,
        },
        project: None,
    })
}

/// How an answer went, in one word for his list: the word she gets herself. A list that came is `ok`. Where something was
/// to be read, it is `ok` only if text of it is in this very answer; if none is, a piece says so to her, too.
pub fn went(kind: &str, body: &mut Value) -> &'static str {
    if matches!(kind, "projects" | "project" | "code" | "waiting") {
        return "ok";
    }
    let Some(pieces) = body.get_mut("pieces").and_then(Value::as_array_mut) else {
        return "ok";
    };
    if pieces
        .iter()
        .any(|p| p["text"].as_str().is_some_and(|t| !t.is_empty()))
    {
        return "ok";
    }
    if pieces.iter().any(|p| p["state"] == "too_long") {
        return "too_long";
    }
    // Best a piece that has no state of its own: a chat without words, say, or the last file of a change.
    let at = pieces.iter().rposition(|p| p.get("state").is_none());
    let at = at.unwrap_or(pieces.len().saturating_sub(1));
    if let Some(piece) = pieces.get_mut(at).and_then(Value::as_object_mut) {
        piece.insert("state".into(), json!("no_text"));
    }
    "no_text"
}

/// One answer out of `pieces`, from where `after` left off: at most [`PAGE_PIECES`], and [`PAGE_BYTES`] of text. A
/// text longer than that goes on in the next answer, under the same id. `None`: `after` is none of ours.
pub fn page(pieces: &[Piece], query: Option<&str>) -> Option<Value> {
    let (first, offset) = match query {
        None => (0, 0),
        Some(q) => cursor(q)?,
    };
    if query.is_some() && first >= pieces.len() {
        return None;
    }
    let (mut left, mut out, mut next) = (PAGE_BYTES, Vec::new(), None);
    let mut from = offset;
    for (i, piece) in pieces.iter().enumerate().skip(first) {
        let begin = std::mem::take(&mut from);
        let text = piece.text.as_deref().unwrap_or("");
        let rest = text.get(begin..)?;
        if begin > 0 && rest.is_empty() {
            return None;
        }
        let head = if begin == 0 {
            piece.title.as_deref().map_or(0, str::len)
        } else {
            0
        };
        if out.len() >= PAGE_PIECES || (!out.is_empty() && left <= head) {
            next = Some(format!("{i}.{begin}"));
            break;
        }
        left = left.saturating_sub(head);
        let mut end = rest.len().min(left);
        while !rest.is_char_boundary(end) {
            end -= 1;
        }
        if end == 0 && !rest.is_empty() && !out.is_empty() {
            next = Some(format!("{i}.{begin}"));
            break;
        }
        let part = rest.get(..end)?;
        left -= end;
        let mut v = json!({"id": piece.id, "kind": piece.kind, "by": piece.by.as_str()});
        if let Some(o) = v.as_object_mut() {
            if let Some(title) = piece.title.as_ref().filter(|_| begin == 0) {
                o.insert("title".into(), json!(title));
            }
            if piece.text.is_some() {
                o.insert("text".into(), json!(part));
            }
            for (key, value) in [
                ("at", piece.at.map(|n| json!(n))),
                ("state", piece.state.as_ref().map(|s| json!(s))),
                ("size", piece.size.map(|n| json!(n))),
            ] {
                if let Some(value) = value {
                    o.insert(key.into(), value);
                }
            }
        }
        out.push(v);
        if end < rest.len() {
            next = Some(format!("{i}.{}", begin + end));
            break;
        }
    }
    Some(json!({"pieces": out, "next": next}))
}

/// `after=<piece>.<byte>`, and nothing else.
fn cursor(query: &str) -> Option<(usize, usize)> {
    let (piece, byte) = query.strip_prefix("after=")?.split_once('.')?;
    let number = |s: &str| {
        let plain = (1..=9).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
        plain.then(|| s.parse().ok()).flatten()
    };
    Some((number(piece)?, number(byte)?))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn the_list_is_closed() {
        for (path, want) in [
            ("/projects", Ask::Projects),
            ("/projects/p1", Ask::Project("p1".into())),
            (
                "/projects/p1/items/chat%3Ac-1",
                Ask::Item("p1".into(), "chat:c-1".into()),
            ),
            ("/code", Ask::Code),
            ("/code/t", Ask::Task("t".into())),
            ("/waiting", Ask::Waiting),
        ] {
            assert_eq!(Ask::of(&format!("{PREFIX}{path}")), Some(want));
        }
        for bad in [
            "",
            "/",
            "/projects/",
            "/projects/p1/",
            "/projects/p1/items",
            "/projects/p1/items/",
            "/projects/p1/chats/c",
            "/projects//items/x",
            "/projects/..",
            "/projects/a%2Fb",
            "/projects/%2e%2e",
            "/projects/a%00",
            "/projects/%zz",
            "/Projects",
            "/project%73",
            "/search",
            "/diary",
            "/waiting/x",
            "/code/t/approve",
        ] {
            assert_eq!(Ask::of(&format!("{PREFIX}{bad}")), None, "{bad}");
        }
        assert_eq!(Ask::of("/api/projects"), None);
        assert_eq!(Ask::of("/api/novie/v11/projects"), None);
    }

    fn all(pieces: &[Piece]) -> (Vec<Value>, usize) {
        let (mut out, mut query, mut pages) = (Vec::new(), None::<String>, 0);
        loop {
            let v = page(pieces, query.as_deref()).unwrap();
            pages += 1;
            assert!(v["pieces"].as_array().unwrap().len() <= PAGE_PIECES);
            out.extend(v["pieces"].as_array().unwrap().iter().cloned());
            match v["next"].as_str() {
                Some(n) => query = Some(format!("after={n}")),
                None => return (out, pages),
            }
        }
    }

    #[test]
    fn a_long_answer_comes_whole_in_pages() {
        let many: Vec<Piece> = (0..450)
            .map(|i| Piece::new(format!("m{i}"), "message", By::Him).text("x"))
            .collect();
        let (got, pages) = all(&many);
        assert_eq!((got.len(), pages), (450, 3));
        let long = "ä€𝄞a".repeat(300_000);
        let one = [
            Piece::new("a", "document", By::Foreign)
                .title("T")
                .text(&long),
            Piece::new("b", "document", By::Foreign)
                .title("U")
                .text("end"),
        ];
        let (got, pages) = all(&one);
        assert_eq!(pages, long.len().div_ceil(PAGE_BYTES));
        let text: String = got
            .iter()
            .filter(|p| p["id"] == "a")
            .map(|p| p["text"].as_str().unwrap())
            .collect();
        assert!(text == long);
        assert_eq!(got.iter().filter(|p| p["title"] == "T").count(), 1);
        assert_eq!(got.last().unwrap()["text"], "end");
        assert_eq!(
            page(&[], None).unwrap(),
            json!({"pieces": [], "next": null})
        );
    }

    #[test]
    fn only_our_own_next_is_taken() {
        let p = [Piece::new("a", "document", By::Foreign).text("ä")];
        assert!(page(&p, Some("after=0.0")).is_some());
        for bad in [
            "",
            "after=",
            "after=0",
            "after=1.0",
            "after=0.1",
            "after=0.2",
            "after=0.9",
            "after=-1.0",
            "after=0.0&x=1",
            "x=1",
            "after=0.0&after=0.0",
            "After=0.0",
        ] {
            assert!(page(&p, Some(bad)).is_none(), "{bad}");
        }
    }
}
