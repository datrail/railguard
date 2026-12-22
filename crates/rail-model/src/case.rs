//! Letter case, folded one way wherever a key is matched without it.

/// Whether two keys are one without letter case, as a lookup compares them.
#[cfg(feature = "conformance")]
pub(crate) fn same_but_case(left: &str, right: &str) -> bool {
    matches_folded(left, &fold_key(right))
}

/// A key folded, as a rule holds a key the client sends.
pub(crate) fn fold_key(key: &str) -> String {
    fold_case(key).collect()
}

/// Whether a key as sent is `folded`, a key folded, without letter case; allocating nothing.
pub(crate) fn matches_folded(sent: &str, folded: &str) -> bool {
    // Both sides, as a letter outside ASCII may fold to one inside it (`ſ`, `K`, `ı`, `İ`).
    if sent.is_ascii() && folded.is_ascii() {
        return sent.eq_ignore_ascii_case(folded);
    }
    fold_case(sent).eq(folded.chars())
}

/// Upper then lower case, so a letter lower-cased already but folding to another (`ſ`, `ı`)
/// folds too; `İ` to `i` alone, one letter to one.
fn fold_case(text: &str) -> impl Iterator<Item = char> + '_ {
    text.chars()
        .map(|letter| if letter == '\u{130}' { 'i' } else { letter })
        .flat_map(char::to_uppercase)
        .flat_map(char::to_lowercase)
}
