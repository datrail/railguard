use std::error::Error;

use rail_model::keyed_hash::{HashKey, KeyChoice, MalformedKey};

// Keys for these tests alone, public as they are.
const RISING: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";
const HIGH: &str = "e0e1e2e3e4e5e6e7e8e9eaebecedeeeff0f1f2f3f4f5f6f7f8f9fafbfcfdfeff";

fn read(text: &str) -> HashKey {
    match KeyChoice::parse(Some(text)) {
        Ok(KeyChoice::Given(key)) => key,
        other => panic!("no key given: {other:?}"),
    }
}

// The expected values are Python's `hmac` and OpenSSL's, which agree on each. This gives them:
//
//   printf 'rail-keyed-hash-v1\0initech' | openssl dgst -sha256 -mac HMAC -macopt hexkey:<key>
#[test]
fn test_hashes_as_hmac_sha_256_does() {
    let long = "x".repeat(1000);
    let cases = [
        ("", "da1bfd010fcceb36", "84fde572192e44cd"),
        ("initech", "8b100065bfed8a1d", "dda8a97504954cea"),
        ("Initech", "2943f6259b06bd27", "bcbf56451f2c3348"),
        ("1234567", "321a3c43b19fa24d", "1cc1a8b740c3b224"),
        ("café 漢字 😀", "66eb343b4405ac5b", "c435a86ac113e84d"),
        ("a\0b", "8983b348e3435707", "51333c66bcc78199"),
        ("line\nline", "ea8b5747586ed7eb", "57fdd3636e161f99"),
        (&long, "00af908292a8e79c", "32a38a7aebb19398"),
    ];
    let (rising, high) = (read(RISING), read(HIGH));
    for (text, under_rising, under_high) in cases {
        assert_eq!(rising.hash(text), under_rising, "{text:?}");
        assert_eq!(high.hash(text), under_high, "{text:?}");
    }
}

// As above, of `rail-capture-key-id-v1`.
#[test]
fn test_names_a_key_by_its_id() {
    assert_eq!(read(RISING).id(), "f8f0dd96");
    assert_eq!(read(HIGH).id(), "7db0c0de");
}

#[test]
fn test_a_key_drawn_is_the_key_given_as_hex() {
    let drawn = HashKey::new(std::array::from_fn(|at| u8::try_from(at).unwrap()));
    assert_eq!(drawn.id(), read(RISING).id());
    assert_eq!(drawn.hash("initech"), read(RISING).hash("initech"));
}

#[test]
fn test_reads_hex_digits_in_either_case() {
    assert_eq!(read(&HIGH.to_uppercase()).id(), read(HIGH).id());
}

#[test]
fn test_unset_or_random_asks_for_a_random_key() {
    for text in [None, Some("random")] {
        assert!(
            matches!(KeyChoice::parse(text), Ok(KeyChoice::Random)),
            "{text:?}"
        );
    }
}

fn malformed_keys() -> Vec<String> {
    vec![
        String::new(),
        "Random".to_owned(),
        "a passphrase".to_owned(),
        // A digit, a byte and half the key short; a digit and a byte over.
        RISING[1..].to_owned(),
        RISING[2..].to_owned(),
        RISING[32..].to_owned(),
        format!("{RISING}0"),
        format!("{RISING}00"),
        // 64 characters or bytes, not all of them hex digits.
        format!("{}g", &RISING[1..]),
        format!("+{}", &RISING[1..]),
        format!("0x{}", &RISING[2..]),
        format!("{}é", &RISING[2..]),
        "é".repeat(64),
        // Trimming is the caller's.
        format!("{RISING}\n"),
        format!(" {RISING}"),
    ]
}

#[test]
fn test_refuses_any_other_text() {
    for text in malformed_keys() {
        assert_eq!(
            KeyChoice::parse(Some(&text)).unwrap_err(),
            MalformedKey,
            "{text:?}"
        );
    }
}

// What a log or an error could hold: the same output for any key, and for any text refused.
#[test]
fn test_neither_the_key_nor_a_refused_text_is_shown() {
    for key in [RISING, HIGH] {
        assert_eq!(format!("{:?}", read(key)), "HashKey(***)");
        assert_eq!(
            format!("{:?}", KeyChoice::parse(Some(key))),
            "Ok(Given(HashKey(***)))"
        );
    }
    for text in malformed_keys() {
        let refusal = KeyChoice::parse(Some(&text)).unwrap_err();
        assert_eq!(format!("{refusal:?}"), "MalformedKey");
        assert_eq!(
            refusal.to_string(),
            "must be random, or 32 random bytes written as 64 hex digits"
        );
        assert!(refusal.source().is_none());
    }
}

// Hashing gives the hash alone, and leaves nothing of the text in what the key shows.
#[test]
fn test_the_text_hashed_is_not_shown() {
    let key = read(RISING);
    let text = "ann@example.com";
    let hash = key.hash(text);
    assert_eq!(hash.len(), 16);
    assert!(hash.bytes().all(|byte| b"0123456789abcdef".contains(&byte)));
    assert_eq!(format!("{key:?}"), "HashKey(***)");
}
