//! Noevia auth gateway for upstream Hermes Agent API servers (Hermes P1).
//!
//! Spec: MODELHOST `~/noevia-work/agents/plans/2026-12-06-hermes-p1-auth-gateway.md`.
//!
//! Hermes has no user accounts: one bearer key per profile, and `X-Hermes-Session-Key` names a
//! conversation/memory scope that any key holder may set. Each Noevia account therefore gets its own
//! Hermes instance on the Hermes host, and this gateway is the only way in:
//!
//! * [`login`] is Noevia's own sign-in gate (`server-auth`), read-only on `cowork.db`;
//! * [`identity`] derives everything that names a user to Hermes (the Hermes profile, the MCP
//!   user scope, `X-Hermes-Session-Key`, the profile's upstream bearer key) on the server only,
//!   from the authenticated Noevia account id and server secrets;
//! * [`headers`] refuses client-supplied identity headers and forwards only an allowlist;
//! * [`routes`] is the route allowlist; [`body`] is the field allowlist for request bodies;
//! * [`ledger`] saves which sessions, runs and responses each account owns; [`ids`] reads them
//!   from Hermes's answers;
//! * [`upstreams`] is the operator's list of instance addresses: nothing else is ever dialled;
//! * [`secrets`] reads the root secrets from files;
//! * [`gateway`] chains the decisions and [`serve`] is the HTTP listener and streaming;
//! * [`settings`] turns the environment into all of the above, failing closed;
//! * [`api_keys`] and [`key_store`] are the phone apps' `nvh_` keys; [`phone`] is the rules of the
//!   second, off-by-default listener they connect to;
//! * [`approvals`] reads approval prompts as they pass, so each is answered once by its owner;
//! * [`egress`] (the per-turn Web chip) is decision code with nothing behind it yet: web stays off
//!   in the instances.
//!
//! The switch ([`config::SWITCH_ENV`]) defaults OFF. No deployed binary depends on this crate.

pub mod api_keys;
pub mod approvals;
pub mod body;
pub mod config;
pub mod egress;
pub mod gateway;
pub mod headers;
pub mod identity;
pub mod ids;
pub mod key_store;
pub mod ledger;
pub mod login;
pub mod phone;
pub mod routes;
pub mod secrets;
pub mod serve;
pub mod settings;
pub mod upstreams;

mod hex;

pub use config::{GatewayConfig, Switch};
pub use gateway::{AccountPolicy, Gateway, InboundRequest, Prepared, Refusal, UpstreamRequest};
pub use identity::{
    AccountId, AuthVia, AuthenticatedUser, ProfileName, Role, ScopeSecret, SessionKey, UserScope,
};
pub use ledger::{Kind, Ledger, OwnershipCheck};
pub use routes::Route;
