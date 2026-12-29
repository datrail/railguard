//! The name in a JSON object that a list of allowed ones doesn't hold: a field a call sends and its
//! API's spec doesn't list. The name may leave the proxy, so only one that looks like a name is kept.

use std::collections::HashSet;

use crate::redaction::is_secret_token;

/// The longest name kept, in characters.
pub const MAX_CHARS: usize = 64;

/// An object's first name, in code-point order, that isn't listed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnlistedName {
    Kept(String),
    /// Not kept, being no plain name, or a credential's shape: the sender chose it, and it could be
    /// data. To be written as lost, `replaced`.
    Replaced,
}

impl UnlistedName {
    /// The first of `names` not in `listed`, compared exactly; `None` when all are listed.
    ///
    /// `names` are the object's own, decoded, in any order, repeats included. The first is chosen
    /// before it's judged, so one that isn't kept is never passed over for a later one. A name is
    /// looked up once, whatever `listed` holds, so a caller can charge for it by the count of names.
    pub fn find<N: AsRef<str>, L: AsRef<str>>(
        names: impl IntoIterator<Item = N>,
        listed: &[L],
    ) -> Option<Self> {
        let listed: HashSet<&str> = listed.iter().map(AsRef::as_ref).collect();
        // `str`'s order is by UTF-8 bytes, which is by code point.
        let first = names
            .into_iter()
            .filter(|name| !listed.contains(name.as_ref()))
            .min_by(|a, b| a.as_ref().cmp(b.as_ref()))?;
        let name = first.as_ref();
        Some(if is_plain(name) && !is_secret_token(name) {
            Self::Kept(name.to_owned())
        } else {
            Self::Replaced
        })
    }
}

// `[A-Za-z0-9_-]{1,64}`. Only ASCII passes, so the length in bytes is in characters.
fn is_plain(name: &str) -> bool {
    (1..=MAX_CHARS).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}
