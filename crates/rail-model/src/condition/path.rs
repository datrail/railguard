//! A path resolved in an environment: its source, then each step into it.

use std::borrow::Cow;

use super::environment::Environment;
use super::evaluate::{Budget, Refusal};
use super::grammar::{BodyStep, Path, RequestPath};
use super::value::{
    BodyUnread, Fields, Items, Lookup, ValueMarker, read_member, read_node, read_value,
};
use crate::body::BodyRead;
use crate::body::mcp::McpReading;
use crate::body::tree::{self, Step};
use crate::endpoint::Endpoint;
use crate::request_line::{Marker, RequestLine, Unreadable};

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

/// What `path` resolves to, with the body's node it was read from, if it was one: a record's
/// `size` reads a value's text as the body writes it.
pub(crate) fn resolve_path<'a>(
    path: &Path,
    environment: &Environment<'a>,
    budget: &mut Budget,
) -> Result<(Lookup<'a>, Option<tree::Node<'a>>), Refusal> {
    match path {
        Path::Ticket(path) => {
            let Some(claims) = environment.ticket else {
                return Ok((Lookup::ABSENT, None));
            };
            let steps = path.0.iter().map(|key| Step::Key(key));
            walk(
                (Lookup::Object(Fields::Ticket(claims)), None),
                steps,
                budget,
            )
        }
        Path::Request(path) => resolve_request(path, environment, budget),
    }
}

/// Each step from `found`: a field on an object, an index on a list. Nothing there below a value
/// holding nothing inside; a step it can't take stops the path at a marker.
fn walk<'a, 's>(
    mut found: (Lookup<'a>, Option<tree::Node<'a>>),
    steps: impl IntoIterator<Item = Step<'s>>,
    budget: &mut Budget,
) -> Result<(Lookup<'a>, Option<tree::Node<'a>>), Refusal> {
    for step in steps {
        found = match (found.0, step) {
            (
                Lookup::Null
                | Lookup::Bool(_)
                | Lookup::Number(_)
                | Lookup::String(_)
                | Lookup::Marker {
                    marker: ValueMarker::Absent,
                    ..
                },
                _,
            ) => return Ok((Lookup::ABSENT, None)),
            (Lookup::Marker { marker, .. }, _) => return Ok((Lookup::stop(marker), None)),
            (Lookup::Object(_), Step::Index(_)) | (Lookup::List(_), Step::Key(_)) => {
                return Ok((Lookup::stop(ValueMarker::TypeMismatch), None));
            }
            // Every member read, for a key repeated past the first.
            (Lookup::Object(Fields::Body(node)), Step::Key(key)) => {
                budget.charge(node.members().count() as u64)?;
                read_member(node.get(key))
            }
            (Lookup::Object(fields), Step::Key(key)) => (fields.get(key), None),
            // One step for each item it passes.
            (Lookup::List(Items::Body(node)), Step::Index(index)) => {
                let mut passed = 0;
                let item = node.items().inspect(|_| passed += 1).nth(index);
                budget.charge(passed)?;
                item.map_or((Lookup::ABSENT, None), |item| (read_node(item), Some(item)))
            }
            (Lookup::List(Items::Values(values)), Step::Index(index)) => {
                (values.get(index).map_or(Lookup::ABSENT, read_value), None)
            }
        };
    }
    Ok(found)
}

// A field of the request, then the steps its path takes into it.
fn resolve_request<'a>(
    path: &RequestPath,
    environment: &Environment<'a>,
    budget: &mut Budget,
) -> Result<(Lookup<'a>, Option<tree::Node<'a>>), Refusal> {
    let field = |name| Ok((read_request_field(environment, name)?, None));
    let (found, step) = match path {
        RequestPath::Whole => ((Lookup::Object(Fields::Request(*environment)), None), None),
        RequestPath::EndpointKey => (field("endpoint_key")?, None),
        RequestPath::Headers => (field("headers")?, None),
        RequestPath::Header(name) => (field("headers")?, Some(Step::Key(name))),
        RequestPath::Host => (field("host")?, None),
        RequestPath::Method => (field("method")?, None),
        RequestPath::Path(None) => (field("path")?, None),
        RequestPath::RedactedPath(None) => (field("redacted_path")?, None),
        RequestPath::Path(Some(index)) => {
            let segment = environment.request_line().map_or(Lookup::ABSENT, |line| {
                read_segment(line.path(), line.path_segment(*index))
            });
            ((segment, None), None)
        }
        RequestPath::RedactedPath(Some(index)) => {
            let segment = environment.request_line().map_or(Lookup::ABSENT, |line| {
                read_segment(line.redacted_path(), line.redacted_path_segment(*index))
            });
            ((segment, None), None)
        }
        // One of the parameter's values, however many it was sent with.
        RequestPath::Query {
            name,
            index: Some(index),
        } => match field("query")? {
            (Lookup::Object(Fields::Query(query)), _) => {
                let value = query.get(name).and_then(|values| values.get(*index));
                ((value.map_or(Lookup::ABSENT, read_value), None), None)
            }
            query => (query, Some(Step::Key(name))),
        },
        RequestPath::Query { name, index: None } => (field("query")?, Some(Step::Key(name))),
        RequestPath::McpMethod => (field("mcp")?, Some(Step::Key("method"))),
        RequestPath::McpTool => (field("mcp")?, Some(Step::Key("tool"))),
        RequestPath::Body(path) => {
            let steps = path.0.iter().map(|step| match step {
                BodyStep::Key(key) => Step::Key(key),
                BodyStep::Index(index) => Step::Index(*index),
            });
            return walk(read_body(environment), steps, budget);
        }
    };
    walk(found, step, budget)
}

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
            Some(Ok(query)) => Lookup::Object(Fields::Query(query)),
        },
        "headers" => Lookup::Object(Fields::Headers(
            environment.headers().ok_or(Refusal::PastBudget)?,
        )),
        "body" => read_body(environment).0,
        "mcp" => read_mcp(environment),
        _ => Lookup::ABSENT,
    })
}

impl From<Marker> for ValueMarker {
    fn from(marker: Marker) -> Self {
        Self::RequestLine(marker)
    }
}

impl From<Unreadable> for ValueMarker {
    fn from(why: Unreadable) -> Self {
        match why {
            Unreadable::Ambiguous => Self::Ambiguous,
            Unreadable::Marker(marker) => Self::RequestLine(marker),
        }
    }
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

// A path's segment; where the path itself can't be read, the index stopped on its marker.
fn read_segment<'a>(
    path: Result<&str, Unreadable>,
    segment: Option<Result<&'a str, Unreadable>>,
) -> Lookup<'a> {
    match path {
        Err(why) => Lookup::stop(why.into()),
        Ok(_) => read_marked(segment),
    }
}

// The body's top value, or what it reads as instead.
fn read_body<'a>(environment: &Environment<'a>) -> (Lookup<'a>, Option<tree::Node<'a>>) {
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
            reading @ McpReading::Read { .. } => return Lookup::Object(Fields::Mcp(reading)),
        },
    };
    ValueMarker::BodyUnread(why).into()
}
