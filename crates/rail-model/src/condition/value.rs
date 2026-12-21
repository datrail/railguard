//! The values a path resolves to: the JSON types and a marker, lists and objects borrowed from
//! where the call holds them.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;

use serde_json::{Map, Value};

use super::environment::Environment;
use super::request_fields::{REQUEST_FIELDS, read_request_field};
use crate::body::mcp::McpReading;
use crate::body::tree::{self, Kind, Member};
use crate::body::{Unparsed, Unread};
use crate::request::Headers;
use crate::request_line::{Marker, Unreadable};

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
    /// A header or a query parameter with several values, or a list in the ticket or the body,
    /// which may hold anything.
    List(Items<'a>),
    Object(Fields<'a>),
    /// In a value's place; `stopped` where the path ended before its last step.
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

impl<'a> Lookup<'a> {
    pub const ABSENT: Self = Self::Marker {
        marker: ValueMarker::Absent,
        stopped: false,
    };

    /// `marker`, where the path ended before its last step.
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
#[derive(Clone, Copy, Debug)]
pub enum Items<'a> {
    Values(&'a [Value]),
    Body(tree::Node<'a>),
}

impl<'a> Items<'a> {
    /// Each item as a path to it would resolve.
    pub fn iter(self) -> impl Iterator<Item = Lookup<'a>> {
        let (values, node) = match self {
            Self::Values(values) => (values, None),
            Self::Body(node) => (&[][..], Some(node)),
        };
        let items = node.into_iter().flat_map(|node| node.items());
        values.iter().map(read_value).chain(items.map(read_node))
    }
}

/// An object's fields, from where it's read, each read on demand.
#[derive(Clone, Copy)]
pub enum Fields<'a> {
    Ticket(&'a Map<String, Value>),
    Body(tree::Node<'a>),
    Request(Environment<'a>),
    Headers(&'a Headers),
    Query(&'a BTreeMap<String, Vec<Value>>),
    Mcp(&'a McpReading),
}

// The content can hold credentials.
impl fmt::Debug for Fields<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let source = match self {
            Self::Ticket(_) => "Ticket",
            Self::Body(_) => "Body",
            Self::Request(_) => "Request",
            Self::Headers(_) => "Headers",
            Self::Query(_) => "Query",
            Self::Mcp(_) => "Mcp",
        };
        write!(formatter, "Fields({source})")
    }
}

impl<'a> Fields<'a> {
    /// What a field on it gives, matched exactly; a body's as [`tree::Node::get`] finds it.
    pub(crate) fn get(self, key: &str) -> Lookup<'a> {
        match self {
            Self::Ticket(claims) => claims.get(key).map_or(Lookup::ABSENT, read_value),
            Self::Body(node) => read_member(node.get(key)).0,
            // Headers past the byte budget, which a path to them refuses, hold nothing here.
            Self::Request(environment) => {
                read_request_field(&environment, key).unwrap_or(Lookup::ABSENT)
            }
            Self::Headers(headers) => headers.get(key).map_or(Lookup::ABSENT, read_parts),
            Self::Query(query) => query
                .get(key)
                .map_or(Lookup::ABSENT, |parts| read_parts(parts)),
            Self::Mcp(reading) => {
                let text = match key {
                    "method" => reading.method(),
                    "tool" => reading.tool(),
                    _ => None,
                };
                text.map_or(Lookup::ABSENT, |text| Lookup::String(Cow::Borrowed(text)))
            }
        }
    }

    /// Each field it holds, in order, as a field on it reads it; none absent.
    pub fn members(self) -> Vec<(Cow<'a, str>, Lookup<'a>)> {
        let keys: Vec<Cow<'a, str>> = match self {
            Self::Ticket(claims) => claims
                .keys()
                .map(|key| Cow::Borrowed(key.as_str()))
                .collect(),
            // A key that doesn't decode is one no field names.
            Self::Body(node) => node.members().filter_map(|(key, _)| key.text()).collect(),
            Self::Request(_) => REQUEST_FIELDS
                .iter()
                .map(|&key| Cow::Borrowed(key))
                .collect(),
            Self::Headers(headers) => headers.names().map(Cow::Borrowed).collect(),
            Self::Query(query) => query
                .keys()
                .map(|key| Cow::Borrowed(key.as_str()))
                .collect(),
            Self::Mcp(_) => vec![Cow::Borrowed("method"), Cow::Borrowed("tool")],
        };
        keys.into_iter()
            .map(|key| {
                let value = self.get(&key);
                (key, value)
            })
            .filter(|(_, value)| !value.is_absent())
            .collect()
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
        Value::Object(fields) => Lookup::Object(Fields::Ticket(fields)),
    }
}

/// A header's or a query parameter's values: a string when sent once, a list when more.
pub(super) fn read_parts(parts: &[Value]) -> Lookup<'_> {
    match parts {
        [] => Lookup::ABSENT,
        [part] => read_value(part),
        parts => Lookup::List(Items::Values(parts)),
    }
}

pub(super) fn read_node(node: tree::Node<'_>) -> Lookup<'_> {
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
        Kind::Object => Lookup::Object(Fields::Body(node)),
    }
}

/// What a body's lookup found, with its node where it found one.
pub(super) fn read_member(member: Member<'_>) -> (Lookup<'_>, Option<tree::Node<'_>>) {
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
