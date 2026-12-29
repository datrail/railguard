use reqwest::StatusCode;
use serde_json::json;
use tracing::Level;

use crate::capture_plans::{Answer, MINUTE, answer, hash, no_plan, ok, plan, start};
use crate::logs::{self, lines_with};

async fn log_of(answers: Vec<Answer>) -> String {
    logs::log_of(answers, |script| start(script, MINUTE)).await
}

#[tokio::test(start_paused = true)]
async fn a_plan_applied_is_said_with_its_hash_version_window_and_skipped_entries() {
    let a = hash('a');
    let mut applied = plan(&a, json!({}));
    // Two more entries, skipped: one for an op the proxy doesn't know, one for a path that isn't one.
    let mut unknown = applied["entries"][0].clone();
    unknown["id"] = json!("e2");
    unknown["match"][0]["op"] = json!("resembles");
    let mut invalid = applied["entries"][0].clone();
    invalid["id"] = json!("e3");
    invalid["match"][2]["path"] = json!(["request", "nowhere"]);
    let entries = applied["entries"].as_array_mut().unwrap();
    entries.extend([unknown, invalid]);
    let logs = log_of(vec![ok(&applied)]).await;

    let line = lines_with(&logs, "holding a capture plan");
    assert_eq!(line.len(), 1, "{logs}");
    assert!(line[0].contains("INFO"), "{logs}");
    for field in [
        &format!(r#"content_hash="{a}""#),
        "plan_version=7",
        "window_seconds=900",
        "entries=3",
        "entries_skipped=2",
    ] {
        assert!(line[0].contains(field), "{field}: {logs}");
    }
    let skipped = lines_with(&logs, "a capture plan entry takes no call");
    assert_eq!(skipped.len(), 2, "{logs}");
    for (line, fields) in skipped.iter().zip([
        [
            r#"entry_id="e2""#,
            r#"undecided="unknown_op""#,
            r#"at="[0]""#,
        ],
        [r#"entry_id="e3""#, r#"undecided="invalid""#, r#"at="[2]""#],
    ]) {
        assert!(line.contains("ERROR"), "{logs}");
        for field in fields {
            assert!(line.contains(field), "{field}: {logs}");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_plan_refused_is_an_error_saying_why_and_what_is_kept() {
    let (a, b) = (hash('a'), hash('b'));
    for (label, refused, said) in [
        (
            "another major",
            ok(&json!({"schema_version": "2.0", "content_hash": b})),
            "schema_version 2.0 is a plan shape this proxy doesn't read; it reads 1.x",
        ),
        (
            "an earlier major",
            ok(&json!({"schema_version": "0.9", "content_hash": b})),
            "schema_version 0.9 is a plan shape this proxy doesn't read; it reads 1.x",
        ),
        (
            "a plan refused",
            ok(&plan(&b, json!({"window_seconds": 10}))),
            "window_seconds",
        ),
        (
            // Refused as a plan of the wrong shape, past the peek, which no longer reads it.
            "schema_version written twice",
            answer(
                StatusCode::OK,
                plan(&b, json!({}))
                    .to_string()
                    .replacen('{', r#"{"schema_version": "1.0", "#, 1),
            ),
            "duplicate field `schema_version`",
        ),
        (
            "another redaction_version",
            ok(&plan(&b, json!({"redaction_version": 2}))),
            "redaction_version 2: ",
        ),
        (
            // Compared last, so a plan refused for its shape is told by that.
            "a plan refused for its shape and its redaction_version",
            ok(&plan(
                &b,
                json!({"window_seconds": 10, "redaction_version": 2}),
            )),
            "window_seconds",
        ),
    ] {
        let logs = log_of(vec![refused]).await;
        let line = lines_with(&logs, "refusing the fetched capture plan; none is applied");
        assert_eq!(line.len(), 1, "{label}: {logs}");
        assert!(line[0].contains("ERROR"), "{label}: {logs}");
        assert!(
            line[0].contains(&format!(r#"refused_hash="{b}""#)),
            "{label}: {logs}"
        );
        assert!(line[0].contains(said), "{label}: {logs}");
        assert!(
            label == "another redaction_version" || !line[0].contains("redaction_version 2"),
            "{label}: {logs}"
        );
    }

    let logs = log_of(vec![
        ok(&plan(&a, json!({}))),
        ok(&plan(&b, json!({"redaction_version": 2}))),
    ])
    .await;
    let line = lines_with(
        &logs,
        "refusing the fetched capture plan; keeping the one held",
    );
    assert_eq!(line.len(), 1, "{logs}");
    assert!(
        line[0].contains(&format!(r#"content_hash="{a}""#)),
        "{logs}"
    );
    assert!(
        line[0].contains(&format!(r#"refused_hash="{b}""#)),
        "{logs}"
    );
}

#[tokio::test(start_paused = true)]
async fn the_same_word_again_is_said_only_after_another_fault() {
    let a = hash('a');
    let same = || ok(&plan(&a, json!({})));
    let failed = || answer(StatusCode::SERVICE_UNAVAILABLE, b"");
    // The first no plan is a warning; the same plan's first is the line it's applied by.
    for (label, answers, said, times, level) in [
        (
            "no plan",
            vec![no_plan(), no_plan(), no_plan(), failed(), no_plan()],
            "Rail Center holds no capture plan for this agent",
            2,
            "WARN",
        ),
        (
            "the same plan",
            vec![same(), same(), failed(), same()],
            "capture plan fetched again, unchanged",
            1,
            "INFO",
        ),
    ] {
        let logs = log_of(answers).await;

        let lines = lines_with(&logs, said);
        assert_eq!(lines.len(), times, "{label}: {logs}");
        assert!(
            lines.iter().all(|line| line.contains(level)),
            "{label}: {logs}"
        );
        // A failure names the plan held, if any.
        let failed = lines_with(&logs, "capture plan fetch failed; ");
        let hash = format!(r#"content_hash="{a}""#);
        assert_eq!(
            failed[0].contains(&hash),
            label == "the same plan",
            "{label}: {logs}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn an_answer_that_is_no_plan_is_a_failure_saying_why() {
    // An array would fill the peek's fields in order, a hash and all, whitespace before it or not;
    // a form feed isn't JSON's whitespace.
    let array = json!([hash('a'), null, null]);
    let plan = plan(&hash('a'), json!({}));
    for body in [format!(" {array}"), format!("\u{c}{plan}")] {
        let logs = log_of(vec![answer(StatusCode::OK, body.clone())]).await;

        let line = lines_with(&logs, "capture plan fetch failed; none is applied");
        assert_eq!(line.len(), 1, "{body}: {logs}");
        assert!(
            line[0].contains("ERROR") && line[0].contains("isn't a JSON object"),
            "{body}: {logs}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn the_same_plan_with_no_fault_before_is_said_at_debug() {
    let same = || ok(&plan(&hash('a'), json!({})));
    let logs = logs::log_at_of(Level::DEBUG, vec![same(), same(), same()], |script| {
        start(script, MINUTE)
    })
    .await;

    let unchanged = lines_with(&logs, "capture plan unchanged");
    assert!(
        unchanged.len() == 2 && unchanged.iter().all(|line| line.contains("DEBUG")),
        "{logs}"
    );
    assert!(!logs.contains("fetched again"), "{logs}");
}

// JSON whitespace before the object, which `rail-model` reads past, is read past here too.
#[tokio::test(start_paused = true)]
async fn a_plan_after_json_whitespace_is_held() {
    let spaced = format!(" \t\r\n{}", plan(&hash('a'), json!({})));
    let logs = log_of(vec![answer(StatusCode::OK, spaced)]).await;

    assert_eq!(
        lines_with(&logs, "holding a capture plan").len(),
        1,
        "{logs}"
    );
}

#[tokio::test(start_paused = true)]
async fn the_plan_held_cleared_or_named_again_is_said_as_such() {
    let a = hash('a');
    let other = json!({"agent": {"host_id": "host-7f3c", "sandbox_name": "other"}});

    let logs = log_of(vec![ok(&plan(&a, json!({}))), no_plan()]).await;
    let cleared = lines_with(&logs, "Rail Center holds no capture plan for this agent");
    assert!(cleared.len() == 1 && cleared[0].contains("WARN"), "{logs}");

    // The hash covers the agent too: the same one is the plan held, not another agent's.
    let logs = log_of(vec![ok(&plan(&a, json!({}))), ok(&plan(&a, other))]).await;
    assert!(!logs.contains("capture plan fetch failed"), "{logs}");

    // Nor is its version read.
    let other_major = json!({"schema_version": "2.0", "content_hash": a});
    let logs = log_of(vec![ok(&plan(&a, json!({}))), ok(&other_major)]).await;
    assert!(!logs.contains("refusing"), "{logs}");
}
