//! Two keys, and whether they're one with letter case ignored, as every lookup without it matches.

use serde::Deserialize;
use serde_json::Value;

use super::{Outcome, read_cases};
use crate::case::same_but_case;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    id: String,
    #[serde(rename = "note")]
    _note: Option<String>,
    a: String,
    b: String,
    expect: bool,
}

pub(super) fn run_cases(text: &str) -> Result<Vec<Outcome>, String> {
    Ok(read_cases::<Case>(text)?
        .into_iter()
        .map(|case| Outcome {
            got: Value::from(same_but_case(&case.a, &case.b)),
            expect: Value::from(case.expect),
            id: case.id,
        })
        .collect())
}
