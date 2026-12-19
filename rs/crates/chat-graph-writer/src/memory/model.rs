use crate::scope::Target;

/// The seven kinds of memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    Working,
    Episodic,
    Semantic,
    Procedural,
    Personal,
    Project,
    Reflective,
}

pub const ALL_KINDS: [Kind; 7] = [
    Kind::Working,
    Kind::Episodic,
    Kind::Semantic,
    Kind::Procedural,
    Kind::Personal,
    Kind::Project,
    Kind::Reflective,
];

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Working => "working",
            Kind::Episodic => "episodic",
            Kind::Semantic => "semantic",
            Kind::Procedural => "procedural",
            Kind::Personal => "personal",
            Kind::Project => "project",
            Kind::Reflective => "reflective",
        }
    }
}

/// The existing store an item is read from (the rows of the inventory). There is deliberately no Diary
/// variant: the Diary is sealed from the Brain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Source {
    /// S1/S2: the current chat's page.
    ChatPage,
    /// S1/S2: the page of another chat.
    PastChat,
    /// S1/S2: a day's journal.
    Journal,
    /// S1/S2: a topic page.
    TopicPage,
    /// S2: `global/pages/Profile.md`.
    Profile,
    /// S2: a project page (`_index.md`, project page).
    ProjectPage,
    /// S2: `logs/decisions.md` or `logs/outcomes.md`.
    ProjectLog,
    /// S2: `logs/tools.md` or `logs/errors.md`.
    ToolLog,
    /// S2: `logs/corrections.md`.
    CorrectionLog,
    /// S6: `account-memory.json`.
    AccountMemory,
    /// S7: `project.memories`.
    ProjectMemory,
    /// S10: an active or waiting mind item.
    MindItem,
    /// S10: a long-term fact.
    MindFact,
    /// S10: an evidence-counted method.
    MindMethod,
    /// S10: a lesson from rest-window consolidation.
    MindLesson,
    /// A correction made through this layer.
    Correction,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Source::ChatPage => "chat-page",
            Source::PastChat => "past-chat",
            Source::Journal => "journal",
            Source::TopicPage => "topic-page",
            Source::Profile => "profile",
            Source::ProjectPage => "project-page",
            Source::ProjectLog => "project-log",
            Source::ToolLog => "tool-log",
            Source::CorrectionLog => "correction-log",
            Source::AccountMemory => "account-memory",
            Source::ProjectMemory => "project-memory",
            Source::MindItem => "mind-item",
            Source::MindFact => "mind-fact",
            Source::MindMethod => "mind-method",
            Source::MindLesson => "mind-lesson",
            Source::Correction => "correction",
        }
    }

    pub fn parse(s: &str) -> Option<Source> {
        [
            Source::ChatPage,
            Source::PastChat,
            Source::Journal,
            Source::TopicPage,
            Source::Profile,
            Source::ProjectPage,
            Source::ProjectLog,
            Source::ToolLog,
            Source::CorrectionLog,
            Source::AccountMemory,
            Source::ProjectMemory,
            Source::MindItem,
            Source::MindFact,
            Source::MindMethod,
            Source::MindLesson,
            Source::Correction,
        ]
        .into_iter()
        .find(|c| c.as_str() == s)
    }

    /// Trust used only to break a tie between conflicting facts of the same time: an explicit correction
    /// beats a pinned profile line, which beats a log line, which beats a page.
    pub fn rank(self) -> u8 {
        match self {
            Source::Correction | Source::CorrectionLog => 5,
            Source::Profile | Source::AccountMemory | Source::ProjectMemory => 4,
            Source::ProjectLog | Source::ProjectPage | Source::MindLesson => 3,
            Source::ToolLog | Source::MindMethod | Source::MindFact => 2,
            Source::TopicPage | Source::MindItem => 1,
            Source::ChatPage | Source::PastChat | Source::Journal => 0,
        }
    }
}

/// Which kind of memory a store's rows are: the kind table. Total over [`Source`].
pub fn kind_of(source: Source) -> Kind {
    match source {
        Source::ChatPage | Source::MindItem => Kind::Working,
        Source::Journal | Source::PastChat => Kind::Episodic,
        Source::TopicPage | Source::MindFact => Kind::Semantic,
        Source::ToolLog | Source::MindMethod => Kind::Procedural,
        Source::Profile | Source::AccountMemory => Kind::Personal,
        Source::ProjectPage | Source::ProjectLog | Source::ProjectMemory => Kind::Project,
        Source::CorrectionLog | Source::MindLesson | Source::Correction => Kind::Reflective,
    }
}

/// Where an item came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Provenance {
    pub source: Source,
    /// When the fact was recorded (UTC ms).
    pub at_ms: i64,
    /// The memory scope it lives in.
    pub scope: Target,
    /// The account that owns it.
    pub owner: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Active,
    /// Replaced by the item with this id (a correction, or a newer fact on the same subject).
    Superseded {
        by: String,
    },
    /// Forgotten: the text is gone, only this tombstone stays.
    Deleted {
        at_ms: i64,
    },
}

/// A correction or deletion made through the view: what, why, by whom and when.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub action: String,
    pub reason: String,
    pub by: String,
    pub at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub id: String,
    pub kind: Kind,
    /// What the fact is about; two live items with the same subject, scope and kind conflict.
    pub subject: Option<String>,
    pub text: String,
    pub prov: Provenance,
    pub expires_at_ms: Option<i64>,
    pub status: Status,
    pub pinned: bool,
    /// Set when an admin superseded or deleted the item through the view.
    pub note: Option<Note>,
}

impl Item {
    /// A new active item of `source`'s kind.
    pub fn new(
        id: &str,
        owner: &str,
        scope: Target,
        source: Source,
        text: &str,
        at_ms: i64,
    ) -> Item {
        Item {
            id: id.to_owned(),
            kind: kind_of(source),
            subject: None,
            text: text.to_owned(),
            prov: Provenance {
                source,
                at_ms,
                scope,
                owner: owner.to_owned(),
            },
            expires_at_ms: None,
            status: Status::Active,
            pinned: false,
            note: None,
        }
    }

    pub fn with_subject(mut self, subject: &str) -> Item {
        self.subject = Some(subject.trim().to_ascii_lowercase());
        self
    }

    pub fn owner(&self) -> &str {
        &self.prov.owner
    }

    pub fn expired(&self, now_ms: i64) -> bool {
        self.expires_at_ms.is_some_and(|e| e <= now_ms)
    }

    /// Active and not expired: may be retrieved.
    pub fn live(&self, now_ms: i64) -> bool {
        self.status == Status::Active && !self.expired(now_ms)
    }
}
