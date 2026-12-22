//! Letter case, folded one way wherever a key is matched without it.
//!
//! - Keys the client sends match without letter case, so a backend ignoring case can't be sent a
//!   key the rules miss. The fold merges at least what such backends merge, erring toward a match
//!   or ambiguous.
//! - Per character: `İ` read as `i`, `ẞ` as `ß`, then upper-cased, then lower-cased.
//!   - Upper-casing first merges the letters an upper-casing backend merges (`ſ`, `ı`, `K`).
//!   - `ẞ` as `ß` keeps the fold stable: it's the one letter whose fold changes when folded again.
//!   - `İ` as `i` matches a backend folding one letter to one.
//! - Not Unicode case folding, which keeps `ı` and `İ` apart from `i`, as .NET and Java backends
//!   don't.
//! - Per character, not whole-string lower-casing (no final-sigma rule), so other implementations
//!   reproduce it exactly; `vectors/case.json` pins it.

use std::borrow::Cow;

/// A key folded: the one form a key is matched in without letter case.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FoldedKey(Cow<'static, str>);

impl FoldedKey {
    /// `key` folded.
    pub fn new(key: &str) -> Self {
        Self(Cow::Owned(fold_case(key).collect()))
    }

    /// A key known folded: ASCII with no upper-case letter, checked when the constant is built.
    pub(crate) const fn from_folded(key: &'static str) -> Self {
        let bytes = key.as_bytes();
        let mut at = 0;
        while at < bytes.len() {
            assert!(bytes[at].is_ascii() && !bytes[at].is_ascii_uppercase());
            at += 1;
        }
        Self(Cow::Borrowed(key))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether `sent`, a key as sent, is this one without letter case; allocating nothing.
    pub(crate) fn matches(&self, sent: &str) -> bool {
        let folded = self.as_str();
        // A key sent in ASCII folds byte by byte, and only an ASCII folded key can match it; one
        // sent outside ASCII may fold into it (`ſ`, `K`).
        if sent.is_ascii() && folded.is_ascii() {
            return sent.eq_ignore_ascii_case(folded);
        }
        fold_case(sent).eq(folded.chars())
    }
}

/// Per character: `İ` read as `i` and `ẞ` as `ß`, then upper-cased, then lower-cased.
fn fold_case(text: &str) -> impl Iterator<Item = char> + '_ {
    text.chars()
        .map(|letter| match letter {
            '\u{130}' => 'i',
            '\u{1e9e}' => 'ß',
            letter => letter,
        })
        .flat_map(char::to_uppercase)
        .flat_map(char::to_lowercase)
}
