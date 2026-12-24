//! The Diary folder never becomes a project's files (sbstndalton/noevia#4557).
//!
//! A person can link a storage folder that is, or holds, the folder their Diary lives in. A refresh
//! copies a linked folder into the project, and a project's files go to whichever model answers its
//! chats, a cloud one too. So a refresh leaves the Diary folder out ([`Diary::keeps_out`]), and copies
//! an earlier version made, or that a newly chosen Diary folder now covers, go ([`drop_copies`]).
//! Folders that were the Diary folder before stay out the same way (noevia#4540).
//! The storage itself is never changed here.

use crate::uploads_ingest::GROUPS;
use crate::{extract_queue, outbox, store, Ctx};
use js_json::JValue;
use std::collections::BTreeSet;
use unicode_normalization::UnicodeNormalization;

/// Where the account's Diary is in its storage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Diary {
    /// The Diary folder, normalised: that folder and everything in it. Empty: the Diary has no folder of its
    /// own there, so everything in the storage may be the Diary's (S3, or a Diary at the top; #4565).
    /// The present one is first; the others were it before and are as private.
    Folders(Vec<String>),
    /// There is no storage a folder could be linked from.
    Unknown,
}

impl Diary {
    /// From the account's storage connection: its kind and its Diary folder. The rule is the one the
    /// storage file tools follow (crates/storage-tools `Guard`): only WebDAV and Nextcloud list paths
    /// from a root that holds the Diary folder; on S3 every path lies under the Diary's root.
    pub fn of(kind: &str, folder: &str) -> Self {
        match kind {
            "webdav" | "nextcloud" => Self::Folders(vec![normalise(folder).unwrap_or_default()]),
            "s3" => Self::Folders(vec![String::new()]),
            _ => Self::Unknown,
        }
    }

    /// With what the Diary's former places close below the present address (server-store `Former::shut`). One that names
    /// no folder closes everything.
    pub fn and_former<'a>(mut self, former: impl IntoIterator<Item = &'a str>) -> Self {
        if let Self::Folders(roots) = &mut self {
            roots.extend(
                former
                    .into_iter()
                    .map(|f| normalise(f).unwrap_or_default()),
            );
        }
        self
    }

    /// Whether a former place of the Diary closes the whole storage, though the present folder is its own.
    pub(crate) fn everywhere_before(&self) -> bool {
        !self.everywhere() && self.roots().iter().any(String::is_empty)
    }

    fn roots(&self) -> &[String] {
        match self {
            Self::Folders(roots) => roots,
            Self::Unknown => &[],
        }
    }

    /// Whether the Diary has no folder of its own in the storage.
    pub(crate) fn everywhere(&self) -> bool {
        self.roots().first().is_some_and(String::is_empty)
    }

    /// Whether the file text search leaves this file out. A file the person uploaded came from no
    /// folder and is always searched. With [`Diary::Unknown`] every file from a linked folder is out.
    pub(crate) fn hides(&self, file: &JValue) -> bool {
        file.get("source").truthy()
            && (*self == Self::Unknown || self.roots().iter().any(|root| from_diary(file, root)))
    }

    /// Whether this storage path is the Diary's, or may be.
    pub(crate) fn keeps_out(&self, path: &str) -> bool {
        self.roots().iter().any(|root| inside(path, root))
    }

    /// Whether a refresh of `project` leaves this path of its storage out: what is in the Diary folder, but
    /// for the project's own uploads ([`own_upload`]).
    pub(crate) fn leaves_out(&self, project: &JValue, path: &str) -> bool {
        self.roots()
            .iter()
            .any(|root| inside(path, root) && !own_upload(project, path, root))
    }

    /// Whether `file` of `project` is a copy a refresh made of something in the Diary folder.
    pub(crate) fn copied(&self, project: &JValue, file: &JValue) -> bool {
        file.get("source").truthy()
            && self.roots().iter().any(|root| {
                from_diary(file, root)
                    && !(file.get("source").as_str() == project.get("projectFolder").as_str()
                        && file
                            .get("name")
                            .as_str()
                            .is_some_and(|n| own_upload(project, n, root)))
            })
    }

    /// Whether the linked `folder` of `project` is itself in the Diary folder. The project's own folder is
    /// still looked into, for its uploads.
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

/// Whether `path` is in the project's own folder, the one Noevia makes and puts its uploads into, although
/// somebody chose a Diary folder above it. When the Diary folder IS that folder, only the folders Noevia
/// sorts uploads into count: the rest of it is the Diary.
fn own_upload(project: &JValue, path: &str, root: &str) -> bool {
    let own = project.get("projectFolder").as_str().unwrap_or("");
    let known = normalise(path).is_some_and(|p| !p.is_empty());
    // A project folder the storage rule refuses, or the top of the storage, is no folder of its own.
    if normalise(own).is_none_or(|o| o.is_empty())
        || !known
        || !inside(own, root)
        || !inside(path, &normalise(own).unwrap_or_default())
    {
        return false;
    }
    let depth = root.split('/').filter(|n| !n.is_empty()).count();
    let own_is_diary = normalise(own).is_some_and(|o| o.split('/').count() == depth);
    !own_is_diary
        || normalise(path).is_some_and(|p| {
            p.split('/')
                .nth(depth)
                .is_some_and(|group| GROUPS.iter().any(|g| g.eq_ignore_ascii_case(group)))
        })
}

/// A path as it is compared: the storage path rule, no spaces at the end of a folder name, one spelling of
/// each accented letter, lower case.
fn normalise(path: &str) -> Option<String> {
    let path = storage_path::safe_relative_path(path.trim_matches('/')).ok()?;
    let names: Vec<&str> = path.split('/').map(str::trim_end).collect();
    Some(names.join("/").nfc().collect::<String>().to_lowercase())
}

/// Whether `path` is `root` (normalised) or in it. A path the storage rule refuses counts as inside.
fn inside(path: &str, root: &str) -> bool {
    root.is_empty()
        || normalise(path).filter(|p| !p.is_empty()).is_none_or(|p| {
            p.strip_prefix(root)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
}

/// The name of a file's stored text, when it is one Noevia gives.
fn text_ref(file: &JValue) -> Option<String> {
    file.get("textRef")
        .as_str()
        .filter(|r| r.len() == 64 && r.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
        .map(str::to_owned)
}

/// Takes the Diary copies out of every project of the account, with their stored text, originals, waiting
/// extraction and index entries. Answers how many went. Nothing in the storage is touched.
///
/// All of it happens under the one lock, and the list is saved last: whatever fails or stops before that
/// leaves the copies listed, so the next run finds them again. Their index entries are asked away first,
/// and nothing changes when that can't be written down.
pub fn drop_copies(ctx: Ctx<'_>, diary: &Diary) -> Result<usize, String> {
    if *diary == Diary::Unknown {
        return Ok(0);
    }
    let dir = store::user_dir(ctx.data_dir, ctx.user_id).map_err(|e| format!("{e:?}"))?;
    if !dir.join(store::PROJECTS_FILE).exists() {
        return Ok(0);
    }
    store::update(&dir, ctx.switch, |projects| {
        let mut went = 0;
        // (project, name, whether an upload of that name stays)
        let mut names: Vec<(String, String, bool)> = Vec::new();
        let mut texts: Vec<(String, String)> = Vec::new();
        let mut touched: Vec<usize> = Vec::new();
        for (at, p) in projects.iter_mut().enumerate() {
            let JValue::Arr(files) = p.get("files").clone() else {
                continue;
            };
            let (out, kept): (Vec<JValue>, Vec<JValue>) =
                files.into_iter().partition(|f| diary.copied(p, f));
            if out.is_empty() {
                continue;
            }
            let id = p.get("id").as_str().unwrap_or("").to_owned();
            went += out.len();
            touched.push(at);
            texts.extend(out.iter().filter_map(text_ref).map(|r| (id.clone(), r)));
            names.extend(out.iter().filter_map(|f| f.get("name").as_str()).map(|n| {
                let stays = kept.iter().any(|k| k.get("name").as_str() == Some(n));
                (id.clone(), n.to_owned(), stays)
            }));
            if let JValue::Arr(assets) = p.get("assets").clone() {
                let left = assets
                    .into_iter()
                    .filter(|a| {
                        a.get("sourceName").as_str().is_none_or(|s| {
                            !names
                                .iter()
                                .any(|(q, n, stays)| *q == id && n == s && !stays)
                        })
                    })
                    .collect();
                store::set(p, "assets", JValue::Arr(left));
            }
            store::set(p, "files", JValue::Arr(kept));
        }
        if went == 0 {
            return (Ok(0), false);
        }
        // An upload that shares the name is read into the index again: the copy's rows are under it.
        let jobs: Vec<outbox::Job<'_>> = names
            .iter()
            .map(|(project, name, stays)| outbox::Job {
                kind: if *stays { "index" } else { "unindex" },
                project,
                file: Some(name),
                payload: None,
            })
            .collect();
        if let Err(e) = outbox::enqueue(&dir, &jobs, ctx.now_ms) {
            return (
                Err(format!("the search index could not be told: {e:?}")),
                false,
            );
        }
        for (project, name, _) in names.iter().filter(|(_, _, stays)| !stays) {
            if extract_queue::pending(&dir, project, name).is_some() {
                let _ = extract_queue::clear(&dir, project, name);
            }
        }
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
        for at in touched {
            if let Some(p) = projects.get_mut(at) {
                crate::files::prune_documents(&dir, p);
                crate::files::prune_uploads(&dir, p, ctx.now_ms);
            }
        }
        (Ok(went), true)
    })
    .map_err(|e| format!("{e:?}"))?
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
        assert!(!Diary::of("webdav", "Tageb\u{fc}cher").keeps_out("B\u{fc}ro/plan.md"));
        assert!(Diary::of("webdav", "TAGEB\u{dc}CHER").keeps_out("Tageb\u{fc}cher/a.md"));
        // A space at the end of a folder name.
        assert!(
            Diary::of("webdav", "Diary ").keeps_out("Diary /a.md")
                && Diary::of("webdav", "A /Diary").keeps_out("A /Diary/x")
        );
        // No folder of its own: everything may be the Diary's.
        for (kind, folder) in [
            ("webdav", ""),
            ("nextcloud", "/"),
            ("nextcloud", "../x"),
            ("s3", "Notes/Diary"),
        ] {
            let d = Diary::of(kind, folder);
            assert!(
                d.everywhere() && d.keeps_out("Work/a.md") && d.hides(&file("a.md", "Work")),
                "{kind} {folder}"
            );
        }
        for kind in ["local", ""] {
            assert_eq!(Diary::of(kind, "Notes"), Diary::Unknown);
        }
        assert!(!Diary::of("webdav", "Notes").everywhere());
    }

    #[test]
    fn without_a_folder_of_its_own_linked_copies_go_and_the_projects_own_folder_stays() {
        let (root, dir) = account(
            serde_json::json!({"projects":[{"id":"p1","projectFolder":"noevia projects/p1","files":[
            {"name":"Work/plan.md","source":"Work","content":"may be anything"},
            {"name":"noevia projects/p1/Text/up.md","source":"noevia projects/p1","content":"upload"},
            {"name":"upload.md","content":"upload"}]}]}),
        );
        for kind in ["local", ""] {
            assert_eq!(drop_copies(at(root.path()), &Diary::of(kind, "")), Ok(0));
        }
        assert_eq!(
            drop_copies(at(root.path()), &Diary::of("s3", "diary")),
            Ok(1)
        );
        assert_eq!(
            listed(&dir),
            [
                "noevia projects/p1/Text/up.md from noevia projects/p1",
                "upload.md from -"
            ]
        );
        // A project folder of one name is no Diary folder either: what is loose in it stays.
        let (root, dir) = account(
            serde_json::json!({"projects":[{"id":"p1","projectFolder":"p1","files":[
            {"name":"p1/plan.md","source":"p1","content":"loose"}]}]}),
        );
        assert_eq!(
            drop_copies(at(root.path()), &Diary::of("webdav", "")),
            Ok(0)
        );
        assert_eq!(listed(&dir), ["p1/plan.md from p1"]);
    }

    #[test]
    fn a_folder_that_was_the_diary_folder_before_is_as_private_as_the_present_one() {
        let d = Diary::of("webdav", "New").and_former(["Old/Diary"]);
        for p in ["New/a.md", "Old/Diary", "old/diary/2031/a.md"] {
            assert!(d.keeps_out(p) && d.hides(&file(p, "Old")), "{p}");
        }
        assert!(!d.everywhere() && !d.keeps_out("Old/plan.md") && !d.keeps_out("Work/a.md"));
        for all in ["", "../x"] {
            let d = Diary::of("webdav", "New").and_former([all]);
            assert!(d.everywhere_before() && !d.everywhere() && d.keeps_out("Work/a.md"), "{all}");
        }
        assert!(!d.everywhere_before());
        // Without a folder of its own the Diary may be anywhere, whatever was before.
        assert!(Diary::of("s3", "").and_former(["Old"]).everywhere());
        assert_eq!(Diary::of("local", "").and_former(["Old"]), Diary::Unknown);
        // Copies go from both; an upload in the project's own folder stays, wherever that is.
        let (root, dir) = account(
            serde_json::json!({"projects":[{"id":"p1","projectFolder":"Old/Diary/p1","files":[
            {"name":"Old/Diary/a.md","source":"Old","content":"made-up entry"},
            {"name":"New/b.md","source":"New","content":"made-up entry"},
            {"name":"Old/plan.md","source":"Old","content":"plan"},
            {"name":"Old/Diary/p1/Text/up.md","source":"Old/Diary/p1","content":"upload"}]}]}),
        );
        assert_eq!(drop_copies(at(root.path()), &d), Ok(2));
        assert_eq!(
            listed(&dir),
            [
                "Old/plan.md from Old",
                "Old/Diary/p1/Text/up.md from Old/Diary/p1"
            ]
        );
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

    fn account(projects: serde_json::Value) -> (tempfile::TempDir, std::path::PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("users").join(USER);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(store::PROJECTS_FILE), projects.to_string()).unwrap();
        (root, dir)
    }
    fn at(root: &std::path::Path) -> Ctx<'_> {
        Ctx {
            data_dir: root,
            user_id: USER,
            switch: server_store::RustProjects::owned(),
            now_ms: 1_700_000_000_000,
        }
    }
    fn listed(dir: &std::path::Path) -> Vec<String> {
        let list = store::read(dir).unwrap();
        let JValue::Arr(files) = store::find(&list, "p1").unwrap().get("files").clone() else {
            panic!()
        };
        files
            .iter()
            .map(|f| {
                let of = |k: &str| f.get(k).as_str().unwrap_or("-").to_owned();
                format!("{} from {}", of("name"), of("source"))
            })
            .collect()
    }

    #[test]
    fn nothing_changes_until_the_index_was_told_and_the_next_run_does_it() {
        let (root, dir) = account(serde_json::json!({"projects":[{"id":"p1","files":[
            {"name":"Notes/Diary/a.md","source":"Notes","content":"made up"}]}]}));
        let diary = Diary::of("webdav", "Notes/Diary");
        let before = std::fs::read(dir.join(store::PROJECTS_FILE)).unwrap();
        std::fs::create_dir(dir.join(outbox::OUTBOX_FILE)).unwrap();
        assert!(drop_copies(at(root.path()), &diary).is_err());
        assert_eq!(
            std::fs::read(dir.join(store::PROJECTS_FILE)).unwrap(),
            before
        );
        std::fs::remove_dir(dir.join(outbox::OUTBOX_FILE)).unwrap();
        assert_eq!(drop_copies(at(root.path()), &diary), Ok(1));
        assert!(listed(&dir).is_empty());
        let jobs = outbox::pending_rag(&dir, false).unwrap();
        assert_eq!(jobs.len(), 1);
    }

    #[test]
    fn a_copy_goes_and_an_upload_of_the_same_name_stays_and_is_indexed_again() {
        let (root, dir) = account(serde_json::json!({"projects":[{"id":"p1","files":[
            {"name":"Notes/Diary/a.md","source":"Notes","content":"made up"},
            {"name":"Notes/Diary/a.md","content":"an upload"}],
            "assets":[{"id":"i1","sourceName":"Notes/Diary/a.md"}]}]}));
        extract_queue::enqueue(&dir, "p1", "Notes/Diary/a.md", "h", "v", None, 1).unwrap();
        assert_eq!(
            drop_copies(at(root.path()), &Diary::of("webdav", "Notes/Diary")),
            Ok(1)
        );
        assert_eq!(listed(&dir), ["Notes/Diary/a.md from -"]);
        let db = rusqlite::Connection::open(dir.join(outbox::OUTBOX_FILE)).unwrap();
        let kinds: Vec<String> = db
            .prepare("SELECT kind FROM jobs")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(kinds, ["index"]);
        assert!(extract_queue::pending(&dir, "p1", "Notes/Diary/a.md").is_some());
    }

    #[test]
    fn a_project_folder_that_names_no_folder_holds_nothing() {
        for own in ["", "/", "../x", "./p1"] {
            let project = JValue::obj([("projectFolder", JValue::from(own))]);
            for diary in [
                Diary::of("webdav", "Notes/Diary"),
                Diary::of("webdav", ""),
                Diary::of("s3", ""),
            ] {
                assert!(diary.leaves_out(&project, "Notes/Diary/a.md"), "{own}");
                assert!(diary.leaves_out(&project, "Notes/Diary/Text/a.md"), "{own}");
            }
        }
    }

    #[test]
    fn a_project_folder_that_is_the_diary_folder_keeps_its_uploads_only() {
        let (root, dir) = account(
            serde_json::json!({"projects":[{"id":"p1","projectFolder":"Cowork/Diary","files":[
            {"name":"Cowork/Diary/2031-01.md","source":"Cowork/Diary","content":"made-up entry"},
            {"name":"Cowork/Diary/2031/Text/x.md","source":"Cowork/Diary","content":"made-up entry"},
            {"name":"Cowork/Diary/Text/up.md","source":"Cowork/Diary","content":"upload"},
            {"name":"Cowork/Diary/Text/linked.md","source":"Cowork","content":"by way of a linked folder"}]}]}),
        );
        assert_eq!(
            drop_copies(at(root.path()), &Diary::of("webdav", "cowork/diary")),
            Ok(3)
        );
        assert_eq!(listed(&dir), ["Cowork/Diary/Text/up.md from Cowork/Diary"]);
    }
}
