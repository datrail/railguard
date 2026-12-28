//! A text as a hash that only the holder of a key can compute, so equal texts can be told equal
//! without being learnt, even by guessing: HMAC-SHA-256 under the proxy's own key, cut short.
//!
//! The key is never displayed, and no refusal quotes what was given for one.

use std::fmt;

use sha2::{Digest, Sha256};

const KEY_BYTES: usize = 32;
// SHA-256's block, which HMAC pads a key to.
const BLOCK_BYTES: usize = 64;

// What starts a hash's input. The NUL after it keeps the key id's input, which has none, from ever
// being a text's.
const HASH_LABEL: &[u8] = b"rail-keyed-hash-v1\0";
const KEY_ID_LABEL: &[u8] = b"rail-capture-key-id-v1";

// 16 and 8 hex digits.
const HASH_BYTES: usize = 8;
const KEY_ID_BYTES: usize = 4;

/// The key texts are hashed under. Its `Debug` hides it.
pub struct HashKey([u8; KEY_BYTES]);

impl HashKey {
    /// A key of these bytes, which must be random: its [`id`](Self::id) lets anyone check a guess.
    pub fn new(bytes: [u8; KEY_BYTES]) -> Self {
        Self(bytes)
    }

    /// Which key it is, as 8 lower-case hex digits: safe to log and to send. Two keys can share one
    /// by chance, so it only tells apart the few keys one agent's proxies use.
    pub fn id(&self) -> String {
        to_hex(&self.authenticate(KEY_ID_LABEL, "")[..KEY_ID_BYTES])
    }

    /// `text`'s hash, as 16 lower-case hex digits: the same for equal texts under one key.
    pub fn hash(&self, text: &str) -> String {
        to_hex(&self.authenticate(HASH_LABEL, text)[..HASH_BYTES])
    }

    // HMAC-SHA-256 (RFC 2104) of `label` then `text`. The key is shorter than a block, so it's never
    // hashed first.
    fn authenticate(&self, label: &[u8], text: &str) -> [u8; 32] {
        let inner = Sha256::new()
            .chain_update(self.pad(0x36))
            .chain_update(label)
            .chain_update(text)
            .finalize();
        Sha256::new()
            .chain_update(self.pad(0x5c))
            .chain_update(inner)
            .finalize()
            .into()
    }

    // The key, filled with zeros to a block, each byte XORed with `with`.
    fn pad(&self, with: u8) -> [u8; BLOCK_BYTES] {
        let mut block = [with; BLOCK_BYTES];
        for (padded, byte) in block.iter_mut().zip(self.0) {
            *padded ^= byte;
        }
        block
    }
}

impl fmt::Debug for HashKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("HashKey(***)")
    }
}

/// Which key `RAIL_KEYED_HASH_KEY` asks for.
#[derive(Debug)]
pub enum KeyChoice {
    /// One the caller draws at start, from the operating system's random source.
    Random,
    Given(HashKey),
}

impl KeyChoice {
    /// Reads the variable's text, trimmed already: [`Random`](Self::Random) when it's unset or
    /// `random`, else a key of 32 bytes written as 64 hex digits, in either case.
    pub fn parse(text: Option<&str>) -> Result<Self, MalformedKey> {
        match text {
            None | Some("random") => Ok(Self::Random),
            Some(text) => read_hex(text)
                .map(|bytes| Self::Given(HashKey::new(bytes)))
                .ok_or(MalformedKey),
        }
    }
}

/// A text that's no key. It may be a real one mistyped, so nothing of it is kept or said, its length
/// included.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MalformedKey;

impl fmt::Display for MalformedKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("must be random, or 32 random bytes written as 64 hex digits")
    }
}

impl std::error::Error for MalformedKey {}

fn read_hex(text: &str) -> Option<[u8; KEY_BYTES]> {
    let digits = text.as_bytes();
    if digits.len() != 2 * KEY_BYTES {
        return None;
    }
    let read_digit = |digit: u8| char::from(digit).to_digit(16);
    let mut bytes = [0; KEY_BYTES];
    for (byte, &[high, low]) in bytes.iter_mut().zip(digits.as_chunks::<2>().0) {
        *byte = u8::try_from(read_digit(high)? * 16 + read_digit(low)?).ok()?;
    }
    Some(bytes)
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
