//! A call's request line, read once, its host, method and path read one way wherever they're
//! read, a marker compared by a condition as its spelling and written by a record as a loss, its
//! path's segments and its query too.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;

use serde_json::Value;

use crate::authority::parse_authority;
use crate::redaction::{REDACTED, redact_path, segments};

// What a host that can't be read reads as, compared and reported.
const UNPARSEABLE: &str = "[unparseable]";

// DNS's longest name.
const MAX_HOST_CHARS: usize = 253;

// What a method outside the standard nine reads as, as a condition compares it.
const OTHER_METHOD: &str = "[other]";

const STANDARD_METHODS: [&str; 9] = [
    "GET", "HEAD", "POST", "PUT", "DELETE", "CONNECT", "OPTIONS", "TRACE", "PATCH",
];

/// A call's host, method, path and query, as conditions and records read them under `request`.
pub struct RequestLine {
    host: Result<String, Marker>,
    method: Result<&'static str, Marker>,
    path: String,
    path_lossy: bool,
    redacted_path: String,
    /// Each parameter's values by its name, both decoded, in the order sent.
    query: BTreeMap<String, Vec<Value>>,
}

/// Why a request path matches no capture plan entry, whatever its conditions say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unmatchable {
    /// Bytes that aren't UTF-8.
    NotUtf8,
    /// A `[` or `]`, raw or percent-encoded, so a path can't spell the redaction marker.
    Bracket,
    /// A `/` percent-encoded.
    EncodedSlash,
    /// A `.` or `..` segment.
    DotSegment,
    /// Two slashes in a row: an empty segment before another.
    EmptySegment,
}

/// What a request line's value reads as in place of what the call sent, which isn't told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Marker {
    /// An authority `parse_authority` refuses, or one that isn't UTF-8: `[unparseable]`.
    UnparseableHost,
    /// A host past DNS's longest name: `[unparseable]`, so its length can't carry data.
    HostPastLongest,
    /// A method outside the standard nine: `[other]`, so a custom method can't carry data.
    OtherMethod,
    /// A redacted path's segment the redaction rule replaced: `[redacted]`.
    RedactedSegment,
}

impl Marker {
    /// As a condition compares it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UnparseableHost | Self::HostPastLongest => UNPARSEABLE,
            Self::OtherMethod => OTHER_METHOD,
            Self::RedactedSegment => REDACTED,
        }
    }

    /// Whether it stands for a value the call sent, replaced by the proxy's own bounds.
    pub(crate) fn is_replacement(self) -> bool {
        matches!(self, Self::HostPastLongest | Self::OtherMethod)
    }
}

impl RequestLine {
    /// From a call's `:authority`, `:method` and `:path` as sent: the path up to its first `?` or
    /// `#`, the query between them, and `/` with no query for a `CONNECT`.
    pub fn read(authority: &[u8], method: &[u8], path: &[u8]) -> Self {
        let host = read_host(authority);
        let method = read_method(method);
        let target = if method == Ok("CONNECT") { b"/" } else { path };
        let end = target
            .iter()
            .position(|byte| matches!(byte, b'?' | b'#'))
            .unwrap_or(target.len());
        let (path, rest) = target.split_at(end);
        let query = match rest.split_first() {
            Some((b'?', rest)) => {
                read_query(rest.split(|&byte| byte == b'#').next().unwrap_or_default())
            }
            _ => BTreeMap::new(),
        };
        let path = String::from_utf8_lossy(path);
        // Borrowed exactly when the bytes are UTF-8.
        let path_lossy = matches!(path, Cow::Owned(_));
        let path = path.into_owned();
        Self {
            host,
            method,
            redacted_path: redact_path(&path),
            path,
            path_lossy,
            query,
        }
    }

    /// As `parse_authority` spells it, or `[unparseable]`.
    pub(crate) fn host(&self) -> &str {
        self.host_or_marker()
            .unwrap_or_else(|marker| marker.as_str())
    }

    /// As `parse_authority` spells it, or the marker it reads as.
    pub(crate) fn host_or_marker(&self) -> Result<&str, Marker> {
        self.host.as_deref().map_err(|marker| *marker)
    }

    /// A standard method as sent, or the marker any other reads as.
    pub(crate) fn method_or_marker(&self) -> Result<&str, Marker> {
        self.method
    }

    /// As received, never percent-decoded; bytes that aren't UTF-8 replaced.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The path by RailMon's redaction rule, as Rail Center writes a plan's paths.
    pub fn redacted_path(&self) -> &str {
        &self.redacted_path
    }

    /// The path's segment at `index`, from 0, empty segments skipped as the redaction rule skips
    /// them, so it's the redacted path's segment at the same index.
    pub(crate) fn path_segment(&self, index: usize) -> Option<&str> {
        segment(&self.path, index)
    }

    /// The redacted path's segment at `index`, from 0, or the marker for one that looked like a
    /// secret.
    pub(crate) fn redacted_path_segment_or_marker(
        &self,
        index: usize,
    ) -> Option<Result<&str, Marker>> {
        // Only a segment the rule replaced reads just `[redacted]`: brackets in any other are
        // escaped.
        segment(&self.redacted_path, index).map(|segment| match segment {
            REDACTED => Err(Marker::RedactedSegment),
            segment => Ok(segment),
        })
    }

    /// A query parameter's values, as strings, in the order sent: none if it isn't sent. Names
    /// and values decoded as a form's are (`+` a space, then percent-decoded), bytes that aren't
    /// UTF-8 replaced.
    pub(crate) fn query_values(&self, name: &str) -> &[Value] {
        self.query.get(name).map_or(&[], Vec::as_slice)
    }

    /// Every query parameter's values, by name.
    #[cfg(feature = "conformance")]
    pub(crate) fn query(&self) -> &BTreeMap<String, Vec<Value>> {
        &self.query
    }

    /// Why the path matches no plan entry, if it can't. On the path as received, before redaction.
    pub fn unmatchable(&self) -> Option<Unmatchable> {
        if self.path_lossy {
            return Some(Unmatchable::NotUtf8);
        }
        let path = self.path.as_str();
        let encodes = |code: &[u8]| {
            path.as_bytes()
                .windows(3)
                .any(|window| window.eq_ignore_ascii_case(code))
        };
        if path.contains(['[', ']']) || encodes(b"%5b") || encodes(b"%5d") {
            return Some(Unmatchable::Bracket);
        }
        if encodes(b"%2f") {
            return Some(Unmatchable::EncodedSlash);
        }
        if path.split('/').any(|segment| matches!(segment, "." | "..")) {
            return Some(Unmatchable::DotSegment);
        }
        if path.contains("//") {
            return Some(Unmatchable::EmptySegment);
        }
        None
    }
}

// The path as received can hold a secret.
impl fmt::Debug for RequestLine {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RequestLine")
            .field("host", &self.host)
            .field("method", &self.method)
            .field("redacted_path", &self.redacted_path)
            .finish_non_exhaustive()
    }
}

fn segment(path: &str, index: usize) -> Option<&str> {
    segments(path).nth(index)
}

// As the URL standard parses `application/x-www-form-urlencoded`, which a query is read as.
fn read_query(query: &[u8]) -> BTreeMap<String, Vec<Value>> {
    let mut parameters: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for (name, value) in form_urlencoded::parse(query) {
        let value = Value::String(value.into_owned());
        parameters.entry(name.into_owned()).or_default().push(value);
    }
    parameters
}

fn read_method(method: &[u8]) -> Result<&'static str, Marker> {
    STANDARD_METHODS
        .into_iter()
        .find(|standard| standard.as_bytes() == method)
        .ok_or(Marker::OtherMethod)
}

fn read_host(authority: &[u8]) -> Result<String, Marker> {
    let read = std::str::from_utf8(authority)
        .ok()
        .and_then(|authority| parse_authority(authority).ok());
    match read {
        None => Err(Marker::UnparseableHost),
        // ASCII, so its length in bytes is in characters.
        Some((host, _)) if host.len() > MAX_HOST_CHARS => Err(Marker::HostPastLongest),
        Some((host, _)) => Ok(host),
    }
}
