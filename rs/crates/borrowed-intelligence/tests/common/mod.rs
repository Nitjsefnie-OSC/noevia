//! Shared fixtures for the 1F tests: loopback mock, endpoints, grants, requests with synthetic
//! markers. Synthetic data only.
#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

pub use borrowed_intelligence::mock::{Behaviour, MockRemote};
pub use borrowed_intelligence::*;

pub const KEY: [u8; 32] = [9u8; 32];
pub const NOW: u64 = 1_800_000_000_000;
pub const HOUR: u64 = 3_600_000;
/// The Diary project's id in these tests. No grant or request here uses it, except where a test
/// says so.
pub const DIARY_PROJECT: &str = "diary-proj-9";

pub const M_ATTACH: &str = "SYNTH-MARKER-ATTACHMENT-7f3a91c2";
pub const M_MEMORY: &str = "SYNTH-MARKER-MEMORY-b81e44d0";
pub const M_TOOL: &str = "SYNTH-MARKER-TOOLOUTPUT-5c09aa17";
pub const M_GOAL: &str = "Summarize the synthetic project status for review.";

/// The shipped policy for the tests: Brain held, Diary project [`DIARY_PROJECT`].
pub fn diary_policy() -> Policy {
    Policy::new(DIARY_PROJECT)
}

pub type ClockFn = Arc<dyn Fn() -> u64 + Send + Sync>;

pub struct Rig {
    pub time: Arc<AtomicU64>,
    pub ledger: Arc<Ledger>,
}

pub fn rig() -> Rig {
    Rig {
        time: Arc::new(AtomicU64::new(NOW)),
        ledger: Arc::new(Ledger::new()),
    }
}

pub fn registry(eps: &[&Endpoint]) -> Registry {
    let mut r = Registry::new();
    for e in eps {
        r.register((*e).clone()).unwrap();
    }
    r
}

impl Rig {
    pub fn clock(&self) -> ClockFn {
        let t = self.time.clone();
        Arc::new(move || t.load(Ordering::SeqCst))
    }
    pub fn borrower(&self, flag: Flag, eps: &[&Endpoint]) -> Borrower {
        self.borrower_with(flag, diary_policy(), self.ledger.clone(), eps)
    }
    pub fn borrower_with(
        &self,
        flag: Flag,
        policy: Policy,
        ledger: Arc<Ledger>,
        eps: &[&Endpoint],
    ) -> Borrower {
        Borrower::new(
            flag,
            BorrowKey::from_bytes(KEY),
            ledger,
            policy,
            self.clock(),
            registry(eps),
        )
    }
    pub fn borrower_via(
        &self,
        ledger: Arc<Ledger>,
        eps: &[&Endpoint],
        transport: Arc<dyn Transport>,
    ) -> Borrower {
        Borrower::with_transport(
            Flag::ON,
            BorrowKey::from_bytes(KEY),
            ledger,
            diary_policy(),
            self.clock(),
            registry(eps),
            transport,
        )
    }
    pub fn advance(&self, ms: u64) {
        self.time.fetch_add(ms, Ordering::SeqCst);
    }
}

pub fn ep(m: &MockRemote, id: &str, provider: &str, model: &str) -> Endpoint {
    Endpoint {
        id: id.into(),
        provider: provider.into(),
        intermediary: DIRECT.into(),
        model: model.into(),
        addr: m.addr(),
    }
}

/// The default endpoint used by most tests.
pub fn default_ep(m: &MockRemote) -> Endpoint {
    ep(m, "ep-main", "mockco", "mock-large")
}

pub fn nonce(tag: &str) -> String {
    format!("{tag:x<22}")
}

pub fn grant_for(e: &Endpoint, cats: &[Category], usage: Usage, tag: &str) -> BorrowGrant {
    let mut categories = cats.to_vec();
    categories.sort();
    categories.dedup();
    BorrowGrant {
        account: "acct-1".into(),
        provider: e.provider.clone(),
        intermediary: e.intermediary.clone(),
        model: e.model.clone(),
        endpoint: e.id.clone(),
        purpose: "review".into(),
        project: "proj-1".into(),
        categories,
        usage,
        iat: NOW,
        exp: NOW + HOUR,
        nonce: nonce(tag),
    }
}

pub fn tok(g: &BorrowGrant) -> String {
    tok_at(g, NOW)
}

/// A token minted at `now`: `mint` refuses an `iat` more than the clock skew after it.
pub fn tok_at(g: &BorrowGrant, now: u64) -> String {
    mint(&BorrowKey::from_bytes(KEY), g, now).unwrap()
}

pub fn attempt(e: &Endpoint, cats: &[Category], usage: Usage, tag: &str) -> Attempt {
    Attempt {
        endpoint_id: e.id.clone(),
        token: tok(&grant_for(e, cats, usage, tag)),
    }
}

pub fn project_origin() -> Origin {
    Origin {
        source: Source::Project,
        space_id: "project-files".into(),
        project_id: "proj-1".into(),
        toolbox: None,
    }
}

pub fn item(id: &str, cat: Category, text: &str) -> ContextItem {
    ContextItem {
        id: id.into(),
        category: cat,
        project: "proj-1".into(),
        text: text.into(),
        origin: project_origin(),
    }
}

pub fn with_origin(mut it: ContextItem, origin: Origin) -> ContextItem {
    it.origin = origin;
    it
}

/// The request with the three marker items planted: an attachment, a memory note, a tool output.
pub fn request() -> BorrowRequest {
    BorrowRequest {
        account: "acct-1".into(),
        project: "proj-1".into(),
        purpose: "review".into(),
        items: vec![
            item("goal", Category::Goal, M_GOAL),
            item(
                "att-1",
                Category::Attachment,
                &format!("Attachment text. {M_ATTACH} end."),
            ),
            item(
                "mem-1",
                Category::Memory,
                &format!("Project note. {M_MEMORY} end."),
            ),
            item(
                "tool-1",
                Category::ToolOutput,
                &format!("Tool said: {M_TOOL}."),
            ),
        ],
    }
}

pub struct Local(pub AtomicUsize);
impl Local {
    pub fn new() -> Self {
        Self(AtomicUsize::new(0))
    }
    pub fn calls(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }
}
impl LocalPath for Local {
    fn continue_locally(&self, req: &BorrowRequest) -> String {
        self.0.fetch_add(1, Ordering::SeqCst);
        format!("local answer from {} items", req.items.len())
    }
}

pub fn ok_mock() -> MockRemote {
    MockRemote::start(Behaviour::Reply {
        text: "remote says hi".into(),
        tool_calls: vec![],
    })
    .unwrap()
}

pub fn has(bytes: &[u8], s: &str) -> bool {
    bytes.windows(s.len()).any(|w| w == s.as_bytes())
}

/// A unique scratch directory under the system temp dir; removed on drop.
pub struct Scratch(pub std::path::PathBuf);
impl Scratch {
    pub fn new(tag: &str) -> Self {
        static N: AtomicUsize = AtomicUsize::new(0);
        let p = std::env::temp_dir().join(format!(
            "bi-{tag}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
    pub fn file(&self, name: &str) -> std::path::PathBuf {
        self.0.join(name)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The best of two runs of `compile` with one withheld item (`held`, a Memory item) and one
/// granted item (`big`, a Goal item). Used to compare scan costs by ratio, not by wall clock.
pub fn time_compile(held: &str, big: &str) -> std::time::Duration {
    let e_mock = ok_mock();
    let e = default_ep(&e_mock);
    let g = grant_for(&e, &[Category::Goal], Usage::Window, "cost");
    let mut req = request();
    req.items = vec![
        item("held", Category::Memory, held),
        item("big", Category::Goal, big),
    ];
    let mut best = std::time::Duration::MAX;
    for _ in 0..2 {
        let t = std::time::Instant::now();
        let p = compile(&req, &g, &diary_policy());
        best = best.min(t.elapsed());
        assert!(
            p.items.iter().any(|i| i.id == "big"),
            "the big item was withheld"
        );
    }
    best
}
