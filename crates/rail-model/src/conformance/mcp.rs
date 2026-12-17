//! Layer 2: what a body names as an MCP message, and the endpoint it and a path resolve to.

use serde::Deserialize;
use serde_json::{Value, json};

use super::value::{Bytes, encode_unparsed};
use super::{DEFAULT_BYTE_BUDGET, Outcome, read_cases, run_each};
use crate::body::mcp::McpReading;
use crate::body::{ByteBudget, Unparsed, keep_whole};
use crate::endpoint::{Endpoint, Resolution, resolve_endpoint};
use crate::request_line::RequestLine;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    id: String,
    #[serde(rename = "note")]
    _note: Option<String>,
    body: Bytes,
    path: String,
    expect: Value,
}

pub(super) fn run_cases(text: &str) -> Result<Vec<Outcome>, String> {
    run_each(read_cases::<Case>(text)?, |case| {
        let got = case.body.to_bytes().and_then(|body| {
            // Within a budget first, since `McpReading::read` takes none: a parser that never
            // stops ends there, not in memory.
            let bounded = keep_whole(&body, &ByteBudget::new(DEFAULT_BYTE_BUDGET))
                .map_err(|why| format!("{why:?}"))?;
            if matches!(bounded.json(), Err(Unparsed::PastBudget)) {
                return Err("past the runner's byte budget".into());
            }
            let mcp = McpReading::read(&body);
            // As the gateway reads it: the request line's path.
            let path = RequestLine::read(b"mcp.example.com", b"POST", case.path.as_bytes());
            Ok(json!({
                "mcp": encode_mcp_reading(&mcp),
                "endpoint": encode_resolution(&resolve_endpoint(path.endpoint_path(), &mcp)),
            }))
        });
        (case.id, case.expect, got)
    })
}

fn encode_mcp_reading(mcp: &McpReading) -> Value {
    match mcp {
        McpReading::Read { method, tool } => json!({"read": {"method": method, "tool": tool}}),
        McpReading::Unparsed(why) => json!({"unparsed": encode_unparsed(*why)}),
        McpReading::Batch => json!("batch"),
        McpReading::Ambiguous => json!("ambiguous"),
    }
}

fn encode_resolution(resolution: &Resolution) -> Value {
    match resolution {
        Resolution::Discovery => json!("discovery"),
        Resolution::Judged(Endpoint::Keyless) => json!({"judged": "keyless"}),
        Resolution::Judged(Endpoint::Unrecognised) => json!({"judged": "unrecognised"}),
        Resolution::Judged(Endpoint::Resolved(key)) => {
            json!({"judged": {"resolved": key.as_str()}})
        }
    }
}
