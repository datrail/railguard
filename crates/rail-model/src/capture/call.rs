//! A call matched against a compiled plan, and what the record counting it, an entry's or the
//! catch-all's, reads of it.

use sha2::{Digest, Sha256};

use super::compile::{CompiledEntry, CompiledPlan};
use super::plan::{CatchAll, ContextKey, Entry, KeyFunction, Measure, MeasureFunction, Record};
use crate::condition::{
    BodyUnread, Budget, Environment, Items, Logic, Lookup, Path, RequestField, Resolved, Source,
    Stop, Unanswered, ValueMarker, Verdict, combine_verdicts, evaluate_condition, resolve_path,
    split_unanswered,
};
use crate::keyed_hash::HashKey;
use crate::redaction::is_secret_token;
use crate::request::ObservedRequest;
use crate::request_line::{Marker, Unmatchable};
use crate::sql::SqlKind;
use crate::unlisted_name::UnlistedName;

// Past this, a kept value could carry data of any length.
const MAX_KEPT_CHARS: usize = 256;

/// Which of the plan's records counts a call.
// Its references are the conformance runner's to read.
#[cfg_attr(not(feature = "conformance"), allow(dead_code))]
#[derive(Debug)]
pub(crate) enum Taken<'p> {
    /// The entry, and its index in plan order.
    Entry(usize, &'p Entry),
    CatchAll(&'p CatchAll, Untaken<'p>),
}

/// Why the catch-all counts a call: the entry named is where its walk stopped.
// As `Taken`'s.
#[cfg_attr(not(feature = "conformance"), allow(dead_code))]
#[derive(Debug)]
pub(crate) enum Untaken<'p> {
    /// No entry's conditions all hold.
    NoEntry,
    /// Its path matches no entry, whatever their conditions.
    Unmatchable(Unmatchable),
    /// An entry `undecided` on the call, or whose evaluation stopped, and why.
    Unanswered(&'p Entry, Unanswered),
}

/// What a record reads of a call, in the plan's order.
#[derive(Debug, PartialEq)]
pub(crate) struct RecordReading {
    /// One per context key.
    pub context_keys: Vec<PathReading<KeptValue>>,
    /// One per measure.
    pub measures: Vec<MeasureReading>,
}

#[derive(Debug, PartialEq)]
pub(crate) enum MeasureReading {
    /// What each of its paths adds.
    SizeInBytes(Vec<PathReading<u64>>),
    /// Whether each of its paths finds a value; nothing there is found, as not set.
    IsSet(Vec<PathReading<bool>>),
}

/// What a record's path found.
#[derive(Debug, PartialEq)]
pub(crate) enum PathReading<T> {
    Found(T),
    /// Nothing there, a JSON `null`, or a type mismatch.
    Absent,
    /// A value that can't be told: readers differ on it; for a context key, a header or a query
    /// parameter sent several times; for a measure, what can't be read in the value's place.
    Ambiguous,
    BodyUnread(BodyUnread),
    /// The step budget spent, or a text past the longest judged as SQL; or the headers past the byte
    /// budget.
    Stopped(Stop),
}

impl<T> PathReading<T> {
    fn map<U>(self, found: impl FnOnce(T) -> U) -> PathReading<U> {
        match self {
            Self::Found(value) => PathReading::Found(found(value)),
            Self::Absent => PathReading::Absent,
            Self::Ambiguous => PathReading::Ambiguous,
            Self::BodyUnread(why) => PathReading::BodyUnread(why),
            Self::Stopped(stop) => PathReading::Stopped(stop),
        }
    }
}

/// A context key's value found.
#[derive(Debug, PartialEq)]
pub(crate) enum KeptValue {
    /// A string, or a number or a bool as the body writes it.
    String(String),
    /// That text's SHA-256, as 64 lower-case hex digits, or its hash under the proxy's key, as 16.
    Hashed(String),
    /// Whether there's a value, for a key asking only that.
    IsSet(bool),
    /// An object's first unlisted key; `None` where all are listed.
    UnlistedKey(Option<String>),
    /// What that text does as SQL.
    SqlKind(SqlKind),
    /// That text, or an unlisted key, not kept.
    Replaced(Replacement),
    /// A marker its path reads in the value's place, never hashed, written as a loss.
    Marker(Marker),
    /// A list or an object, which a context key doesn't keep; for one asking an unlisted key, any
    /// value but an object.
    NotText,
}

/// Why the text found isn't kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Replacement {
    /// The whole of it in a shape some vendor issues credentials in.
    KeyShape,
    /// Past 256 characters.
    PastLongest,
    /// An unlisted key that is no plain name, or in a credential's shape.
    UnlistedKey,
}

impl CompiledPlan {
    /// Which of its records counts `call`, matched within `budget`.
    #[cfg(feature = "conformance")]
    pub(crate) fn capture(&self, call: &ObservedRequest, budget: Budget) -> Taken<'_> {
        CallReader::new(call, budget).take(self)
    }

    // The first entry taking the call, and its index, unless the walk stops first.
    fn walk(
        &self,
        call: &ObservedRequest,
        budget: &mut Budget,
    ) -> Result<(usize, &Entry), Untaken<'_>> {
        let request_line = call.request_line();
        if let Some(why) = request_line.unmatchable() {
            return Err(Untaken::Unmatchable(why));
        }
        let environment = capture_environment(call);
        for (index, entry, compiled) in self.entries_for(request_line.host()) {
            match split_unanswered(answer(compiled, &environment, budget)) {
                Ok(true) => return Ok((index, entry)),
                Ok(false) => {}
                Err(why) => return Err(Untaken::Unanswered(entry, why)),
            }
        }
        Err(Untaken::NoEntry)
    }
}

/// One call as it's read: the call, and its step budget, spent by matching it and reading its
/// record alike.
pub(super) struct CallReader<'c> {
    call: &'c ObservedRequest,
    budget: Budget,
}

impl<'c> CallReader<'c> {
    pub(super) fn new(call: &'c ObservedRequest, budget: Budget) -> Self {
        Self { call, budget }
    }

    /// Which of `plan`'s records counts the call.
    pub(super) fn take<'p>(&mut self, plan: &'p CompiledPlan) -> Taken<'p> {
        match plan.walk(self.call, &mut self.budget) {
            Ok((index, entry)) => Taken::Entry(index, entry),
            Err(why) => Taken::CatchAll(&plan.plan().catch_all, why),
        }
    }

    /// What `record` reads of the call, its keyed hashes under `hash_key`.
    pub(super) fn read(&mut self, record: &Record, hash_key: &HashKey) -> RecordReading {
        read_record(record, self.call, hash_key, &mut self.budget)
    }
}

// The proxy reads no ticket: it strips the agent's.
pub(crate) fn capture_environment(call: &ObservedRequest) -> Environment<'_> {
    Environment::of(call, None)
}

// The entry's "and", by three-valued logic: a `false` decides it, wherever it is; else the
// `undecided` lowest in `match`, whatever order they're evaluated in. A stop ends it.
pub(crate) fn answer(
    entry: &CompiledEntry,
    environment: &Environment,
    budget: &mut Budget,
) -> Result<Verdict, Stop> {
    let verdicts = entry.conditions().iter().map(|(position, condition)| {
        let verdict = evaluate_condition(condition, environment, budget).verdict?;
        Ok((*position, verdict))
    });
    combine_verdicts(verdicts, Logic::And)
}

pub(crate) fn read_record(
    record: &Record,
    call: &ObservedRequest,
    hash_key: &HashKey,
    budget: &mut Budget,
) -> RecordReading {
    let environment = &capture_environment(call);
    let body_bytes = call.body_bytes();
    let context_keys = record
        .context_keys
        .iter()
        .map(|key| read_key(key, environment, hash_key, budget))
        .collect();
    let measures = record
        .measures
        .iter()
        .map(
            |Measure {
                 function, paths, ..
             }| match function {
                MeasureFunction::SizeInBytes => MeasureReading::SizeInBytes(
                    paths
                        .iter()
                        .map(|path| read_size_in_bytes(path, environment, body_bytes, budget))
                        .collect(),
                ),
                MeasureFunction::IsSet => MeasureReading::IsSet(
                    paths
                        .iter()
                        .map(|path| read_is_set(path, environment, budget))
                        .collect(),
                ),
            },
        )
        .collect();
    RecordReading {
        context_keys,
        measures,
    }
}

fn read_key(
    key: &ContextKey,
    environment: &Environment,
    hash_key: &HashKey,
    budget: &mut Budget,
) -> PathReading<KeptValue> {
    let ContextKey { path, function, .. } = key;
    match function {
        KeyFunction::IsSet => {
            return read_is_set(path, environment, budget).map(KeptValue::IsSet);
        }
        KeyFunction::UnlistedKey => {
            return read_unlisted_key(path, &key.listed, environment, budget);
        }
        _ => {}
    }
    let (lookup, node) = match resolve_for_record(path, environment, budget) {
        Ok(found) => found,
        Err(stop) => return PathReading::Stopped(stop),
    };
    let text = match (lookup, node) {
        (Lookup::String(text), _) => text,
        // No statement, though its text alone could read as one that says nothing.
        (Lookup::Number(_) | Lookup::Bool(_), _) if *function == KeyFunction::SqlKind => {
            return PathReading::Found(KeptValue::SqlKind(SqlKind::Other));
        }
        // A number or a bool as the body writes it, so a numeric id is kept.
        (Lookup::Number(_) | Lookup::Bool(_), Some(node)) => String::from_utf8_lossy(node.raw()),
        // A header or a parameter sent several times, or a split's parts: which one a server
        // reads differs.
        (Lookup::List(Items::Values(_) | Items::Parts(_)), _) => return PathReading::Ambiguous,
        (Lookup::Marker { marker, .. }, _) => return read_key_marker(marker),
        // A list or an object; a number or a bool is only ever the body's.
        _ => return PathReading::Found(KeptValue::NotText),
    };
    PathReading::Found(match function {
        // Within DNS's longest name already, and written as the hosts' totals write it.
        KeyFunction::None if path.request_field() == Some(&RequestField::Host) => {
            KeptValue::String(text.into_owned())
        }
        KeyFunction::None => keep(&text),
        // Its bounds are on what leaves, and a hash leaves none of the text.
        KeyFunction::Sha256 => KeptValue::Hashed(hash(&text)),
        KeyFunction::KeyedHash => KeptValue::Hashed(hash_key.hash(&text)),
        KeyFunction::SqlKind => match read_sql_kind(&text, budget) {
            Ok(kind) => KeptValue::SqlKind(kind),
            Err(stop) => return PathReading::Stopped(stop),
        },
        KeyFunction::IsSet | KeyFunction::UnlistedKey => unreachable!("read above"),
    })
}

fn read_key_marker(marker: ValueMarker) -> PathReading<KeptValue> {
    match marker {
        // Kept so the loss still reads as one.
        ValueMarker::RequestLine(marker) => PathReading::Found(KeptValue::Marker(marker)),
        ValueMarker::Ambiguous => PathReading::Ambiguous,
        ValueMarker::BodyUnread(why) => PathReading::BodyUnread(why),
        ValueMarker::Absent | ValueMarker::TypeMismatch => PathReading::Absent,
    }
}

// One past the longest judged stops as one past the budget does: it's too much to read.
fn read_sql_kind(text: &str, budget: &mut Budget) -> Result<SqlKind, Stop> {
    budget.charge_text(text.len())?;
    SqlKind::of(text).ok_or(Stop::Steps)
}

// Keys are compared exactly, unlike a path's: a spec lists a field in one spelling, and a server may
// take another for a field of its own.
fn read_unlisted_key(
    path: &Path,
    listed: &[String],
    environment: &Environment,
    budget: &mut Budget,
) -> PathReading<KeptValue> {
    let object = match resolve_path(path, environment, budget) {
        Ok((Lookup::Object(_), Some(node))) => node,
        Ok((Lookup::Marker { marker, .. }, _)) => return read_key_marker(marker),
        // A `null` too: nothing says that all its keys are listed.
        Ok(_) => return PathReading::Found(KeptValue::NotText),
        Err(stop) => return PathReading::Stopped(stop),
    };
    // A step for each key, however many names are listed: the sender picks how many it sends, and
    // what it spends here the record's later reads don't have.
    if let Err(stop) = budget.charge(object.members().count() as u64) {
        return PathReading::Stopped(stop);
    }
    // One that can't be told could be the first.
    let Some(keys) = object.keys() else {
        return PathReading::Ambiguous;
    };
    PathReading::Found(match UnlistedName::find(keys, listed) {
        None => KeptValue::UnlistedKey(None),
        Some(UnlistedName::Kept(name)) => KeptValue::UnlistedKey(Some(name)),
        Some(UnlistedName::Replaced) => KeptValue::Replaced(Replacement::UnlistedKey),
    })
}

// Any value but a JSON `null`: a header or a parameter sent several times is set, whichever a server
// reads.
fn read_is_set(path: &Path, environment: &Environment, budget: &mut Budget) -> PathReading<bool> {
    let (lookup, node) = match resolve_for_record(path, environment, budget) {
        Ok(found) => found,
        Err(stop) => return PathReading::Stopped(stop),
    };
    let Lookup::Marker { marker, .. } = lookup else {
        return PathReading::Found(true);
    };
    match (marker, node) {
        (ValueMarker::Absent, _) => PathReading::Found(false),
        (ValueMarker::BodyUnread(why), _) => PathReading::BodyUnread(why),
        // Not in the body: one in it is there whether or not it decodes. Nor a segment or a parameter
        // of a path or a query that can't be read.
        (ValueMarker::Ambiguous | ValueMarker::RequestLine(Marker::UnparseableTarget), None) => {
            PathReading::Ambiguous
        }
        _ => PathReading::Found(true),
    }
}

// `null`, `type_mismatch` and an empty header read as absent.
fn resolve_for_record<'a>(
    path: &Path,
    environment: &Environment<'a>,
    budget: &mut Budget,
) -> Result<Resolved<'a>, Stop> {
    let (lookup, node) = resolve_path(path, environment, budget)?;
    let is_header = matches!(path.source, Source::Request(RequestField::Header(_)));
    if matches!(lookup, Lookup::Null)
        || lookup.marker() == Some(ValueMarker::TypeMismatch)
        || (is_header && holds_only_empty_text(&lookup))
    {
        return Ok((Lookup::ABSENT, None));
    }
    Ok((lookup, node))
}

// One empty string, or several and nothing else, as a header sent empty reads.
fn holds_only_empty_text(lookup: &Lookup) -> bool {
    match lookup {
        Lookup::String(text) => text.is_empty(),
        Lookup::List(items) => items.iter().all(|item| holds_only_empty_text(&item)),
        _ => false,
    }
}

fn keep(text: &str) -> KeptValue {
    if is_secret_token(text) {
        KeptValue::Replaced(Replacement::KeyShape)
    } else if text.chars().nth(MAX_KEPT_CHARS).is_some() {
        KeptValue::Replaced(Replacement::PastLongest)
    } else {
        KeptValue::String(text.to_owned())
    }
}

fn hash(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

// A body value as the body writes it, a string's quotes and escapes included; a query value or a
// segment as the request line holds it.
fn read_size_in_bytes(
    path: &Path,
    environment: &Environment,
    body_bytes: u64,
    budget: &mut Budget,
) -> PathReading<u64> {
    // The whole body, as sent, which needs no parse.
    if path.request_field() == Some(&RequestField::Body) {
        return PathReading::Found(body_bytes);
    }
    let (lookup, node) = match resolve_for_record(path, environment, budget) {
        Ok(found) => found,
        Err(stop) => return PathReading::Stopped(stop),
    };
    let bytes = match (&lookup, node) {
        // Read from the body: its bytes as sent, whether or not they decode.
        (_, Some(node)) => node.raw().len(),
        (
            Lookup::Marker {
                marker: ValueMarker::BodyUnread(why),
                ..
            },
            None,
        ) => return PathReading::BodyUnread(*why),
        // What the call sent isn't told, so neither is its size.
        (
            Lookup::Marker {
                marker: ValueMarker::Ambiguous | ValueMarker::RequestLine(_),
                ..
            },
            None,
        ) => return PathReading::Ambiguous,
        (Lookup::Marker { .. }, None) => return PathReading::Absent,
        (Lookup::String(text), None) => text.len(),
        // A query parameter's values, or a split's parts: its strings by their text; not told
        // where one can't be.
        (Lookup::List(items @ (Items::Values(_) | Items::Parts(_))), None) => {
            let mut bytes = 0;
            for item in items.iter() {
                match item {
                    Lookup::String(text) => bytes += text.len(),
                    Lookup::Marker {
                        marker: ValueMarker::Ambiguous,
                        ..
                    } => return PathReading::Ambiguous,
                    _ => {}
                }
            }
            bytes
        }
        // Only the body's values are other than strings; a record reads no other.
        (_, None) => 0,
    };
    PathReading::Found(bytes as u64)
}
