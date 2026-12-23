//! A plain "no" while the account is locked. The Diary lock closes every address that could lead outside; that also
//! closed the one answer that starts nothing and sends nothing: "Deny", and the stops. These get through, word for
//! word, and nothing else does. Whatever goes on after a "no" meets the lock again at its own requests.
//!
//! Two doors, both needed: [`let_in`] at the front gate (lib.rs `answer`) for the address and the caller, [`admit`]
//! in the route, after sign-in and CSRF, for the body.
use crate::egress::{self, CredentialScope};
use crate::hermes_diary_bridge::{
    diary_egress_tainted_for_ctx, diary_tainted_refused_response, LineageHeader,
};
use crate::{legacy_proxy, routes, App};
use axum::body::Body;
use axum::http::{Method, Response};
use serde::Deserialize;
use std::sync::Arc;
use std::time::Duration;

/// Room for a "no" and an approval id, many times over.
const LIMIT: usize = 4 * 1024;
const WITHIN: Duration = Duration::from_secs(10);

/// Who asked. Each question has a "no" of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Question {
    /// A chat: "deny" to a write, "local" to where it may run. Which of the two was asked, the route checks.
    Chat,
    /// A code or a browser task: "deny", naming the approval.
    Task,
    /// An agent: "reject".
    Agent,
}

// `deny_unknown_fields` with plain strings: no `remember`, no field twice, no list that reads as the word.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChatNo {
    decision: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct TaskNo {
    decision: String,
    approval_id: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentNo {
    choice: String,
}

impl Question {
    /// Whether these bytes are this question's plain "no" and nothing besides.
    pub fn is_no(self, body: &[u8]) -> bool {
        // serde also reads a struct from a list (`["deny"]`).
        if body.trim_ascii_start().first() != Some(&b'{') {
            return false;
        }
        match self {
            Question::Chat => serde_json::from_slice::<ChatNo>(body)
                .is_ok_and(|b| matches!(b.decision.as_str(), "deny" | "local")),
            Question::Task => serde_json::from_slice::<TaskNo>(body)
                .is_ok_and(|b| b.decision == "deny" && !b.approval_id.is_empty()),
            Question::Agent => {
                serde_json::from_slice::<AgentNo>(body).is_ok_and(|b| b.choice == "reject")
            }
        }
    }
}

/// The person in their own browser: a session cookie, and no mark of one of Novie's sessions on the request. A key,
/// a device's token and an unknown caller are not.
fn by_hand() -> bool {
    egress::current_context().is_some_and(|c| {
        c.tenant().is_some()
            && c.credential_scope() == CredentialScope::BrowserSession
            && c.lineage() == LineageHeader::Absent
    })
}

/// The addresses of the four answers and the four stops, exactly, where this server answers them itself.
fn is_door(app: &App, method: &Method, path: &str) -> bool {
    if method != Method::POST
        || legacy_proxy::normalize_legacy_path(path).as_deref() != Some(path)
        || crate::hidden_project_path(path)
    {
        return false;
    }
    let segs: Vec<&str> = path.split('/').skip(1).collect();
    match segs.as_slice() {
        ["api", "tool-approvals", id] => {
            !id.is_empty()
                && routes::dispatch_under("POST", path, app.config.switches())
                    == Some(routes::Native::ToolApprovals)
        }
        ["api", "agents", "approvals", id] | ["api", "agents", "runs", id, "cancel"] => {
            app.config.agents_feed && server_agents::id_shaped(id)
        }
        ["api", "agents", "stop"] => app.config.agents_feed,
        ["api", "projects", _, "code", _, _] => {
            use crate::code_routes::{parse, Action};
            matches!(
                parse("POST", path),
                Some(Action::Decide(..) | Action::Cancel(..))
            )
        }
        ["api", "projects", _, "browser", _, "approve" | "cancel"] => {
            app.config.browser.executor
                && browser_task::routes::parse(path).is_some_and(|t| t.task.is_some())
        }
        _ => false,
    }
}

/// The front gate's question about a locked caller: may this request go on to its route?
pub fn let_in(app: &App, method: &Method, path: &str) -> bool {
    is_door(app, method, path) && by_hand()
}

/// What [`admit`] let through.
pub struct Admitted {
    pub body: Body,
    /// The account is locked: this is a plain "no".
    pub locked: bool,
}

/// For a route that takes an answer, after sign-in and CSRF. Not locked: the body goes on unread. Locked (or nobody
/// can tell): only the plain "no" of a person in their browser goes on, everything else is the lock's usual 403.
///
/// Asks the lock without `egress::refuse_if_tenant_tainted`, whose mark would turn the answer to a "no" into a 403.
pub async fn admit(
    app: &Arc<App>,
    user: &str,
    asked: Question,
    body: Body,
) -> Result<Admitted, Box<Response<Body>>> {
    if !diary_egress_tainted_for_ctx(app, user).await {
        return Ok(Admitted {
            body,
            locked: false,
        });
    }
    if by_hand() {
        let read = crate::account_routes::read_body(body, LIMIT);
        if let Ok(Ok(read)) = tokio::time::timeout(WITHIN, read).await {
            if !read.over && asked.is_no(&read.bytes) {
                return Ok(Admitted {
                    body: Body::from(read.bytes),
                    locked: true,
                });
            }
        }
    }
    Err(Box::new(diary_tainted_refused_response()))
}

#[cfg(test)]
mod tests {
    use super::Question::{Agent, Chat, Task};

    #[test]
    fn each_question_has_its_own_no_and_only_that() {
        let all = [
            (Chat, r#"{"decision":"deny"}"#),
            (Chat, r#" { "decision" : "local" } "#),
            (Task, r#"{"decision":"deny","approvalId":"a"}"#),
            (Agent, r#"{"choice":"reject"}"#),
        ];
        for (asked, no) in all {
            for q in [Chat, Task, Agent] {
                assert_eq!(q.is_no(no.as_bytes()), q == asked, "{q:?} {no}");
            }
        }
    }

    #[test]
    fn nothing_that_only_looks_like_a_no() {
        for (q, body) in [
            (Chat, r#"{"decision":"approve"}"#),
            (Chat, r#"{"decision":"cloud"}"#),
            (Chat, r#"{"decision":"deny","remember":false}"#),
            (Chat, r#"{"decision":["deny"]}"#),
            (Chat, r#"{"decision":"approve","decision":"deny"}"#),
            (Chat, r#"["deny"]"#),
            (Chat, "\u{feff}{\"decision\":\"deny\"}"),
            (Chat, r#"{"decision":"deny"} {}"#),
            (Task, r#"{"decision":"local","approvalId":"a"}"#),
            (Task, r#"{"decision":"deny","approvalId":""}"#),
            (Task, r#"{"decision":"deny","approval_id":"a"}"#),
            (Task, r#"["deny","a"]"#),
            (Agent, r#"{"choice":"approve"}"#),
            (Agent, r#"["reject"]"#),
            (Agent, ""),
        ] {
            assert!(!q.is_no(body.as_bytes()), "{q:?} {body}");
        }
    }
}
