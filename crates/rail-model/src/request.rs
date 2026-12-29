//! An agent's request as a host received it, and the rules its headers and path are read by.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, OnceLock};

use serde_json::Value;

use crate::body::{BodyRead, ByteBudget, Charge, Unread};
use crate::case::FoldedKey;
use crate::endpoint::{Resolution, resolve_endpoint};
use crate::request_line::RequestLine;

/// An agent's request as a host received it, before any rewrite.
pub struct ObservedRequest {
    /// `:authority` as the agent sent it, before the proxy rewrites it.
    authority: WireText,
    method: WireText,
    /// `:path` as received: the path and its query, never decoded.
    path: WireText,
    /// The header lines the host passes, in order.
    header_lines: Vec<(WireText, WireText)>,
    body: BodyRead,
    /// The body's length: as declared, or the bytes received if more.
    body_bytes: u64,
    // What the headers read are charged to, whatever the body's state.
    budget: Arc<ByteBudget>,
    // Each read once, by whichever use asks first, on whichever thread.
    request_line: OnceLock<RequestLine>,
    // `None` past the budget; else the headers and the charge they hold.
    headers: OnceLock<Option<(Headers, Charge)>>,
    endpoint: OnceLock<Resolution>,
}

impl ObservedRequest {
    /// From each part as sent, `headers` its lines in order; the headers read charged to `budget`.
    pub fn new(
        authority: Vec<u8>,
        method: Vec<u8>,
        path: Vec<u8>,
        headers: Vec<(Vec<u8>, Vec<u8>)>,
        body: BodyRead,
        body_bytes: u64,
        budget: &Arc<ByteBudget>,
    ) -> Self {
        Self {
            authority: authority.into(),
            method: method.into(),
            path: path.into(),
            header_lines: headers
                .into_iter()
                .map(|(name, value)| (name.into(), value.into()))
                .collect(),
            body,
            body_bytes,
            budget: Arc::clone(budget),
            request_line: OnceLock::new(),
            headers: OnceLock::new(),
            endpoint: OnceLock::new(),
        }
    }

    /// Its header lines as text, in order, bytes that aren't UTF-8 replaced.
    pub fn header_lines(&self) -> impl Iterator<Item = (&str, &str)> {
        self.header_lines
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
    }

    pub fn body(&self) -> &BodyRead {
        &self.body
    }

    /// The body's length: as declared, or the bytes received if more.
    pub fn body_bytes(&self) -> u64 {
        self.body_bytes
    }

    /// Whether its authority names a host, as `request.host` reads it, not a marker.
    pub fn has_readable_host(&self) -> bool {
        self.request_line().host_or_marker().is_ok()
    }

    /// Its authority, method and path as matching reads them.
    pub(crate) fn request_line(&self) -> &RequestLine {
        self.request_line.get_or_init(|| {
            RequestLine::read(
                self.authority.as_bytes(),
                self.method.as_bytes(),
                self.path.as_bytes(),
            )
        })
    }

    /// Its header lines as conditions read them; `host` is read as `request.host`, from its
    /// authority. Charged to its budget, whatever its body's state; `None` past it.
    pub(crate) fn headers(&self) -> Option<&Headers> {
        let held = self.headers.get_or_init(|| {
            let charge = Charge::taking(&self.budget, Headers::bytes_for(self.header_lines()))?;
            Some((Headers::from_lines(self.header_lines()), charge))
        });
        held.as_ref().map(|(headers, _)| headers)
    }

    /// What its normalised path and MCP message name, unless its body is unread.
    pub fn endpoint(&self) -> Result<&Resolution, Unread> {
        match &self.body {
            BodyRead::Unread(why) => Err(*why),
            BodyRead::Whole(body) => Ok(self
                .endpoint
                .get_or_init(|| resolve_endpoint(self.request_line().endpoint_path(), body.mcp()))),
        }
    }
}

// Neither its path nor its headers, which can carry credentials.
impl fmt::Debug for ObservedRequest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ObservedRequest")
            .field("authority", &self.authority.as_str())
            .field("method", &self.method.as_str())
            .field("body", &self.body)
            .field("body_bytes", &self.body_bytes)
            .finish_non_exhaustive()
    }
}

/// Text as read from the wire: its bytes as sent, and as text, those that aren't UTF-8 replaced.
pub(crate) enum WireText {
    Text(String),
    NotText { raw: Vec<u8>, lossy: String },
}

impl From<Vec<u8>> for WireText {
    // Without a copy, unless it isn't UTF-8.
    fn from(bytes: Vec<u8>) -> Self {
        match String::from_utf8(bytes) {
            Ok(text) => Self::Text(text),
            Err(error) => {
                let raw = error.into_bytes();
                let lossy = String::from_utf8_lossy(&raw).into_owned();
                Self::NotText { raw, lossy }
            }
        }
    }
}

impl WireText {
    pub(crate) fn as_bytes(&self) -> &[u8] {
        match self {
            Self::Text(text) => text.as_bytes(),
            Self::NotText { raw, .. } => raw,
        }
    }

    pub(crate) fn as_str(&self) -> &str {
        match self {
            Self::Text(text) | Self::NotText { lossy: text, .. } => text,
        }
    }
}

/// A call's headers as conditions read them: names matched without letter case, every value
/// split on commas.
/// Held as JSON strings, so a header's values read like a list in the ticket.
#[derive(Clone, Default, PartialEq)]
pub struct Headers(BTreeMap<FoldedKey, Vec<Value>>);

// Its names only, as a value can be a credential.
impl fmt::Debug for Headers {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "Headers(")?;
        let names = self.0.keys().map(FoldedKey::as_str);
        formatter.debug_list().entries(names).finish()?;
        write!(formatter, ")")
    }
}

impl Headers {
    /// From each line as sent, in order. Lines sharing a name pool their parts.
    pub fn from_lines<N, V>(lines: impl IntoIterator<Item = (N, V)>) -> Self
    where
        N: AsRef<str>,
        V: AsRef<str>,
    {
        let mut headers: BTreeMap<FoldedKey, Vec<Value>> = BTreeMap::new();
        for (name, value) in lines {
            let parts = headers.entry(FoldedKey::new(name.as_ref())).or_default();
            // Each value trimmed of Unicode whitespace.
            parts.extend(
                value
                    .as_ref()
                    .split(',')
                    .map(|part| Value::String(part.trim().to_string())),
            );
        }
        Self(headers)
    }

    // About what `from_lines` takes for `lines`, charged before it's built.
    fn bytes_for<'l>(lines: impl Iterator<Item = (&'l str, &'l str)>) -> usize {
        let part_bytes = size_of::<Value>() + size_of::<String>();
        lines
            .map(|(name, value)| {
                let parts = value.bytes().filter(|&byte| byte == b',').count() + 1;
                name.len() + size_of::<(String, Vec<Value>)>() + value.len() + parts * part_bytes
            })
            .sum()
    }

    /// A header's parts by its name.
    pub(crate) fn get(&self, name: &FoldedKey) -> Option<&[Value]> {
        self.0.get(name).map(Vec::as_slice)
    }

    /// Each header's name and parts.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&FoldedKey, &[Value])> {
        self.0.iter().map(|(name, parts)| (name, parts.as_slice()))
    }
}
