//! Layer 1: a call's request line, as sent, and every reading of it.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::value::{Bytes, encode_marker, encode_read, encode_unmatchable};
use super::{Outcome, read_cases, run_each};
use crate::request_line::{RequestLine, Unreadable};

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
    // Why the path can't be read alone, if it can't.
    let redacted_segments = path.map(|_| {
        indices
            .map_while(|index| line.redacted_path_segment(index))
            .map(|segment| match segment {
                Ok(segment) => json!({"read": segment}),
                Err(why) => encode_unreadable(why),
            })
            .collect::<Vec<_>>()
    });
    Ok(json!({
        "host": encode_read(line.host_or_marker()),
        "method": encode_read(line.method_or_marker()),
        "path": encode_readable(path),
        "redacted_path": encode_readable(line.redacted_path()),
        "segments": encode_readable(segments),
        "redacted_segments": encode_readable(redacted_segments),
        "query": encode_readable(line.query().map_err(Unreadable::Marker)),
        "unmatchable": line.unmatchable().map(encode_unmatchable),
    }))
}

// Bare where it's read, so a path's cases stay short.
fn encode_readable(read: Result<impl Serialize, Unreadable>) -> Value {
    match read {
        Ok(read) => json!(read),
        Err(why) => encode_unreadable(why),
    }
}

// A request line's own encoding, apart from a path's value's.
fn encode_unreadable(why: Unreadable) -> Value {
    match why {
        Unreadable::Ambiguous => json!("ambiguous"),
        Unreadable::Marker(marker) => json!({"marker": encode_marker(marker)}),
    }
}
