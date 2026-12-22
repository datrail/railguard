use rail_model::condition::{Condition, Op, Path, Predicate, Source, Step, Test};
use rail_model::policy::{
    Action, BindingMode, EndpointKey, EnforcementMode, Fallback, TicketClaim, UnacceptedBundle,
    accept_bundle,
};
use rail_model::schema_version::SchemaVersion;
use serde_json::Value;

const EXAMPLE: &str = r##"{
  "schema_version": "2.1",
  "content_hash": "a3f1c09e7b2d4485",
  "generated_at": "2026-07-28T20:41:07.512247Z",
  "enforcement": { "mode": "observe" },
  "policies": [
    {
      "id": "5c8f1e42-0000-4000-8000-0000000000a1",
      "name": "P1",
      "priority": 1,
      "condition": { "path": "ticket.posture.overall.score", "op": "lt", "value": 40 },
      "action": "block",
      "enabled": true
    }
  ],
  "bindings": [
    {
      "endpoint_key": "finretail#/mcp#tools/call#refund_order",
      "mode": "gated",
      "policy_ids": ["5c8f1e42-0000-4000-8000-0000000000a1"]
    }
  ],
  "binding_fallback": "block",
  "ticket_fallback": "pass",
  "ticket_issuer": "https://rail-center.example.com/tenants/00000000-0000-4000-8000-0000000000aa",
  "ticket_audience": "00000000-0000-4000-8000-0000000000aa"
}"##;

#[test]
fn test_reads_every_field_rail_center_publishes() {
    let bundle = accept_bundle(EXAMPLE).unwrap();

    let version = SchemaVersion { major: 2, minor: 1 };
    assert_eq!(bundle.schema_version, version);
    assert_eq!(bundle.content_hash, "a3f1c09e7b2d4485");
    assert_eq!(bundle.enforcement.mode, EnforcementMode::Observe);
    assert_eq!(bundle.binding_fallback, Fallback::Block);
    assert_eq!(bundle.ticket_fallback, Fallback::Pass);
    assert_eq!(
        bundle.ticket_issuer.as_str(),
        Some("https://rail-center.example.com/tenants/00000000-0000-4000-8000-0000000000aa")
    );
    assert_eq!(
        bundle.ticket_audience.as_str(),
        Some("00000000-0000-4000-8000-0000000000aa")
    );

    let policy = &bundle.policies[0];
    assert_eq!(policy.name, "P1");
    assert_eq!(policy.action, Action::Block);
    let Condition::Valid(Predicate {
        path,
        test: Test::Compare(Op::Lt { value }),
    }) = &policy.condition
    else {
        panic!("{:?}", policy.condition);
    };
    let steps = ["posture", "overall", "score"]
        .map(|key| Step::Claim(key.to_string()))
        .to_vec();
    assert_eq!(
        *path,
        Path {
            source: Source::Ticket,
            steps
        }
    );
    assert_eq!(*value, 40.0);

    let binding = &bundle.bindings[0];
    assert_eq!(binding.mode, BindingMode::Gated);
    let key = EndpointKey {
        slug: "finretail".to_string(),
        resolved: "/mcp#tools/call#refund_order".parse().unwrap(),
    };
    assert_eq!(binding.endpoint_key, key);
    assert_eq!(binding.policy_ids, [policy.id]);
}

#[test]
fn test_reads_an_absent_or_null_ticket_audience_as_unset_and_a_non_string_apart() {
    let named = r#""ticket_audience": "00000000-0000-4000-8000-0000000000aa""#;
    for (audience, read) in [
        ("", TicketClaim::Unset),
        (r#", "ticket_audience": null"#, TicketClaim::Unset),
        (r#", "ticket_audience": 7"#, TicketClaim::NotAString),
        (r#", "ticket_audience": ["a"]"#, TicketClaim::NotAString),
    ] {
        let bundle = EXAMPLE.replace(&format!(",\n  {named}"), audience);
        assert!(!bundle.contains(named));

        let bundle = accept_bundle(&bundle).unwrap();

        assert_eq!(bundle.ticket_audience, read, "{audience}");
        assert_eq!(bundle.ticket_audience.as_str(), None, "{audience}");
    }
}

#[test]
fn test_reads_an_operand_as_the_nearest_double() {
    let bundle = EXAMPLE.replace(r#""value": 40"#, r#""value": 6.934698245112694e276"#);
    let bundle = accept_bundle(&bundle).unwrap();
    let Condition::Valid(Predicate {
        test: Test::Compare(Op::Lt { value }),
        ..
    }) = &bundle.policies[0].condition
    else {
        panic!("{:?}", bundle.policies[0].condition);
    };
    assert_eq!(value.to_bits(), 0x79690975fbde15b0);
}

#[test]
fn test_reads_a_version_of_two_numbers() {
    let read = |version: &str| {
        let bundle = EXAMPLE.replace(r#""2.1""#, &format!(r#""{version}""#));
        accept_bundle(&bundle).map(|bundle| bundle.schema_version)
    };

    assert_eq!(
        read("2.10").unwrap(),
        SchemaVersion {
            major: 2,
            minor: 10
        }
    );
}

#[test]
fn test_keeps_disabled_policies() {
    let bundle = EXAMPLE.replace(r#""enabled": true"#, r#""enabled": false"#);
    let bundle = accept_bundle(&bundle).unwrap();
    assert!(!bundle.policies[0].enabled);
}

#[test]
fn test_keeps_a_bundle_whose_condition_has_an_operand_past_a_double() {
    let big = format!("1{}", "0".repeat(400));
    let bundle = EXAMPLE.replace(r#""value": 40"#, &format!(r#""value": {big}"#));
    let bundle = accept_bundle(&bundle).unwrap();
    let Condition::Invalid(text) = &bundle.policies[0].condition else {
        panic!("{:?}", bundle.policies[0].condition);
    };
    // As sent, whitespace included.
    assert!(text.contains(&format!(r#""value": {big}"#)), "{text}");
}

#[test]
fn test_keeps_a_bundle_whose_condition_is_nested_past_any_limit() {
    let deep = format!("{}1{}", "[".repeat(100_000), "]".repeat(100_000));
    let bundle = EXAMPLE.replace(r#""value": 40"#, &format!(r#""value": {deep}"#));
    let bundle = accept_bundle(&bundle).unwrap();
    assert!(matches!(
        bundle.policies[0].condition,
        Condition::Invalid(_)
    ));
}

#[test]
fn test_sanitizes_what_a_refusal_quotes() {
    let bundle = EXAMPLE
        .replace(r#""gated""#, r#""open""#)
        .replace("#refund_order", r"#a\nforged\u001b[31m\u202eé");
    let refusal = accept_bundle(&bundle).unwrap_err().to_string();
    assert_eq!(
        refusal,
        r"unusable policy bundle: open binding finretail#/mcp#tools/call#a\u{a}forged\u{1b}[31m\u{202e}é names policies"
    );
}

// Refused for its version before what it holds, as the proxy refuses it.
#[test]
fn test_refuses_another_major_before_the_bundles_shape() {
    let bundle = EXAMPLE
        .replace(r#""2.1""#, r#""3.0""#)
        .replace(r#""block""#, r#""a new shape""#);
    let refused = accept_bundle(&bundle).unwrap_err();
    assert!(
        matches!(&refused, UnacceptedBundle::OtherMajor(declared) if declared == "3.0"),
        "{refused:?}"
    );
    assert_eq!(
        refused.to_string(),
        "schema_version 3.0 is a bundle shape this gateway doesn't read; it reads 2.x"
    );
}

// A list fills a struct's fields by position: `["3.0"]` isn't read as another major, and the
// example written as a list, its fields in `Bundle`'s order, is no bundle.
#[test]
fn test_refuses_a_list_as_unusable() {
    let example: Value = serde_json::from_str(EXAMPLE).unwrap();
    let fields = [
        "schema_version",
        "content_hash",
        "enforcement",
        "policies",
        "bindings",
        "binding_fallback",
        "ticket_fallback",
        "ticket_issuer",
        "ticket_audience",
    ];
    let in_place = Value::from(fields.map(|field| example[field].clone()).to_vec());
    for bundle in [r#"["3.0"]"#.to_owned(), in_place.to_string()] {
        assert!(
            matches!(accept_bundle(&bundle), Err(UnacceptedBundle::Unusable(_))),
            "{bundle}"
        );
    }
}
