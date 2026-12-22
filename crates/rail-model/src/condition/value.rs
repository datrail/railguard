//! The values a path resolves to: the JSON types and a marker, lists and objects borrowed from
//! where the call holds them.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use serde_json::{Map, Value};

use super::budget::Refusal;
use super::environment::Environment;
use super::request_fields::{REQUEST_FIELDS, read_request_field};
use crate::body::mcp::McpReading;
use crate::body::tree::{self, Kind, Member};
use crate::body::{Unparsed, Unread};
use crate::case::same_but_case;
use crate::request::Headers;
use crate::request_line::{Marker, Unreadable};

/// What a path resolves to, with the body's node it was read from, if it was one: a record's
/// `size` and key read the body's text as sent.
pub(crate) type Resolved<'a> = (Lookup<'a>, Option<tree::Node<'a>>);

/// What a path resolves to, borrowed from the environment where it can be.
#[derive(Clone, Debug)]
pub enum Lookup<'a> {
    Null,
    /// Never compared: `true == 1` in some languages and not in others.
    Bool(bool),
    /// A body's number past a double saturated to ±inf.
    Number(f64),
    /// Decoded where the body writes it with an escape.
    String(Cow<'a, str>),
    /// A header or a query parameter with several values, a list in the ticket or the body, which
    /// may hold anything, or a split's parts.
    List(Items<'a>),
    Object(Fields<'a>),
    /// In a value's place; `stopped` where the path stopped before its last step.
    Marker {
        marker: ValueMarker,
        stopped: bool,
    },
}

/// What a path reads in a value's place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueMarker {
    Absent,
    /// A body value, or a path, that can't be told: readers differ on it.
    Ambiguous,
    /// A field on a list, or an index on an object.
    TypeMismatch,
    BodyUnread(BodyUnread),
    /// The request line's value not told as sent, compared as its marker's spelling.
    RequestLine(Marker),
}

impl ValueMarker {
    /// Its snake-case name; a request line's marker by its own.
    pub fn name(self) -> &'static str {
        match self {
            Self::Absent => "absent",
            Self::Ambiguous => "ambiguous",
            Self::TypeMismatch => "type_mismatch",
            Self::BodyUnread(_) => "body_unread",
            Self::RequestLine(marker) => marker.name(),
        }
    }
}

impl<'a> Lookup<'a> {
    pub(crate) const ABSENT: Self = Self::Marker {
        marker: ValueMarker::Absent,
        stopped: false,
    };

    /// `marker`, where the path stopped before its last step.
    pub(super) fn stop(marker: ValueMarker) -> Self {
        Self::Marker {
            marker,
            stopped: true,
        }
    }

    /// The marker in a value's place, if it's one.
    pub(crate) fn marker(&self) -> Option<ValueMarker> {
        match self {
            Self::Marker { marker, .. } => Some(*marker),
            _ => None,
        }
    }

    pub(super) fn is_absent(&self) -> bool {
        self.marker() == Some(ValueMarker::Absent)
    }
}

impl From<ValueMarker> for Lookup<'_> {
    fn from(marker: ValueMarker) -> Self {
        Self::Marker {
            marker,
            stopped: false,
        }
    }
}

/// A list's items, from where it's read.
#[derive(Clone, Debug)]
pub enum Items<'a> {
    Values(&'a [Value]),
    Body(tree::Node<'a>),
    /// What a transform gives, held apart from the call.
    Parts(Arc<[Lookup<'a>]>),
}

impl<'a> Items<'a> {
    /// Each item as a path to it would resolve.
    pub fn iter(&self) -> impl Iterator<Item = Lookup<'a>> + use<'a> {
        let (values, node, parts) = match self {
            Self::Values(values) => (*values, None, None),
            Self::Body(node) => (&[][..], Some(*node), None),
            Self::Parts(parts) => (&[][..], None, Some(Arc::clone(parts))),
        };
        let items = node.into_iter().flat_map(|node| node.items());
        let parts = parts
            .into_iter()
            .flat_map(|parts| (0..parts.len()).map(move |index| parts[index].clone()));
        values
            .iter()
            .map(read_value)
            .chain(items.map(read_node))
            .chain(parts)
    }
}

/// An object's fields, from where it's read, each read on demand.
#[derive(Clone, Copy)]
pub struct Fields<'a>(pub(super) View<'a>);

/// Where an object's fields are read from.
#[derive(Clone, Copy)]
pub(super) enum View<'a> {
    Ticket(&'a Map<String, Value>),
    Body(tree::Node<'a>),
    Request(Environment<'a>),
    /// Read only when a field on them is, which may pass the byte budget.
    Headers(Environment<'a>),
    Query(&'a BTreeMap<String, Vec<Value>>),
    Mcp(&'a McpReading),
}

// The content can hold credentials.
impl fmt::Debug for Fields<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let source = match self.0 {
            View::Ticket(_) => "Ticket",
            View::Body(_) => "Body",
            View::Request(_) => "Request",
            View::Headers(_) => "Headers",
            View::Query(_) => "Query",
            View::Mcp(_) => "Mcp",
        };
        write!(formatter, "Fields({source})")
    }
}

impl<'a> Fields<'a> {
    /// What a field on it gives: a key the client sends matched without letter case, any other
    /// exactly; a body's as [`tree::Node::get`] finds it. Refused for a header past the byte budget.
    pub(super) fn get(self, key: &str) -> Result<Lookup<'a>, Refusal> {
        Ok(match self.0 {
            View::Ticket(claims) => claims.get(key).map_or(Lookup::ABSENT, read_value),
            View::Body(node) => read_member(node.get(key)).0,
            View::Request(environment) => read_request_field(&environment, key),
            View::Headers(environment) => read_headers(&environment)?
                .get(key)
                .map_or(Lookup::ABSENT, read_parts),
            View::Query(query) => read_parameter(query, key, None),
            View::Mcp(reading) => {
                let text = match key {
                    "method" => reading.method(),
                    "tool" => reading.tool(),
                    _ => None,
                };
                text.map_or(Lookup::ABSENT, |text| Lookup::String(Cow::Borrowed(text)))
            }
        })
    }

    /// Each field it holds, in order, as a field on it reads it; none absent. Refused for headers
    /// past the byte budget.
    pub fn members(self) -> Result<Vec<(Cow<'a, str>, Lookup<'a>)>, Refusal> {
        let keys: Vec<Cow<'a, str>> = match self.0 {
            View::Ticket(claims) => claims
                .keys()
                .map(|key| Cow::Borrowed(key.as_str()))
                .collect(),
            // In one pass, not a lookup per key.
            View::Body(node) => {
                let fields = node.fields().into_iter();
                return Ok(fields
                    .map(|(key, member)| (key, read_member(member).0))
                    .collect());
            }
            View::Request(_) => REQUEST_FIELDS
                .iter()
                .map(|&key| Cow::Borrowed(key))
                .collect(),
            View::Headers(environment) => read_headers(&environment)?
                .names()
                .map(Cow::Borrowed)
                .collect(),
            View::Query(query) => query
                .keys()
                .map(|key| Cow::Borrowed(key.as_str()))
                .collect(),
            View::Mcp(_) => vec![Cow::Borrowed("method"), Cow::Borrowed("tool")],
        };
        let mut members = Vec::new();
        for key in keys {
            let value = self.get(&key)?;
            if !value.is_absent() {
                members.push((key, value));
            }
        }
        Ok(members)
    }

    /// The object as JSON, where it's held as JSON: the ticket's.
    pub fn as_json(self) -> Option<&'a Map<String, Value>> {
        match self.0 {
            View::Ticket(claims) => Some(claims),
            _ => None,
        }
    }
}

/// Why a body value isn't read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BodyUnread {
    /// The body isn't: not kept, not sent, or cut short.
    Unread(Unread),
    /// The body is, but not as a tree: not JSON, or its tree past the budget.
    Unparsed(Unparsed),
    /// A JSON-RPC batch, for `request.mcp`, which reads one MCP message.
    Batch,
}

pub(super) fn read_value(value: &Value) -> Lookup<'_> {
    match value {
        Value::Null => Lookup::Null,
        Value::Bool(value) => Lookup::Bool(*value),
        // Always some double, since serde_json reads no number past one.
        Value::Number(number) => number.as_f64().map_or(Lookup::ABSENT, Lookup::Number),
        Value::String(text) => Lookup::String(Cow::Borrowed(text)),
        Value::Array(values) => Lookup::List(Items::Values(values)),
        Value::Object(fields) => Lookup::Object(Fields(View::Ticket(fields))),
    }
}

/// A query parameter's values, or the one at `index`, by its name in any letter case; ambiguous
/// where names differing only in case were sent, which a server may read as one.
pub(super) fn read_parameter<'a>(
    query: &'a BTreeMap<String, Vec<Value>>,
    name: &str,
    index: Option<usize>,
) -> Lookup<'a> {
    let mut found = query
        .iter()
        .filter(|(sent, _)| same_but_case(sent, name))
        .map(|(_, values)| values);
    match (found.next(), found.next(), index) {
        (None, _, _) => Lookup::ABSENT,
        (Some(_), Some(_), None) => ValueMarker::Ambiguous.into(),
        (Some(_), Some(_), Some(_)) => Lookup::stop(ValueMarker::Ambiguous),
        (Some(values), None, None) => read_parts(values),
        (Some(values), None, Some(index)) => values.get(index).map_or(Lookup::ABSENT, read_value),
    }
}

/// A header's or a query parameter's values: a string when sent once, a list when more.
fn read_parts(parts: &[Value]) -> Lookup<'_> {
    match parts {
        [] => Lookup::ABSENT,
        [part] => read_value(part),
        parts => Lookup::List(Items::Values(parts)),
    }
}

pub(crate) fn read_node(node: tree::Node<'_>) -> Lookup<'_> {
    match node.kind() {
        Kind::Null => Lookup::Null,
        Kind::Bool(value) => Lookup::Bool(value),
        Kind::Number => std::str::from_utf8(node.raw())
            .ok()
            .and_then(|text| text.parse().ok())
            .map_or(ValueMarker::Ambiguous.into(), Lookup::Number),
        // One that doesn't decode: readers differ on what it holds.
        Kind::String => node
            .text()
            .map_or(ValueMarker::Ambiguous.into(), Lookup::String),
        Kind::Array => Lookup::List(Items::Body(node)),
        Kind::Object => Lookup::Object(Fields(View::Body(node))),
    }
}

/// What a body's lookup found, with its node where it found one.
pub(super) fn read_member(member: Member<'_>) -> Resolved<'_> {
    match member {
        Member::Found(node) => (read_node(node), Some(node)),
        Member::Absent => (Lookup::ABSENT, None),
        Member::Ambiguous => (ValueMarker::Ambiguous.into(), None),
    }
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

fn read_headers<'a>(environment: &Environment<'a>) -> Result<&'a Headers, Refusal> {
    environment.headers().ok_or(Refusal::PastBudget)
}
