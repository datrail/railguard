//! Two keys, and whether they're one without letter case.

use serde::Deserialize;
use serde_json::Value;

use super::{Outcome, read_cases};
use crate::case::FoldedKey;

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

// Whether two keys are one without letter case, as a lookup compares them.
fn same_but_case(left: &str, right: &str) -> bool {
    FoldedKey::new(right).matches(left)
}
