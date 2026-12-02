//! A window: the calls captured between two times, grouped into call records, with their hosts'
//! totals and their order, closed into a document.

use std::sync::Arc;
use std::time::SystemTime;

use indexmap::IndexMap;
use uuid::Uuid;

use super::call::{
    CallReader, KeptValue, MeasureReading, PathReading, RecordReading, Taken, Untaken,
};
use super::compile::CompiledPlan;
use super::document::{
    BodyUnreadCounts, CallRecord, Document, HostTotal, KeyValue, Loss, SCHEMA_VERSION, Span, Step,
    Truncated,
};
use super::plan::{OVERFLOW_ID, Plan, Record};
use crate::body::{Unparsed, Unread};
use crate::condition::{BodyUnread, Budget};
use crate::request::ObservedRequest;
use crate::redaction::REDACTION_VERSION;
use crate::request_line::Marker;
use crate::timestamp::Timestamp;

// The host totalled for a host first seen past the group ceiling, or past as many hosts as groups.
const OVERFLOW: &str = "[overflow]";

/// Why a call an entry could have taken went to the catch-all with its body's values not told.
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
}

impl BodyUnreadReason {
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
        }
    }
}

/// The calls captured since a window opened, under one plan.
#[derive(Debug)]
pub struct Window {
    plan: Arc<CompiledPlan>,
    start: SystemTime,
    /// Each group's measure totals, by what tells it apart, in the order opened, the overflow
    /// record among them: its record is built when the window closes.
    groups: IndexMap<GroupKey, Vec<u64>>,
    /// Each host's calls, in the order first seen, up to as many hosts as groups and the overflow
    /// marker.
    hosts: IndexMap<String, u64>,
    /// Up to the plan's `max_steps_per_window`: the latest time a call was received by each, and
    /// its record.
    steps: Vec<(SystemTime, usize)>,
    /// The latest time a call was received, from the window's start: a clock stepped back
    /// mustn't write steps out of order.
    latest: SystemTime,
    truncated: Truncated,
}

// The plan's record a group counts in, and its context keys' values: the overflow record has none.
#[derive(Debug, PartialEq, Eq, Hash)]
struct GroupKey {
    record: RecordAt,
    values: Vec<KeyValue>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum RecordAt {
    /// The entry at this index, in plan order.
    Entry(usize),
    CatchAll,
    /// The one record past the ceiling for the calls that would open a new catch-all group.
    Overflow,
}

impl RecordAt {
    // Its id, and the record whose keys and measures it writes: the overflow record writes no keys
    // and the catch-all's measures.
    fn spec(self, plan: &Plan) -> (&str, &Record) {
        match self {
            Self::Entry(index) => (&plan.entries[index].id, &plan.entries[index].record),
            Self::CatchAll => (&plan.catch_all.id, &plan.catch_all.record),
            Self::Overflow => (OVERFLOW_ID, &plan.catch_all.record),
        }
    }
}

// What a record writes of one call, and what its keys and its measures lost.
#[derive(Default)]
struct Written {
    measures: Vec<u64>,
    keys_lost: Lost,
    measures_lost: Lost,
}

// What a call's keys, or its measures, lost.
#[derive(Default)]
struct Lost {
    // Absent, not text, or in a body unread.
    found_nothing: bool,
    budget_spent: bool,
    values_replaced: u64,
    ambiguous: bool,
}

impl Lost {
    fn join(self, other: Lost) -> Lost {
        Lost {
            found_nothing: self.found_nothing || other.found_nothing,
            budget_spent: self.budget_spent || other.budget_spent,
            values_replaced: self.values_replaced + other.values_replaced,
            ambiguous: self.ambiguous || other.ambiguous,
        }
    }
}

impl Window {
    pub fn open(plan: Arc<CompiledPlan>, start: SystemTime) -> Self {
        let truncated = Truncated {
            entries_skipped: plan.entries_skipped() as u64,
            ..Truncated::default()
        };
        Self {
            plan,
            start,
            groups: IndexMap::new(),
            hosts: IndexMap::new(),
            steps: Vec::new(),
            latest: start,
            truncated,
        }
    }

    /// Counts `call`, received at `at`; why its body's values weren't told, if an entry could have
    /// taken it.
    pub fn record(&mut self, call: &ObservedRequest, at: SystemTime) -> Option<BodyUnreadReason> {
        self.record_within(call, at, Budget::default())
    }

    // As `record`, the call read within `budget`.
    pub(crate) fn record_within(
        &mut self,
        call: &ObservedRequest,
        at: SystemTime,
        budget: Budget,
    ) -> Option<BodyUnreadReason> {
        let plan = Arc::clone(&self.plan);
        let mut reader = CallReader::new(call, budget);
        let request_line = call.request_line();
        let (taken, entry) = reader.take(&plan);
        let reason = body_unread_reason(&taken);
        if let Some(reason) = reason {
            count_body_unread(&mut self.truncated.body_unread, reason);
        }
        let catch_all = &plan.plan().catch_all.record;
        let spec = taken.record();
        let (values, mut written) = write(spec, &reader.read(spec));
        let mut key = GroupKey {
            record: entry.map_or(RecordAt::CatchAll, RecordAt::Entry),
            values,
        };
        let at_ceiling = self.groups.len() >= plan.plan().budget.max_groups_per_window as usize;
        // Past the ceiling, an entry's call is the catch-all's, and a new catch-all group the
        // overflow's.
        let coarsened = at_ceiling && !self.groups.contains_key(&key);
        if coarsened && entry.is_some() {
            let values;
            (values, written) = write(catch_all, &reader.read(catch_all));
            key = GroupKey {
                record: RecordAt::CatchAll,
                values,
            };
        }
        if coarsened && !self.groups.contains_key(&key) {
            // Its keys aren't written, so neither is what they lost.
            written.keys_lost = Lost::default();
            key = GroupKey {
                record: RecordAt::Overflow,
                values: Vec::new(),
            };
        }
        let at_entry = matches!(key.record, RecordAt::Entry(_));
        let group = self.groups.entry(key);
        let index = group.index();
        let totals = group.or_insert_with(|| vec![0; written.measures.len()]);
        for (total, bytes) in totals.iter_mut().zip(&written.measures) {
            *total = total.saturating_add(*bytes);
        }
        self.count_lost(written, at_entry);
        self.truncated.calls_coarsened += u64::from(coarsened);
        self.count_host(request_line.host(), at_ceiling);
        self.latest = self.latest.max(at);
        if self.steps.len() < plan.plan().budget.max_steps_per_window as usize {
            self.steps.push((self.latest, index));
        } else {
            self.truncated.steps_dropped += 1;
        }
        reason
    }

    // What `Windowing` tells a plan change by, and reads the window's length from.
    pub(super) fn plan(&self) -> &Arc<CompiledPlan> {
        &self.plan
    }

    // What `Windowing` counts the window's end from.
    pub(super) fn start(&self) -> SystemTime {
        self.start
    }

    // The latest time written: what `Windowing` tells a clock stepped back by.
    pub(super) fn latest(&self) -> SystemTime {
        self.latest
    }

    /// Counts calls lost before reaching the window.
    pub fn count_dropped(&mut self, calls: u64) {
        self.truncated.calls_dropped = self.truncated.calls_dropped.saturating_add(calls);
    }

    /// The window's content, for the sender to make its document; it ends no earlier than its
    /// last call.
    pub fn close(self, end: SystemTime) -> ClosedWindow {
        ClosedWindow {
            end: end.max(self.latest),
            window: self,
        }
    }

    // A host first seen at the group ceiling, or past as many hosts as groups, is totalled under
    // the overflow marker: calls joining one group may each bring a new host.
    fn count_host(&mut self, host: &str, at_ceiling: bool) {
        let ceiling = self.plan.plan().budget.max_groups_per_window as usize;
        let full = at_ceiling || self.hosts.len() >= ceiling;
        let host = if full && !self.hosts.contains_key(host) {
            OVERFLOW
        } else {
            host
        };
        *self.hosts.entry(host.to_owned()).or_default() += 1;
    }

    fn count_lost(&mut self, written: Written, at_entry: bool) {
        let mut lost = written.keys_lost.join(written.measures_lost);
        // The catch-all's calls are of any kind, so a path finding nothing there is no sign of a
        // loss; one the step budget refused still is.
        lost.found_nothing &= at_entry;
        self.truncated.path_unresolved += u64::from(lost.found_nothing || lost.budget_spent);
        self.truncated.values_replaced += lost.values_replaced;
        self.truncated.values_ambiguous += u64::from(lost.ambiguous);
    }
}

/// A closed window, waiting for its sender to make it a document; until then it holds its plan,
/// up to 4 MiB as read, though the plan has changed.
#[derive(Debug)]
pub struct ClosedWindow {
    window: Window,
    end: SystemTime,
}

impl ClosedWindow {
    /// How many records and steps it holds: what a queue of windows bounds its memory by.
    pub fn records_and_steps(&self) -> usize {
        self.window.groups.len() + self.window.steps.len()
    }

    /// Whether Rail Center loses nothing by missing it: no call recorded or dropped.
    /// `entries_skipped` is its plan's, the same in every window.
    pub fn is_empty(&self) -> bool {
        self.window.groups.is_empty() && self.window.truncated.calls_dropped == 0
    }

    // No earlier than its last call: the latest time written once it's closed.
    pub(super) fn end(&self) -> SystemTime {
        self.end
    }

    /// Its plan's `max_unsent_windows`.
    pub fn max_unsent_windows(&self) -> u32 {
        self.window.plan.plan().budget.max_unsent_windows
    }

    /// Given its id, kept when it's sent again; when it was built; and the windows dropped since
    /// the last one sent.
    pub fn into_document(
        self,
        document_id: Uuid,
        generated_at: SystemTime,
        windows_dropped: u64,
    ) -> Document {
        let window = self.window;
        let plan = window.plan.plan();
        Document {
            schema_version: SCHEMA_VERSION,
            generated_at: Timestamp(generated_at),
            document_id,
            agent: plan.agent.clone(),
            plan_version: plan.plan_version,
            plan_hash: plan.content_hash.clone(),
            redaction_version: REDACTION_VERSION,
            window: Span {
                start: Timestamp(window.start),
                end: Timestamp(self.end),
            },
            truncated: Truncated {
                windows_dropped,
                ..window.truncated
            },
            hosts: window
                .hosts
                .into_iter()
                .map(|(host, count)| HostTotal { host, count })
                .collect(),
            records: window
                .groups
                .into_iter()
                .enumerate()
                .map(|(index, (key, totals))| build_record(plan, index, key, totals))
                .collect(),
            sequence: window
                .steps
                .into_iter()
                .map(|(at, index)| Step {
                    at: Timestamp(at),
                    record_id: record_id(index),
                })
                .collect(),
        }
    }
}

fn record_id(index: usize) -> String {
    format!("r{}", index + 1)
}

// The group opened `index`th as its record: each key's name and field type beside its value.
fn build_record(plan: &Plan, index: usize, key: GroupKey, totals: Vec<u64>) -> CallRecord {
    let (entry_id, spec) = key.record.spec(plan);
    let keys = &spec.context_keys[..key.values.len()];
    let field_types = keys
        .iter()
        .filter_map(|key| Some((key.name.clone(), key.field_type.clone()?)))
        .collect();
    let context_keys = keys
        .iter()
        .zip(key.values)
        .map(|(key, value)| (key.name.clone(), value))
        .collect();
    let measures = spec
        .measures
        .iter()
        .zip(totals)
        .map(|(measure, total)| (measure.name.clone(), total))
        .collect();
    CallRecord {
        record_id: record_id(index),
        entry_id: entry_id.to_owned(),
        context_keys,
        field_types,
        measures,
    }
}

fn count_body_unread(counts: &mut BodyUnreadCounts, reason: BodyUnreadReason) {
    let count = match reason {
        BodyUnreadReason::PastCap => &mut counts.past_cap,
        BodyUnreadReason::PastBudget => &mut counts.past_budget,
        BodyUnreadReason::NotSent => &mut counts.not_sent,
        BodyUnreadReason::CutShort => &mut counts.cut_short,
        BodyUnreadReason::NotJson => &mut counts.not_json,
        BodyUnreadReason::Batch => &mut counts.batch,
        BodyUnreadReason::Ambiguous => &mut counts.ambiguous,
        BodyUnreadReason::StepBudget => &mut counts.step_budget,
    };
    *count += 1;
}

fn body_unread_reason(taken: &Taken) -> Option<BodyUnreadReason> {
    let Taken::CatchAll(_, why) = taken else {
        return None;
    };
    Some(match why {
        Untaken::BodyUnread(_, why) => match why {
            BodyUnread::Unread(Unread::PastCap) => BodyUnreadReason::PastCap,
            BodyUnread::Unread(Unread::PastBudget) => BodyUnreadReason::PastBudget,
            BodyUnread::Unread(Unread::NotSent) => BodyUnreadReason::NotSent,
            BodyUnread::Unread(Unread::CutShort) => BodyUnreadReason::CutShort,
            BodyUnread::Unparsed(Unparsed::Malformed) => BodyUnreadReason::NotJson,
            BodyUnread::Unparsed(Unparsed::PastBudget) => BodyUnreadReason::PastBudget,
            BodyUnread::Batch => BodyUnreadReason::Batch,
        },
        Untaken::Ambiguous(_) => BodyUnreadReason::Ambiguous,
        Untaken::Stopped(..) => BodyUnreadReason::StepBudget,
        Untaken::NoEntry | Untaken::Unmatchable(_) | Untaken::Refused(..) => return None,
    })
}

// Its context keys' values, and its measures with what they lost.
fn write(spec: &Record, record: &RecordReading) -> (Vec<KeyValue>, Written) {
    debug_assert_eq!(spec.context_keys.len(), record.context_keys.len());
    let mut written = Written::default();
    let lost = &mut written.keys_lost;
    let values = record
        .context_keys
        .iter()
        .map(|reading| write_value(reading, lost))
        .collect();
    let lost = &mut written.measures_lost;
    written.measures = record
        .measures
        .iter()
        .map(|reading| match reading {
            MeasureReading::SizeInBytes(paths) => add_up(paths, |bytes| *bytes, lost),
            MeasureReading::IsSet(paths) => add_up(paths, |set| u64::from(*set), lost),
        })
        .collect();
    (values, written)
}

// What a measure's paths add, a path unresolved a loss.
fn add_up<T>(paths: &[PathReading<T>], number: impl Fn(&T) -> u64, lost: &mut Lost) -> u64 {
    paths
        .iter()
        .map(|path| match path {
            PathReading::Found(found) => number(found),
            PathReading::Ambiguous => {
                lost.ambiguous = true;
                0
            }
            PathReading::Absent | PathReading::BodyUnread(_) => {
                lost.found_nothing = true;
                0
            }
            PathReading::Refused(_) => {
                lost.budget_spent = true;
                0
            }
        })
        .sum()
}

// A value found, kept or hashed; `null` for nothing found; else why it's lost. Nothing found, a list
// or an object or a body unread counts as unresolved unless the catch-all's; the budget spent, always.
fn write_value(reading: &PathReading<KeptValue>, lost: &mut Lost) -> KeyValue {
    let loss = match reading {
        PathReading::Found(KeptValue::String(text) | KeptValue::Hashed(text)) => {
            return KeyValue::Text(text.clone());
        }
        PathReading::Found(KeptValue::Replaced(_)) => {
            lost.values_replaced += 1;
            Loss::Replaced
        }
        PathReading::Found(KeptValue::Marker(marker)) => {
            lost.values_replaced += u64::from(marker.is_replacement());
            match marker {
                Marker::UnparseableHost | Marker::HostPastLongest => Loss::Unparseable,
                Marker::OtherMethod => Loss::Other,
                Marker::RedactedSegment => Loss::Redacted,
            }
        }
        PathReading::Ambiguous => {
            lost.ambiguous = true;
            Loss::Ambiguous
        }
        PathReading::Absent => {
            lost.found_nothing = true;
            return KeyValue::Nothing;
        }
        PathReading::Found(KeptValue::NotText) => Loss::NotText,
        PathReading::BodyUnread(_) => Loss::BodyUnread,
        PathReading::Refused(_) => Loss::Budget,
    };
    lost.found_nothing |= matches!(loss, Loss::NotText | Loss::BodyUnread);
    lost.budget_spent |= loss == Loss::Budget;
    KeyValue::Lost { lost: loss }
}
