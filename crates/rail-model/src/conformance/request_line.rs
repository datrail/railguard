//! Layer 1: a call's request line, as sent, and every reading of it.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::value::{Bytes, encode_marker, encode_read, encode_unmatchable};
use super::{Outcome, read_cases, run_each};
use crate::request_line::{Marker, RequestLine};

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
    let path = line.path();
    // No more segments than the path has bytes, so a reader that never answers none still ends.
    let indices = 0..=path.map_or(0, str::len);
    let segments = indices
        .clone()
        .map_while(|index| line.path_segment(index))
        .collect::<Result<Vec<_>, _>>();
    // The path's marker alone, if it reads as one.
    let redacted_segments = path.map(|_| {
        indices
            .map_while(|index| line.redacted_path_segment(index))
            .map(encode_read)
            .collect::<Vec<_>>()
    });
    Ok(json!({
        "host": encode_read(line.host_or_marker()),
        "method": encode_read(line.method_or_marker()),
        "path": encode_or_marker(path),
        "redacted_path": encode_or_marker(line.redacted_path()),
        "segments": encode_or_marker(segments),
        "redacted_segments": encode_or_marker(redacted_segments),
        "query": line.query(),
        "unmatchable": line.unmatchable().map(encode_unmatchable),
    }))
}

// Bare but for a marker, so a path's cases stay short.
fn encode_or_marker(read: Result<impl Serialize, Marker>) -> Value {
    match read {
        Ok(read) => json!(read),
        Err(marker) => json!({"marker": encode_marker(marker)}),
    }
}
