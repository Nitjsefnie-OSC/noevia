use super::block::{owner_tag, parse_block};
use super::model::{Item, Source, Status};
use crate::reader::{GraphReader, PageDump, ReadLimits};
use crate::scope::Target;
use std::collections::{BTreeMap, BTreeSet};

/// What a graph load needs to know.
pub struct LoadConfig<'a> {
    /// The account that owns the graph.
    pub owner: &'a str,
    /// The memory scope the reader's root is (a v1 flat graph is `Target::Global`).
    pub scope: Target,
    /// The page name of the chat being asked in: its page is working memory, the other chats are episodic.
    pub current_chat: Option<&'a str>,
    /// The longest text of one item, in characters.
    pub max_item_chars: usize,
}

#[derive(Debug, Default)]
pub struct Loaded {
    pub items: Vec<Item>,
    /// Files the reader refused (symlink, hard link, too big, not UTF-8) or could not read.
    pub skipped: usize,
    /// The graph has more pages than were read.
    pub truncated: bool,
    /// The memory-change overlay page is there but could not be read whole (symlink, hard link, not UTF-8,
    /// over the size cap, unreadable). Nothing can be said about what was changed, so `items` is empty:
    /// a view built from this load must not show any item as active.
    pub overlay_unreadable: bool,
}

/// Which store a page is, by what it says about itself (the page properties the writer and the log writers use).
/// A page's properties are text anyone with access to the folder can write: they choose a *view*, never trust.
pub(crate) fn source_of(page: &PageDump, scope: &Target, current_chat: Option<&str>) -> Source {
    if page.journal {
        return Source::Journal;
    }
    match page.log_kind.as_deref() {
        Some("corrections") => return Source::CorrectionLog,
        Some("tools") | Some("errors") => return Source::ToolLog,
        Some("decisions") | Some("outcomes") => return Source::ProjectLog,
        _ => {}
    }
    match page.page_type.as_deref() {
        Some("chat") => {
            return if current_chat.is_some_and(|c| c.eq_ignore_ascii_case(&page.name)) {
                Source::ChatPage
            } else {
                Source::PastChat
            };
        }
        Some("project") => return Source::ProjectPage,
        _ => {}
    }
    match scope {
        Target::Global if page.name.eq_ignore_ascii_case("profile") => Source::Profile,
        Target::Project(_) => Source::ProjectPage,
        _ => Source::TopicPage,
    }
}

fn cut_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

/// Build items from the pages of one graph root, read through the existing reader (no new file access). Items
/// carry the page's own time (`updated::`, else `created::`, else the journal's day, else 0 = unknown), the
/// scope and owner the caller names, and the store the page belongs to. Blocks with no text are dropped; a
/// block with the layer's properties (`subject::`, `expires::`, `status::`, ...) keeps them. The text is
/// untrusted: a position under `noevia-owned::` says where a block sits, not who wrote it.
pub fn load_graph(
    reader: &GraphReader,
    cfg: &LoadConfig<'_>,
    limits: &ReadLimits,
    max_pages: usize,
) -> Loaded {
    let list = reader.enumerate(limits, max_pages);
    let mut changes = Vec::new();
    // The overlay is read whole and apart from the page list: the per-page cut and the page cap of a graph read
    // would otherwise drop the newest changes (or all of them) without a word.
    match reader.read_whole_page(crate::changes::CHANGES_PAGE) {
        Ok(Some(page)) => {
            for b in &page.blocks {
                changes.extend(crate::changes::parse_change(&b.text));
            }
        }
        Ok(None) => {}
        Err(_) => {
            return Loaded {
                items: Vec::new(),
                skipped: list.skipped,
                truncated: list.truncated,
                overlay_unreadable: true,
            };
        }
    }
    let mut seen = BTreeSet::new();
    let mut items = Vec::new();
    for page in &list.pages {
        if page.log_kind.as_deref() == Some("changes") {
            // A page that says it is a change log is not memory. Only the overlay page itself (read above)
            // changes items: one definition, the same for the view and for chat.
            continue;
        }
        let source = source_of(page, &cfg.scope, cfg.current_chat);
        let at = page.updated_ms.or(page.created_ms).unwrap_or(0);
        for b in &page.blocks {
            let mut text = cut_chars(&b.text, cfg.max_item_chars);
            if let Some(k) = &b.owner_key {
                text.push_str("\nnoevia-owned:: ");
                text.push_str(k);
            }
            let Some(mut item) = parse_block(cfg.owner, &cfg.scope, source, &text, at) else {
                continue;
            };
            if page.pinned {
                item.pinned = true;
            }
            // View ids are namespaced by account: two accounts that use the same block key never collide.
            let tag = owner_tag(cfg.owner);
            item.id = format!("{tag}.{}", item.id);
            if let Status::Superseded { by } = &mut item.status {
                if !by.is_empty() {
                    *by = format!("{tag}.{by}");
                }
            }
            if seen.insert(item.id.clone()) {
                items.push(item);
            }
        }
    }
    crate::changes::overlay(&mut items, &changes);
    Loaded {
        items,
        skipped: list.skipped,
        truncated: list.truncated,
        overlay_unreadable: false,
    }
}

/// What a chat read must leave out: the blocks the overlay names, each on the one page the view shows it from,
/// and what is needed to give a block of a page its view id.
pub struct Hidden {
    owner: String,
    scope: Target,
    current_chat: Option<String>,
    max_item_chars: usize,
    /// View id -> the page (`journal`, name) the view item comes from. The view keeps the first block with a
    /// given id (the same text on two pages is one item), so a delete hides that block and no other.
    home_page: BTreeMap<String, (bool, String)>,
}

impl Hidden {
    /// The blocks hidden by the scope's overlay page, or `Ok(None)` when there is no overlay page. `Err`: the
    /// overlay is there but cannot be read whole; the caller must not show this graph (a deleted item could come
    /// back).
    pub fn of(
        reader: &GraphReader,
        cfg: &LoadConfig<'_>,
    ) -> Result<Option<Hidden>, crate::GraphError> {
        let Some(page) = reader.read_whole_page(crate::changes::CHANGES_PAGE)? else {
            return Ok(None);
        };
        let ids: BTreeSet<String> = page
            .blocks
            .iter()
            .filter_map(|b| crate::changes::parse_change(&b.text))
            .map(|c| c.target)
            .collect();
        let mut h = Hidden {
            owner: cfg.owner.to_owned(),
            scope: cfg.scope.clone(),
            current_chat: cfg.current_chat.map(str::to_owned),
            max_item_chars: cfg.max_item_chars,
            home_page: BTreeMap::new(),
        };
        if ids.is_empty() {
            return Ok(Some(h));
        }
        // Where each named item lives: the same walk, in the same order, as the view's loader.
        let list = reader.enumerate(&ReadLimits::default(), crate::reader::CEILING_ENUM_PAGES);
        for page in &list.pages {
            if page.log_kind.as_deref() == Some("changes") {
                continue;
            }
            for b in &page.blocks {
                if let Some(id) = h.id_of(page, b) {
                    if ids.contains(&id) {
                        h.home_page
                            .entry(id)
                            .or_insert_with(|| (page.journal, page.name.clone()));
                    }
                }
            }
        }
        Ok(Some(h))
    }

    /// The view id the loader gives this block of this page.
    fn id_of(&self, page: &PageDump, b: &crate::reader::PageBlock) -> Option<String> {
        let source = source_of(page, &self.scope, self.current_chat.as_deref());
        let mut text = cut_chars(&b.text, self.max_item_chars);
        if let Some(k) = &b.owner_key {
            text.push_str("\nnoevia-owned:: ");
            text.push_str(k);
        }
        let item = parse_block(&self.owner, &self.scope, source, &text, 0)?;
        Some(format!("{}.{}", owner_tag(&self.owner), item.id))
    }

    /// Whether the overlay hides this block of this page: it is the one block the view item stands for (the
    /// block's own lines; the blocks nested under it are not part of the item and stay).
    pub fn hides(&self, page: &PageDump, b: &crate::reader::PageBlock) -> bool {
        if self.home_page.is_empty() || page.log_kind.as_deref() == Some("changes") {
            return false;
        }
        let Some(id) = self.id_of(page, b) else {
            return false;
        };
        self.home_page
            .get(&id)
            .is_some_and(|(journal, name)| *journal == page.journal && *name == page.name)
    }
}
