//! A call's request line, read once, its host, method and path read one way wherever they're
//! read, a marker compared by a condition as its spelling and written by a record as a loss, its
//! path's segments and its query too.

use std::borrow::Cow;
use std::collections::BTreeMap;

use serde_json::Value;

use crate::authority::parse_authority;
use crate::redaction::{REDACTED, normalise_path, redact_path, segments};

// What a host or a path that can't be read reads as, compared and reported.
const UNPARSEABLE: &str = "[unparseable]";

// DNS's longest name.
const MAX_HOST_CHARS: usize = 253;

// What a method outside the standard nine reads as, as a condition compares it.
const OTHER_METHOD: &str = "[other]";

const STANDARD_METHODS: [&str; 9] = [
    "GET", "HEAD", "POST", "PUT", "DELETE", "CONNECT", "OPTIONS", "TRACE", "PATCH",
];

/// A call's host, method, path and query, as conditions and records read them under `request`.
// No `Debug`: the unredacted path can hold a secret.
pub(crate) struct RequestLine {
    host: Result<String, Marker>,
    method: Result<&'static str, Marker>,
    path: Result<PathRead, Marker>,
    unmatchable: Option<Unmatchable>,
    /// Each parameter's values by its name, both decoded, in the order sent.
    query: BTreeMap<String, Vec<Value>>,
}

struct PathRead {
    normalised: String,
    redacted: String,
}

/// Why a request path matches no capture plan entry, whatever its conditions say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unmatchable {
    /// Bytes that aren't UTF-8.
    NotUtf8,
    /// Not starting with `/`, as `OPTIONS *`'s.
    NotAbsolute,
    /// A raw `#`, which no conforming client sends.
    Fragment,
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
    /// A path holding a raw `#`: `[unparseable]`, as servers disagree on where it ends.
    UnparseablePath,
    /// A method outside the standard nine: `[other]`, so a custom method can't carry data.
    OtherMethod,
    /// A redacted path's segment the redaction rule replaced: `[redacted]`.
    RedactedSegment,
}

impl Marker {
    /// As a condition compares it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UnparseableHost | Self::HostPastLongest | Self::UnparseablePath => UNPARSEABLE,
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
    /// From a call's `:authority`, `:method` and `:path` as sent: the path up to its first `?`,
    /// normalised (`/` if empty), the query past it up to a `#`, and `/` with no query for a
    /// `CONNECT`.
    pub(crate) fn read(authority: &[u8], method: &[u8], path: &[u8]) -> Self {
        let host = read_host(authority);
        let method = read_method(method);
        let target = if method == Ok("CONNECT") { b"/" } else { path };
        let end = target
            .iter()
            .position(|&byte| byte == b'?')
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
        let path = if path.is_empty() { "/" } else { &*path };
        let read = if path.contains('#') {
            Err(Marker::UnparseablePath)
        } else {
            let normalised = normalise_path(path);
            Ok(PathRead {
                redacted: redact_path(&normalised),
                normalised,
            })
        };
        Self {
            host,
            method,
            unmatchable: if path_lossy {
                Some(Unmatchable::NotUtf8)
            } else {
                find_unmatchable(path, &read)
            },
            path: read,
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

    /// As `normalise_path` spells it, bytes that aren't UTF-8 replaced; or the marker it reads as.
    pub(crate) fn path(&self) -> Result<&str, Marker> {
        self.read_path().map(|path| path.normalised.as_str())
    }

    /// The path by RailMon's redaction rule, as Rail Center writes a plan's paths; or the path's
    /// marker.
    pub(crate) fn redacted_path(&self) -> Result<&str, Marker> {
        self.read_path().map(|path| path.redacted.as_str())
    }

    /// The path's segment at `index`, from 0, empty segments skipped as the redaction rule skips
    /// them, so it's the redacted path's segment at the same index; or the path's marker.
    pub(crate) fn path_segment(&self, index: usize) -> Option<Result<&str, Marker>> {
        self.path().map(|path| segment(path, index)).transpose()
    }

    /// The redacted path's segment at `index`, from 0, or the marker for one that looked like a
    /// secret; or the path's marker.
    pub(crate) fn redacted_path_segment(&self, index: usize) -> Option<Result<&str, Marker>> {
        let segment = self
            .redacted_path()
            .map(|path| segment(path, index))
            .transpose()?;
        // Only a segment the rule replaced reads just `[redacted]`: brackets in any other are
        // escaped.
        Some(segment.and_then(|segment| match segment {
            REDACTED => Err(Marker::RedactedSegment),
            segment => Ok(segment),
        }))
    }

    fn read_path(&self) -> Result<&PathRead, Marker> {
        self.path.as_ref().map_err(|marker| *marker)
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

    /// Why the path matches no plan entry, if it can't.
    pub(crate) fn unmatchable(&self) -> Option<Unmatchable> {
        self.unmatchable
    }
}

// On the path as sent, then as normalised, before redaction.
fn find_unmatchable(sent: &str, read: &Result<PathRead, Marker>) -> Option<Unmatchable> {
    if !sent.starts_with('/') {
        return Some(Unmatchable::NotAbsolute);
    }
    let Ok(PathRead {
        normalised: path, ..
    }) = read
    else {
        return Some(Unmatchable::Fragment);
    };
    // Normalised, so a bracket is always escaped, every escape's hex upper case.
    if path.contains("%5B") || path.contains("%5D") {
        return Some(Unmatchable::Bracket);
    }
    if path.contains("%2F") {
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

/// A sample's host from its `host` header's parts, which two or more of name none.
pub(crate) fn read_sample_host(parts: &[Value]) -> Result<String, Marker> {
    match parts {
        [Value::String(host)] => read_host(host.as_bytes()),
        _ => Err(Marker::UnparseableHost),
    }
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
