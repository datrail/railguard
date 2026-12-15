use std::time::Duration;

use reqwest::StatusCode;
use serde_json::{Value, json};
use tracing::Level;

use crate::holder::{TestClock, until};
use crate::keys::{AgingClock, Answer, Script, answer, failed, key_set, ok, start, start_aging};
use crate::logs::{Logs, lines_with};

// The log of a key set holder answered with `answers(n)`, up to `seconds`.
async fn log_until(
    seconds: u64,
    answers: impl Fn(usize) -> Answer + Send + Sync + 'static,
) -> String {
    log_at_until(Level::INFO, seconds, answers).await
}

// As `log_until`, at `level` and above.
async fn log_at_until(
    level: Level,
    seconds: u64,
    answers: impl Fn(usize) -> Answer + Send + Sync + 'static,
) -> String {
    let logs = Logs::default();
    let _logging = logs.capture_at(level);
    let clock = TestClock::new();
    let script = Script::new(&clock, answers);

    let _holder = start(&clock, &script);
    until(&clock, seconds).await;

    logs.text()
}

#[tokio::test(start_paused = true)]
async fn the_set_is_logged_when_its_kids_change_and_only_then() {
    // The same kids listed in another order, then one swapped, then one more.
    let sets: [&[&str]; 4] = [&["b", "a"], &["a", "b"], &["a", "c"], &["a", "c", "d"]];
    let logs = log_until(900, move |n| ok(sets[n])).await;

    let lines = lines_with(&logs, "holding a signing key set");
    let logged: Vec<&str> = ["a, b", "a, c", "a, c, d"].to_vec();
    assert_eq!(lines.len(), logged.len(), "{logs}");
    for (line, kids) in lines.iter().zip(logged) {
        assert!(line.contains(&format!("kids=\"{kids}\"")), "{line}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_failure_is_an_error_naming_the_set_held_if_any() {
    let warm = log_until(300, |n| if n == 0 { ok(&["a"]) } else { failed() }).await;
    let cold = log_until(0, |_| failed()).await;

    let warm = lines_with(&warm, "signing key set fetch failed; keeping the one held");
    assert_eq!(warm.len(), 1, "{warm:?}");
    assert!(
        warm[0].contains("ERROR") && warm[0].contains(r#"kids="a""#),
        "{}",
        warm[0]
    );
    assert!(warm[0].contains("retry=5"), "{}", warm[0]);
    let cold = lines_with(
        &cold,
        "signing key set fetch failed; none is held, so no ticket is accepted",
    );
    assert_eq!(cold.len(), 1, "{cold:?}");
    assert!(cold[0].contains("ERROR"), "{}", cold[0]);
}

#[tokio::test(start_paused = true)]
async fn a_set_past_its_age_is_logged_as_none_held_and_its_return_as_news() {
    // Held from 0, failing from 300 to 915, back at 1215.
    let logs = log_until(1215, |n| match n {
        0 | 9 => ok(&["a"]),
        _ => failed(),
    })
    .await;

    let failed_lines = lines_with(&logs, "signing key set fetch failed");
    assert!(
        failed_lines.last().unwrap().contains("none is held"),
        "{logs}"
    );
    assert_eq!(
        lines_with(&logs, "holding a signing key set").len(),
        2,
        "{logs}"
    );
}

#[tokio::test(start_paused = true)]
async fn the_same_set_is_said_at_debug_but_once_at_info_after_a_fault() {
    // Held at 0, failing at 300, the same set at 305 and 605.
    let logs = log_at_until(Level::DEBUG, 605, |n| {
        if n == 1 { failed() } else { ok(&["a"]) }
    })
    .await;

    let again = lines_with(&logs, "signing key set fetched again, unchanged");
    assert!(again.len() == 1 && again[0].contains("INFO"), "{logs}");
    let unchanged = lines_with(&logs, "signing key set unchanged");
    assert!(
        unchanged.len() == 1 && unchanged[0].contains("DEBUG"),
        "{logs}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_refused_credential_says_so() {
    for (status, shown) in [
        (StatusCode::UNAUTHORIZED, "401 Unauthorized"),
        (StatusCode::FORBIDDEN, "403 Forbidden"),
    ] {
        let logs = log_until(0, move |_| answer(status, b"")).await;

        let line = lines_with(&logs, "signing key set fetch failed");
        assert_eq!(line.len(), 1, "{logs}");
        assert!(
            line[0].contains(&format!("Rail Center refused the credential ({shown})"))
                && line[0].contains("RAIL_AUTH_MODE and RAIL_AUTH_TOKEN"),
            "{logs}"
        );
    }
}

// A key under `kid` that's no point on the curve: `y = 2`.
fn bad_key(kid: &str) -> Value {
    json!({"kty": "OKP", "crv": "Ed25519", "kid": kid, "x": format!("Ag{}", "A".repeat(41))})
}

// A set holding the usable key a, then a bad one under each of `kids`.
fn with_bad(kids: &[&str]) -> String {
    let mut set = key_set(&["a"]);
    let keys = set["keys"].as_array_mut().unwrap();
    keys.extend(kids.iter().map(|kid| bad_key(kid)));
    set.to_string()
}

#[tokio::test(start_paused = true)]
async fn a_dropped_key_is_an_error_with_its_kid_and_why_whether_or_not_one_is_left() {
    let with_good = with_bad(&["bad"]);
    let alone = json!({ "keys": [bad_key("bad")] }).to_string();

    let kept = log_until(0, move |_| answer(StatusCode::OK, with_good.as_bytes())).await;
    let none = log_until(0, move |_| answer(StatusCode::OK, alone.as_bytes())).await;

    for logs in [&kept, &none] {
        let line = lines_with(logs, "dropping a signing key the fetched set lists");
        assert_eq!(line.len(), 1, "{logs}");
        assert!(
            line[0].contains("ERROR")
                && line[0].contains(r#"kid="bad""#)
                && line[0].contains(r#"reason="its x isn't a point on the Ed25519 curve""#),
            "{logs}"
        );
    }
    assert!(
        lines_with(&kept, "holding a signing key set")[0].contains(r#"kids="a""#),
        "{kept}"
    );
    assert!(
        lines_with(&none, "fetch failed")[0].contains(r#"reason="the set holds no usable key""#),
        "{none}"
    );
}

#[tokio::test(start_paused = true)]
async fn the_same_dropped_key_is_said_once_another_at_once_and_their_end_at_info() {
    let sets = [
        with_bad(&["b"]),
        with_bad(&["b"]),
        with_bad(&["b", "c"]),
        with_bad(&[]),
        with_bad(&["b"]),
    ];
    // Fetched at 0, 300, 600, 900 and 1200.
    let logs = log_until(1200, move |n| answer(StatusCode::OK, sets[n].as_bytes())).await;

    let dropped = lines_with(&logs, "dropping a signing key");
    let kids: Vec<bool> = dropped
        .iter()
        .map(|line| line.contains(r#"kid="c""#))
        .collect();
    // b alone, b and c together, then b again once it had ended.
    assert_eq!(kids, [false, false, true, false], "{logs}");
    let ended = lines_with(&logs, "drops no key now");
    assert!(ended.len() == 1 && ended[0].contains("INFO"), "{logs}");
}

#[tokio::test(start_paused = true)]
async fn a_fetch_that_brings_no_set_leaves_the_dropped_keys_as_they_were() {
    let set = with_bad(&["b"]);
    // Dropping b at 0, failing at 300, dropping b again at 305.
    let logs = log_until(305, move |n| match n {
        1 => answer(StatusCode::SERVICE_UNAVAILABLE, b""),
        _ => answer(StatusCode::OK, set.as_bytes()),
    })
    .await;

    assert_eq!(
        lines_with(&logs, "dropping a signing key").len(),
        1,
        "{logs}"
    );
    assert!(!logs.contains("drops no key now"), "{logs}");
}

#[tokio::test(start_paused = true)]
async fn a_new_key_under_a_kid_held_is_news() {
    // `y = 1`, a point on the curve, so another key than the vectors'.
    let replaced = json!({"keys": [{
        "kty": "OKP", "crv": "Ed25519", "kid": "a", "x": format!("AQ{}", "A".repeat(41)),
    }]})
    .to_string();
    let logs = log_until(300, move |n| match n {
        0 => ok(&["a"]),
        _ => answer(StatusCode::OK, replaced.as_bytes()),
    })
    .await;

    assert_eq!(
        lines_with(&logs, "holding a signing key set").len(),
        2,
        "{logs}"
    );
    assert!(lines_with(&logs, "dropping").is_empty(), "{logs}");
}

#[tokio::test(start_paused = true)]
async fn an_empty_set_is_said_once_at_warn_and_never_as_a_failure() {
    let logs = log_until(300, |_| answer(StatusCode::OK, b"{\"keys\": []}")).await;

    let said = lines_with(&logs, "publishes no signing keys");
    assert_eq!(said.len(), 1, "{logs}");
    assert!(said[0].contains("WARN"), "{logs}");
    assert!(!logs.contains("fetch failed"), "{logs}");
}

#[tokio::test(start_paused = true)]
async fn an_empty_set_after_the_one_held_ages_out_is_said_at_warn() {
    let logs = Logs::default();
    let _logging = logs.capture_at(Level::INFO);
    let clock = TestClock::new();
    let aging = AgingClock::new(&clock);
    let script = Script::new(&clock, |n| {
        if n == 0 {
            ok(&["a"])
        } else {
            answer(StatusCode::OK, b"{\"keys\": []}")
        }
    });

    let _holder = start_aging(&aging, &script);
    until(&clock, 10).await;
    aging.skip(Duration::from_secs(900));
    until(&clock, 300).await;

    let logs = logs.text();
    let said = lines_with(&logs, "publishes no signing keys");
    assert_eq!(said.len(), 1, "{logs}");
    assert!(said[0].contains("WARN"), "{logs}");
}
