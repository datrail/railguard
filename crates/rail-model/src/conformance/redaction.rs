//! RailMon's redaction rule, on a path as written, normalised first: each case's path, and its
//! redacted path again where they differ, since redacting twice is redacting once.

use serde::Deserialize;
use serde_json::Value;

use super::{Outcome, read_cases};
use crate::redaction::redact_path;
use crate::request_line::normalise_path;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    id: String,
    #[serde(rename = "added")]
    _added: Option<bool>,
    path: String,
    redacted: String,
}

pub(super) fn run_cases(text: &str) -> Result<Vec<Outcome>, String> {
    let mut outcomes = Vec::new();
    for case in read_cases::<Case>(text)? {
        let outcome = |id: String, path: &str| Outcome {
            id,
            expect: Value::from(case.redacted.as_str()),
            got: Value::from(redact_path(&normalise_path(path))),
        };
        outcomes.push(outcome(case.id.clone(), &case.path));
        // Already redacted, it's the first outcome over again.
        if case.path != case.redacted {
            outcomes.push(outcome(
                format!("{} redacted again", case.id),
                &case.redacted,
            ));
        }
    }
    Ok(outcomes)
}
