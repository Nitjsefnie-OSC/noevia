//! The read side of the graph: bounded context for a chat prompt (noevia#3488, slice 2).
//!
//! Given one user's graph root and the current chat (or project), [`GraphReader::read_context`]
//! returns, in this order:
//!
//! 1. the current page;
//! 2. its **direct links**: pages named by its `[[links]]`, `#tags`, and `project::` / `tags::`
//!    values, resolved to files with the writer's name rules (case-insensitive), by file name;
//! 3. its **backlinks**: pages (and journals) that link to it;
//! 4. **today's journal**.
//!
//! Each page comes as a title, its **user-written blocks** first, then the blocks Noevia wrote
//! (`noevia-owned::`), cut to the limits. A Noevia block's user children and the page properties
//! Noevia does not own count as the user's. The text is untrusted user content: the caller
//! frames it as such before it reaches a model.
//!
//! # Trust: `noevia_blocks` is a position, not an author
//!
//! [`ContextPage::noevia_blocks`] only says where a block sits: under a `noevia-owned::` line.
//! It does **not** say who wrote it, because a user can type a `noevia-owned::` line into any
//! page, and anyone who can write to the graph folder (the outliner, a sync client, a shared
//! graph) can too. A page's title (the `title::` property and the file name) is just as free.
//! The prompt builder (slice 3) must therefore treat **both lists and the titles as untrusted
//! text**: escape or fence them in the prompt, never place them where a model could read them as
//! instructions, and never give them more trust because they sit in `noevia_blocks`.
//!
//! # Limits ([`ReadLimits`], all configurable, all clamped to hard ceilings)
//!
//! - at most [`DEFAULT_MAX_PAGES`] pages (12), the current page and the journal included;
//! - at most [`DEFAULT_MAX_PAGE_BYTES`] (8 KiB) of title and blocks per page, and
//!   [`DEFAULT_MAX_TOTAL_BYTES`] (32 KiB) over all pages. The journal's share is set aside before
//!   links and backlinks are filled, so a graph with many links cannot push it out;
//! - a page file over [`DEFAULT_MAX_FILE_BYTES`] (1 MiB) or not UTF-8 is skipped, and only the
//!   first [`DEFAULT_MAX_READ_BYTES`] (64 KiB) of a page are parsed;
//! - **backlink scan cost**: finding backlinks (and the page of a chat by its id) reads the
//!   first [`DEFAULT_SCAN_HEAD_BYTES`] (8 KiB) of at most [`DEFAULT_MAX_SCAN_FILES`] (1000) page
//!   files and as many journals (newest first), so a read costs at most about 2 x 8 MiB of reads
//!   with the defaults, whatever the graph's size. Pages are scanned in file-name order
//!   (case-insensitive): past the cap, a page is neither found nor a backlink, and
//!   [`GraphContext::scan_truncated`] says so. Links written after the first 8 KiB of a page are
//!   not seen either.
//!
//! - **listing cost**: a folder is listed up to [`DEFAULT_MAX_LIST_ENTRIES`] (50 000) directory
//!   entries (hard ceiling [`CEILING_MAX_LIST_ENTRIES`]); past that the listing stops,
//!   [`GraphContext::scan_truncated`] is set, and which files lie past the stop is up to the
//!   file system (a directory has no order), so only a graph below the cap is read
//!   deterministically.
//!
//! Everything is deterministic (for a graph below the listing cap): the same graph and limits give the same output. Direct links and
//! backlinks are sorted by file name (case-insensitive); backlinks from pages come before those
//! from journals, which are newest first.
//!
//! # Backlinks
//!
//! A page is a backlink when any of its text links to the current page. A journal is one only
//! when a block the **user** wrote links to it: Noevia's own journal entries (a `[[chat]]` line
//! per chat) would otherwise fill the slots with day listings.
//!
//! # Read-only, tenant-isolated
//!
//! The reader never writes, creates a folder or takes the writer's lock. Paths are the
//! writer's: `pages/<stem>.md` and `journals/<stem>.md` under the canonical root; a symlinked
//! root is refused ([`GraphError::RootInvalid`]); a symlinked folder, a symlink, a hard-linked
//! file, a folder in place of a file, an unreadable file, an oversized file and a file that is not
//! UTF-8 are skipped (counted in [`GraphContext::skipped`]) instead of failing the read. Errors
//! carry kinds only.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;

use crate::doc::{self, Doc};
use crate::fs::{self, Folder};
use crate::{date, names, GraphError, Kind};

/// Default most pages in a context (the current page and the journal included).
pub const DEFAULT_MAX_PAGES: usize = 12;
/// Default most bytes of title and blocks per page.
pub const DEFAULT_MAX_PAGE_BYTES: usize = 8 * 1024;
/// Default most bytes of title and blocks over all pages.
pub const DEFAULT_MAX_TOTAL_BYTES: usize = 32 * 1024;
/// Default most page files (and, separately, journals) read by the backlink scan.
pub const DEFAULT_MAX_SCAN_FILES: usize = 1000;
/// Default most directory entries read when a folder is listed. Past it the listing stops (and
/// [`GraphContext::scan_truncated`] says so), so a folder of millions of files cannot exhaust
/// memory.
pub const DEFAULT_MAX_LIST_ENTRIES: usize = 50_000;
/// Default bytes read from the head of each scanned file.
pub const DEFAULT_SCAN_HEAD_BYTES: usize = 8 * 1024;
/// Default largest page file that is read at all.
pub const DEFAULT_MAX_FILE_BYTES: u64 = 1024 * 1024;
/// Default bytes of an included page that are parsed.
pub const DEFAULT_MAX_READ_BYTES: usize = 64 * 1024;

/// Hard ceilings: a configured limit above one of these is lowered to it.
pub const CEILING_MAX_PAGES: usize = 64;
pub const CEILING_MAX_PAGE_BYTES: usize = 256 * 1024;
pub const CEILING_MAX_TOTAL_BYTES: usize = 1024 * 1024;
pub const CEILING_MAX_SCAN_FILES: usize = 10_000;
pub const CEILING_MAX_LIST_ENTRIES: usize = 200_000;
pub const CEILING_SCAN_HEAD_BYTES: usize = 64 * 1024;
pub const CEILING_MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
pub const CEILING_MAX_READ_BYTES: usize = 256 * 1024;

/// A page that would get fewer bytes than this is left out rather than shown as a stub.
const MIN_PAGE_BYTES: usize = 64;
/// A longest title kept.
const MAX_TITLE_BYTES: usize = 120;
/// A link name longer than this is not a page name.
const MAX_LINK_BYTES: usize = 240;
/// Candidate pages tried per slot before giving up (skipped files cost a read each).
const ATTEMPTS_PER_PAGE: usize = 4;
/// Page properties Noevia owns (the rest of a page's preamble is the user's).
const NOEVIA_PROPS: [&str; 8] = [
    "title",
    "type",
    "noevia-chat",
    "noevia-project",
    "project",
    "tags",
    "created",
    "updated",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadLimits {
    pub max_pages: usize,
    pub max_page_bytes: usize,
    pub max_total_bytes: usize,
    /// Most page files, and most journals, read by the backlink scan.
    pub max_scan_files: usize,
    /// Most directory entries read when a folder is listed (hard cap on the listing).
    pub max_list_entries: usize,
    /// Bytes read from the head of each scanned file.
    pub scan_head_bytes: usize,
    /// A page file larger than this is skipped.
    pub max_file_bytes: u64,
    /// Bytes of an included page that are parsed.
    pub max_read_bytes: usize,
}

impl Default for ReadLimits {
    fn default() -> Self {
        ReadLimits {
            max_pages: DEFAULT_MAX_PAGES,
            max_page_bytes: DEFAULT_MAX_PAGE_BYTES,
            max_total_bytes: DEFAULT_MAX_TOTAL_BYTES,
            max_scan_files: DEFAULT_MAX_SCAN_FILES,
            max_list_entries: DEFAULT_MAX_LIST_ENTRIES,
            scan_head_bytes: DEFAULT_SCAN_HEAD_BYTES,
            max_file_bytes: DEFAULT_MAX_FILE_BYTES,
            max_read_bytes: DEFAULT_MAX_READ_BYTES,
        }
    }
}

impl ReadLimits {
    /// The limits with every value lowered to its hard ceiling.
    pub fn clamped(self) -> ReadLimits {
        ReadLimits {
            max_pages: self.max_pages.min(CEILING_MAX_PAGES),
            max_page_bytes: self.max_page_bytes.min(CEILING_MAX_PAGE_BYTES),
            max_total_bytes: self.max_total_bytes.min(CEILING_MAX_TOTAL_BYTES),
            max_scan_files: self.max_scan_files.min(CEILING_MAX_SCAN_FILES),
            max_list_entries: self.max_list_entries.min(CEILING_MAX_LIST_ENTRIES),
            scan_head_bytes: self.scan_head_bytes.min(CEILING_SCAN_HEAD_BYTES),
            max_file_bytes: self.max_file_bytes.min(CEILING_MAX_FILE_BYTES),
            max_read_bytes: self.max_read_bytes.min(CEILING_MAX_READ_BYTES),
        }
    }
}

/// The page the context is built around.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// A chat by its id (the writer finds its page by the id's hash). `title` is a hint: the
    /// page under that name is tried first, which finds it even in a graph larger than the scan.
    Chat { id: String, title: Option<String> },
    /// A project by its id, with an optional name hint.
    Project { id: String, name: Option<String> },
    /// Any page by name (case-insensitive).
    Page { name: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Relation {
    Current,
    Link,
    Backlink,
    Journal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextPage {
    pub relation: Relation,
    /// The page name as `[[links]]` write it (a journal: `YYYY-MM-DD`).
    pub name: String,
    /// The `title::` property, else the name.
    pub title: String,
    /// Blocks the user wrote, in file order, one text per block (children included).
    pub user_blocks: Vec<String>,
    /// Blocks Noevia wrote (its `noevia-owned::` mark removed), in file order.
    pub noevia_blocks: Vec<String>,
    /// Bytes of title and blocks counted against the limits.
    pub bytes: usize,
    /// Blocks (or the end of a block) were left out by the per-page or total limit.
    pub truncated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GraphContext {
    /// Current page, direct links, backlinks, today's journal: in that order.
    pub pages: Vec<ContextPage>,
    /// Sum of [`ContextPage::bytes`].
    pub total_bytes: usize,
    /// Candidate pages left out because a limit was reached.
    pub pages_omitted: usize,
    /// Distinct files and folders skipped: unreadable, oversized, not UTF-8, a symlink or hard
    /// link. A file the scan and a later read both refuse counts once.
    pub skipped: usize,
    /// The graph has more files than the scan reads (or a folder more entries than a listing
    /// reads); some pages may not have been seen.
    pub scan_truncated: bool,
    /// What `skipped` has counted (`pages/<stem>`, `journals/<stem>`, or the folder).
    skipped_seen: BTreeSet<String>,
}

impl GraphContext {
    /// Count a skipped file or folder once, however many times it is met.
    fn skip(&mut self, folder: Folder, stem: Option<&str>) {
        let key = match stem {
            Some(s) => format!("{}/{s}", folder.as_str()),
            None => folder.as_str().to_string(),
        };
        if self.skipped_seen.insert(key) {
            self.skipped += 1;
        }
    }
}

/// Most pages (and, separately, journals) [`GraphReader::enumerate`] reads, whatever the caller asks.
pub const CEILING_ENUM_PAGES: usize = 500;

/// Says whether a top-level block of a page is left out of a context (see [`GraphReader::read_context_hiding`]).
pub type HideFn<'a> = dyn Fn(&PageDump, &PageBlock) -> bool + 'a;

/// Says whether a chat, by its hash ([`crate::chat_hash`]), may appear in a context.
pub type ShowsChatFn<'a> = dyn Fn(&str) -> bool + 'a;

/// What a context leaves out (see [`GraphReader::read_context_shown`]). The default leaves out nothing.
#[derive(Clone, Copy, Default)]
pub struct Shown<'a> {
    pub hide: Option<&'a HideFn<'a>>,
    /// With this set, a chat it refuses is not in the context at all: neither its own page nor the link to it on a
    /// project's page or in a journal, whose text is the chat's title.
    pub chat: Option<&'a ShowsChatFn<'a>>,
}

/// One block of a page, as the memory view layer reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageBlock {
    /// The `noevia-owned::` key, when the block carries the mark (a position, not an author).
    pub owner_key: Option<String>,
    /// The block's own text and block properties (children left out, the mark dropped).
    pub text: String,
}

/// One page or journal with its page properties and blocks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageDump {
    pub journal: bool,
    pub name: String,
    pub title: String,
    /// `type::` (lowercase), e.g. `chat`, `project`.
    pub page_type: Option<String>,
    /// `log-kind::` (lowercase), e.g. `corrections`.
    pub log_kind: Option<String>,
    /// `pinned:: true`.
    pub pinned: bool,
    pub created_ms: Option<i64>,
    pub updated_ms: Option<i64>,
    pub blocks: Vec<PageBlock>,
    /// Blocks were left out by the per-page byte limit.
    pub truncated: bool,
}

/// What [`GraphReader::enumerate`] found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Enumeration {
    pub pages: Vec<PageDump>,
    pub skipped: usize,
    pub truncated: bool,
}

/// One user's graph folder, read-only.
#[derive(Debug, Clone)]
pub struct GraphReader {
    root: fs::Root,
}

/// What the scan keeps of one page.
struct Scan {
    stem: String,
    chat_id: Option<String>,
    project_id: Option<String>,
    all_links: BTreeSet<String>,
    user_links: BTreeSet<String>,
}

/// A page file read and parsed.
struct Fetched {
    doc: Doc,
    text: String,
}

impl GraphReader {
    /// Open the graph rooted at `user_root` (the caller's per-user folder; it must exist).
    /// Nothing is written or created.
    #[doc(hidden)]
    pub fn open(user_root: &Path) -> Result<GraphReader, GraphError> {
        Ok(GraphReader {
            root: fs::Root::open(user_root)?,
        })
    }

    /// The canonical root every read stays under.
    pub fn root(&self) -> &Path {
        self.root.path()
    }

    /// The context for `target`; `today_ms` picks today's journal (UTC day). Only a root that
    /// is not a usable folder fails the call; see the module docs for what is skipped.
    pub fn read_context(
        &self,
        target: &Target,
        today_ms: i64,
        limits: &ReadLimits,
    ) -> Result<GraphContext, GraphError> {
        self.read_context_hiding(target, today_ms, limits, None)
    }

    /// [`GraphReader::read_context`] for what a model is shown: with `hide` set, a top-level block that `hide`
    /// names loses its own lines (its text and its Noevia part; the blocks nested under it stay), and the memory-change overlay page
    /// is never a context page (it is a log of what was hidden and why, not memory).
    pub fn read_context_hiding(
        &self,
        target: &Target,
        today_ms: i64,
        limits: &ReadLimits,
        hide: Option<&HideFn<'_>>,
    ) -> Result<GraphContext, GraphError> {
        self.read_context_shown(target, today_ms, limits, Shown { hide, chat: None })
    }

    /// [`GraphReader::read_context_hiding`] that also leaves out the chats `shown` refuses.
    pub fn read_context_shown(
        &self,
        target: &Target,
        today_ms: i64,
        limits: &ReadLimits,
        shown: Shown<'_>,
    ) -> Result<GraphContext, GraphError> {
        let limits = limits.clamped();
        let mut ctx = GraphContext::default();
        let listing = self.listing(Folder::Pages, limits.max_list_entries, &mut ctx);
        let scans = self.scan_pages(&listing, &limits, &mut ctx);

        let mut remaining = limits.max_total_bytes;
        let mut slots = limits.max_pages;
        let mut seen: HashSet<(Folder, String)> = HashSet::new();

        // 1. The current page (and its links).
        let mut current: Vec<ContextPage> = Vec::new();
        let mut link_names: Vec<String> = Vec::new();
        let mut current_key: Option<String> = None;
        if slots > 0 {
            if let Some(stem) = self.find_current(target, &listing, &scans, &limits) {
                let key = stem.to_lowercase();
                current_key = Some(key.clone());
                seen.insert((Folder::Pages, key));
                if let Some(f) = self.fetch(Folder::Pages, &stem, &limits, &mut ctx) {
                    link_names = links_in(&f.text);
                    if let Some(p) = render(
                        &f,
                        Relation::Current,
                        Folder::Pages,
                        &stem,
                        remaining.min(limits.max_page_bytes),
                        shown,
                    ) {
                        remaining = remaining.saturating_sub(p.bytes);
                        slots -= 1;
                        current.push(p);
                    }
                }
            }
        }

        // 2. Today's journal, set aside before links and backlinks take the room.
        let today = date::journal_stem(today_ms);
        let mut journal: Vec<ContextPage> = Vec::new();
        if slots > 0 && remaining >= MIN_PAGE_BYTES {
            seen.insert((Folder::Journals, today.to_lowercase()));
            if let Some(f) = self.fetch(Folder::Journals, &today, &limits, &mut ctx) {
                if let Some(p) = render(
                    &f,
                    Relation::Journal,
                    Folder::Journals,
                    &today,
                    remaining.min(limits.max_page_bytes),
                    shown,
                ) {
                    remaining = remaining.saturating_sub(p.bytes);
                    slots -= 1;
                    journal.push(p);
                }
            }
        }

        // 3. Direct links, then backlinks.
        let mut links: Vec<ContextPage> = Vec::new();
        let mut backlinks: Vec<ContextPage> = Vec::new();
        if let Some(key) = &current_key {
            let mut direct: BTreeSet<String> = BTreeSet::new();
            for n in &link_names {
                if let Some(k) = link_key(n) {
                    if &k != key {
                        direct.insert(k);
                    }
                }
            }
            let candidates: Vec<(Folder, String)> = direct
                .iter()
                .filter_map(|k| listing.get(k))
                .flat_map(|holders| holders.iter().map(|h| (Folder::Pages, h.clone())))
                .collect();
            self.fill(
                candidates,
                Relation::Link,
                &limits,
                &mut Budget {
                    slots: &mut slots,
                    remaining: &mut remaining,
                    seen: &mut seen,
                    shown,
                },
                &mut links,
                &mut ctx,
            );

            let mut back: Vec<(Folder, String)> = scans
                .iter()
                .filter(|s| s.all_links.contains(key) && s.stem.to_lowercase() != *key)
                .map(|s| (Folder::Pages, s.stem.clone()))
                .collect();
            back.extend(
                self.journal_backlinks(key, &today, &limits, &mut ctx)
                    .into_iter()
                    .map(|s| (Folder::Journals, s)),
            );
            self.fill(
                back,
                Relation::Backlink,
                &limits,
                &mut Budget {
                    slots: &mut slots,
                    remaining: &mut remaining,
                    seen: &mut seen,
                    shown,
                },
                &mut backlinks,
                &mut ctx,
            );
        }

        ctx.pages.extend(current);
        ctx.pages.extend(links);
        ctx.pages.extend(backlinks);
        ctx.pages.extend(journal);
        ctx.total_bytes = ctx.pages.iter().map(|p| p.bytes).sum();
        Ok(ctx)
    }

    /// Every page (file-name order) and journal (newest first), up to `max_pages` of each (and
    /// [`CEILING_ENUM_PAGES`]), with page properties and blocks cut to the per-page limit. Same file rules as
    /// [`GraphReader::read_context`]: symlinks, hard links, oversized and non-UTF-8 files are skipped and counted.
    pub fn enumerate(&self, limits: &ReadLimits, max_pages: usize) -> Enumeration {
        let limits = limits.clamped();
        let cap = max_pages.min(CEILING_ENUM_PAGES);
        let mut ctx = GraphContext::default();
        let mut out = Enumeration::default();
        for folder in [Folder::Pages, Folder::Journals] {
            let listing = self.listing(folder, limits.max_list_entries, &mut ctx);
            // The memory-change overlay is read whole by `read_whole_page`: it neither takes a place under the
            // page cap nor is cut to the per-page limit.
            let mut stems: Vec<&String> = listing
                .values()
                .flatten()
                .filter(|s| {
                    !(folder == Folder::Pages && s.as_str() == crate::changes::CHANGES_STEM)
                })
                .collect();
            if folder == Folder::Journals {
                stems.reverse();
            }
            for (n, stem) in stems.into_iter().enumerate() {
                if n >= cap {
                    out.truncated = true;
                    break;
                }
                if let Some(f) = self.fetch(folder, stem, &limits, &mut ctx) {
                    out.pages.push(dump(&f, folder, stem, &limits));
                }
            }
        }
        out.truncated |= ctx.scan_truncated;
        out.skipped = ctx.skipped;
        out
    }

    /// One page with none of its blocks cut: for a page whose every block matters (the memory-change overlay).
    /// `Ok(None)`: the page is not there. `Err`: it cannot be used whole (symlink, hard link, not UTF-8, over
    /// [`crate::MAX_EXISTING_BYTES`], unreadable): the caller must not go on as if it were empty. `rel` is
    /// `pages/<stem>.md`.
    pub fn read_whole_page(&self, rel: &str) -> Result<Option<PageDump>, GraphError> {
        let stem = rel
            .strip_prefix("pages/")
            .and_then(|r| r.strip_suffix(".md"))
            .ok_or(GraphError::PathEscape)?;
        let max = crate::MAX_EXISTING_BYTES;
        let Some(p) =
            self.root
                .read_prefix(rel, usize::try_from(max).unwrap_or(usize::MAX), max)?
        else {
            return Ok(None);
        };
        let f = Fetched {
            doc: doc::parse(&p.text),
            text: p.text,
        };
        let limits = ReadLimits {
            max_page_bytes: usize::MAX,
            ..ReadLimits::default()
        };
        Ok(Some(dump(&f, Folder::Pages, stem, &limits)))
    }

    /// The stems of a folder (missing folder: none). A refused folder (symlink, ...) is counted
    /// as skipped.
    fn listing(
        &self,
        f: Folder,
        max_entries: usize,
        ctx: &mut GraphContext,
    ) -> BTreeMap<String, Vec<String>> {
        match self.root.stems_existing(f, max_entries) {
            Ok((l, more)) => {
                ctx.scan_truncated |= more;
                l
            }
            Err(_) => {
                ctx.skip(f, None);
                BTreeMap::new()
            }
        }
    }

    /// Read and parse `folder/<stem>.md` (limits applied); a file that cannot be used is
    /// counted as skipped.
    fn fetch(
        &self,
        folder: Folder,
        stem: &str,
        limits: &ReadLimits,
        ctx: &mut GraphContext,
    ) -> Option<Fetched> {
        let rel = format!("{}/{stem}.md", folder.as_str());
        match self
            .root
            .read_prefix(&rel, limits.max_read_bytes, limits.max_file_bytes)
        {
            Ok(Some(p)) => Some(Fetched {
                doc: doc::parse(&p.text),
                text: p.text,
            }),
            Ok(None) => None,
            Err(_) => {
                ctx.skip(folder, Some(stem));
                None
            }
        }
    }

    /// Read the head of every page (capped, file-name order) once: the id property and the links.
    fn scan_pages(
        &self,
        listing: &BTreeMap<String, Vec<String>>,
        limits: &ReadLimits,
        ctx: &mut GraphContext,
    ) -> Vec<Scan> {
        let mut out = Vec::new();
        for (files, stem) in listing.values().flatten().enumerate() {
            if files >= limits.max_scan_files {
                ctx.scan_truncated = true;
                break;
            }
            let rel = format!("pages/{stem}.md");
            match self
                .root
                .read_prefix(&rel, limits.scan_head_bytes, u64::MAX)
            {
                Ok(Some(p)) => out.push(scan_of(stem, &p.text)),
                Ok(None) => {}
                Err(_) => ctx.skip(Folder::Pages, Some(stem)),
            }
        }
        out
    }

    /// The stems of journals (newest first, today's left out) whose user-written text links to
    /// `key`; at most `max_scan_files` journals are read.
    fn journal_backlinks(
        &self,
        key: &str,
        today: &str,
        limits: &ReadLimits,
        ctx: &mut GraphContext,
    ) -> Vec<String> {
        let listing = self.listing(Folder::Journals, limits.max_list_entries, ctx);
        let mut stems: Vec<&String> = listing
            .values()
            .flatten()
            .filter(|s| is_journal_stem(s) && s.as_str() != today)
            .collect();
        stems.sort_by(|a, b| b.cmp(a));
        let mut out = Vec::new();
        for (i, stem) in stems.into_iter().enumerate() {
            if i >= limits.max_scan_files {
                ctx.scan_truncated = true;
                break;
            }
            let rel = format!("journals/{stem}.md");
            match self
                .root
                .read_prefix(&rel, limits.scan_head_bytes, u64::MAX)
            {
                Ok(Some(p)) => {
                    if scan_of(stem, &p.text).user_links.contains(key) {
                        out.push(stem.clone());
                    }
                }
                Ok(None) => {}
                Err(_) => ctx.skip(Folder::Journals, Some(stem)),
            }
        }
        out
    }

    /// The stem of the target's page. A chat or project is the page whose `noevia-chat::` /
    /// `noevia-project::` property is the id's hash.
    fn find_current(
        &self,
        target: &Target,
        listing: &BTreeMap<String, Vec<String>>,
        scans: &[Scan],
        limits: &ReadLimits,
    ) -> Option<String> {
        let (kind, id, hint) = match target {
            Target::Page { name } => {
                let (n, stem) = names::page_name(name, "");
                if n.is_empty() {
                    return None;
                }
                return listing.get(&stem.to_lowercase())?.first().cloned();
            }
            Target::Chat { id, title } => (Kind::Chat, id, title),
            Target::Project { id, name } => (Kind::Project, id, name),
        };
        let hash = names::hash_hex(id);
        if let Some(h) = hint {
            for (_, stem) in names::candidates(h, kind.fallback(), &hash) {
                for holder in listing.get(&stem.to_lowercase()).into_iter().flatten() {
                    if self.has_id(kind, holder, &hash, limits) {
                        return Some(holder.clone());
                    }
                }
            }
        }
        scans
            .iter()
            .find(|s| {
                let id = match kind {
                    Kind::Chat => &s.chat_id,
                    Kind::Project => &s.project_id,
                };
                id.as_deref() == Some(hash.as_str())
            })
            .map(|s| s.stem.clone())
    }

    /// Whether `pages/<stem>.md` carries the id property of `kind` with value `hash`.
    fn has_id(&self, kind: Kind, stem: &str, hash: &str, limits: &ReadLimits) -> bool {
        let rel = format!("pages/{stem}.md");
        match self
            .root
            .read_prefix(&rel, limits.scan_head_bytes, u64::MAX)
        {
            Ok(Some(p)) => doc::page_prop(&doc::parse(&p.text), kind.id_prop()) == Some(hash),
            _ => false,
        }
    }

    /// Load `candidates` in order into `out` while pages and bytes remain.
    fn fill(
        &self,
        candidates: Vec<(Folder, String)>,
        relation: Relation,
        limits: &ReadLimits,
        budget: &mut Budget<'_>,
        out: &mut Vec<ContextPage>,
        ctx: &mut GraphContext,
    ) {
        let mut attempts = 0usize;
        let mut iter = candidates.into_iter();
        while let Some((folder, stem)) = iter.next() {
            if *budget.slots == 0 || *budget.remaining < MIN_PAGE_BYTES {
                ctx.pages_omitted += 1 + iter.len();
                return;
            }
            if !budget.seen.insert((folder, stem.to_lowercase())) {
                continue;
            }
            if attempts >= ATTEMPTS_PER_PAGE * limits.max_pages.max(1) {
                ctx.pages_omitted += 1 + iter.len();
                return;
            }
            attempts += 1;
            let Some(f) = self.fetch(folder, &stem, limits, ctx) else {
                continue;
            };
            let room = (*budget.remaining).min(limits.max_page_bytes);
            if let Some(p) = render(&f, relation, folder, &stem, room, budget.shown) {
                *budget.remaining = budget.remaining.saturating_sub(p.bytes);
                *budget.slots -= 1;
                out.push(p);
            }
        }
    }
}

/// What is left to spend on pages.
struct Budget<'a> {
    slots: &'a mut usize,
    remaining: &'a mut usize,
    seen: &'a mut HashSet<(Folder, String)>,
    shown: Shown<'a>,
}

fn is_journal_stem(s: &str) -> bool {
    s.len() == 10
        && s.char_indices().all(|(i, c)| match i {
            4 | 7 => c == '_',
            _ => c.is_ascii_digit(),
        })
}

/// Parse the head of a page for the scan.
fn scan_of(stem: &str, text: &str) -> Scan {
    let d = doc::parse(text);
    let chat_id = doc::page_prop(&d, Kind::Chat.id_prop()).map(str::to_string);
    let project_id = doc::page_prop(&d, Kind::Project.id_prop()).map(str::to_string);
    let all_links: BTreeSet<String> = links_in(text).iter().filter_map(|n| link_key(n)).collect();
    let mut user = String::new();
    for l in &d.pre {
        if !is_noevia_prop(l) {
            user.push_str(l);
            user.push('\n');
        }
    }
    for b in &d.blocks {
        let lines: &[String] = if b.owner().is_some() {
            b.children()
        } else {
            &b.lines
        };
        for l in lines {
            user.push_str(l);
            user.push('\n');
        }
    }
    let user_links = links_in(&user).iter().filter_map(|n| link_key(n)).collect();
    Scan {
        stem: stem.to_string(),
        chat_id,
        project_id,
        all_links,
        user_links,
    }
}

fn is_noevia_prop(line: &str) -> bool {
    matches!(doc::property(line), Some((k, _)) if NOEVIA_PROPS.contains(&k))
}

/// The lower-case file stem a link to `name` resolves to (the writer's name rules).
fn link_key(name: &str) -> Option<String> {
    if name.len() > MAX_LINK_BYTES {
        return None;
    }
    let (n, stem) = names::page_name(name, "");
    if n.is_empty() || !names::valid_stem(&stem) {
        return None;
    }
    Some(stem.to_lowercase())
}

/// Link names in `text`: `[[name]]` (also in property values and as `#[[name]]`), plain
/// `tags::` / `project::` values, and `#tag`. Fenced code and inline code are skipped.
fn links_in(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut fenced = false;
    for line in text.lines() {
        // A block may open its fence on its own first line (`- ```...`).
        let t = line.trim_start();
        let t = t.strip_prefix("- ").unwrap_or(t).trim_start();
        if t.starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            continue;
        }
        let line = without_inline_code(line);
        bracket_links(&line, &mut out);
        if let Some((k, v)) = doc::property(line.trim()) {
            if matches!(k, "tags" | "project") {
                for piece in v.split(',') {
                    let piece = piece.trim().trim_start_matches('#').trim();
                    if !piece.is_empty() && !piece.contains("[[") && !piece.contains("]]") {
                        out.push(piece.to_string());
                    }
                }
            }
        }
        hash_tags(&line, &mut out);
    }
    out
}

fn without_inline_code(line: &str) -> String {
    if line.matches('`').count() < 2 {
        return line.to_string();
    }
    let mut out = String::with_capacity(line.len());
    let mut inside = false;
    for c in line.chars() {
        if c == '`' {
            inside = !inside;
        } else if !inside {
            out.push(c);
        }
    }
    out
}

fn bracket_links(line: &str, out: &mut Vec<String>) {
    let mut rest = line;
    while let Some(i) = rest.find("[[") {
        let Some(after) = rest.get(i + 2..) else {
            return;
        };
        let Some(j) = after.find("]]") else {
            return;
        };
        let inner = after.get(..j).unwrap_or("");
        // A nested `[[a [[b]] c]]` links `b`.
        let inner = inner.rsplit("[[").next().unwrap_or("").trim();
        if !inner.is_empty() {
            out.push(inner.to_string());
        }
        rest = after.get(j + 2..).unwrap_or("");
    }
}

fn hash_tags(line: &str, out: &mut Vec<String>) {
    let mut prev_space = true;
    for (i, c) in line.char_indices() {
        if c == '#' && prev_space {
            let rest = line.get(i + 1..).unwrap_or("");
            let tag: String = rest
                .chars()
                .take_while(|c| {
                    !c.is_whitespace()
                        && !matches!(c, ',' | ';' | ':' | '!' | '?' | '(' | ')' | '[' | ']' | '#')
                })
                .collect();
            let tag = tag.trim_end_matches('.');
            if !tag.is_empty() {
                out.push(tag.to_string());
            }
        }
        prev_space = c.is_whitespace();
    }
}

/// The name a stem stands for (the inverse of the writer's file-name encoding).
fn decode_stem(stem: &str) -> String {
    let mut out = String::with_capacity(stem.len());
    let mut rest = stem;
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix("___") {
            out.push('/');
            rest = r;
            continue;
        }
        if rest.starts_with('%') {
            let decoded = [
                ("%25", '%'),
                ("%3A", ':'),
                ("%2A", '*'),
                ("%3F", '?'),
                ("%22", '"'),
                ("%3C", '<'),
                ("%3E", '>'),
                ("%7C", '|'),
            ]
            .iter()
            .find_map(|(p, c)| rest.strip_prefix(p).map(|r| (*c, r)));
            if let Some((c, r)) = decoded {
                out.push(c);
                rest = r;
                continue;
            }
        }
        let mut it = rest.chars();
        if let Some(c) = it.next() {
            out.push(c);
        }
        rest = it.as_str();
    }
    out
}

/// Text of one block: the `- ` of its first line and up to two columns of indent on the other
/// lines removed, the ownership mark dropped, control characters (tab kept) dropped.
fn block_text<'a>(lines: impl IntoIterator<Item = &'a String>) -> String {
    let mut out = String::new();
    for (i, l) in lines.into_iter().enumerate() {
        let l = if i == 0 {
            l.strip_prefix("- ")
                .or_else(|| l.strip_prefix('-'))
                .unwrap_or(l)
        } else {
            let t = l.trim_start();
            if matches!(doc::property(t), Some((doc::OWNED_PROP, _))) {
                continue;
            }
            l.strip_prefix("  ")
                .or_else(|| l.strip_prefix('\t'))
                .unwrap_or(l)
        };
        if i > 0 {
            out.push('\n');
        }
        out.extend(l.chars().filter(|c| *c == '\t' || !c.is_control()));
    }
    out.trim().to_string()
}

/// Lines with their common leading whitespace removed. The indent is counted in characters, not
/// bytes, so a multi-byte space (U+3000, U+00A0) is never cut in the middle.
fn dedent(lines: &[String]) -> Vec<String> {
    let indent = lines
        .iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.chars().take_while(|c| c.is_whitespace()).count())
        .min()
        .unwrap_or(0);
    lines
        .iter()
        .map(|l| {
            l.char_indices()
                .nth(indent)
                .and_then(|(i, _)| l.get(i..))
                .unwrap_or("")
                .to_string()
        })
        .collect()
}

/// `s` cut to at most `max` bytes on a character boundary.
fn cut(s: &str, max: usize) -> &str {
    let end = s
        .char_indices()
        .map(|(i, c)| i + c.len_utf8())
        .take_while(|&e| e <= max)
        .last()
        .unwrap_or(0);
    s.get(..end).unwrap_or("")
}

/// A fetched file as a [`PageDump`].
fn dump(f: &Fetched, folder: Folder, stem: &str, limits: &ReadLimits) -> PageDump {
    let journal = folder == Folder::Journals;
    let name = if journal {
        stem.replace('_', "-")
    } else {
        decode_stem(stem)
    };
    let title = doc::page_prop(&f.doc, "title")
        .map(names::clean)
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| name.clone());
    let prop = |k: &str| {
        doc::page_prop(&f.doc, k)
            .map(|v| v.trim().to_lowercase())
            .filter(|v| !v.is_empty())
    };
    let stamp = |k: &str| doc::page_prop(&f.doc, k).and_then(|v| date::parse_iso(v.trim()));
    let created_ms = stamp("created").or_else(|| {
        journal
            .then(|| date::parse_iso(&format!("{name}T00:00:00Z")))
            .flatten()
    });
    let mut left = limits.max_page_bytes;
    let mut truncated = false;
    let mut blocks = Vec::new();
    for b in &f.doc.blocks {
        let t = block_text(b.own());
        if t.is_empty() {
            continue;
        }
        let piece = cut(&t, left);
        truncated |= piece.len() < t.len();
        if piece.is_empty() {
            break;
        }
        left -= piece.len();
        blocks.push(PageBlock {
            owner_key: b.owner().map(str::to_owned),
            text: piece.to_owned(),
        });
        if truncated {
            break;
        }
    }
    PageDump {
        journal,
        title: cut(&title, MAX_TITLE_BYTES).to_owned(),
        name,
        page_type: prop("type"),
        log_kind: prop("log-kind"),
        pinned: prop("pinned").as_deref() == Some("true"),
        created_ms,
        updated_ms: stamp("updated"),
        blocks,
        truncated,
    }
}

/// The context page of a fetched file within `room` bytes; `None` when it has no content or no
/// room. User blocks come first, then Noevia's.
fn render(
    f: &Fetched,
    relation: Relation,
    folder: Folder,
    stem: &str,
    room: usize,
    shown: Shown<'_>,
) -> Option<ContextPage> {
    let hide = shown.hide;
    let refused = |hash: &str| shown.chat.is_some_and(|shows| !shows(hash));
    if doc::page_prop(&f.doc, Kind::Chat.id_prop()).is_some_and(|h| refused(h.trim())) {
        return None;
    }
    if hide.is_some()
        && folder == Folder::Pages
        && (stem == crate::changes::CHANGES_STEM
            || doc::page_prop(&f.doc, "log-kind")
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("changes")))
    {
        return None;
    }
    // Page facts for `hide` (the blocks of this dump are not used: they are cut to a page limit).
    let meta = hide.map(|_| {
        dump(
            f,
            folder,
            stem,
            &ReadLimits {
                max_page_bytes: 0,
                ..ReadLimits::default()
            },
        )
    });
    let hidden = |b: &doc::Block| -> bool {
        if b.owner()
            .and_then(|k| k.strip_prefix(crate::CHAT_KEY))
            .is_some_and(refused)
        {
            return true;
        }
        match (hide, &meta) {
            (Some(h), Some(m)) => h(
                m,
                &PageBlock {
                    owner_key: b.owner().map(str::to_owned),
                    text: block_text(b.own()),
                },
            ),
            _ => false,
        }
    };
    let (name, title_default) = if folder == Folder::Journals {
        let n = stem.replace('_', "-");
        (n.clone(), n)
    } else {
        let n = decode_stem(stem);
        (n.clone(), n)
    };
    let title = doc::page_prop(&f.doc, "title")
        .map(names::clean)
        .filter(|t| !t.is_empty())
        .unwrap_or(title_default);
    let title = cut(&title, MAX_TITLE_BYTES).to_string();

    let mut user: Vec<String> = Vec::new();
    let mut noevia: Vec<String> = Vec::new();
    let pre: Vec<String> = f
        .doc
        .pre
        .iter()
        .filter(|l| !is_noevia_prop(l))
        .cloned()
        .collect();
    let t = block_text(&pre);
    if !t.is_empty() {
        user.push(t);
    }
    for b in &f.doc.blocks {
        if hidden(b) {
            // What a view item stands for is the block's own lines: the blocks nested under it are other
            // blocks, and stay.
            let t = block_text(&dedent(b.children()));
            if !t.is_empty() {
                user.push(t);
            }
            continue;
        }
        if b.owner().is_none() {
            let t = block_text(&b.lines);
            if !t.is_empty() {
                user.push(t);
            }
            continue;
        }
        let own: Vec<String> = b.noevia_text().lines().map(str::to_string).collect();
        let t = block_text(&own);
        if !t.is_empty() {
            noevia.push(t);
        }
        let (_, text) = b.kept_lines();
        let t = block_text(text);
        if !t.is_empty() {
            user.push(t);
        }
        let t = block_text(&dedent(b.children()));
        if !t.is_empty() {
            user.push(t);
        }
    }
    if user.is_empty() && noevia.is_empty() {
        return None;
    }
    if room <= title.len() {
        return None;
    }

    let mut left = room - title.len();
    let mut truncated = false;
    let mut kept_user = Vec::new();
    let mut kept_noevia = Vec::new();
    'fill: for (blocks, kept) in [(user, &mut kept_user), (noevia, &mut kept_noevia)] {
        for b in blocks {
            if b.len() <= left {
                left -= b.len();
                kept.push(b);
                continue;
            }
            let part = cut(&b, left);
            if !part.is_empty() {
                kept.push(part.to_string());
                left -= part.len();
            }
            truncated = true;
            break 'fill;
        }
    }
    let bytes = room - left;
    Some(ContextPage {
        relation,
        name,
        title,
        user_blocks: kept_user,
        noevia_blocks: kept_noevia,
        bytes,
        truncated,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
    use super::dedent;

    fn lines(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn dedent_never_cuts_a_multi_byte_indent() {
        // Indent is counted in characters: the byte count of the first line (3) would fall in the
        // middle of the second line's U+3000 (bytes 1..4).
        assert_eq!(
            dedent(&lines(&["\u{3000}- a", " \u{3000}- b"])),
            lines(&["- a", "\u{3000}- b"])
        );
        assert_eq!(
            dedent(&lines(&["\u{a0}x", "  \u{a0}y", "\u{2003}\u{2003}z"])),
            lines(&["x", " \u{a0}y", "\u{2003}z"])
        );
        assert_eq!(
            dedent(&lines(&["\u{3000}\u{3000}a", "\u{3000}\u{3000}\u{3000}b"])),
            lines(&["a", "\u{3000}b"])
        );
        // A blank line shorter than the indent becomes empty; a longer one keeps the rest.
        assert_eq!(
            dedent(&lines(&["  a", "\u{3000}", "", "  b"])),
            lines(&["a", "", "", "b"])
        );
        // ASCII behaviour is unchanged.
        assert_eq!(
            dedent(&lines(&["    a", "  b", "\t\tc"])),
            lines(&["  a", "b", "c"])
        );
    }
}
