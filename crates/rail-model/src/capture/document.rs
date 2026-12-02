//! The call record document a window becomes, serialize-only, its fields in the field reference's
//! order.

use indexmap::IndexMap;
use serde::{Serialize, Serializer};
use uuid::Uuid;

use super::window::BodyUnreadReason;
use crate::agent::AgentId;
use crate::timestamp::Timestamp;

pub(crate) const SCHEMA_VERSION: &str = "1.0";

/// One window's document, as sent to Rail Center's `POST /v1/call-records`.
#[derive(Debug, Serialize)]
pub struct Document {
    pub(crate) schema_version: &'static str,
    pub(crate) generated_at: Timestamp,
    pub(crate) document_id: Uuid,
    pub(crate) agent: AgentId,
    pub(crate) plan_version: u64,
    pub(crate) plan_hash: String,
    pub(crate) redaction_version: u64,
    pub(crate) window: Span,
    pub(crate) truncated: Truncated,
    pub(crate) hosts: Vec<HostTotal>,
    pub(crate) records: Vec<CallRecord>,
    /// Empty under a plan asking for no steps.
    pub(crate) sequence: Vec<Step>,
}

#[derive(Debug, Serialize)]
pub(crate) struct Span {
    pub(crate) start: Timestamp,
    pub(crate) end: Timestamp,
}

/// Every count that applies, 0 when nothing was lost.
#[derive(Debug, Default, Serialize)]
pub(crate) struct Truncated {
    pub(crate) calls_coarsened: u64,
    pub(crate) calls_dropped: u64,
    pub(crate) entries_skipped: u64,
    pub(crate) body_unread: BodyUnreadCounts,
    pub(crate) windows_dropped: u64,
    pub(crate) path_unresolved: u64,
    pub(crate) values_replaced: u64,
    pub(crate) values_ambiguous: u64,
    pub(crate) steps_dropped: u64,
}

/// The calls an entry could have taken whose body's values weren't told, by why: every reason
/// written, in its order.
#[derive(Debug, Default)]
pub(crate) struct BodyUnreadCounts([u64; BodyUnreadReason::NAMES.len()]);

impl BodyUnreadCounts {
    pub(crate) fn count(&mut self, reason: BodyUnreadReason) {
        self.0[reason as usize] += 1;
    }
}

impl Serialize for BodyUnreadCounts {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(BodyUnreadReason::NAMES.iter().zip(self.0))
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct HostTotal {
    pub(crate) host: String,
    pub(crate) count: u64,
}

#[derive(Debug, Serialize)]
pub(crate) struct CallRecord {
    pub(crate) record_id: String,
    pub(crate) entry_id: String,
    /// Each in the plan's order.
    pub(crate) context_keys: IndexMap<String, KeyValue>,
    #[serde(skip_serializing_if = "IndexMap::is_empty")]
    pub(crate) field_types: IndexMap<String, String>,
    pub(crate) measures: IndexMap<String, u64>,
}

/// A context key's value: the string found, `null` for nothing there, or `{"lost": reason}`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(untagged)]
pub(crate) enum KeyValue {
    Text(String),
    Nothing,
    Lost { lost: Loss },
}

/// Why a context key's value isn't written, coarse so no detail of a value splits groups.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Loss {
    /// A path segment RailMon's rule redacted.
    Redacted,
    /// Past 256 characters, or a vendor key's shape.
    Replaced,
    Ambiguous,
    /// The host.
    Unparseable,
    /// The method.
    Other,
    /// A list or an object.
    NotText,
    BodyUnread,
    /// The step budget spent.
    Budget,
}

#[derive(Debug, Serialize)]
pub(crate) struct Step {
    pub(crate) at: Timestamp,
    pub(crate) record_id: String,
}
