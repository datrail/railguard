//! The request's fields, each read on demand as a path to it reads it.

use std::borrow::Cow;

use super::budget::Refusal;
use super::environment::Environment;
use super::value::{BodyUnread, Fields, Lookup, Resolved, ValueMarker, View, read_node};
use crate::body::BodyRead;
use crate::body::mcp::McpReading;
use crate::endpoint::Endpoint;
use crate::request_line::{RequestLine, Unreadable};

/// The request's fields, as its whole object holds them.
pub(super) const REQUEST_FIELDS: [&str; 9] = [
    "endpoint_key",
    "host",
    "method",
    "path",
    "redacted_path",
    "query",
    "headers",
    "body",
    "mcp",
];

/// One of the request's fields, as a path to it reads it; absent for none of them, refused for
/// headers past the byte budget.
pub(super) fn read_request_field<'a>(
    environment: &Environment<'a>,
    name: &str,
) -> Result<Lookup<'a>, Refusal> {
    // Built only for a path into it.
    let request_line = || environment.request_line();
    Ok(match name {
        "endpoint_key" => match environment.endpoint() {
            Ok(Some(Endpoint::Resolved(key))) => Lookup::String(Cow::Borrowed(key.as_str())),
            Ok(_) => Lookup::ABSENT,
            Err(why) => ValueMarker::BodyUnread(BodyUnread::Unread(why)).into(),
        },
        "host" => read_marked(environment.host()),
        "method" => read_marked(request_line().map(RequestLine::method_or_marker)),
        "path" => read_marked(request_line().map(RequestLine::path)),
        "redacted_path" => read_marked(request_line().map(RequestLine::redacted_path)),
        "query" => match request_line().map(RequestLine::query) {
            None => Lookup::ABSENT,
            Some(Err(marker)) => ValueMarker::from(marker).into(),
            Some(Ok(query)) => Lookup::Object(Fields(View::Query(query))),
        },
        "headers" => Lookup::Object(Fields(View::Headers(
            environment.headers().ok_or(Refusal::PastBudget)?,
        ))),
        "body" => read_body(environment).0,
        "mcp" => read_mcp(environment),
        _ => Lookup::ABSENT,
    })
}

// A request line's value, or what it reads as instead; absent where there's no request line.
fn read_marked<'a>(
    read: Option<Result<impl Into<Cow<'a, str>>, impl Into<ValueMarker>>>,
) -> Lookup<'a> {
    match read {
        Some(Err(why)) => why.into().into(),
        Some(Ok(read)) => Lookup::String(read.into()),
        None => Lookup::ABSENT,
    }
}

// A path's segment, by `read_path` and `read_segment`; where the path itself can't be read, the
// index stopped on its marker; absent where there's no request line.
pub(super) fn read_segment<'a>(
    environment: &Environment<'a>,
    read_path: fn(&RequestLine) -> Result<&str, Unreadable>,
    read_segment: impl FnOnce(&'a RequestLine) -> Option<Result<&'a str, Unreadable>>,
) -> Lookup<'a> {
    let Some(line) = environment.request_line() else {
        return Lookup::ABSENT;
    };
    match read_path(line) {
        Err(why) => Lookup::stop(why.into()),
        Ok(_) => read_marked(read_segment(line)),
    }
}

// The body's top value, or what it reads as instead.
pub(super) fn read_body<'a>(environment: &Environment<'a>) -> Resolved<'a> {
    let body = match environment.body() {
        BodyRead::Unread(why) => {
            return (
                ValueMarker::BodyUnread(BodyUnread::Unread(*why)).into(),
                None,
            );
        }
        BodyRead::Whole(body) => body,
    };
    // An empty body, as an event stream's `GET` sends, holds nothing.
    if body.as_bytes().is_empty() {
        return (Lookup::ABSENT, None);
    }
    match body.json() {
        Ok(root) => (read_node(root), Some(root)),
        Err(why) => (
            ValueMarker::BodyUnread(BodyUnread::Unparsed(why)).into(),
            None,
        ),
    }
}

// The MCP message the body names, or what it reads as instead.
fn read_mcp<'a>(environment: &Environment<'a>) -> Lookup<'a> {
    let why = match environment.body() {
        BodyRead::Unread(why) => BodyUnread::Unread(*why),
        BodyRead::Whole(body) => match body.mcp() {
            McpReading::Unparsed(why) => BodyUnread::Unparsed(*why),
            McpReading::Batch => BodyUnread::Batch,
            McpReading::Ambiguous => return ValueMarker::Ambiguous.into(),
            reading @ McpReading::Read { .. } => return Lookup::Object(Fields(View::Mcp(reading))),
        },
    };
    ValueMarker::BodyUnread(why).into()
}
