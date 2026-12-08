//! What capture runs under: a plan applied, or, while none is, why, windowed as a plan is.

use std::sync::Arc;

use super::compile::CompiledPlan;
use crate::agent::AgentId;

/// A plan applied, or why none is; a new `Arc` is a change, closing the open window.
#[derive(Clone, Debug)]
pub enum Held {
    Plan(Arc<CompiledPlan>),
    NotCapturing(Arc<NotCapturing>),
}

/// Why no plan is applied, for the agent its documents name, in windows of `window_seconds`:
/// capturing nothing.
#[derive(Debug, PartialEq, Eq)]
pub struct NotCapturing {
    pub agent: AgentId,
    pub why: NotApplied,
    pub window_seconds: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotApplied {
    /// Rail Center holds none for the agent, or hasn't said yet.
    NoPlan,
    /// The plan of `content_hash`, refused.
    Refused {
        refusal: Refusal,
        content_hash: String,
    },
}

/// Why a plan was refused, as a document's `status` names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// A `schema_version` major this reader doesn't read.
    PlanUnknown,
    PlanInvalid,
    RedactionMismatch,
}
