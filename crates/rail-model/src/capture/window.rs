//! A window: the calls captured between two times, grouped into call records, with their hosts'
//! totals and their order, closed into a document.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use indexmap::IndexMap;

use super::call::{CallReader, KeptValue, MeasureReading, PathReading, Taken, Untaken};
use super::compile::CompiledPlan;
use super::document::{
    BodyUnreadReason, CallRecord, ClosedWindow, HostTotal, KeyValue, Loss, Span, Step, Truncated,
};
use super::plan::{ContextKey, Measure, OVERFLOW_ID, Plan, Record};
use crate::body::{Unparsed, Unread};
use crate::condition::{BodyUnread, Budget, Unanswered, Undecided};
use crate::keyed_hash::HashKey;
use crate::request::ObservedRequest;
use crate::request_line::Marker;
use crate::timestamp::Timestamp;

// The host totalled for a host first seen past the group ceiling, or past as many hosts as groups.
const OVERFLOW: &str = "[overflow]";

/// The calls captured since a window opened, under one plan.
#[derive(Debug)]
pub struct Window {
    plan: Arc<CompiledPlan>,
    /// What its records' keyed hashes are made with.
    hash_key: Arc<HashKey>,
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
    // The entry at this index, in plan order.
    Entry(usize),
    CatchAll,
    // The one record past the ceiling for the calls that would open a new catch-all group.
    Overflow,
}

impl RecordAt {
    // The plan's record a call counting here is read by: the overflow record's calls are the
    // catch-all's.
    fn record(self, plan: &Plan) -> &Record {
        match self {
            Self::Entry(index) => &plan.entries[index].record,
            Self::CatchAll | Self::Overflow => &plan.catch_all.record,
        }
    }

    // Its id, and the keys and measures it writes: the overflow record writes no keys.
    fn spec(self, plan: &Plan) -> (&str, &[ContextKey], &[Measure]) {
        let record = self.record(plan);
        match self {
            Self::Entry(index) => (
                &plan.entries[index].id,
                &record.context_keys,
                &record.measures,
            ),
            Self::CatchAll => (&plan.catch_all.id, &record.context_keys, &record.measures),
            Self::Overflow => (OVERFLOW_ID, &[], &record.measures),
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
    /// Opened at `start` under `plan`, its keyed hashes made with `hash_key`.
    pub fn open(plan: Arc<CompiledPlan>, hash_key: Arc<HashKey>, start: SystemTime) -> Self {
        let truncated = Truncated {
            entries_skipped: plan.skipped_entries().count() as u64,
            steps_dropped: Some(0),
            ..Truncated::default()
        };
        Self {
            plan,
            hash_key,
            start,
            groups: IndexMap::new(),
            hosts: IndexMap::new(),
            steps: Vec::new(),
            latest: start,
            truncated,
        }
    }

    /// Counts `call`, received at `at`; why an entry that could have taken it was undecided, or its
    /// evaluation stopped, if one was.
    pub fn record(&mut self, call: &ObservedRequest, at: SystemTime) -> Option<BodyUnreadReason> {
        self.record_within(call, at, Budget::default())
    }

    /// As `record`, the call read within `budget`, which its matching and its record share.
    pub fn record_within(
        &mut self,
        call: &ObservedRequest,
        at: SystemTime,
        budget: Budget,
    ) -> Option<BodyUnreadReason> {
        let plan = Arc::clone(&self.plan);
        let mut reader = CallReader::new(call, budget);
        let taken = reader.take(&plan);
        let reason = body_unread_reason(&taken);
        if let Some(reason) = reason {
            self.truncated.body_unread.count(reason);
        }
        let taken = match taken {
            Taken::Entry(index, _) => RecordAt::Entry(index),
            Taken::CatchAll(..) => RecordAt::CatchAll,
        };
        let at_ceiling = self.groups.len() >= plan.plan().budget.max_groups_per_window as usize;
        let (key, written) = self.group_of(plan.plan(), taken, &mut reader, at_ceiling);
        let record = key.record;
        let index = self.add_to_group(key, &written.measures);
        self.count_lost(written, record);
        self.truncated.calls_coarsened += u64::from(record != taken);
        self.count_host(call.request_line().host(), at_ceiling);
        self.count_step(at, index);
        reason
    }

    // The group a call `taken` by that record counts in, and what its record writes of it: past
    // the ceiling, an entry's call is the catch-all's, and a new catch-all group the overflow's.
    fn group_of(
        &self,
        plan: &Plan,
        taken: RecordAt,
        reader: &mut CallReader,
        at_ceiling: bool,
    ) -> (GroupKey, Written) {
        let (key, written) = written_at(taken, plan, reader, &self.hash_key);
        if !at_ceiling || self.groups.contains_key(&key) {
            return (key, written);
        }
        let (key, written) = match taken {
            RecordAt::Entry(_) => written_at(RecordAt::CatchAll, plan, reader, &self.hash_key),
            RecordAt::CatchAll | RecordAt::Overflow => (key, written),
        };
        if self.groups.contains_key(&key) {
            return (key, written);
        }
        let overflow = GroupKey {
            record: RecordAt::Overflow,
            values: Vec::new(),
        };
        (overflow, written)
    }

    // Adds `measures` to `key`'s group, opened if new; its index, in the order opened.
    fn add_to_group(&mut self, key: GroupKey, measures: &[u64]) -> usize {
        let group = self.groups.entry(key);
        let index = group.index();
        let totals = group.or_insert_with(|| vec![0; measures.len()]);
        for (total, bytes) in totals.iter_mut().zip(measures) {
            *total = total.saturating_add(*bytes);
        }
        index
    }

    // A step for the group at `index`, stamped no earlier than the latest time written, up to the
    // plan's `max_steps_per_window`.
    fn count_step(&mut self, at: SystemTime, index: usize) {
        self.latest = self.latest.max(at);
        if self.steps.len() < self.plan.plan().budget.max_steps_per_window as usize {
            self.steps.push((self.latest, index));
        } else {
            // Some from `Window::open`.
            if let Some(dropped) = &mut self.truncated.steps_dropped {
                *dropped += 1;
            }
        }
    }

    // What `Windowing` tells a plan change by.
    pub(super) fn plan(&self) -> &Arc<CompiledPlan> {
        &self.plan
    }

    /// The first multiple of its plan's `window_seconds` since the epoch after its start, where the
    /// proxy closes it; none past the latest time, so a clock that far ends a window only by the
    /// plan going or stepping back.
    pub fn end(&self) -> Option<SystemTime> {
        end_of(self.start, self.plan.plan().window_seconds)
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
        let plan = self.plan.plan();
        let hosts = self
            .hosts
            .into_iter()
            .map(|(host, count)| HostTotal { host, count })
            .collect();
        let records = self
            .groups
            .into_iter()
            .enumerate()
            .map(|(index, (key, totals))| build_record(plan, index, key, totals))
            .collect();
        let sequence = self
            .steps
            .into_iter()
            .map(|(at, index)| Step {
                at: Timestamp(at),
                record_id: record_id(index),
            })
            .collect();
        let end = end.max(self.latest);
        ClosedWindow::new(
            plan,
            self.hash_key.id(),
            Span {
                start: Timestamp(self.start),
                end: Timestamp(end),
            },
            self.truncated,
            hosts,
            records,
            sequence,
        )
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

    // What a call counted in `record` lost.
    fn count_lost(&mut self, written: Written, record: RecordAt) {
        let keys_lost = match record {
            // Its keys aren't written, so neither is what they lost.
            RecordAt::Overflow => Lost::default(),
            RecordAt::Entry(_) | RecordAt::CatchAll => written.keys_lost,
        };
        let mut lost = keys_lost.join(written.measures_lost);
        // Only an entry's calls are of one kind, so a path finding nothing elsewhere is no sign of
        // a loss; one the step budget stopped still is.
        lost.found_nothing &= matches!(record, RecordAt::Entry(_));
        self.truncated.path_unresolved += u64::from(lost.found_nothing || lost.budget_spent);
        self.truncated.values_replaced += lost.values_replaced;
        self.truncated.values_ambiguous += u64::from(lost.ambiguous);
    }
}

// The first multiple of `window_seconds` since the epoch after `start`, if it's a time; none for 0,
// which a plan can't hold but a placeholder built by hand can.
pub(super) fn end_of(start: SystemTime, window_seconds: u32) -> Option<SystemTime> {
    let seconds = u64::from(window_seconds);
    // The proxy never runs before 1970, so such a time reads as the epoch.
    let since_epoch = start
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let end = (since_epoch.checked_div(seconds)? + 1).checked_mul(seconds)?;
    UNIX_EPOCH.checked_add(Duration::from_secs(end))
}

fn record_id(index: usize) -> String {
    format!("r{}", index + 1)
}

// The group opened `index`th as its record: each key's name and field type beside its value.
fn build_record(plan: &Plan, index: usize, key: GroupKey, totals: Vec<u64>) -> CallRecord {
    let (entry_id, keys, measures) = key.record.spec(plan);
    debug_assert_eq!(keys.len(), key.values.len());
    let field_types = keys
        .iter()
        .filter_map(|key| Some((key.name.clone(), key.field_type.clone()?)))
        .collect();
    let context_keys = keys
        .iter()
        .zip(key.values)
        .map(|(key, value)| (key.name.clone(), value))
        .collect();
    let measures = measures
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

fn body_unread_reason(taken: &Taken) -> Option<BodyUnreadReason> {
    let Taken::CatchAll(_, why) = taken else {
        return None;
    };
    Some(match why {
        Untaken::Unanswered(_, Unanswered::Undecided(Undecided::BodyUnread(why))) => match why {
            BodyUnread::Unread(Unread::PastCap) => BodyUnreadReason::PastCap,
            BodyUnread::Unread(Unread::PastBudget) => BodyUnreadReason::PastBudget,
            BodyUnread::Unread(Unread::NotSent) => BodyUnreadReason::NotSent,
            BodyUnread::Unread(Unread::CutShort) => BodyUnreadReason::CutShort,
            BodyUnread::Unparsed(Unparsed::Malformed) => BodyUnreadReason::NotJson,
            BodyUnread::Unparsed(Unparsed::PastBudget) => BodyUnreadReason::PastBudget,
            BodyUnread::Batch => BodyUnreadReason::Batch,
        },
        Untaken::Unanswered(_, Unanswered::Undecided(Undecided::Ambiguous)) => {
            BodyUnreadReason::Ambiguous
        }
        Untaken::Unanswered(
            _,
            Unanswered::Undecided(Undecided::UnknownOp | Undecided::Invalid | Undecided::NotForUse),
        ) => BodyUnreadReason::Unusable,
        // Only on steps: a plan's `match` reads no header, the only thing read within the byte
        // budget.
        Untaken::Unanswered(_, Unanswered::Stopped(_)) => BodyUnreadReason::StepBudget,
        Untaken::NoEntry | Untaken::Unmatchable(_) => return None,
    })
}

// The group `record` reads the call as: its context keys' values, and its measures with what
// they and the keys lost.
fn written_at(
    record: RecordAt,
    plan: &Plan,
    reader: &mut CallReader,
    hash_key: &HashKey,
) -> (GroupKey, Written) {
    let spec = record.record(plan);
    let reading = reader.read(spec, hash_key);
    debug_assert_eq!(spec.context_keys.len(), reading.context_keys.len());
    let mut written = Written::default();
    let lost = &mut written.keys_lost;
    let values = reading
        .context_keys
        .iter()
        .map(|reading| write_value(reading, lost))
        .collect();
    let lost = &mut written.measures_lost;
    written.measures = reading
        .measures
        .iter()
        .map(|reading| match reading {
            MeasureReading::SizeInBytes(paths) => add_up(paths, |bytes| *bytes, lost),
            MeasureReading::IsSet(paths) => add_up(paths, |set| u64::from(*set), lost),
        })
        .collect();
    (GroupKey { record, values }, written)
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
            PathReading::Stopped(_) => {
                lost.budget_spent = true;
                0
            }
        })
        .sum()
}

// What a key keeps of a value found; `null` for nothing found, or no key unlisted; else why it's
// lost. Nothing found, a list or an object or a body unread counts as unresolved unless the
// catch-all's; the budget spent, always.
fn write_value(reading: &PathReading<KeptValue>, lost: &mut Lost) -> KeyValue {
    let loss = match reading {
        PathReading::Found(KeptValue::String(text) | KeptValue::Hashed(text)) => {
            return KeyValue::Text(text.clone());
        }
        PathReading::Found(KeptValue::IsSet(set)) => return KeyValue::Text(set.to_string()),
        PathReading::Found(KeptValue::SqlKind(kind)) => {
            return KeyValue::Text(kind.as_str().to_owned());
        }
        // `null` for all listed, which loses nothing.
        PathReading::Found(KeptValue::UnlistedKey(name)) => {
            return name.clone().map_or(KeyValue::Nothing, KeyValue::Text);
        }
        PathReading::Found(KeptValue::Replaced(_)) => {
            lost.values_replaced += 1;
            Loss::Replaced
        }
        PathReading::Found(KeptValue::Marker(marker)) => {
            lost.values_replaced += u64::from(marker.is_replacement());
            match marker {
                Marker::UnparseableHost | Marker::HostPastLongest | Marker::UnparseableTarget => {
                    Loss::Unparseable
                }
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
        PathReading::Stopped(_) => Loss::Budget,
    };
    lost.found_nothing |= matches!(loss, Loss::NotText | Loss::BodyUnread);
    lost.budget_spent |= loss == Loss::Budget;
    KeyValue::Lost { lost: loss }
}
