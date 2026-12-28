use rail_model::unlisted_name::{MAX_CHARS, UnlistedName};

const LISTED: &[&str] = &["amount", "currency", "note"];

fn find(names: &[&str]) -> Option<UnlistedName> {
    UnlistedName::find(names, LISTED)
}

fn kept(name: &str) -> Option<UnlistedName> {
    Some(UnlistedName::Kept(name.to_owned()))
}

#[test]
fn test_finds_none_when_every_name_is_listed() {
    for names in [
        &[][..],
        &["note"],
        &["note", "amount"],
        &["note", "note"],
        LISTED,
    ] {
        assert_eq!(find(names), None, "{names:?}");
    }
}

#[test]
fn test_the_list_may_be_in_any_order() {
    let listed = ["note", "currency", "amount"];
    assert_eq!(UnlistedName::find(LISTED, &listed), None);
}

#[test]
fn test_with_nothing_listed_the_first_name_is_unlisted() {
    let listed: [&str; 0] = [];
    assert_eq!(UnlistedName::find(["b", "a"], &listed), kept("a"));
}

#[test]
fn test_finds_the_first_in_code_point_order() {
    let cases: &[(&[&str], &str)] = &[
        (&["amount", "role", "is_admin"], "is_admin"),
        (&["role", "amount", "is_admin", "role"], "is_admin"),
        // `-`, a digit, an upper-case letter, `_`, then a lower-case one.
        (&["a", "_", "A", "0", "-"], "-"),
        (&["a", "_", "A", "0"], "0"),
        (&["a", "_", "A"], "A"),
        (&["a", "_"], "_"),
        (&["ab", "a"], "a"),
    ];
    for (names, expected) in cases {
        assert_eq!(find(names), kept(expected), "{names:?}");
    }
}

#[test]
fn test_compares_names_exactly() {
    for name in ["Amount", "amoun", "amounts", "NOTE"] {
        assert_eq!(find(&["amount", name]), kept(name));
    }
}

#[test]
fn test_a_name_that_is_no_plain_name_is_replaced() {
    for name in [
        "",
        "ann@example.com",
        "two words",
        "a.b",
        "a\nb",
        "café",
        // A letter to Unicode, not to the rule.
        "ａ",
        "😀",
    ] {
        assert_eq!(find(&[name]), Some(UnlistedName::Replaced), "{name:?}");
    }
}

#[test]
fn test_only_letters_digits_and_two_marks_are_plain() {
    let plain = "-0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ_abcdefghijklmnopqrstuvwxyz";
    for each in '\0'..='\x7f' {
        let name = format!("a{each}b");
        let expected = if plain.contains(each) {
            kept(&name)
        } else {
            Some(UnlistedName::Replaced)
        };
        assert_eq!(find(&[&name]), expected, "{name:?}");
    }
}

#[test]
fn test_keeps_a_name_of_up_to_64_characters() {
    let longest = "a".repeat(MAX_CHARS);
    assert_eq!(MAX_CHARS, 64);
    assert_eq!(find(&[&longest]), kept(&longest));
    assert_eq!(
        find(&[&format!("{longest}a")]),
        Some(UnlistedName::Replaced)
    );
}

#[test]
fn test_a_name_shaped_like_a_secret_is_replaced() {
    // Put together here, so no scanner takes them for real ones.
    let github = format!("ghp_{}", "a1".repeat(18));
    let aws = format!("AKIA{}", "A1".repeat(8));
    for name in [&github, &aws] {
        assert_eq!(find(&[name]), Some(UnlistedName::Replaced), "{name}");
    }
    // Not the whole of the shape.
    assert_eq!(find(&["sk-short"]), kept("sk-short"));
}

// Passing over it would report a later name as the first.
#[test]
fn test_a_replaced_name_is_not_passed_over() {
    assert_eq!(
        find(&["is_admin", "ann@example.com"]),
        Some(UnlistedName::Replaced)
    );
    assert_eq!(find(&["is_admin", "zoé"]), kept("is_admin"));
}

// A list's own names are the plan's, whatever they look like.
#[test]
fn test_a_listed_name_is_never_unlisted() {
    assert_eq!(UnlistedName::find(["two words"], &["two words"]), None);
}
