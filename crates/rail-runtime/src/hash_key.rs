use rail_model::keyed_hash::HashKey;
use ring::rand::{SystemRandom, generate};

use crate::config::{Refused, Secret, Settings};

const KEYED_HASH_KEY: &str = "RAIL_KEYED_HASH_KEY";

/// The key the proxy hashes call record values under: the one given, one drawn now for `random`,
/// or, unset, [`HashKey::keyless`]. Described by its id, as a warning unless a key other than zeros
/// was given, if `used`, which is whether Rail Center is.
// Unset isn't drawn: hashes that match nowhere else would miss more than guessable ones give away.
pub fn read_hash_key(settings: &mut Settings, used: bool) -> Result<HashKey, Refused> {
    let given = settings.get(KEYED_HASH_KEY).secret()?;
    let (key, origin, weakens) = match given.as_ref().map(Secret::expose) {
        None => (
            HashKey::keyless(),
            "unset",
            Some("without a key, whoever reads a hash can guess its value"),
        ),
        Some(text) if text.eq_ignore_ascii_case("random") => {
            let Ok(drawn) = generate(&SystemRandom::new()) else {
                let reason = "is random, and the system gave no random bytes";
                return Err(settings.get(KEYED_HASH_KEY).refuse(reason));
            };
            (
                HashKey::new(drawn.expose()),
                "random",
                Some("hashes match neither across a restart nor another proxy's"),
            )
        }
        Some(text) => match HashKey::parse(text) {
            // Zeros are the key that unset gives.
            Ok(key) if text.bytes().all(|digit| digit == b'0') => (
                key,
                "set",
                Some("zeros are no key: whoever reads a hash can guess its value"),
            ),
            Ok(key) => (key, "set", None),
            Err(_) => {
                let reason = "must be random, or 32 random bytes written as 64 hex digits";
                return Err(settings.get(KEYED_HASH_KEY).refuse(reason));
            }
        },
    };
    if used {
        let value = format!("{origin}, key id {}", key.id());
        match weakens {
            Some(weakens) => settings.warn(KEYED_HASH_KEY, value, weakens),
            None => settings.describe(KEYED_HASH_KEY, value),
        }
    }
    Ok(key)
}
