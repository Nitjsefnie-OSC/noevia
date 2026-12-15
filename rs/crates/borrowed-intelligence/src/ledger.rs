//! The grant ledger: single-use consumption and revocation, atomic under one lock.
//!
//! Mirrors `egress::Ledger` (a dropped grant can never come back until its `exp`) with the two
//! rules BORROWED-INTELLIGENCE.md adds: a `once` grant is consumed by the send it authorises (a
//! retry or a fallback needs its own grant), and revocation blocks every later transfer. A
//! revocation covers every grant issued at or before it, so it holds across a restart through
//! [`Ledger::snapshot`] / [`Ledger::restore`]. The snapshot holds nonces, scopes and times only,
//! never a payload.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};

use serde_json::{json, Value};

use crate::grant::{BorrowGrant, Usage};

/// What a revocation covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    /// Revoke-all.
    All,
    /// A company: every model behind this provider.
    Provider(String),
    /// One model of one provider.
    Model { provider: String, model: String },
    /// One grant.
    Nonce(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Revocation {
    scope: Scope,
    /// Every grant with `iat <= at` in scope is dead.
    at: u64,
}

impl Revocation {
    fn covers(&self, g: &BorrowGrant) -> bool {
        g.iat <= self.at
            && match &self.scope {
                Scope::All => true,
                Scope::Provider(p) => *p == g.provider,
                Scope::Model { provider, model } => *provider == g.provider && *model == g.model,
                Scope::Nonce(n) => *n == g.nonce,
            }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LedgerError {
    Revoked,
    /// A `once` grant that was already consumed.
    Replayed,
    Expired,
}

impl LedgerError {
    pub fn reason(self) -> &'static str {
        match self {
            LedgerError::Revoked => "grant was revoked",
            LedgerError::Replayed => "one-use grant was already consumed",
            LedgerError::Expired => "grant has expired",
        }
    }
}

#[derive(Debug, Default)]
struct State {
    /// `once` nonces consumed -> the grant's `exp` (kept until then, so a replay stays refused).
    consumed: HashMap<String, u64>,
    revocations: Vec<Revocation>,
    /// nonce -> time of last successful use, for "last use" in the permission list.
    last_use: HashMap<String, u64>,
}

#[derive(Debug, Default)]
pub struct Ledger {
    state: Mutex<State>,
}

impl Ledger {
    pub fn new() -> Self {
        Self::default()
    }

    /// A poisoned lock is still used: the state is plain data, and refusing to answer would fail
    /// open at the call sites that treat "no answer" as "go on".
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Records a revocation at `now_ms`. It also reaches grants minted a moment earlier in the same
    /// millisecond (`iat <= at`), so a revoke never loses a race with a mint.
    pub fn revoke(&self, scope: Scope, now_ms: u64) {
        let mut st = self.lock();
        st.revocations.push(Revocation { scope, at: now_ms });
    }

    /// Whether a revocation covers this grant right now. Read-only; used just before the bytes leave.
    pub fn is_revoked(&self, g: &BorrowGrant) -> bool {
        self.lock().revocations.iter().any(|r| r.covers(g))
    }

    /// Admits one send under `g`: not revoked, not expired, and (for `once`) not yet consumed, then
    /// records the use. Check and record are one step under the lock, so two racing requests with
    /// one `once` grant cannot both pass.
    pub fn consume(&self, g: &BorrowGrant, now_ms: u64) -> Result<(), LedgerError> {
        let mut st = self.lock();
        st.consumed.retain(|_, exp| *exp > now_ms);
        if st.revocations.iter().any(|r| r.covers(g)) {
            return Err(LedgerError::Revoked);
        }
        if now_ms >= g.exp {
            return Err(LedgerError::Expired);
        }
        if g.usage == Usage::Once && st.consumed.insert(g.nonce.clone(), g.exp).is_some() {
            return Err(LedgerError::Replayed);
        }
        st.last_use.insert(g.nonce.clone(), now_ms);
        Ok(())
    }

    /// When `nonce` was last used, for the permission list.
    pub fn last_use(&self, nonce: &str) -> Option<u64> {
        self.lock().last_use.get(nonce).copied()
    }

    /// Persisted state: consumed nonces and revocations. No payloads, no tokens.
    pub fn snapshot(&self) -> String {
        let st = self.lock();
        let mut consumed: Vec<_> = st.consumed.iter().collect();
        consumed.sort();
        let revs: Vec<Value> = st
            .revocations
            .iter()
            .map(|r| {
                let scope = match &r.scope {
                    Scope::All => json!({"k":"all"}),
                    Scope::Provider(p) => json!({"k":"provider","provider":p}),
                    Scope::Model { provider, model } => {
                        json!({"k":"model","provider":provider,"model":model})
                    }
                    Scope::Nonce(n) => json!({"k":"nonce","nonce":n}),
                };
                json!({"scope":scope,"at":r.at})
            })
            .collect();
        json!({
            "v": 1,
            "consumed": consumed.iter().map(|(n, e)| json!([n, e])).collect::<Vec<_>>(),
            "revocations": revs,
        })
        .to_string()
    }

    /// Rebuilds a ledger from [`Ledger::snapshot`]. Anything unreadable is an error: the caller
    /// must not start with an empty ledger and so forget a revocation.
    pub fn restore(text: &str) -> Result<Self, String> {
        let v: Value = serde_json::from_str(text).map_err(|_| "ledger snapshot is not JSON")?;
        if v.get("v").and_then(Value::as_u64) != Some(1) {
            return Err("ledger snapshot version is not supported".into());
        }
        let bad = || "ledger snapshot is malformed".to_string();
        let mut st = State::default();
        for row in v
            .get("consumed")
            .and_then(Value::as_array)
            .ok_or_else(bad)?
        {
            let pair = row.as_array().ok_or_else(bad)?;
            let nonce = pair.first().and_then(Value::as_str).ok_or_else(bad)?;
            let exp = pair.get(1).and_then(Value::as_u64).ok_or_else(bad)?;
            st.consumed.insert(nonce.to_owned(), exp);
        }
        for row in v
            .get("revocations")
            .and_then(Value::as_array)
            .ok_or_else(bad)?
        {
            let at = row.get("at").and_then(Value::as_u64).ok_or_else(bad)?;
            let sc = row.get("scope").ok_or_else(bad)?;
            let field = |k: &str| {
                sc.get(k)
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .ok_or_else(bad)
            };
            let scope = match sc.get("k").and_then(Value::as_str).ok_or_else(bad)? {
                "all" => Scope::All,
                "provider" => Scope::Provider(field("provider")?),
                "model" => Scope::Model {
                    provider: field("provider")?,
                    model: field("model")?,
                },
                "nonce" => Scope::Nonce(field("nonce")?),
                _ => return Err(bad()),
            };
            st.revocations.push(Revocation { scope, at });
        }
        Ok(Self {
            state: Mutex::new(st),
        })
    }
}
