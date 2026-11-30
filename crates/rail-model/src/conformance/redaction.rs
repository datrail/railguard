//! RailMon's redaction rule, on a path as written: each case's path, and its redacted path again,
//! since redacting twice is redacting once.

use serde::Deserialize;
use serde_json::Value;

use super::{Outcome, read_cases};
use crate::redaction::redact_path;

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
    Ok(read_cases::<Case>(text)?
        .into_iter()
        .flat_map(|case| {
            let again = Outcome {
                id: format!("{} redacted again", case.id),
                expect: Value::from(case.redacted.as_str()),
                got: Value::from(redact_path(&case.redacted)),
            };
            let once = Outcome {
                id: case.id,
                expect: Value::from(case.redacted),
                got: Value::from(redact_path(&case.path)),
            };
            [once, again]
        })
        .collect())
}
