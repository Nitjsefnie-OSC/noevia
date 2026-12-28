//! What Novie may read of the one account's projects (docs/novie-door-into-noevia.md): pieces, each with who wrote it.
//! The door itself (listener, key, signature, switch) is noevia-server's `novie_door.rs`; nothing here writes.
//!
//! **Who wrote it** ([`By`]) says what the stored data and the code that writes it prove, and `foreign` for the rest:
//!
//! | Piece | `by` | Why |
//! |---|---|---|
//! | project name, goal, instructions, memory lines | him | the only writers are the project's own create and config routes, behind his sign-in (a test in noevia-server pins that) |
//! | a chat message of role `user` | him | a transcript's user messages come only from his signed-in clients; in an imported chat, or when the list of imports can't be read: foreign |
//! | a chat message of role `assistant` | assistant | the reply a model gave |
//! | any other role (tool answers) | foreign | whatever the tool returned |
//! | a chat's title | foreign | typed, or made by a model from the chat; which one isn't stored |
//! | a document | foreign | an upload, a synced file, a page or something a model saved; which one isn't stored |
//! | a code task, its changes and questions | foreign | the task's text has no stored author; changes and questions quote files and commands |
//! | what a code task's model said | assistant | its own output |
//!
//! Nothing is `novie` yet: she can't write here before step 3.

use crate::diary_folder::Diary;
use crate::task_journals::{self as journals, Job, Loaded, Surface};
use crate::transcript::{self, TranscriptError};
use crate::{chats, free_chats, js, sources, store};
use js_json::{wtf16, JValue};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum By {
    Him,
    Novie,
    Assistant,
    Foreign,
}

impl By {
    pub fn as_str(self) -> &'static str {
        match self {
            By::Him => "him",
            By::Novie => "novie",
            By::Assistant => "assistant",
            By::Foreign => "foreign",
        }
    }
}

/// One piece of an answer. `None` fields are left out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Piece {
    pub id: String,
    pub kind: &'static str,
    pub by: By,
    pub title: Option<String>,
    pub text: Option<String>,
    /// Seconds.
    pub at: Option<i64>,
    pub state: Option<String>,
    /// Characters.
    pub size: Option<u64>,
}

impl Piece {
    pub fn new(id: impl Into<String>, kind: &'static str, by: By) -> Piece {
        Piece {
            id: id.into(),
            kind,
            by,
            title: None,
            text: None,
            at: None,
            state: None,
            size: None,
        }
    }

    pub fn title(mut self, title: &str) -> Piece {
        self.title = Some(plain(title));
        self
    }

    pub fn text(mut self, text: &str) -> Piece {
        self.text = Some(plain(text));
        self
    }

    pub fn state(mut self, state: &str) -> Piece {
        self.state = Some(word(state));
        self
    }

    fn at(mut self, ms: &JValue) -> Piece {
        self.at = ms
            .as_num()
            .filter(|n| *n > 0.0 && *n < 1e15)
            .map(|n| (n / 1000.0) as i64);
        self
    }
}

/// Text without the stand-ins this store uses for halves of a character.
fn plain(text: &str) -> String {
    text.chars()
        .map(|c| {
            if u32::from(c) >= wtf16::LONE_BASE {
                '\u{FFFD}'
            } else {
                c
            }
        })
        .collect()
}

/// A state as the answer carries it: at most 24 small letters and `_`.
fn word(state: &str) -> String {
    state
        .chars()
        .map(|c| match c.to_ascii_lowercase() {
            c @ 'a'..='z' => c,
            _ => '_',
        })
        .take(24)
        .collect()
}

/// A document or a stored chat longer than this, in bytes, is read alone, while nobody else reads
/// (noevia-server `novie_door.rs`): that bounds the memory the door takes. She gets it whole all the same.
const LONG_DOCUMENT: u64 = 16 * 1024 * 1024;
const LONG_CHAT: u64 = 32 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum No {
    /// Not there, or not his: the two are never told apart.
    Missing,
    /// A chat that used the Diary, while his Diary switch for her is off.
    DiaryOff,
    Unavailable,
    /// Long: ask again when nobody else reads.
    Alone,
}

/// What was read, and whether a chat that used the Diary is in it.
#[derive(Debug, PartialEq, Eq)]
pub struct Got {
    pub pieces: Vec<Piece>,
    pub diary: bool,
}

pub struct Reader<'a> {
    pub data_dir: &'a Path,
    pub user: &'a str,
    /// Where his Diary lies in his storage: copies of files from there don't exist here.
    pub diary: &'a Diary,
    /// Whether this chat used the Diary; yes when that can't be told.
    pub used_diary: &'a dyn Fn(&str) -> bool,
    /// The same for messages just read, asked after reading them: a call that came in between counts. `None`: can't
    /// be told.
    pub used_diary_in: &'a dyn Fn(&str, &JValue) -> Option<bool>,
}

/// An id as an address and an answer carry it.
fn id_ok(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
}

/// A chat he had with "don't record" is stored nowhere. One that says so of itself is treated the same.
fn unrecorded(chat: &JValue) -> bool {
    chat.get("record") == &JValue::Bool(false) || chat.get("temporary") == &JValue::Bool(true)
}

fn document_id(file: &JValue, name: &str) -> String {
    let source = file.get("source").as_str().unwrap_or("");
    let digest = Sha256::digest(format!("{source}\0{name}").as_bytes());
    let hex: String = digest.iter().take(12).map(|b| format!("{b:02x}")).collect();
    format!("doc:{hex}")
}

fn str_of<'j>(v: &'j JValue, key: &str) -> &'j str {
    v.get(key).as_str().unwrap_or("")
}

fn lines(project: &JValue) -> Vec<&str> {
    match project.get("memories") {
        JValue::Arr(items) => items
            .iter()
            .filter_map(JValue::as_str)
            .filter(|l| !js::trim(l).is_empty())
            .collect(),
        _ => Vec::new(),
    }
}

fn chars(text: &str) -> Option<u64> {
    u64::try_from(text.chars().count()).ok()
}

impl Reader<'_> {
    fn dir(&self) -> Result<PathBuf, No> {
        store::user_dir(self.data_dir, self.user).map_err(|_| No::Unavailable)
    }

    /// His projects; the app's own hidden ones aren't his.
    fn visible(&self) -> Result<Vec<JValue>, No> {
        let all = free_chats::workspace_projects(&self.dir()?).map_err(|_| No::Unavailable)?;
        Ok(all
            .into_iter()
            .filter(|p| {
                p.get("id")
                    .as_str()
                    .is_some_and(|id| id_ok(id) && !store::internal_project_id(id))
            })
            .collect())
    }

    fn project(&self, id: &str) -> Result<JValue, No> {
        self.visible()?
            .into_iter()
            .find(|p| p.get("id").as_str() == Some(id))
            .ok_or(No::Missing)
    }

    /// His project ids and names, for the log he sees.
    pub fn names(&self) -> Result<Vec<(String, String)>, No> {
        Ok(self
            .visible()?
            .iter()
            .map(|p| (str_of(p, "id").to_owned(), plain(str_of(p, "name"))))
            .collect())
    }

    pub fn projects(&self) -> Result<Got, No> {
        let pieces = self
            .visible()?
            .iter()
            .map(|p| {
                let piece = Piece::new(str_of(p, "id"), "project", By::Him)
                    .title(str_of(p, "name"))
                    .at(p.get("updatedAt"));
                if p.get("archived").truthy() {
                    piece.state("archived")
                } else {
                    piece
                }
            })
            .collect();
        Ok(Got {
            pieces,
            diary: false,
        })
    }

    /// The files of a project she may know of, each once.
    fn documents<'p>(&self, project: &'p JValue) -> Vec<(String, &'p str, &'p JValue)> {
        let JValue::Arr(files) = project.get("files") else {
            return Vec::new();
        };
        let mut seen = HashSet::new();
        files
            .iter()
            .filter(|f| !self.diary.hides(f))
            .filter_map(|f| {
                let name = f.get("name").as_str().filter(|n| !n.is_empty())?;
                let id = document_id(f, name);
                seen.insert(id.clone()).then_some((id, name, f))
            })
            .collect()
    }

    /// The chats of a project she may know of.
    fn chats<'p>(&self, project: &'p JValue) -> Result<Vec<(&'p str, &'p JValue)>, No> {
        let JValue::Arr(list) = project.get("chats") else {
            return Ok(Vec::new());
        };
        let gone = chats::read_tombstones(&self.dir()?).map_err(|_| No::Unavailable)?;
        let safe = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'-';
        Ok(list
            .iter()
            .filter(|c| !unrecorded(c))
            .filter_map(|c| {
                let id = c.get("id").as_str()?;
                let named = (1..=120).contains(&id.len()) && id.bytes().all(safe);
                (named && !gone.contains(id)).then_some((id, c))
            })
            .collect())
    }

    /// Whether a chat counts as one that used the Diary. Without a stored transcript nobody can tell, so it does.
    fn diary_chat(&self, id: &str) -> bool {
        let stored = transcript::stamp(self.data_dir, self.user, id)
            .is_ok_and(|[transcript, _]| transcript.is_some());
        !stored || (self.used_diary)(id)
    }

    /// The parts of one project. Only goal and instructions bring their text.
    pub fn parts(&self, project: &str) -> Result<Got, No> {
        let p = self.project(project)?;
        let mut pieces = Vec::new();
        for kind in ["goal", "instructions"] {
            let text = str_of(&p, kind);
            if !js::trim(text).is_empty() {
                let mut piece = Piece::new(kind, kind, By::Him).text(text);
                piece.size = chars(text);
                pieces.push(piece);
            }
        }
        let memory = lines(&p);
        if !memory.is_empty() {
            let mut piece = Piece::new("memory", "memory", By::Him);
            piece.size = memory.iter().map(|l| chars(l)).sum();
            pieces.push(piece);
        }
        for (id, name, file) in self.documents(&p) {
            let mut piece = Piece::new(id, "document", By::Foreign)
                .title(name)
                .at(file.get("updatedAt"));
            piece.size = file
                .get("chars")
                .as_num()
                .filter(|n| *n >= 0.0 && *n < 1e15)
                .map(|n| n as u64);
            pieces.push(piece);
        }
        for (id, chat) in self.chats(&p)? {
            let piece =
                Piece::new(format!("chat:{id}"), "chat", By::Foreign).at(chat.get("updatedAt"));
            // The title of a chat that used the Diary can be Diary text, so a list never has it.
            pieces.push(if self.diary_chat(id) {
                piece.state("diary")
            } else {
                piece.title(str_of(chat, "title"))
            });
        }
        Ok(Got {
            pieces,
            diary: false,
        })
    }

    /// One part with its whole text. `diary_on`: his Diary switch for her. `alone`: nobody else reads.
    pub fn item(&self, project: &str, item: &str, diary_on: bool, alone: bool) -> Result<Got, No> {
        let p = self.project(project)?;
        let one = |piece| {
            Ok(Got {
                pieces: vec![piece],
                diary: false,
            })
        };
        if let Some(kind) = ["goal", "instructions"].into_iter().find(|k| *k == item) {
            let text = str_of(&p, kind);
            if js::trim(text).is_empty() {
                return Err(No::Missing);
            }
            return one(Piece::new(kind, kind, By::Him).text(text));
        }
        if item == "memory" {
            let pieces: Vec<Piece> = lines(&p)
                .iter()
                .enumerate()
                .map(|(i, l)| Piece::new(format!("memory-{}", i + 1), "memory", By::Him).text(l))
                .collect();
            return if pieces.is_empty() {
                Err(No::Missing)
            } else {
                Ok(Got {
                    pieces,
                    diary: false,
                })
            };
        }
        if item.starts_with("doc:") {
            let (id, name, file) = self
                .documents(&p)
                .into_iter()
                .find(|(id, ..)| id == item)
                .ok_or(No::Missing)?;
            let piece = Piece::new(id, "document", By::Foreign)
                .title(name)
                .at(file.get("updatedAt"));
            let dir = self.dir()?;
            let long = sources::text_len(&dir, project, file).unwrap_or(0);
            if long > sources::MAX_TEXT {
                // Noevia itself reads no longer one, for nobody.
                return one(piece.state("too_long"));
            }
            if long > LONG_DOCUMENT && !alone {
                return Err(No::Alone);
            }
            return one(match sources::text(&dir, project, file) {
                Ok(text) if !text.is_empty() => piece.text(&text),
                // A picture, or a file that nothing could read.
                _ => piece.state("no_text"),
            });
        }
        let chat = item.strip_prefix("chat:").ok_or(No::Missing)?;
        let (id, meta) = self
            .chats(&p)?
            .into_iter()
            .find(|(id, _)| *id == chat)
            .ok_or(No::Missing)?;
        // First of all: whether it used the Diary is told by reading it.
        let long = transcript::stamp(self.data_dir, self.user, id)
            .is_ok_and(|[t, _]| t.is_some_and(|(_, len, _)| len > LONG_CHAT));
        if long && !alone {
            return Err(No::Alone);
        }
        // Known already: its messages aren't even read.
        let known = self.diary_chat(id);
        if known && !diary_on {
            return Err(No::DiaryOff);
        }
        let got = self.chat(id, meta, known)?;
        if got.diary && !diary_on {
            return Err(No::DiaryOff);
        }
        Ok(got)
    }

    fn chat(&self, id: &str, meta: &JValue, known: bool) -> Result<Got, No> {
        let now = transcript::read(self.data_dir, self.user, id).map_err(|e| match e {
            TranscriptError::InvalidChat => No::Missing,
            _ => No::Unavailable,
        })?;
        let diary = known || (self.used_diary_in)(id, &now.history) != Some(false);
        let his = if self.imported(id)? {
            By::Foreign
        } else {
            By::Him
        };
        let mut pieces = vec![Piece::new(format!("chat:{id}"), "chat", By::Foreign)
            .title(str_of(meta, "title"))
            .at(meta.get("updatedAt"))];
        if let JValue::Arr(messages) = &now.history {
            for (i, m) in messages.iter().enumerate() {
                if unrecorded(m) {
                    continue;
                }
                let by = match m.get("role").as_str() {
                    Some("user") => his,
                    Some("assistant") => By::Assistant,
                    _ => By::Foreign,
                };
                pieces.push(
                    Piece::new(format!("message-{}", i + 1), "message", by)
                        .text(str_of(m, "content"))
                        .at(m.get("at")),
                );
            }
        }
        Ok(Got { pieces, diary })
    }

    /// Whether a chat came from an import (`imported-chats.json`, [`crate::import`]). A list that can't be read: yes.
    fn imported(&self, chat: &str) -> Result<bool, No> {
        let file = self.dir()?.join("imported-chats.json");
        if std::fs::symlink_metadata(&file).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        {
            return Ok(false);
        }
        Ok(match store::read_json(&file) {
            Ok(Some(ledger)) => match ledger.get("chats") {
                JValue::Obj(all) => all
                    .iter()
                    .any(|(_, e)| e.get("chat").as_str().is_none_or(|c| c == chat)),
                _ => true,
            },
            _ => true,
        })
    }

    /// Every chat of his projects, with the project's id: where questions may wait.
    pub fn project_chats(&self) -> Result<Vec<(String, String)>, No> {
        let mut out = Vec::new();
        for p in self.visible()? {
            for (id, _) in self.chats(&p)? {
                out.push((str_of(&p, "id").to_owned(), id.to_owned()));
            }
        }
        Ok(out)
    }

    pub fn is_diary_chat(&self, id: &str) -> bool {
        self.diary_chat(id)
    }

    /// The code tasks of his projects, newest first, each with the question that waits in its journal, if one does.
    pub fn code_with_questions(&self) -> Result<Vec<(Piece, Option<JValue>)>, No> {
        let projects: HashSet<String> = self.names()?.into_iter().map(|(id, _)| id).collect();
        let jobs = journals::list(self.data_dir, self.user, Surface::Code, None, false)
            .map_err(|_| No::Unavailable)?;
        Ok(jobs
            .iter()
            .filter(|j| j.project_id.as_str().is_some_and(|p| projects.contains(p)))
            .filter_map(|j| Some((task(j.id.as_str()?, j), j.waits().map(|w| w.card()))))
            .collect())
    }

    pub fn code(&self) -> Result<Got, No> {
        let tasks = self.code_with_questions()?;
        Ok(Got {
            pieces: tasks.into_iter().map(|(piece, _)| piece).collect(),
            diary: false,
        })
    }

    /// One code task: its project, the task with its whole text, then what its model said last; and the question that
    /// waits in its journal.
    pub fn code_task(&self, id: &str) -> Result<(String, Vec<Piece>, Option<JValue>), No> {
        if !journals::valid_id(id) {
            return Err(No::Missing);
        }
        let path = self.dir()?.join("jobs").join(format!("{id}.jsonl"));
        let job = match journals::load(&path, id) {
            Loaded::Job(job) if job.kind.as_str() == Some(Surface::Code.kind()) => job,
            _ => return Err(No::Missing),
        };
        let project = job.project_id.as_str().unwrap_or("").to_owned();
        self.project(&project)?;
        // The whole request where it was kept; older tasks have only its beginning.
        let words = job.request.as_str().filter(|r| !r.is_empty());
        let words = words.unwrap_or_else(|| str_of(&job.checkpoint, "task"));
        let mut pieces = vec![task(id, &job).text(words)];
        let said = match &job.assistant_output {
            JValue::Str(s) => s.as_str(),
            other => str_of(other, "text"),
        };
        if !said.is_empty() {
            pieces.push(Piece::new("said", "message", By::Assistant).text(said));
        }
        if let Some(error) = job.error.as_str().filter(|e| !e.is_empty()) {
            pieces.push(Piece::new("error", "message", By::Foreign).text(error));
        }
        Ok((project, pieces, job.waits().map(|w| w.card())))
    }
}

fn task(id: &str, job: &Job) -> Piece {
    let words = str_of(&job.checkpoint, "task");
    let first: String = words
        .lines()
        .next()
        .unwrap_or("")
        .chars()
        .take(200)
        .collect();
    Piece::new(id, "code", By::Foreign)
        .title(&first)
        .at(&job.updated_at)
        .state(job.status.as_str().unwrap_or("unknown"))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const USER: &str = "11111111-2222-4333-8444-555555555555";

    /// A Diary tool runs between the first look at a chat and the reading of it.
    #[test]
    fn a_diary_call_that_comes_while_a_chat_is_read_still_counts() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("users").join(USER);
        std::fs::create_dir_all(&dir).unwrap();
        let projects = r#"{"projects":[{"id":"p","name":"P","chats":[{"id":"c-1","title":"T"}]}]}"#;
        std::fs::write(dir.join("projects.json"), projects).unwrap();
        let history = r#"{"history":[{"role":"assistant","content":"words"}]}"#;
        std::fs::write(dir.join("history-c-1.json"), history).unwrap();
        for (after, diary) in [(Some(false), false), (Some(true), true), (None, true)] {
            let reader = Reader {
                data_dir: root.path(),
                user: USER,
                diary: &Diary::Unknown,
                used_diary: &|_| false,
                used_diary_in: &|_, _| after,
            };
            let shut = reader.item("p", "chat:c-1", false, true);
            assert_eq!(shut.is_err(), diary, "{after:?}");
            assert!(!diary || shut == Err(No::DiaryOff));
            let open = reader.item("p", "chat:c-1", true, true).unwrap();
            assert_eq!((open.diary, open.pieces.len()), (diary, 2));
        }
    }
}
