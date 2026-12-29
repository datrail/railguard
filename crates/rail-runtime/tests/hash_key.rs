use rail_model::keyed_hash::HashKey;
use rail_runtime::{Level, Source, read_hash_key};
use rail_test_support::describe;

use crate::common;

const SETTING: &str = "RAIL_KEYED_HASH_KEY";
// For these tests alone, public as it is.
const KEY: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";

const KEYLESS: Level = Level::Warn("without a key, whoever reads a hash can guess its value");
const ZEROS: Level = Level::Warn("zeros are no key: whoever reads a hash can guess its value");
const RANDOM: Level = Level::Warn("hashes match neither across a restart nor another proxy's");

fn read(pairs: &[(&str, &str)]) -> Result<HashKey, Vec<String>> {
    common::read(pairs, |settings| read_hash_key(settings, true))
}

fn describe_one(pairs: &[(&str, &str)]) -> (String, Level) {
    let entries = describe(pairs, |settings| read_hash_key(settings, true));
    let [(name, value, level)] = entries.try_into().unwrap();
    assert_eq!(name, SETTING);
    (value, level)
}

#[test]
fn a_key_given_is_used_and_described_by_its_id_alone() {
    for text in [KEY.to_owned(), KEY.to_uppercase(), format!(" {KEY}\n")] {
        let pairs = [(SETTING, text.as_str())];

        assert_eq!(read(&pairs).unwrap().hash("initech"), "8b100065bfed8a1d");
        assert_eq!(
            describe_one(&pairs),
            ("set, key id f8f0dd96".to_owned(), Level::Info)
        );
    }
}

#[test]
fn unset_or_blank_is_keyless_and_warned_of() {
    for pairs in [&[][..], &[(SETTING, " \n")]] {
        assert_eq!(read(pairs).unwrap().hash("initech"), "9bde236fb2ffe768");
        assert_eq!(
            describe_one(pairs),
            ("unset, key id 3d35829e".to_owned(), KEYLESS)
        );
    }
}

#[test]
fn zeros_are_keyless_and_warned_of() {
    let zeros = "0".repeat(64);
    let pairs = [(SETTING, zeros.as_str())];

    assert_eq!(read(&pairs).unwrap().hash("initech"), "9bde236fb2ffe768");
    assert_eq!(
        describe_one(&pairs),
        ("set, key id 3d35829e".to_owned(), ZEROS)
    );
}

#[test]
fn unset_is_described_as_a_default() {
    let (_, startup) =
        rail_test_support::read(&[], |settings| read_hash_key(settings, true)).unwrap();

    assert_eq!(startup.entries[0].source, Source::Default);
}

#[test]
fn random_draws_a_key_at_each_read_and_is_warned_of() {
    for text in ["random", "Random\n"] {
        let pairs = [(SETTING, text)];
        let hashes = [(); 2].map(|()| read(&pairs).unwrap().hash("initech"));

        assert_ne!(hashes[0], hashes[1]);
        assert!(!hashes.contains(&HashKey::keyless().hash("initech")));
        let (key, startup) =
            rail_test_support::read(&pairs, |settings| read_hash_key(settings, true)).unwrap();
        let entry = &startup.entries[0];
        assert_eq!(entry.value, format!("random, key id {}", key.id()));
        assert_eq!(entry.level, RANDOM);
    }
}

#[test]
fn any_other_text_is_refused_without_being_quoted() {
    let long = format!("{KEY}00");
    for text in ["none", "a passphrase", &KEY[2..], &long, "randomly"] {
        assert_eq!(
            read(&[(SETTING, text)]).unwrap_err(),
            ["RAIL_KEYED_HASH_KEY must be random, or 32 random bytes written as 64 hex digits"],
            "{text:?}"
        );
    }
}

#[test]
fn unused_it_is_judged_and_logged_only_as_set() {
    let describe_unused =
        |pairs: &[(&str, &str)]| describe(pairs, |settings| read_hash_key(settings, false));

    assert_eq!(describe_unused(&[]), []);
    for text in [KEY, "random"] {
        assert_eq!(
            describe_unused(&[(SETTING, text)]),
            [(SETTING, "set".to_owned(), Level::Info)]
        );
    }
    let refused = common::read(&[(SETTING, "x")], |settings| read_hash_key(settings, false));
    assert_eq!(refused.unwrap_err().len(), 1);
}
