//! Completion barrier for every revocation, including context invalidation: record it first, then have Node advance
//! its executor epoch. Time and wrapper-entry reports never establish that a write was sent.
use reqwest::header::{HeaderName, HeaderValue};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;

/// Chat executor slice 2 (strict `^1$`, off by default): a revoke also revokes the front's own turn fences in
/// process, and Node's acknowledgements count as given while Node is provably absent (node_presence.rs).
pub const SWITCH: &str = "NOEVIA_RUST_APPROVAL_REVOKE";
/// Printed once at startup when the switch is on (no secrets).
pub const STARTUP_LOG: &str =
    "noevia-server: approval revokes and fence closes need no Node acknowledgement while Node is provably absent (NOEVIA_RUST_APPROVAL_REVOKE=1)";

#[derive(Debug)]
pub struct Pending;

#[derive(Clone)]
pub struct Revoker {
    client: Option<crate::egress::Client>,
    base: String,
    token: Option<HeaderValue>,
    cleanup: Arc<Semaphore>,
    /// Set only under [`SWITCH`]: the proof that lets an unreachable Node count as having acknowledged.
    absent: Option<Arc<crate::node_presence::NodePresence>>,
}
impl std::fmt::Debug for Revoker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Revoker { .. }")
    }
}
impl Revoker {
    pub fn new(base: String, token: Option<String>) -> Self {
        let token = token
            .filter(|t| !t.is_empty())
            .and_then(|t| HeaderValue::from_str(&t).ok())
            .map(|mut t| {
                t.set_sensitive(true);
                t
            });
        let client = crate::egress::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(2))
            .build()
            .ok();
        Self {
            client,
            base,
            token,
            cleanup: Arc::new(Semaphore::new(1)),
            absent: None,
        }
    }
    /// Under [`SWITCH`]: when Node is provably absent (its listener refused every connection for the settle
    /// time) there is no executor epoch left to advance, so the acknowledgement is given here. Short of that
    /// proof (Node answering, hung, or only just gone) it is asked for exactly as before.
    pub fn with_node_absent(mut self, presence: Arc<crate::node_presence::NodePresence>) -> Self {
        self.absent = Some(presence);
        self
    }
    pub async fn ack(&self, user: &str, chat: Option<&str>) -> Result<(), Pending> {
        if let Some(presence) = &self.absent {
            if presence.proven_absent().await {
                return Ok(());
            }
        }
        let client = self.client.as_ref().ok_or(Pending)?;
        let token = self.token.as_ref().ok_or(Pending)?;
        // Covers response body consumption as well as connection and response headers.
        tokio::time::timeout(Duration::from_secs(2), async {
            let response = client
                .post(format!("{}/internal/approvals/revoke", self.base))
                .header(
                    HeaderName::from_static("x-noevia-store-token"),
                    token.clone(),
                )
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(
                    json!({"user":user,"chat":chat,"protocol":crate::approval_registry::PROTOCOL})
                        .to_string(),
                )
                .send()
                .await
                .map_err(|_| Pending)?;
            if response.status() != reqwest::StatusCode::OK {
                return Err(Pending);
            }
            let bytes = response.bytes().await.map_err(|_| Pending)?;
            let answer: Value = serde_json::from_slice(&bytes).map_err(|_| Pending)?;
            if answer.get("acknowledged").and_then(Value::as_bool) == Some(true)
                && answer.get("protocol").and_then(Value::as_str)
                    == Some(crate::approval_registry::PROTOCOL)
            {
                Ok(())
            } else {
                Err(Pending)
            }
        })
        .await
        .map_err(|_| Pending)?
    }
}
impl crate::App {
    /// Only the requested scope gates completion. Its generation is captured before the await;
    /// a concurrent newer invalidation cannot be retired by this acknowledgement.
    async fn target_approval_fence(&self, user: &str, chat: Option<&str>) -> Result<(), Pending> {
        tokio::time::timeout(Duration::from_secs(2), async {
            let cover = self.approvals.covering_fence().map_err(|_| Pending)?;
            self.config.approval_revocation.ack(user, chat).await?;
            self.approvals
                .acknowledge_through(user, chat, cover.through)
                .map_err(|_| Pending)
        })
        .await
        .map_err(|_| Pending)?
    }

    /// At most one bounded cleanup runs per peer. No caller awaits unrelated acknowledgements;
    /// each successful scope retires its covered generations, and failures stay retryable.
    pub fn drain_approval_invalidations(&self) {
        let revoker = self.config.approval_revocation.clone();
        let Ok(permit) = Arc::clone(&revoker.cleanup).try_acquire_owned() else {
            return;
        };
        let registry = Arc::clone(&self.approvals);
        tokio::spawn(async move {
            let _permit = permit;
            let _ = tokio::time::timeout(Duration::from_secs(2), async {
                let Ok(cover) = registry.covering_fence() else {
                    return;
                };
                for (user, chat) in cover.chats {
                    if revoker.ack(&user, Some(&chat)).await.is_ok() {
                        let _ = registry.acknowledge_through(&user, Some(&chat), cover.through);
                    }
                }
            })
            .await;
        });
    }

    pub async fn confirm_approval_invalidation(
        &self,
        user: &str,
        chat: &str,
        mut generation: Option<u64>,
    ) -> Result<(), Pending> {
        tokio::time::timeout(Duration::from_secs(2), async {
            while generation.is_some() {
                self.target_approval_fence(user, Some(chat)).await?;
                generation = self
                    .approvals
                    .pending_invalidation(user, chat)
                    .map_err(|_| Pending)?;
            }
            Ok::<(), Pending>(())
        })
        .await
        .map_err(|_| Pending)??;
        self.drain_approval_invalidations();
        Ok(())
    }

    /// Under [`SWITCH`] or `NOEVIA_RUST_CHAT_FENCE` (core then keeps no revoke record of its own, so this front's
    /// fences must hold every revoke themselves): the revoke reaches this front's own turn fences directly
    /// (held approvals answered up to now lapse) instead of only through Node's `frontRevoked` relay, which is one
    /// unretried call and which a Node-off front has no one to run. Confirmed only after the fence owner's
    /// ack-or-wait; a revoke it could not confirm is not confirmed to the caller (`Pending`, retried by the
    /// caller as any other). Neither switch, or no fence owner: nothing.
    async fn revoke_turn_fences(&self, user: &str, chat: Option<&str>) -> Result<(), Pending> {
        // Chat executor slice 3: with the grants in this process (NOEVIA_RUST_CHAT_GRANTS=1) its revokes reach
        // the fences here too, not only through Node's relay.
        if !(self.config.approval_revoke || self.config.chat_fence || self.config.chat_grants) {
            return Ok(());
        }
        let Some(owner) = &self.turn_fences else {
            return Ok(());
        };
        let stripped = chat.map(crate::turn_fence::safe_chat_id);
        // A chat id with nothing left after stripping never had a token (Node refuses to start one for it).
        if stripped.as_deref().is_some_and(str::is_empty) {
            return Ok(());
        }
        if owner.revoke_in_process(user, stripped.as_deref()).await {
            Ok(())
        } else {
            Err(Pending)
        }
    }

    pub async fn revoke_approvals(&self, user: &str, chat: &str) -> Result<bool, Pending> {
        let revoked = self.approvals.revoke(user, chat);
        self.revoke_turn_fences(user, Some(chat)).await?;
        self.target_approval_fence(user, Some(chat)).await?;
        self.drain_approval_invalidations();
        Ok(revoked)
    }
    pub async fn revoke_project_approvals(
        &self,
        user: &str,
        project: &str,
    ) -> Result<usize, Pending> {
        let revoked = self.approvals.revoke_project(user, project);
        self.revoke_turn_fences(user, None).await?;
        self.target_approval_fence(user, None).await?;
        self.drain_approval_invalidations();
        Ok(revoked)
    }
}
