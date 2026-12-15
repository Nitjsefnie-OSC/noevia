//! Context access grants no authority to execute tools (BORROWED-INTELLIGENCE.md: "Separate read
//! access from tool execution, external actions and payments").
//!
//! A remote model's reply may *propose* tool calls. They are data. [`handle_proposals`] is the one
//! place a harness would act on them, and in 1F it executes none: there is no tool grant yet, a
//! `nbi1` grant has no field that could carry one (an extra field fails the canonical encoding,
//! see `grant::verify`), and [`ToolAuthority`] cannot be constructed outside a future, separately
//! approved policy. The executor is never called.

use crate::boundary::{RemoteReply, ToolCall};

/// Proof that a tool call was authorised by a tool policy. Not built by anything in this crate;
/// the private field keeps it that way, so a context grant cannot be turned into one.
#[derive(Debug)]
pub struct ToolAuthority(());

/// Runs a tool. A harness implements it; this crate never calls it.
pub trait ToolExecutor {
    fn execute(&self, call: &ToolCall) -> String;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolVerdict {
    /// No tool authority exists for a borrowed-model proposal.
    Refused { name: String },
}

/// The verdict for every proposed call, in order. `authority` is accepted for the future policy
/// and, since it cannot be constructed here, is always `None` today.
pub fn handle_proposals(
    reply: &RemoteReply,
    _executor: &dyn ToolExecutor,
    authority: Option<&ToolAuthority>,
) -> Vec<ToolVerdict> {
    // Even with an authority value a borrowed model's proposal is not run in 1F: running tools
    // for a borrowed model is a separate approval and a separate policy.
    let _ = authority;
    reply
        .proposed_tools
        .iter()
        .map(|c| ToolVerdict::Refused {
            name: c.name.clone(),
        })
        .collect()
}
