//! The call record document a window becomes, serialize-only, its fields in the capture plan
//! contract's order.

use std::time::SystemTime;

use indexmap::IndexMap;
use serde::{Serialize, Serializer};
use uuid::Uuid;

use super::held::{NotApplied, NotCapturing};
use super::plan::Plan;
use crate::agent::AgentId;
use crate::redaction::REDACTION_VERSION;
use crate::timestamp::Timestamp;

const SCHEMA_VERSION: &str = "1.1";

/// Why a call an entry could have taken went to the catch-all: the entry undecided, or its
/// evaluation stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BodyUnreadReason {
    PastCap,
    /// The body, or its tree, past the byte budget.
    PastBudget,
    NotSent,
    CutShort,
    NotJson,
    Batch,
    Ambiguous,
    /// The walk spent the step budget on it.
    StepBudget,
    /// A condition the proxy can't use: `unknown_op`, `invalid` or `not_for_use`.
    Unusable,
}

impl BodyUnreadReason {
    /// Every reason, in declaration order (checked below), so its discriminant is its place: a
    /// reason added goes here too.
    pub const ALL: [Self; 9] = [
        Self::PastCap,
        Self::PastBudget,
        Self::NotSent,
        Self::CutShort,
        Self::NotJson,
        Self::Batch,
        Self::Ambiguous,
        Self::StepBudget,
        Self::Unusable,
    ];

    /// Its name in a document's `truncated.body_unread`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PastCap => "past_cap",
            Self::PastBudget => "past_budget",
            Self::NotSent => "not_sent",
            Self::CutShort => "cut_short",
            Self::NotJson => "not_json",
            Self::Batch => "batch",
            Self::Ambiguous => "ambiguous",
            Self::StepBudget => "step_budget",
            Self::Unusable => "unusable",
        }
    }
}

// `ALL` in declaration order, each reason once, or the build fails: a reordering can't mislabel
// a count.
const _: () = {
    let mut index = 0;
    while index < BodyUnreadReason::ALL.len() {
        assert!(BodyUnreadReason::ALL[index] as usize == index);
        index += 1;
    }
};

/// One window's document, as sent to Rail Center's `POST /v1/call-records`.
#[derive(Debug, Serialize)]
pub struct Document {
    schema_version: &'static str,
    generated_at: Timestamp,
    document_id: Uuid,
    #[serde(flatten)]
    closed: ClosedWindow,
}

/// A closed window, waiting for its sender to make it a document: all of it but its id, when it
/// was made and the windows dropped, so it holds its records and never its plan.
#[derive(Debug, Serialize)]
pub struct ClosedWindow {
    // Which key its records' keyed hashes were made with, written whether or not it holds one.
    keyed_hash_key_id: String,
    agent: AgentId,
    status: Status,
    // Each `None` only for a window not capturing; `plan_hash` names a plan refused.
    #[serde(skip_serializing_if = "Option::is_none")]
    plan_version: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    plan_hash: Option<String>,
    redaction_version: u64,
    window: Span,
    truncated: Truncated,
    hosts: Vec<HostTotal>,
    records: Vec<CallRecord>,
    // Empty under a plan asking for no steps.
    #[serde(skip_serializing_if = "Option::is_none")]
    sequence: Option<Vec<Step>>,
    // The queue's, not the document's: unread for a window not capturing, always empty.
    #[serde(skip)]
    max_unsent_windows: u32,
}

impl ClosedWindow {
    // The window `window` spans under `plan`, its keyed hashes made with the key of that id.
    pub(super) fn new(
        plan: &Plan,
        keyed_hash_key_id: String,
        window: Span,
        truncated: Truncated,
        hosts: Vec<HostTotal>,
        records: Vec<CallRecord>,
        sequence: Vec<Step>,
    ) -> Self {
        Self {
            keyed_hash_key_id,
            agent: plan.agent.clone(),
            status: Status::Capturing,
            plan_version: Some(plan.plan_version),
            plan_hash: Some(plan.content_hash.clone()),
            redaction_version: REDACTION_VERSION,
            window,
            truncated,
            hosts,
            records,
            sequence: Some(sequence),
            max_unsent_windows: plan.budget.max_unsent_windows,
        }
    }

    // The window `window` spans with no plan applied, for why: nothing captured.
    pub(super) fn not_capturing(
        held: &NotCapturing,
        keyed_hash_key_id: String,
        window: Span,
    ) -> Self {
        let (status, plan_hash) = match &held.why {
            NotApplied::NoPlan => (Status::NoPlan, None),
            NotApplied::PlanUnknown(hash) => (Status::PlanUnknown, Some(hash.clone())),
            NotApplied::PlanInvalid(hash) => (Status::PlanInvalid, Some(hash.clone())),
            NotApplied::RedactionMismatch(hash) => (Status::RedactionMismatch, Some(hash.clone())),
        };
        Self {
            keyed_hash_key_id,
            agent: held.agent.clone(),
            status,
            plan_version: None,
            plan_hash,
            redaction_version: REDACTION_VERSION,
            window,
            truncated: Truncated::default(),
            hosts: Vec::new(),
            records: Vec::new(),
            sequence: None,
            max_unsent_windows: 0,
        }
    }

    /// How many records and steps it holds: what a queue of windows bounds its memory by.
    pub fn records_and_steps(&self) -> usize {
        self.records.len() + self.sequence.as_ref().map_or(0, Vec::len)
    }

    /// Whether it holds no call recorded or dropped. `entries_skipped` is its plan's, the same in
    /// every window.
    pub fn is_empty(&self) -> bool {
        self.records.is_empty() && self.truncated.calls_dropped == 0
    }

    // No earlier than its last call: the latest time written once it's closed.
    pub(super) fn end(&self) -> SystemTime {
        self.window.end.0
    }

    /// Its plan's `max_unsent_windows`, 0 for a window not capturing.
    pub fn max_unsent_windows(&self) -> u32 {
        self.max_unsent_windows
    }

    /// Given its id, kept when it's sent again; when it was built; and the windows dropped since
    /// the last one sent.
    pub fn into_document(
        mut self,
        document_id: Uuid,
        generated_at: SystemTime,
        windows_dropped: u64,
    ) -> Document {
        self.truncated.windows_dropped = windows_dropped;
        Document {
            schema_version: SCHEMA_VERSION,
            generated_at: Timestamp(generated_at),
            document_id,
            closed: self,
        }
    }
}

// What the proxy was doing in the window.
#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Capturing,
    PlanUnknown,
    PlanInvalid,
    RedactionMismatch,
    NoPlan,
}

#[derive(Debug, Serialize)]
pub(super) struct Span {
    pub(super) start: Timestamp,
    pub(super) end: Timestamp,
}

/// Every count that applies, 0 when nothing was lost.
#[derive(Debug, Default, Serialize)]
pub(super) struct Truncated {
    pub(super) calls_coarsened: u64,
    pub(super) calls_dropped: u64,
    pub(super) entries_skipped: u64,
    pub(super) body_unread: BodyUnreadCounts,
    pub(super) windows_dropped: u64,
    pub(super) path_unresolved: u64,
    pub(super) values_replaced: u64,
    pub(super) values_ambiguous: u64,
    // `None` only for a window not capturing, which has no steps.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) steps_dropped: Option<u64>,
}

/// The calls an entry could have taken that went to the catch-all, by why: every reason written, in
/// its order.
#[derive(Debug, Default)]
pub(super) struct BodyUnreadCounts([u64; BodyUnreadReason::ALL.len()]);

impl BodyUnreadCounts {
    pub(super) fn count(&mut self, reason: BodyUnreadReason) {
        self.0[reason as usize] += 1;
    }
}

impl Serialize for BodyUnreadCounts {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let names = BodyUnreadReason::ALL.map(BodyUnreadReason::as_str);
        serializer.collect_map(names.into_iter().zip(self.0))
    }
}

#[derive(Debug, Serialize)]
pub(super) struct HostTotal {
    pub(super) host: String,
    pub(super) count: u64,
}

#[derive(Debug, Serialize)]
pub(super) struct CallRecord {
    pub(super) record_id: String,
    pub(super) entry_id: String,
    /// Each in the plan's order.
    pub(super) context_keys: IndexMap<String, KeyValue>,
    #[serde(skip_serializing_if = "IndexMap::is_empty")]
    pub(super) field_types: IndexMap<String, String>,
    pub(super) measures: IndexMap<String, u64>,
}

/// A context key's value: the text its function keeps, `null` for nothing there, or
/// `{"lost": reason}`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(untagged)]
pub(super) enum KeyValue {
    Text(String),
    Nothing,
    Lost { lost: Loss },
}

/// Why a context key's value isn't written, coarse so no detail of a value splits groups.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Loss {
    /// A path segment RailMon's rule redacted.
    Redacted,
    /// Past 256 characters, or a vendor key's shape; or an unlisted key that is no plain name, or
    /// in a credential's shape.
    Replaced,
    Ambiguous,
    /// The host, the path or the query.
    Unparseable,
    /// The method.
    Other,
    /// A list or an object; for a key asking an unlisted key, any value but an object.
    NotText,
    BodyUnread,
    /// The step budget spent, a text past the longest judged as SQL, or the headers past the byte
    /// budget.
    Budget,
}

#[derive(Debug, Serialize)]
pub(super) struct Step {
    pub(super) at: Timestamp,
    pub(super) record_id: String,
}
