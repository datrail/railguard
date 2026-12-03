//! Reading a struct only from a JSON object, where serde's derive also reads it from a list, by
//! position.

use std::fmt;
use std::marker::PhantomData;

use serde::de::value::MapAccessDeserializer;
use serde::de::{Deserializer, MapAccess, Visitor};

// Only the documents and a plan's entries: the top level is the document, and `check_plan` reads
// each entry again as written.

/// A struct's derived reading, `#[serde(remote = "Self")]`'s, which `read_object` gives only an
/// object.
pub(crate) trait ReadFields<'de>: Sized {
    fn read_fields<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error>;
}

/// `T`, read from an object only.
pub(crate) fn read_object<'de, D: Deserializer<'de>, T: ReadFields<'de>>(
    deserializer: D,
) -> Result<T, D::Error> {
    deserializer.deserialize_map(_ObjectVisitor(PhantomData))
}

struct _ObjectVisitor<T>(PhantomData<T>);

impl<'de, T: ReadFields<'de>> Visitor<'de> for _ObjectVisitor<T> {
    type Value = T;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("a JSON object")
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<T, A::Error> {
        T::read_fields(MapAccessDeserializer::new(map))
    }
}
