use reqwest::StatusCode;
use serde_json::{Value, json};

use crate::bundles::{Answer, MINUTE, TWO, answer, bundle, failed, ok, start};
use crate::logs::{self, lines_with};

async fn log_of(answers: Vec<Answer>) -> String {
    logs::log_of(answers, |script| start(script, MINUTE)).await
}

fn enforcing(content_hash: &str, binding_fallback: &str, ticket_fallback: &str) -> Value {
    bundle(
        content_hash,
        json!({
            "enforcement": {"mode": "enforce"},
            "binding_fallback": binding_fallback,
            "ticket_fallback": ticket_fallback,
        }),
    )
}

#[tokio::test(start_paused = true)]
async fn the_holding_line_names_the_content_hash_the_schema_version_and_what_it_holds() {
    let disabled = json!({
        "id": TWO,
        "name": "Q",
        "priority": 2,
        "condition": {"path": "ticket.posture.overall.score", "op": "lt", "value": 40},
        "action": "block",
        "enabled": false,
    });
    let binding = |tool| {
        let endpoint_key = format!("edge#/mcp#tools/call#{tool}");
        json!({"endpoint_key": endpoint_key, "mode": "open", "policy_ids": []})
    };
    let bindings = [binding("refund_order"), binding("cancel_order")];
    let mut held = bundle(
        "hash-7f3a",
        json!({"schema_version": "2.4", "bindings": bindings}),
    );
    held["policies"].as_array_mut().unwrap().push(disabled);
    let logs = log_of(vec![ok(&held)]).await;

    let line = lines_with(&logs, "holding a policy bundle");
    assert_eq!(line.len(), 1, "{logs}");
    assert!(line[0].contains("INFO"), "{logs}");
    assert!(line[0].contains(r#"content_hash="hash-7f3a""#), "{logs}");
    assert!(line[0].contains(r#"schema_version="2.4""#), "{logs}");
    assert!(line[0].contains("enabled_policies=1 bindings=2"), "{logs}");
}

#[tokio::test(start_paused = true)]
async fn each_issuer_or_audience_not_a_string_is_warned_of_by_name_once_per_bundle() {
    let cases = [
        (
            json!({"ticket_issuer": 1, "ticket_audience": "t"}),
            &["ticket_issuer"][..],
        ),
        (
            json!({"ticket_issuer": "i", "ticket_audience": true}),
            &["ticket_audience"],
        ),
        (
            json!({"ticket_issuer": 1, "ticket_audience": true}),
            &["ticket_issuer", "ticket_audience"],
        ),
        // The audience left null.
        (json!({"ticket_issuer": 1}), &["ticket_issuer"]),
        (json!({}), &[]),
    ];
    for (with, warned) in cases {
        let held = bundle("v1", with.clone());
        // Fetched twice: the second is unchanged, and says nothing again.
        let logs = log_of(vec![ok(&held), ok(&held)]).await;

        let lines = lines_with(&logs, "isn't a string");
        let fields: Vec<String> = lines
            .iter()
            .map(|line| {
                line.split("field=")
                    .nth(1)
                    .unwrap()
                    .split(' ')
                    .next()
                    .unwrap()
                    .to_owned()
            })
            .collect();
        let expected: Vec<String> = warned.iter().map(|field| format!(r#""{field}""#)).collect();
        assert_eq!(fields, expected, "{with}: {logs}");
        assert!(
            lines
                .iter()
                .all(|line| line.contains("WARN") && line.contains("wrong_audience")),
            "{logs}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn the_posture_is_logged_whenever_what_traffic_meets_moves() {
    let none = bundle("v-none", json!({"enforcement": {"mode": "none"}}));
    let observing = |content_hash, binding_fallback| {
        bundle(content_hash, json!({"binding_fallback": binding_fallback}))
    };
    // Each posture line expected: the mode, and the fallbacks it names.
    for (label, bundles, postures) in [
        (
            "none, then enforce",
            vec![none.clone(), enforcing("v2", "block", "pass")],
            vec![("none", None), ("enforce", Some(("block", "pass")))],
        ),
        (
            "none, then observe",
            vec![none, observing("v2", "block")],
            vec![("none", None), ("observe", None)],
        ),
        (
            "enforce, unchanged",
            vec![
                enforcing("v1", "block", "pass"),
                enforcing("v2", "block", "pass"),
            ],
            vec![("enforce", Some(("block", "pass")))],
        ),
        (
            "the binding fallback moving under enforce",
            vec![
                enforcing("v1", "block", "pass"),
                enforcing("v2", "pass", "pass"),
            ],
            vec![
                ("enforce", Some(("block", "pass"))),
                ("enforce", Some(("pass", "pass"))),
            ],
        ),
        (
            "the ticket fallback moving under enforce",
            vec![
                enforcing("v1", "block", "pass"),
                enforcing("v2", "block", "block"),
            ],
            vec![
                ("enforce", Some(("block", "pass"))),
                ("enforce", Some(("block", "block"))),
            ],
        ),
        (
            "a fallback moving where it decides nothing",
            vec![observing("v1", "block"), observing("v2", "pass")],
            vec![("observe", None)],
        ),
        (
            "a fallback held silently, then enforce",
            vec![observing("v1", "pass"), enforcing("v2", "pass", "pass")],
            vec![("observe", None), ("enforce", Some(("pass", "pass")))],
        ),
    ] {
        let count = bundles.len();
        let logs = log_of(bundles.iter().map(ok).collect()).await;

        let held = lines_with(&logs, "holding a policy bundle");
        assert_eq!(held.len(), count, "{label}: {logs}");
        let lines = lines_with(&logs, "posture:");
        assert_eq!(lines.len(), postures.len(), "{label}: {logs}");
        for (line, (mode, fallbacks)) in lines.iter().zip(postures) {
            let says = match mode {
                "none" => "Rail Center says judge nothing",
                "observe" => "nothing is refused",
                _ => "one denied is refused",
            };
            let fields = match fallbacks {
                None => format!(r#"enforcement="{mode}""#),
                Some((binding, ticket)) => format!(
                    r#"enforcement="{mode}" binding_fallback="{binding}" ticket_fallback="{ticket}""#
                ),
            };
            assert!(
                line.contains(says) && line.ends_with(&fields),
                "{label}: {line}"
            );
        }
    }
}

#[tokio::test(start_paused = true)]
async fn each_failure_is_logged_for_whom_it_blames_and_what_is_held() {
    let held = || ok(&bundle("v-held", json!({})));
    let refused = || ok(&bundle("v-next", json!({"policies": "not a list"})));
    let unavailable = || answer(StatusCode::SERVICE_UNAVAILABLE, b"");
    let fetch_failed = "policy bundle fetch failed; ";
    let refusing = "refusing the fetched policy bundle; ";
    let (none_held, keeping) = ("none is held", "keeping the one held");
    for (answers, line, level, retry, says) in [
        (
            vec![unavailable()],
            [fetch_failed, none_held],
            "ERROR",
            5,
            vec![r#"reason="Rail Center answered 503 Service Unavailable""#],
        ),
        (
            vec![held(), failed()],
            [fetch_failed, keeping],
            "WARN",
            5,
            vec![
                r#"reason="the fetch ran past its 10s deadline""#,
                r#"content_hash="v-held""#,
            ],
        ),
        (
            vec![held(), answer(StatusCode::OK, b"<html>")],
            [fetch_failed, keeping],
            "WARN",
            60,
            vec![
                r#"reason="the response isn't JSON (Syntax error at line 1, column 1)""#,
                r#"content_hash="v-held""#,
            ],
        ),
        (
            vec![held(), answer(StatusCode::OK, b"{\"\xff\":1}")],
            [fetch_failed, keeping],
            "WARN",
            60,
            vec![r#"reason="the response isn't UTF-8""#],
        ),
        (
            vec![refused()],
            [refusing, none_held],
            "ERROR",
            5,
            vec!["unusable policy bundle"],
        ),
        (
            // JSON, but not an object: refused for what it is, not failed as not JSON, nor read
            // as unchanged, though an array fills the peek's fields in order, the hash first.
            vec![held(), ok(&json!(["v-held", null]))],
            [refusing, keeping],
            "ERROR",
            60,
            vec!["unusable policy bundle", r#"content_hash="v-held""#],
        ),
        (
            // One that fills no peek field is refused as well, not failed as not JSON.
            vec![ok(&json!([]))],
            [refusing, none_held],
            "ERROR",
            5,
            vec!["unusable policy bundle"],
        ),
        (
            vec![held(), refused()],
            [refusing, keeping],
            "ERROR",
            60,
            vec!["unusable policy bundle", r#"content_hash="v-held""#],
        ),
        (
            vec![
                held(),
                ok(&bundle(
                    "v2",
                    json!({"schema_version": "3.0", "policies": "a new shape"}),
                )),
            ],
            [refusing, keeping],
            "ERROR",
            60,
            vec!["schema_version 3.0 is a bundle shape this gateway doesn't read; it reads 2.x"],
        ),
        (
            vec![answer(StatusCode::UNAUTHORIZED, b"")],
            [fetch_failed, none_held],
            "ERROR",
            5,
            vec![
                "Rail Center refused the credential (401 Unauthorized)",
                "RAIL_AUTH_MODE and RAIL_AUTH_TOKEN",
            ],
        ),
        (
            vec![answer(StatusCode::FORBIDDEN, b"")],
            [fetch_failed, none_held],
            "ERROR",
            5,
            vec![
                "Rail Center refused the credential (403 Forbidden)",
                "RAIL_AUTH_MODE and RAIL_AUTH_TOKEN",
            ],
        ),
    ] {
        let line = line.concat();
        let logs = log_of(answers).await;

        let lines = lines_with(&logs, &line);
        assert_eq!(lines.len(), 1, "{line}: {logs}");
        assert!(lines[0].contains(level), "{logs}");
        // The first since a success: 5 s away if it may pass or none is held, else the period.
        assert!(lines[0].ends_with(&format!(" retry={retry}")), "{logs}");
        for text in says {
            assert!(lines[0].contains(text), "{logs}");
        }
        // The held bundle is named by its hash alone.
        assert!(!lines[0].contains("version="), "{logs}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_bundle_fetched_again_after_a_failure_says_so_once() {
    let v1 = || ok(&bundle("v1", json!({})));
    let logs = log_of(vec![v1(), failed(), v1(), v1()]).await;
    let line = lines_with(&logs, "policy bundle fetched again, unchanged");
    assert_eq!(line.len(), 1, "{logs}");
    assert!(line[0].contains(r#"content_hash="v1""#), "{logs}");

    let logs = log_of(vec![v1(), v1(), v1()]).await;
    assert!(!logs.contains("fetched again"), "{logs}");

    // The hash held tells it unchanged before its version is read.
    let other_major = ok(&bundle("v1", json!({"schema_version": "3.0"})));
    let logs = log_of(vec![v1(), other_major]).await;
    assert!(!logs.contains("refusing"), "{logs}");

    // A refusal is no success either.
    let not_found = answer(StatusCode::NOT_FOUND, b"");
    let logs = log_of(vec![v1(), not_found, v1()]).await;
    assert_eq!(
        lines_with(&logs, "fetched again, unchanged").len(),
        1,
        "{logs}"
    );
}
