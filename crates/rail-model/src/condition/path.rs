//! A path resolved in an environment.

use std::borrow::Cow;

use serde_json::Value;

use super::environment::Environment;
use super::evaluate::{Budget, Refusal};
use super::grammar::{BodyPath, BodyStep, Path, RequestPath, TicketPath};
use super::value::{BodyUnread, Items, Lookup, read_node, read_value};
use crate::body::mcp::McpReading;
use crate::body::tree::{self, Member, Step};
use crate::body::{BodyRead, RequestBody};
use crate::endpoint::Endpoint;
use crate::request_line::{Marker, RequestLine, Unreadable};

/// What `path` resolves to, with the body's node it was read from, if it was one: a record's
/// `size` reads a value's text as the body writes it.
pub(crate) fn resolve_path<'a>(
    path: &Path,
    environment: &Environment<'a>,
    budget: &mut Budget,
) -> Result<(Lookup<'a>, Option<tree::Node<'a>>), Refusal> {
    match path {
        Path::Ticket(path) => resolve_ticket(path, environment).map(|lookup| (lookup, None)),
        Path::Request(path) => resolve_request(path, environment, budget),
    }
}

/// One key at a time, so a step that is missing, `null` or not an object resolves to absent.
fn resolve_ticket<'a>(
    path: &TicketPath,
    environment: &Environment<'a>,
) -> Result<Lookup<'a>, Refusal> {
    let Some(claims) = environment.ticket else {
        return Ok(Lookup::Absent);
    };
    let Some((first, rest)) = path.0.split_first() else {
        return Ok(Lookup::Object);
    };
    let mut value = claims.get(first);
    for key in rest {
        value = value
            .and_then(Value::as_object)
            .and_then(|object| object.get(key));
    }
    Ok(value.map_or(Lookup::Absent, read_value))
}

fn resolve_request<'a>(
    path: &RequestPath,
    environment: &Environment<'a>,
    budget: &mut Budget,
) -> Result<(Lookup<'a>, Option<tree::Node<'a>>), Refusal> {
    // Built only for a path into it.
    let request_line = || environment.request_line();
    let lookup = match path {
        RequestPath::Whole | RequestPath::Headers => Lookup::Object,
        RequestPath::EndpointKey => match environment.endpoint() {
            Ok(Some(Endpoint::Resolved(key))) => Lookup::String(Cow::Borrowed(key.as_str())),
            Ok(_) => Lookup::Absent,
            Err(why) => Lookup::BodyUnread(BodyUnread::Unread(why)),
        },
        RequestPath::Header(name) => {
            match environment.headers().ok_or(Refusal::PastBudget)?.get(name) {
                None => Lookup::Absent,
                Some([value]) => read_value(value),
                Some(values) => Lookup::List(Items::Values(values)),
            }
        }
        RequestPath::Host => read_marked(environment.host()),
        RequestPath::Method => read_marked(request_line().map(RequestLine::method_or_marker)),
        RequestPath::Path(None) => read_marked(request_line().map(RequestLine::path)),
        RequestPath::RedactedPath(None) => {
            read_marked(request_line().map(RequestLine::redacted_path))
        }
        RequestPath::Path(Some(index)) => {
            read_marked(request_line().and_then(|line| line.path_segment(*index)))
        }
        RequestPath::RedactedPath(Some(index)) => {
            read_marked(request_line().and_then(|line| line.redacted_path_segment(*index)))
        }
        RequestPath::Query { name, index } => {
            match request_line().map(|line| line.query_values(name)) {
                None => Lookup::Absent,
                Some(Err(marker)) => Lookup::Marker(marker),
                Some(Ok(values)) => match (values, index) {
                    (values, Some(index)) => values.get(*index).map_or(Lookup::Absent, read_value),
                    ([], None) => Lookup::Absent,
                    ([value], None) => read_value(value),
                    (values, None) => Lookup::List(Items::Values(values)),
                },
            }
        }
        RequestPath::McpMethod => read_mcp(environment, McpReading::method)?,
        RequestPath::McpTool => read_mcp(environment, McpReading::tool)?,
        RequestPath::Body(path) => return resolve_body(path, environment, budget),
    };
    Ok((lookup, None))
}

impl From<Marker> for Lookup<'_> {
    fn from(marker: Marker) -> Self {
        Self::Marker(marker)
    }
}

impl From<Unreadable> for Lookup<'_> {
    fn from(why: Unreadable) -> Self {
        match why {
            Unreadable::Ambiguous => Self::Ambiguous,
            Unreadable::Marker(marker) => Self::Marker(marker),
        }
    }
}

// A request line's value, or what it reads as instead; absent where there's no request line.
fn read_marked<'a>(
    read: Option<Result<impl Into<Cow<'a, str>>, impl Into<Lookup<'a>>>>,
) -> Lookup<'a> {
    match read {
        Some(Err(why)) => why.into(),
        Some(Ok(read)) => Lookup::String(read.into()),
        None => Lookup::Absent,
    }
}

// The body kept, or what any path into it resolves to.
fn read_body<'a>(
    environment: &Environment<'a>,
) -> Result<&'a RequestBody, Result<Lookup<'a>, Refusal>> {
    match environment.body() {
        BodyRead::Unread(why) => Err(Ok(Lookup::BodyUnread(BodyUnread::Unread(*why)))),
        BodyRead::Whole(body) => Ok(body),
    }
}

fn read_mcp<'a>(
    environment: &Environment<'a>,
    read: fn(&McpReading) -> Option<&str>,
) -> Result<Lookup<'a>, Refusal> {
    let body = match read_body(environment) {
        Ok(body) => body,
        Err(otherwise) => return otherwise,
    };
    Ok(match body.mcp() {
        McpReading::Unparsed(why) => Lookup::BodyUnread(BodyUnread::Unparsed(*why)),
        McpReading::Batch => Lookup::BodyUnread(BodyUnread::Batch),
        McpReading::Ambiguous => Lookup::Ambiguous,
        reading @ McpReading::Read { .. } => {
            read(reading).map_or(Lookup::Absent, |text| Lookup::String(Cow::Borrowed(text)))
        }
    })
}

/// A step at a time, an index charged one step for each item it passes.
fn resolve_body<'a>(
    path: &BodyPath,
    environment: &Environment<'a>,
    budget: &mut Budget,
) -> Result<(Lookup<'a>, Option<tree::Node<'a>>), Refusal> {
    let body = match read_body(environment) {
        Ok(body) => body,
        Err(otherwise) => return otherwise.map(|lookup| (lookup, None)),
    };
    // An empty body, as an event stream's `GET` sends, holds nothing.
    if body.as_bytes().is_empty() {
        return Ok((Lookup::Absent, None));
    }
    let mut member = match body.json() {
        Ok(root) => Member::Found(root),
        Err(why) => return Ok((Lookup::BodyUnread(BodyUnread::Unparsed(why)), None)),
    };
    for step in &path.0 {
        let Member::Found(node) = member else {
            break;
        };
        member = match step {
            // Every member read, for a key repeated past the first.
            BodyStep::Key(key) => {
                budget.charge(node.members().count() as u64)?;
                node.walk(&[Step::Key(key)])
            }
            BodyStep::Index(index) => {
                let mut passed = 0;
                let found = node.items().inspect(|_| passed += 1).nth(*index);
                budget.charge(passed)?;
                found.map_or(Member::Absent, Member::Found)
            }
        };
    }
    Ok(match member {
        Member::Found(node) => (read_node(node), Some(node)),
        Member::Absent => (Lookup::Absent, None),
        Member::Ambiguous => (Lookup::Ambiguous, None),
    })
}
