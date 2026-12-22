//! Letter case, folded one way wherever a key is matched without it.

/// Whether two keys are one, letter case ignored.
pub(crate) fn same_but_case(left: &str, right: &str) -> bool {
    left == right || fold_case(left).eq(fold_case(right))
}

/// Upper then lower case, so a letter lower-cased already but folding to another (`ſ`, `ı`)
/// folds too; `İ` to `i`, as a server folding case with single-letter mappings reads it.
pub(crate) fn fold_case(text: &str) -> impl Iterator<Item = char> + '_ {
    text.chars()
        .map(|letter| if letter == '\u{130}' { 'i' } else { letter })
        .flat_map(char::to_uppercase)
        .flat_map(char::to_lowercase)
}
