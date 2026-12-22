//! A call's request line, read once, its host, method and path read one way wherever they're
//! read, a marker compared by a condition as its spelling and written by a record as a loss, its
//! path's segments and its query too.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};

use serde_json::Value;

use crate::authority::parse_authority;
use crate::case::FoldedKey;
use crate::redaction::{REDACTED, normalise_path, redact_path, segments};

// What a host, a path or a query that can't be read reads as, compared and reported.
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
    /// Normalised, whether or not it can be read.
    path: String,
    redacted_path: String,
    holds_fragment_in_path: bool,
    unmatchable: Option<Unmatchable>,
    query: Result<Query, Marker>,
}

/// A query's parameters, names and values decoded.
pub(crate) struct Query {
    /// Each parameter by its name as sent.
    parameters: BTreeMap<String, Parameter>,
    /// Each name folded, with the name sent that folds to it; `None` where several do.
    folded: HashMap<FoldedKey, Option<String>>,
}

struct Parameter {
    /// In the order sent.
    values: Vec<Value>,
    /// Another name sent folds to this one's, so a server may read either.
    ambiguous: bool,
}

/// Why a path gives no value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unreadable {
    /// Servers may read it differently.
    Ambiguous,
    Marker(Marker),
}

/// Why a request path matches no capture plan entry, whatever its conditions say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unmatchable {
    /// Bytes that aren't UTF-8.
    NotUtf8,
    /// Not starting with `/`, as `OPTIONS *`'s.
    NotAbsolute,
    /// A raw `#`, in the path or the query, which no conforming client sends.
    Fragment,
    /// A `/` percent-encoded.
    EncodedSlash,
    /// A `.` or `..` segment.
    DotSegment,
    /// Two slashes in a row: an empty segment before another.
    EmptySegment,
    /// A NUL, raw or percent-encoded.
    Nul,
    /// A `[` or `]`, raw or percent-encoded, so a path can't spell the redaction marker.
    Bracket,
}

impl Unmatchable {
    // What the path reads as for it, if it can't be read at all.
    fn as_unreadable(self) -> Option<Unreadable> {
        match self {
            Self::NotUtf8
            | Self::EncodedSlash
            | Self::DotSegment
            | Self::EmptySegment
            | Self::Nul => Some(Unreadable::Ambiguous),
            Self::NotAbsolute | Self::Fragment => {
                Some(Unreadable::Marker(Marker::UnparseableTarget))
            }
            Self::Bracket => None,
        }
    }
}

/// What a request line's value reads as in place of what the call sent, which isn't told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Marker {
    /// An authority `parse_authority` refuses, or one that isn't UTF-8: `[unparseable]`.
    UnparseableHost,
    /// A host past DNS's longest name: `[unparseable]`, so its length can't carry data.
    HostPastLongest,
    /// A path not starting with `/`, or a path and query holding a raw `#`, as servers disagree on
    /// where they end: `[unparseable]`.
    UnparseableTarget,
    /// A method outside the standard nine: `[other]`, so a custom method can't carry data.
    OtherMethod,
    /// A redacted path's segment the redaction rule replaced: `[redacted]`.
    RedactedSegment,
}

impl Marker {
    /// As a condition compares it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UnparseableHost | Self::HostPastLongest | Self::UnparseableTarget => UNPARSEABLE,
            Self::OtherMethod => OTHER_METHOD,
            Self::RedactedSegment => REDACTED,
        }
    }

    /// Its snake-case name.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::UnparseableHost => "unparseable_host",
            Self::HostPastLongest => "host_past_longest",
            Self::UnparseableTarget => "unparseable_target",
            Self::OtherMethod => "other_method",
            Self::RedactedSegment => "redacted_segment",
        }
    }

    /// Whether it stands for a value the call sent, replaced by the proxy's own bounds.
    pub(crate) fn is_replacement(self) -> bool {
        matches!(self, Self::HostPastLongest | Self::OtherMethod)
    }
}

impl RequestLine {
    /// From a call's `:authority`, `:method` and `:path` as sent: the path up to its first `?`,
    /// normalised (`/` if empty), the query past it, and `/` with no query for a `CONNECT`.
    pub(crate) fn read(authority: &[u8], method: &[u8], path: &[u8]) -> Self {
        let host = read_host(authority);
        let method = read_method(method);
        let target = if method == Ok("CONNECT") { b"/" } else { path };
        let end = target
            .iter()
            .position(|&byte| byte == b'?')
            .unwrap_or(target.len());
        let (path, rest) = target.split_at(end);
        let holds_fragment = target.contains(&b'#');
        let query = if holds_fragment {
            Err(Marker::UnparseableTarget)
        } else {
            Ok(read_query(rest.strip_prefix(b"?").unwrap_or_default()))
        };
        let sent = String::from_utf8_lossy(if path.is_empty() { b"/" } else { path });
        let path = normalise_path(&sent);
        Self {
            host,
            method,
            // The text is borrowed exactly when the bytes are UTF-8.
            unmatchable: if matches!(sent, Cow::Owned(_)) {
                Some(Unmatchable::NotUtf8)
            } else {
                find_unmatchable(&sent, &path, holds_fragment)
            },
            redacted_path: redact_path(&path),
            holds_fragment_in_path: sent.contains('#'),
            path,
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

    /// As `normalise_path` spells it, or why it can't be read.
    pub(crate) fn path(&self) -> Result<&str, Unreadable> {
        self.read_if_readable(&self.path)
    }

    /// The path an endpoint is keyed by: one `path` finds ambiguous too, such as one with an escaped
    /// `/`, so the policies bound to it still apply. `None` for one
    /// holding a raw `#`.
    pub(crate) fn endpoint_path(&self) -> Option<&str> {
        (!self.holds_fragment_in_path).then_some(&self.path)
    }

    /// The path by RailMon's redaction rule, as Rail Center writes a plan's paths, or why the path
    /// can't be read.
    pub(crate) fn redacted_path(&self) -> Result<&str, Unreadable> {
        self.read_if_readable(&self.redacted_path)
    }

    /// The path's segment at `index`, from 0, a trailing `/` ending none; or why the path can't be
    /// read.
    pub(crate) fn path_segment(&self, index: usize) -> Option<Result<&str, Unreadable>> {
        self.path().map(|path| segment(path, index)).transpose()
    }

    /// The redacted path's segment at `index`, from 0, or the marker for one that looked like a
    /// secret; or why the path can't be read.
    pub(crate) fn redacted_path_segment(&self, index: usize) -> Option<Result<&str, Unreadable>> {
        let segment = self
            .redacted_path()
            .map(|path| segment(path, index))
            .transpose()?;
        // Only a segment the rule replaced reads just `[redacted]`: brackets in any other are
        // escaped.
        Some(segment.and_then(|segment| match segment {
            REDACTED => Err(Unreadable::Marker(Marker::RedactedSegment)),
            segment => Ok(segment),
        }))
    }

    fn read_if_readable<'a>(&self, path: &'a str) -> Result<&'a str, Unreadable> {
        match self.unmatchable.and_then(Unmatchable::as_unreadable) {
            Some(why) => Err(why),
            None => Ok(path),
        }
    }

    /// The query's parameters, each value a string; or the marker the query reads as. Names and
    /// values decoded as a form's are (`+` a space, then percent-decoded), bytes that aren't UTF-8
    /// replaced.
    pub(crate) fn query(&self) -> Result<&Query, Marker> {
        self.query.as_ref().map_err(|marker| *marker)
    }

    /// Why the path matches no plan entry, if it can't.
    pub(crate) fn unmatchable(&self) -> Option<Unmatchable> {
        self.unmatchable
    }
}

// Of a UTF-8 path, as sent and normalised. `Bracket` last, as it alone leaves the path readable.
fn find_unmatchable(sent: &str, path: &str, holds_fragment: bool) -> Option<Unmatchable> {
    if sent.contains('\0') {
        Some(Unmatchable::Nul)
    } else if !sent.starts_with('/') {
        Some(Unmatchable::NotAbsolute)
    } else if holds_fragment {
        Some(Unmatchable::Fragment)
    } else if path.contains("%2F") {
        Some(Unmatchable::EncodedSlash)
    } else if path.split('/').any(|segment| matches!(segment, "." | "..")) {
        Some(Unmatchable::DotSegment)
    } else if path.contains("//") {
        Some(Unmatchable::EmptySegment)
    } else if path.contains("%00") {
        Some(Unmatchable::Nul)
    } else if path.contains("%5B") || path.contains("%5D") {
        Some(Unmatchable::Bracket)
    } else {
        None
    }
}

fn segment(path: &str, index: usize) -> Option<&str> {
    segments(path).nth(index)
}

impl Query {
    /// Each parameter's values by its name as sent.
    #[cfg(feature = "conformance")]
    pub(crate) fn parameters(&self) -> BTreeMap<&str, &[Value]> {
        let parameters = self.parameters.iter();
        parameters
            .map(|(name, parameter)| (name.as_str(), parameter.values.as_slice()))
            .collect()
    }

    /// A parameter's values by its name; ambiguous where several names sent fold to it.
    pub(crate) fn get(&self, name: &FoldedKey) -> Result<Option<&[Value]>, Unreadable> {
        match self.folded.get(name) {
            None => Ok(None),
            Some(None) => Err(Unreadable::Ambiguous),
            Some(Some(sent)) => Ok(Some(&self.parameters[sent].values)),
        }
    }

    /// Each parameter by its name as sent, with its values; ambiguous where another name sent
    /// folds to its.
    pub(crate) fn members(&self) -> impl Iterator<Item = (&str, Result<&[Value], Unreadable>)> {
        self.parameters.iter().map(|(name, parameter)| {
            let values = if parameter.ambiguous {
                Err(Unreadable::Ambiguous)
            } else {
                Ok(parameter.values.as_slice())
            };
            (name.as_str(), values)
        })
    }
}

// As the URL standard parses `application/x-www-form-urlencoded`, which a query is read as.
fn read_query(query: &[u8]) -> Query {
    let mut sent: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for (name, value) in form_urlencoded::parse(query) {
        let value = Value::String(value.into_owned());
        sent.entry(name.into_owned()).or_default().push(value);
    }
    let names: Vec<FoldedKey> = sent.keys().map(|name| FoldedKey::new(name)).collect();
    let mut folded = HashMap::new();
    for (name, key) in sent.keys().zip(&names) {
        folded
            .entry(key.clone())
            .and_modify(|sent| *sent = None)
            .or_insert_with(|| Some(name.clone()));
    }
    let parameters = sent
        .into_iter()
        .zip(&names)
        .map(|((name, values), key)| {
            let ambiguous = folded[key].is_none();
            (name, Parameter { values, ambiguous })
        })
        .collect();
    Query { parameters, folded }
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
