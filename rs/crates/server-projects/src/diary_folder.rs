//! The Diary folder never becomes a project's files (sbstndalton/noevia#4557).
//!
//! A person can link a storage folder that is, or holds, the folder their Diary lives in. A refresh
//! copies a linked folder into the project, and a project's files go to whichever model answers its
//! chats, a cloud one too. So a refresh leaves the Diary folder out ([`Diary::keeps_out`]), and copies
//! an earlier version made, or that a newly chosen Diary folder now covers, go ([`drop_copies`]).
//! The storage itself is never changed here.

use crate::store::{self, StoreError};
use crate::{extract_queue, outbox, Ctx};
use js_json::JValue;
use std::collections::BTreeSet;

/// Where the account's Diary is in its storage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Diary {
    /// The Diary folder, normalised: that folder and everything in it.
    Folder(String),
    /// It cannot be told, or cannot be set apart from the rest.
    Unknown,
}

impl Diary {
    /// From the account's storage connection: its kind and its Diary folder. The rule is the one the
    /// storage file tools follow (crates/storage-tools `Guard`): only WebDAV and Nextcloud list paths
    /// from a root that holds the Diary folder; anything else, or a Diary folder at the root of the
    /// storage, cannot be set apart.
    pub fn of(kind: &str, folder: &str) -> Self {
        if !matches!(kind, "webdav" | "nextcloud") {
            return Self::Unknown;
        }
        match normalise(folder) {
            Some(root) if !root.is_empty() => Self::Folder(root),
            _ => Self::Unknown,
        }
    }

    /// Whether the file text search leaves this file out. A file the person uploaded came from no
    /// folder and is always searched. With [`Diary::Unknown`] every file from a linked folder is out.
    pub(crate) fn hides(&self, file: &JValue) -> bool {
        file.get("source").truthy()
            && match self {
                Self::Folder(root) => from_diary(file, root),
                Self::Unknown => true,
            }
    }

    /// Whether a refresh leaves this storage path out. [`Diary::Unknown`] leaves nothing out: there
    /// every linked folder would have to go, project folders included.
    pub(crate) fn keeps_out(&self, path: &str) -> bool {
        matches!(self, Self::Folder(root) if inside(path, root))
    }

    /// Whether `file` of `project` is a copy a refresh made of something in the Diary folder. The
    /// project's own folder is made by Noevia and holds its uploads, so its files stay even when
    /// somebody chose a Diary folder above it.
    pub(crate) fn copied(&self, project: &JValue, file: &JValue) -> bool {
        let Self::Folder(root) = self else {
            return false;
        };
        file.get("source").truthy() && from_diary(file, root) && !in_own_folder(project, file, root)
    }

    /// Whether the linked `folder` of `project` is itself in the Diary folder.
    pub(crate) fn keeps_out_folder(&self, project: &JValue, folder: &str) -> bool {
        self.keeps_out(folder) && project.get("projectFolder").as_str() != Some(folder)
    }
}

/// The file's own path decides; the linked folder is asked too, so a file renamed on its way in is
/// still known. No path at all counts as the Diary's.
fn from_diary(file: &JValue, root: &str) -> bool {
    [file.get("name"), file.get("source")]
        .iter()
        .any(|p| p.as_str().is_none_or(|p| inside(p, root)))
}

fn in_own_folder(project: &JValue, file: &JValue, root: &str) -> bool {
    let own = project.get("projectFolder").as_str().unwrap_or("");
    !own.is_empty() && inside(own, root) && file.get("source").as_str() == Some(own)
}

/// A path as it is compared: outer slashes off, the storage path rule applied, ASCII lower case.
fn normalise(path: &str) -> Option<String> {
    storage_path::safe_relative_path(path.trim_matches('/'))
        .ok()
        .map(|p| p.to_ascii_lowercase())
}

/// Whether `path` is `root` or in it, folder name by folder name. A path the storage rule refuses
/// counts as inside. An accented letter has two spellings in bytes, so a folder name with one matches
/// every name with one.
fn inside(path: &str, root: &str) -> bool {
    normalise(path).filter(|p| !p.is_empty()).is_none_or(|p| {
        let mut names = p.split('/');
        root.split('/').all(|r| {
            names
                .next()
                .is_some_and(|n| n == r || (!n.is_ascii() && !r.is_ascii()))
        })
    })
}

/// The name of a file's stored text, when it is one Noevia gives.
fn text_ref(file: &JValue) -> Option<String> {
    file.get("textRef")
        .as_str()
        .filter(|r| r.len() == 64 && r.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
        .map(str::to_owned)
}

/// Takes the Diary copies out of every project of the account, with their stored text, waiting
/// extraction and index entries. Answers how many went. Nothing in the storage is touched.
pub fn drop_copies(ctx: Ctx<'_>, diary: &Diary) -> Result<usize, StoreError> {
    if *diary == Diary::Unknown {
        return Ok(0);
    }
    let dir = store::user_dir(ctx.data_dir, ctx.user_id)?;
    if !dir.join(store::PROJECTS_FILE).exists() {
        return Ok(0);
    }
    let (gone, texts) = store::update(&dir, ctx.switch, |projects| {
        let mut gone: Vec<(String, String)> = Vec::new();
        let mut texts: Vec<(String, String)> = Vec::new();
        for p in projects.iter_mut() {
            let JValue::Arr(files) = p.get("files").clone() else {
                continue;
            };
            let (out, kept): (Vec<JValue>, Vec<JValue>) =
                files.into_iter().partition(|f| diary.copied(p, f));
            if out.is_empty() {
                continue;
            }
            let id = p.get("id").as_str().unwrap_or("").to_owned();
            let names: Vec<String> = out
                .iter()
                .filter_map(|f| f.get("name").as_str().map(str::to_owned))
                .filter(|n| !kept.iter().any(|k| k.get("name").as_str() == Some(n)))
                .collect();
            if let JValue::Arr(assets) = p.get("assets").clone() {
                let left = assets
                    .into_iter()
                    .filter(|a| {
                        a.get("sourceName")
                            .as_str()
                            .is_none_or(|s| !names.iter().any(|n| n == s))
                    })
                    .collect();
                store::set(p, "assets", JValue::Arr(left));
            }
            store::set(p, "files", JValue::Arr(kept));
            texts.extend(out.iter().filter_map(text_ref).map(|r| (id.clone(), r)));
            gone.extend(names.into_iter().map(|n| (id.clone(), n)));
        }
        let changed = !gone.is_empty() || !texts.is_empty();
        ((gone, texts), changed)
    })?;
    if gone.is_empty() && texts.is_empty() {
        return Ok(0);
    }
    // As a refresh does it: what no file points at any more goes, against the list as saved.
    store::update(&dir, ctx.switch, |projects| {
        let used: BTreeSet<String> = projects
            .iter()
            .filter_map(|p| match p.get("files") {
                JValue::Arr(files) => Some(files),
                _ => None,
            })
            .flatten()
            .filter_map(text_ref)
            .collect();
        for (project, reference) in texts.iter().filter(|(_, r)| !used.contains(r)) {
            crate::lifecycle::remove_text(&dir, project, reference);
        }
        for p in projects.iter_mut() {
            if gone.iter().any(|(id, _)| p.get("id").as_str() == Some(id)) {
                crate::files::prune_documents(&dir, p);
                crate::files::prune_uploads(&dir, p, ctx.now_ms);
            }
        }
        ((), true)
    })?;
    for (project, name) in &gone {
        if extract_queue::pending(&dir, project, name).is_some() {
            let _ = extract_queue::clear(&dir, project, name);
        }
    }
    let jobs: Vec<outbox::Job<'_>> = gone
        .iter()
        .map(|(project, name)| outbox::Job {
            kind: "unindex",
            project,
            file: Some(name),
            payload: None,
        })
        .collect();
    if let Err(e) = outbox::enqueue(&dir, &jobs, ctx.now_ms) {
        eprintln!("noevia-server: index outbox write failed for a Diary clean-up: {e:?}");
    }
    Ok(gone.len())
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
mod tests {
    use super::*;

    const USER: &str = "dddddddd-4444-4ddd-8ddd-dddddddddddd";

    fn file(name: &str, source: &str) -> JValue {
        JValue::obj([
            ("name", JValue::from(name)),
            ("source", JValue::from(source)),
        ])
    }

    #[test]
    fn a_path_is_in_the_folder_name_by_name() {
        let d = Diary::of("nextcloud", " Notes//Diary/ ");
        for p in [
            "Notes/Diary",
            "NOTES/diary/a.md",
            "/Notes/Diary/a.md/",
            "Notes\\Diary\\a.md",
            "Notes/./Diary/a.md",
            "../Notes/a.md",
            "",
        ] {
            assert!(d.keeps_out(p), "{p}");
        }
        for p in [
            "Notes",
            "Notes/Diary-tips.md",
            "Notes/plan.md",
            "x/Notes/Diary/a.md",
        ] {
            assert!(!d.keeps_out(p), "{p}");
        }
        // Two spellings of one letter, and only where the letter is.
        let d = Diary::of("webdav", "Mine/Tageb\u{fc}cher");
        assert!(d.keeps_out("mine/Tagebu\u{308}cher/a.md"));
        assert!(!d.keeps_out("Mine/Work/Caf\u{e9}.md") && !d.keeps_out("Caf\u{e9}/a.md"));
        // Where it cannot be told a refresh goes on as before; the search hides every linked file.
        for (kind, folder) in [("webdav", ""), ("nextcloud", "../x"), ("s3", "Notes/Diary")] {
            let d = Diary::of(kind, folder);
            assert_eq!(d, Diary::Unknown);
            assert!(!d.keeps_out("Notes/Diary/a.md") && d.hides(&file("a.md", "Notes")));
        }
    }

    #[test]
    fn copies_go_with_their_text_and_everything_else_stays() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("users").join(USER);
        let (entry, shared) = ("a".repeat(64), "b".repeat(64));
        let texts = dir.join("project-sources").join("p1");
        std::fs::create_dir_all(&texts).unwrap();
        for r in [&entry, &shared] {
            std::fs::write(texts.join(format!("{r}.txt")), "made up").unwrap();
        }
        let projects = serde_json::json!({"projects":[
            {"id":"p1","projectFolder":"noevia projects/p1","files":[
                {"name":"Notes/plan.md","source":"Notes","textRef":shared},
                {"name":"Notes/Diary/a.md","source":"Notes","textRef":entry},
                {"name":"Notes/Diary/b.md","source":"Notes","textRef":shared},
                {"name":"Notes/Diary/upload.md","content":"an upload with an odd name"},
            ],"assets":[{"id":"i1","sourceName":"Notes/Diary/a.md"},{"id":"i2"}]},
            {"id":"p2","projectFolder":"Notes/Diary/p2","files":[
                {"name":"Notes/Diary/p2/Text/own.md","source":"Notes/Diary/p2","content":"its own upload"},
            ]},
        ]});
        std::fs::write(dir.join(store::PROJECTS_FILE), projects.to_string()).unwrap();
        extract_queue::enqueue(&dir, "p1", "Notes/Diary/a.md", "h", "v", None, 1).unwrap();
        let ctx = Ctx {
            data_dir: root.path(),
            user_id: USER,
            switch: server_store::RustProjects::owned(),
            now_ms: 1_700_000_000_000,
        };
        assert_eq!(drop_copies(ctx, &Diary::Unknown).unwrap(), 0);
        let diary = Diary::of("webdav", "Notes/Diary");
        assert_eq!(drop_copies(ctx, &diary).unwrap(), 2);
        let list = store::read(&dir).unwrap();
        let names = |id: &str| match store::find(&list, id).unwrap().get("files") {
            JValue::Arr(f) => f
                .iter()
                .map(|f| f.get("name").as_str().unwrap().to_owned())
                .collect::<Vec<_>>(),
            _ => panic!(),
        };
        assert_eq!(names("p1"), ["Notes/plan.md", "Notes/Diary/upload.md"]);
        assert_eq!(names("p2"), ["Notes/Diary/p2/Text/own.md"]);
        assert!(
            !texts.join(format!("{entry}.txt")).exists(),
            "its text is gone"
        );
        assert!(
            texts.join(format!("{shared}.txt")).exists(),
            "another file still has this one"
        );
        let assets = store::find(&list, "p1").unwrap().get("assets").clone();
        assert!(!js_json::stringify(&assets).unwrap().contains("i1"));
        assert!(extract_queue::pending(&dir, "p1", "Notes/Diary/a.md").is_none());
        let jobs = outbox::pending_rag(&dir, false).unwrap();
        assert_eq!(jobs.len(), 2, "both leave the index");
        assert_eq!(drop_copies(ctx, &diary).unwrap(), 0, "nothing left to do");
    }
}
