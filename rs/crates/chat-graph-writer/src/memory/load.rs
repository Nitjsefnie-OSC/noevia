use super::block::{owner_tag, parse_block};
use super::model::{Item, Source, Status};
use crate::reader::{GraphReader, PageDump, ReadLimits};
use crate::scope::Target;
use std::collections::BTreeSet;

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
    let mut seen = BTreeSet::new();
    let mut items = Vec::new();
    for page in &list.pages {
        if page.log_kind.as_deref() == Some("changes") {
            // The overlay page is not memory: it hides items, it is never one.
            for b in &page.blocks {
                changes.extend(crate::changes::parse_change(&b.text));
            }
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
    }
}
