//! The version of a document's shape, as Rail Center writes it.

use serde::{Deserialize, Deserializer};
use serde_json::Value;

use crate::object::{ReadFields, read_object};

/// `MAJOR.MINOR`, digits only.
#[derive(Debug, PartialEq, Deserialize)]
#[serde(try_from = "String")]
pub struct SchemaVersion {
    pub major: u32,
    pub minor: u32,
}

impl TryFrom<String> for SchemaVersion {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        // Digits only, since `u32::from_str` also takes a leading `+`.
        let read = |part: &str| -> Option<u32> {
            if !part.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            part.parse().ok()
        };
        let version = text.split_once('.').and_then(|(major, minor)| {
            Some(Self {
                major: read(major)?,
                minor: read(minor)?,
            })
        });
        version.ok_or_else(|| format!("schema_version {text:?}"))
    }
}

/// The `schema_version` the document `json` declares, where it's `MAJOR.MINOR` of another major than
/// `major`: a document a reader refuses for its version, before what it holds. `None` for one not
/// `MAJOR.MINOR`, or not an object, which the document's shape refuses.
pub(crate) fn read_other_major(json: &str, major: u32) -> Option<String> {
    #[derive(Deserialize)]
    #[serde(remote = "Self")]
    struct Declared {
        schema_version: Option<Value>,
    }

    impl<'de> Deserialize<'de> for Declared {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            read_object(deserializer)
        }
    }

    impl<'de> ReadFields<'de> for Declared {
        fn read_fields<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            Declared::deserialize(deserializer)
        }
    }

    let Some(Value::String(declared)) = serde_json::from_str::<Declared>(json).ok()?.schema_version
    else {
        return None;
    };
    let version = SchemaVersion::try_from(declared.clone()).ok()?;
    (version.major != major).then_some(declared)
}
