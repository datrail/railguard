//! Layer 7: what a record's keys and measures read of a call.

use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::environment::Named;
use super::plans::NamedPlans;
use super::value::{
    encode_absent, encode_ambiguous, encode_body_unread_marker, encode_marker, encode_stop,
};
use super::{Outcome, build_budget, read_cases, run_each};
use crate::capture::{
    KeptValue, MeasureReading, PathReading, Record, RecordReading, Replacement, read_record,
};
use crate::keyed_hash::HashKey;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    id: String,
    #[serde(rename = "note")]
    _note: Option<String>,
    environment: String,
    record: Value,
    /// The key its keyed hashes are made with, as hex; none, as unset, where not given.
    hash_key: Option<String>,
    step_limit: Option<u64>,
    expect: Value,
}

pub(super) fn run_cases(
    text: &str,
    environments: &Named,
    plans: &NamedPlans,
) -> Result<Vec<Outcome>, String> {
    run_each(read_cases::<Case>(text)?, |case| {
        let got = run_case(&case, environments, plans);
        (case.id, case.expect, got)
    })
}

fn run_case(case: &Case, environments: &Named, plans: &NamedPlans) -> Result<Value, String> {
    let built = environments.build(&case.environment)?;
    let call = built.call()?;
    // An entry's and the catch-all's records are read alike.
    let plan = plans.compile_edited("one-entry", |plan| {
        let record = plan
            .pointer_mut("/entries/0/record")
            .ok_or("one-entry has no entry")?;
        *record = case.record.clone();
        Ok(())
    })?;
    let record = &plan.plan().entries[0].record;
    let mut budget = build_budget(case.step_limit);
    let hash_key = match &case.hash_key {
        Some(written) => HashKey::parse(written).map_err(|e| format!("hash_key {e}"))?,
        None => HashKey::keyless(),
    };
    let reading = read_record(record, call, &hash_key, &mut budget);
    Ok(encode_record_reading(record, &reading))
}

// Each key's and measure's reading by its name, which a record holds once.
fn encode_record_reading(record: &Record, reading: &RecordReading) -> Value {
    let keys: Map<String, Value> = record
        .context_keys
        .iter()
        .zip(&reading.context_keys)
        .map(|(key, reading)| (key.name.clone(), encode_path_reading(reading, encode_kept)))
        .collect();
    let measures: Map<String, Value> = record
        .measures
        .iter()
        .zip(&reading.measures)
        .map(|(measure, reading)| (measure.name.clone(), encode_measure_reading(reading)))
        .collect();
    json!({"context_keys": keys, "measures": measures})
}

fn encode_measure_reading(reading: &MeasureReading) -> Value {
    match reading {
        MeasureReading::SizeInBytes(readings) => json!({"size_in_bytes": readings
            .iter()
            .map(|reading| encode_path_reading(reading, |bytes| json!({"bytes": bytes})))
            .collect::<Vec<_>>()}),
        MeasureReading::IsSet(readings) => json!({"is_set": readings
            .iter()
            .map(|reading| encode_path_reading(reading, |set| json!({"set": set})))
            .collect::<Vec<_>>()}),
    }
}

fn encode_path_reading<T>(reading: &PathReading<T>, found: impl Fn(&T) -> Value) -> Value {
    match reading {
        PathReading::Found(value) => json!({"found": found(value)}),
        PathReading::Absent => encode_absent(),
        PathReading::Ambiguous => encode_ambiguous(),
        PathReading::BodyUnread(why) => encode_body_unread_marker(*why),
        PathReading::Stopped(stop) => encode_stop(*stop),
    }
}

fn encode_kept(value: &KeptValue) -> Value {
    match value {
        KeptValue::String(text) => json!({"string": text}),
        KeptValue::Hashed(hex) => json!({"hashed": hex}),
        KeptValue::IsSet(set) => json!({"set": set}),
        KeptValue::UnlistedKey(name) => json!({"unlisted_key": name}),
        KeptValue::SqlKind(kind) => json!({"sql_kind": kind.as_str()}),
        KeptValue::Replaced(Replacement::KeyShape) => json!({"replaced": "key_shape"}),
        KeptValue::Replaced(Replacement::PastLongest) => json!({"replaced": "past_longest"}),
        KeptValue::Replaced(Replacement::UnlistedKey) => json!({"replaced": "unlisted_key"}),
        KeptValue::Marker(marker) => encode_marker(*marker),
        KeptValue::NotText => json!("not_text"),
    }
}
