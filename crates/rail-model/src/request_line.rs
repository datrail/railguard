//! A call's request line, read once, its host, method and path spelled one way wherever they're
//! read, by a condition or a record alike, its path's segments and its query too.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;

use serde_json::Value;

use crate::authority::parse_authority;
use crate::redaction::{redact_path, segments};

// What a host that can't be read reads as, compared and reported.
const UNPARSEABLE: &str = "[unparseable]";

// DNS's longest name.
const MAX_HOST_CHARS: usize = 253;

// What a method outside the standard nine reads as, compared and reported.
const OTHER_METHOD: &str = "[other]";

const STANDARD_METHODS: [&str; 9] = [
    "GET", "HEAD", "POST", "PUT", "DELETE", "CONNECT", "OPTIONS", "TRACE", "PATCH",
];

/// A call's host, method, path and query, as conditions and records read them under `request`.
pub struct RequestLine {
    host: HostReading,
    method: ReportedMethod,
    path: String,
    path_lossy: bool,
    redacted_path: String,
    /// Each parameter's values by its name, both decoded, in the order sent.
    query: BTreeMap<String, Vec<Value>>,
}

/// How a call's host was read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostReading {
    /// Spelled as `parse_authority` spells it.
    Read(String),
    /// An authority `parse_authority` refuses, or one that isn't UTF-8: `[unparseable]`.
    Refused,
    /// Past DNS's longest name: `[unparseable]`, so its length can't carry data.
    PastLongest,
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

/// How a call's method was read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReportedMethod {
    /// One of the nine standard methods, as sent.
    Standard(&'static str),
    /// Any other, so a custom method can't carry data: `[other]`.
    Other,
}

impl ReportedMethod {
    pub(crate) fn as_str(&self) -> &'static str {
        match self {
            Self::Standard(method) => method,
            Self::Other => OTHER_METHOD,
        }
    }
}

/// A marker the host or the method reads as, in a value's place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathMarker {
    /// A host that doesn't parse: `[unparseable]`.
    UnparseableHost,
    /// A host past DNS's longest name: `[unparseable]`, so its length can't carry data.
    HostPastLongest,
    /// A method outside the standard nine: `[other]`.
    OtherMethod,
}

impl PathMarker {
    /// As it's compared and written.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::UnparseableHost | Self::HostPastLongest => UNPARSEABLE,
            Self::OtherMethod => OTHER_METHOD,
        }
    }

    /// Whether it stands for a value the call sent, replaced so it can't carry data.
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
        let target = if method == ReportedMethod::Standard("CONNECT") {
            b"/"
        } else {
            path
        };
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
    pub fn host(&self) -> &str {
        match &self.host {
            HostReading::Read(host) => host,
            HostReading::Refused | HostReading::PastLongest => UNPARSEABLE,
        }
    }

    /// Whether `host` is the name, or `[unparseable]` and why.
    pub fn host_reading(&self) -> &HostReading {
        &self.host
    }

    /// A standard method as sent, any other `[other]`.
    pub fn method(&self) -> &str {
        self.method.as_str()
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

    /// The redacted path's segment at `index`, from 0: `[redacted]` for one that looked like a
    /// secret.
    pub(crate) fn redacted_path_segment(&self, index: usize) -> Option<&str> {
        segment(&self.redacted_path, index)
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

    /// The marker the host reads as, if it does.
    pub(crate) fn host_marker(&self) -> Option<PathMarker> {
        match self.host {
            HostReading::Read(_) => None,
            HostReading::Refused => Some(PathMarker::UnparseableHost),
            HostReading::PastLongest => Some(PathMarker::HostPastLongest),
        }
    }

    /// The marker the method reads as, if it does.
    pub(crate) fn method_marker(&self) -> Option<PathMarker> {
        (self.method == ReportedMethod::Other).then_some(PathMarker::OtherMethod)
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

fn read_method(method: &[u8]) -> ReportedMethod {
    STANDARD_METHODS
        .into_iter()
        .find(|standard| standard.as_bytes() == method)
        .map_or(ReportedMethod::Other, ReportedMethod::Standard)
}

fn read_host(authority: &[u8]) -> HostReading {
    let read = std::str::from_utf8(authority)
        .ok()
        .and_then(|authority| parse_authority(authority).ok());
    match read {
        None => HostReading::Refused,
        // ASCII, so its length in bytes is in characters.
        Some((host, _)) if host.len() > MAX_HOST_CHARS => HostReading::PastLongest,
        Some((host, _)) => HostReading::Read(host),
    }
}
