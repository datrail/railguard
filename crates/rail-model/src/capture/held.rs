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

impl Held {
    /// The plan applied, if one is.
    pub fn plan(&self) -> Option<&Arc<CompiledPlan>> {
        match self {
            Self::Plan(plan) => Some(plan),
            Self::NotCapturing(_) => None,
        }
    }
}

/// Why no plan is applied, for the agent its documents name, in windows of `window_seconds`:
/// capturing nothing.
#[derive(Debug)]
pub struct NotCapturing {
    pub agent: AgentId,
    pub why: NotApplied,
    pub window_seconds: u32,
}

/// Why no plan is applied, as a document's `status` names it; a refusal with the refused plan's
/// `content_hash`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotApplied {
    /// Rail Center holds none for the agent, or hasn't said yet.
    NoPlan,
    /// A `schema_version` major this reader doesn't read.
    PlanUnknown(String),
    PlanInvalid(String),
    RedactionMismatch(String),
}
