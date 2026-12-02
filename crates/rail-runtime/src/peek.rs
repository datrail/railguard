//! Reading a Rail Center JSON body safely: what a holder peeks before reading it whole, so one of
//! a shape it doesn't read is still told by its hash and version, and a parse error told by where,
//! never what.

use rail_model::schema_version::SchemaVersion;
use serde::de::DeserializeOwned;
use serde_json::Value;
use serde_json::error::Category;

/// `body` as text, and its peek `T`, or why it isn't of `T`'s shape (not an object, a field it
/// reads repeated); why neither, if `body` isn't UTF-8 or JSON.
pub(crate) fn peek<T: DeserializeOwned>(body: &[u8]) -> Result<(&str, Result<T, String>), String> {
    let Ok(json) = std::str::from_utf8(body) else {
        return Err("the response isn't UTF-8".to_owned());
    };
    let is_object = json
        .trim_start_matches([' ', '\t', '\n', '\r'])
        .starts_with('{');
    match serde_json::from_str::<T>(json) {
        Err(error) if error.classify() != Category::Data => {
            Err(format!("the response isn't JSON ({})", locate(&error)))
        }
        // A JSON array fills a struct's fields in order: only an object is a document's shape.
        _ if !is_object => Ok((json, Err("not an object".to_owned()))),
        Ok(peek) => Ok((json, Ok(peek))),
        Err(error) => Ok((json, Err(locate(&error)))),
    }
}

/// Where, not what: serde's message can quote a value, and a value may be a secret.
pub(crate) fn locate(error: &serde_json::Error) -> String {
    format!(
        "{:?} error at line {}, column {}",
        error.classify(),
        error.line(),
        error.column()
    )
}

/// A peeked field, where it's a string.
pub(crate) fn text(field: Option<&Value>) -> Option<&str> {
    field.and_then(Value::as_str)
}

/// Why a peeked `schema_version` of another major than `major` isn't read, naming the `document`
/// and its `reader`; checked before the shape, so another major is refused for its version, not for
/// what it holds. None for one not `MAJOR.MINOR`: the shape then tells what's wrong.
pub(crate) fn check_major(
    field: Option<&Value>,
    major: u32,
    document: &str,
    reader: &str,
) -> Option<String> {
    let declared = text(field)?;
    let version = SchemaVersion::try_from(declared.to_owned()).ok()?;
    (version.major != major).then(|| {
        format!(
            "schema_version {declared} is a {document} shape this {reader} doesn't read; it reads \
             {major}.x"
        )
    })
}
