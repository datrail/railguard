//! The values a path resolves to.

use std::borrow::Cow;

use serde_json::Value;

use crate::body::tree::{self, Kind};
use crate::body::{Unparsed, Unread};
use crate::request_line::Marker;

/// What a path resolves to, borrowed from the environment where it can be.
#[derive(Clone, Debug)]
pub enum Lookup<'a> {
    /// Also a `null`, which a producer may write for a missing claim.
    Absent,
    /// Decoded where the body writes it with an escape.
    String(Cow<'a, str>),
    /// A body's number past a double saturated to ±inf.
    Number(f64),
    /// Never compared: `true == 1` in some languages and not in others.
    Bool(bool),
    /// A header or a query parameter with several values, or a list in the ticket or the body,
    /// which may hold anything.
    List(Items<'a>),
    Object,
    /// A body value, or a path, that can't be told: readers differ on it.
    Ambiguous,
    BodyUnread(BodyUnread),
    /// The request line's value not told as sent, compared as its marker's spelling.
    Marker(Marker),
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
        Value::Null => Lookup::Absent,
        Value::Bool(value) => Lookup::Bool(*value),
        // Always some double, since serde_json reads no number past one.
        Value::Number(number) => number.as_f64().map_or(Lookup::Absent, Lookup::Number),
        Value::String(text) => Lookup::String(Cow::Borrowed(text)),
        Value::Array(values) => Lookup::List(Items::Values(values)),
        Value::Object(_) => Lookup::Object,
    }
}

pub(super) fn read_node(node: tree::Node<'_>) -> Lookup<'_> {
    match node.kind() {
        Kind::Null => Lookup::Absent,
        Kind::Bool(value) => Lookup::Bool(value),
        Kind::Number => std::str::from_utf8(node.raw())
            .ok()
            .and_then(|text| text.parse().ok())
            .map_or(Lookup::Ambiguous, Lookup::Number),
        // One that doesn't decode: readers differ on what it holds.
        Kind::String => node.text().map_or(Lookup::Ambiguous, Lookup::String),
        Kind::Array => Lookup::List(Items::Body(node)),
        Kind::Object => Lookup::Object,
    }
}
