//! The brain's memory policy (Brain v2, PR 2a): who may read or write which memory scope.
//!
//! Pure decisions, no file access: a [`Caller`] (what is asking), the account's and project's
//! [`Settings`], an [`Action`] and a [`Target`] go in; [`Decision::Allow`] or a [`Decision::Deny`] with a
//! [`Reason`] kind comes out. Nothing calls this yet (the callers are wired in a later change behind
//! the `memoryV2` feature); it is the one place the rules live.
//!
//! The gate is default-deny: missing or unreadable settings, an unknown shape of caller and every case not
//! named below deny. The checks run in this order, so the first failing one is the reason reported:
//!
//! 1. The Diary companion is a sealed plane: it never touches the brain ([`Reason::DiaryCaller`]).
//! 2. Diary spaces and the Diary-extras project (compared case-insensitively) and a Diary journal turn
//!    are never part of the brain ([`Reason::DiarySpace`]). These two come first, so a sealed-plane attempt
//!    is reported as such even when the settings are unreadable.
//! 3. Settings missing -> [`Reason::NoSettings`]; a caller whose surface and project disagree (a project
//!    chat with no project, a free chat with one) -> [`Reason::BadCaller`].
//! 4. A tainted chat (a Diary tool ran in it, or Diary text was put into it) neither reads nor writes
//!    the brain, on any provider ([`Reason::Tainted`]).
//! 5. A temporary chat reads and writes nothing ([`Reason::Temporary`]).
//! 6. The master switch, the pause switch and the surface switch ([`Reason::MasterOff`],
//!    [`Reason::Paused`], [`Reason::SurfaceOff`]).
//! 7. A read whose text would go to an external provider needs `cloud_ok` ([`Reason::CloudOff`]); a
//!    write stays on this machine and does not.
//! 8. The target: a project scope is only the caller's own project, and only while the project's
//!    memory is on; the global scope is read from a project chat only while `include_global` is on
//!    and is never written from one; a chat scope is only the caller's own chat.

/// What is asking for memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Surface {
    /// A chat outside any project.
    FreeChat,
    /// A chat inside a project.
    ProjectChat,
    /// An agent or specialist run (inside a project or not).
    Agent,
    /// The Diary companion. Sealed: always denied.
    DiaryCompanion,
}

impl Surface {
    /// The kind, for the audit ring and logs.
    pub fn as_str(self) -> &'static str {
        match self {
            Surface::FreeChat => "free-chat",
            Surface::ProjectChat => "project-chat",
            Surface::Agent => "agent",
            Surface::DiaryCompanion => "diary-companion",
        }
    }
}

/// The asking side of a decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub surface: Surface,
    /// The project the caller works in (`None`: none).
    pub project: Option<String>,
    /// The chat the caller is (`None` for an agent run).
    pub chat: Option<String>,
    /// The turn's space id, when the request names one.
    pub space_id: Option<String>,
    /// The turn belongs to a Diary journal entry.
    pub diary_journal: bool,
    /// A temporary chat: no history, no brain.
    pub temporary: bool,
    /// Monotonic: Diary text was or may have been in this chat.
    pub tainted: bool,
    /// The model that will see the context runs on this machine.
    pub local_model: bool,
}

impl Caller {
    /// A caller with nothing set: a free chat on a local model, untainted, not temporary.
    pub fn free_chat(chat: &str) -> Self {
        Caller {
            surface: Surface::FreeChat,
            project: None,
            chat: Some(chat.to_owned()),
            space_id: None,
            diary_journal: false,
            temporary: false,
            tainted: false,
            local_model: true,
        }
    }

    /// A project chat on a local model, untainted, not temporary.
    pub fn project_chat(project: &str, chat: &str) -> Self {
        Caller {
            surface: Surface::ProjectChat,
            project: Some(project.to_owned()),
            ..Caller::free_chat(chat)
        }
    }
}

/// The account's switches and the working project's switches, as stored by the settings change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    /// "Brain memory": the master switch (default off).
    pub master: bool,
    /// "Pause memory": nothing is read or written, nothing is deleted.
    pub paused: bool,
    /// "Use Brain in chats".
    pub chats: bool,
    /// "Use Brain in projects".
    pub projects: bool,
    /// "Use Brain in agents" (default off until receipts exist).
    pub agents: bool,
    /// "Allow Brain context on cloud/external models" (default OFF: Brain notes never leave the box unless the
    /// owner turns this on).
    pub cloud_ok: bool,
    /// The working project's memory switch (the caller's project; ignored with no project).
    pub project_on: bool,
    /// "Include Global memory" for the working project.
    pub include_global: bool,
}

impl Settings {
    /// Everything on, as a test fixture or an explicit opt-in. The shipped default is [`Settings::OFF`].
    pub const ON: Settings = Settings {
        master: true,
        paused: false,
        chats: true,
        projects: true,
        agents: true,
        cloud_ok: true,
        project_on: true,
        include_global: true,
    };

    /// The default: the master switch is off, so everything denies.
    pub const OFF: Settings = Settings {
        master: false,
        paused: false,
        chats: true,
        projects: true,
        agents: false,
        cloud_ok: false,
        project_on: true,
        include_global: true,
    };
}

/// Read context into a prompt, or write what a turn produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Read,
    Write,
}

impl Action {
    pub fn as_str(self) -> &'static str {
        match self {
            Action::Read => "read",
            Action::Write => "write",
        }
    }
}

/// The memory scope asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Global,
    Project(String),
    Chat(String),
}

impl Target {
    /// The kind of scope (never its id), for the audit ring and logs.
    pub fn kind(&self) -> &'static str {
        match self {
            Target::Global => "global",
            Target::Project(_) => "project",
            Target::Chat(_) => "chat",
        }
    }
}

/// Why a request was denied (a kind: never a title, text or path).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    NoSettings,
    DiaryCaller,
    DiarySpace,
    Tainted,
    Temporary,
    MasterOff,
    Paused,
    SurfaceOff,
    CloudOff,
    CrossProject,
    CrossChat,
    ProjectOff,
    GlobalExcluded,
    GlobalNotWritable,
    BadCaller,
}

impl Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Reason::NoSettings => "no-settings",
            Reason::DiaryCaller => "diary-caller",
            Reason::DiarySpace => "diary-space",
            Reason::Tainted => "tainted",
            Reason::Temporary => "temporary",
            Reason::MasterOff => "master-off",
            Reason::Paused => "paused",
            Reason::SurfaceOff => "surface-off",
            Reason::CloudOff => "cloud-off",
            Reason::CrossProject => "cross-project",
            Reason::CrossChat => "cross-chat",
            Reason::ProjectOff => "project-off",
            Reason::GlobalExcluded => "global-excluded",
            Reason::GlobalNotWritable => "global-not-writable",
            Reason::BadCaller => "bad-caller",
        }
    }
}

/// The gate's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Deny(Reason),
}

impl Decision {
    pub fn allowed(self) -> bool {
        self == Decision::Allow
    }
}

/// The project id of the Diary's extras (chats of it are Diary, not brain).
pub const DIARY_EXTRAS: &str = "cowork-diary-extras";

/// Same normalisation as `diary-scope.cjs` `isDiarySpace` / `chat_prepare::retrieval::is_diary_space`:
/// trim Unicode whitespace + BOM, Unicode case-fold (incl. U+0130 `İ` -> `i`), prefix `"diary"`.
fn is_diary_space(s: &str) -> bool {
    let trimmed = s.trim_matches(|c: char| c.is_whitespace() || c == '\u{FEFF}');
    let mut chars = trimmed.chars();
    let mut folded = String::with_capacity(5);
    for _ in 0..5 {
        let Some(c) = chars.next() else {
            return false;
        };
        if c == '\u{0130}' {
            folded.push('i');
        } else {
            for lc in c.to_lowercase() {
                folded.push(lc);
            }
        }
    }
    folded == "diary"
}

/// Whether the caller belongs to the Diary: a Diary space (`diary`, `diary-extras`, any case), the extras
/// project, or a Diary journal turn.
fn diary_bound(caller: &Caller) -> bool {
    let space = caller.space_id.as_deref().is_some_and(is_diary_space);
    let extras = caller
        .project
        .as_deref()
        .is_some_and(|p| p.trim().eq_ignore_ascii_case(DIARY_EXTRAS));
    space || extras || caller.diary_journal
}

/// The default-deny gate.
pub struct PolicyGate;

impl PolicyGate {
    /// Whether `caller` may do `action` on `target` under `settings` (`None`: unreadable, so deny).
    pub fn check(
        caller: &Caller,
        settings: Option<&Settings>,
        action: Action,
        target: &Target,
    ) -> Decision {
        if caller.surface == Surface::DiaryCompanion {
            return Decision::Deny(Reason::DiaryCaller);
        }
        if diary_bound(caller) {
            return Decision::Deny(Reason::DiarySpace);
        }
        let Some(s) = settings else {
            return Decision::Deny(Reason::NoSettings);
        };
        // A caller whose surface and project disagree is a bug in the caller: deny rather than guess.
        let shaped = match caller.surface {
            Surface::ProjectChat => caller.project.is_some(),
            Surface::FreeChat => caller.project.is_none(),
            Surface::Agent | Surface::DiaryCompanion => true,
        };
        if !shaped {
            return Decision::Deny(Reason::BadCaller);
        }
        if caller.tainted {
            return Decision::Deny(Reason::Tainted);
        }
        if caller.temporary {
            return Decision::Deny(Reason::Temporary);
        }
        if !s.master {
            return Decision::Deny(Reason::MasterOff);
        }
        if s.paused {
            return Decision::Deny(Reason::Paused);
        }
        let surface_on = match caller.surface {
            Surface::FreeChat => s.chats,
            Surface::ProjectChat => s.projects,
            Surface::Agent => s.agents,
            Surface::DiaryCompanion => false,
        };
        if !surface_on {
            return Decision::Deny(Reason::SurfaceOff);
        }
        if action == Action::Read && !caller.local_model && !s.cloud_ok {
            return Decision::Deny(Reason::CloudOff);
        }
        match target {
            Target::Project(p) => {
                if caller.project.as_deref() != Some(p.as_str()) {
                    return Decision::Deny(Reason::CrossProject);
                }
                if !s.project_on {
                    return Decision::Deny(Reason::ProjectOff);
                }
            }
            Target::Global => {
                if caller.project.is_some() {
                    if action == Action::Write {
                        return Decision::Deny(Reason::GlobalNotWritable);
                    }
                    if !s.include_global {
                        return Decision::Deny(Reason::GlobalExcluded);
                    }
                }
            }
            Target::Chat(c) => {
                if caller.chat.as_deref() != Some(c.as_str()) {
                    return Decision::Deny(Reason::CrossChat);
                }
            }
        }
        Decision::Allow
    }
}
