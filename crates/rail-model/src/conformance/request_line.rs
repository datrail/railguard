//! Layer 1: a call's request line, as sent, and every reading of it.

use serde::Deserialize;
use serde_json::{Value, json};

use super::value::{Bytes, encode_read, encode_unmatchable};
use super::{Outcome, read_cases, run_each};
use crate::request_line::RequestLine;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    id: String,
    #[serde(rename = "note")]
    _note: Option<String>,
    authority: Bytes,
    method: Bytes,
    path: Bytes,
    expect: Value,
}

pub(super) fn run_cases(text: &str) -> Result<Vec<Outcome>, String> {
    run_each(read_cases::<Case>(text)?, |case| {
        let got = run_case(&case);
        (case.id, case.expect, got)
    })
}

fn run_case(case: &Case) -> Result<Value, String> {
    let line = RequestLine::read(
        &case.authority.to_bytes()?,
        &case.method.to_bytes()?,
        &case.path.to_bytes()?,
    );
    // No more segments than the path has bytes, so a reader that never answers none still ends.
    let indices = 0..=line.path().len();
    let segments = indices
        .clone()
        .map_while(|index| line.path_segment(index))
        .collect::<Vec<_>>();
    let redacted_segments = indices
        .map_while(|index| line.redacted_path_segment_or_marker(index))
        .map(encode_read)
        .collect::<Vec<_>>();
    Ok(json!({
        "host": encode_read(line.host_or_marker()),
        "method": encode_read(line.method_or_marker()),
        "path": line.path(),
        "redacted_path": line.redacted_path(),
        "segments": segments,
        "redacted_segments": redacted_segments,
        "query": line.query(),
        "unmatchable": line.unmatchable().map(encode_unmatchable),
    }))
}
