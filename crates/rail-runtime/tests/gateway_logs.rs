use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use rail_model::body::ByteBudget;
use rail_runtime::{Answer, BodyEnding, Gateway, GatewaySettings, UnitSettings};
use serde_json::{Value, json};
use tracing::Level;

use crate::bundles::{self, Script};
use crate::calls::{Call, call, handle, judged_post, scanned_call};
use crate::holder::{TestClock, until};
use crate::keys;
use crate::logs::{Logs, lines_with};
use crate::scanning::{scanning, scanning_settings};
use crate::sink::Sink;

// A gateway on `bundles`, within `budget`.
fn gateway(
    clock: &TestClock,
    bundles: &Script,
    budget: Arc<ByteBudget>,
    settings: GatewaySettings,
) -> Gateway {
    Gateway::new(
        Arc::new(bundles::start(bundles, bundles::MINUTE)),
        Arc::new(keys::start(clock, &Script::new(clock, |_| keys::ok(&[])))),
        Arc::new(Sink::accepting().start()),
        clock.wall(),
        budget,
        settings,
    )
}

// A gateway that never holds a bundle: a call refused before the wait for one is all it answers.
fn holding_nothing(clock: &TestClock, max_body_bytes: usize, budget: Arc<ByteBudget>) -> Gateway {
    let never = Script {
        takes: Duration::from_secs(3600),
        ..Script::new(clock, |_| bundles::failed())
    };
    let settings = GatewaySettings {
        max_body_bytes,
        ..GatewaySettings::default()
    };
    gateway(clock, &never, budget, settings)
}

// A gateway holding `bundle` once its fetch is answered.
fn holding(
    clock: &TestClock,
    bundle: Value,
    budget: Arc<ByteBudget>,
    settings: GatewaySettings,
) -> Gateway {
    let answering = Script::new(clock, move |_| bundles::ok(&bundle));
    gateway(clock, &answering, budget, settings)
}

#[tokio::test(start_paused = true)]
async fn a_body_past_the_cap_is_warned_of_with_its_size_and_the_cap() {
    let logs = Logs::default();
    let _logging = logs.capture();
    let gateway = holding_nothing(&TestClock::new(), 4, ByteBudget::new(usize::MAX));
    let past = Call {
        body: "12345".into(),
        ..call("POST", None)
    };

    assert_eq!(handle(&gateway, past).await.0, Answer::TooLarge);

    let logs = logs.text();
    let lines = lines_with(&logs, "past RAIL_MAX_BODY_MB");
    assert_eq!(lines.len(), 1, "{logs}");
    for field in ["WARN", "bytes=5", "limit=4"] {
        assert!(lines[0].contains(field), "{field}: {}", lines[0]);
    }
}

// Load, and met by every call while it lasts: said once, then again past 10 minutes with the
// repeats in between.
#[tokio::test(start_paused = true)]
async fn a_body_dropped_past_the_memory_budget_is_a_warning_said_once() {
    let logs = Logs::default();
    let _logging = logs.capture();
    let gateway = holding_nothing(&TestClock::new(), 4 << 10, ByteBudget::new(1 << 10));
    for after in [0, 0, 600] {
        tokio::time::advance(Duration::from_secs(after)).await;
        let mut judged = judged_post(&gateway);
        judged.adopt(vec![0; 2 << 10]);
        judged.adopt(b"0".to_vec());

        let (answer, _) = gateway.handle(judged, BodyEnding::Whole).await;
        assert_eq!(answer, Answer::CannotApply);
    }

    let logs = logs.text();
    let lines = lines_with(&logs, "past the memory budget");
    assert_eq!(lines.len(), 2, "{logs}");
    assert!(lines.iter().all(|line| line.contains("WARN")), "{logs}");
    assert!(lines[1].contains("repeats=1"), "{logs}");
}

// The bundle holder says why none is held.
#[tokio::test(start_paused = true)]
async fn a_call_unjudged_for_no_bundle_is_said_at_debug() {
    let logs = Logs::default();
    let _logging = logs.capture_at(Level::DEBUG);
    let gateway = holding_nothing(&TestClock::new(), 4 << 10, ByteBudget::new(usize::MAX));

    handle(&gateway, call("POST", None)).await;

    let logs = logs.text();
    let lines = lines_with(&logs, "no policy bundle held; the call went unjudged");
    assert!(lines.len() == 1 && lines[0].contains("DEBUG"), "{logs}");
}

// A bundle whose one policy reads `condition`, its action `action`.
fn one_policy(condition: Value, action: &str) -> Value {
    bundles::denying_unticketed(json!({"policies": [{
        "id": bundles::ONE,
        "name": "P",
        "priority": 1,
        "condition": condition,
        "action": action,
        "enabled": true,
    }]}))
}

// A gateway holding `bundle`, its fetch answered.
async fn held(clock: &TestClock, bundle: Value) -> Gateway {
    let gateway = holding(
        clock,
        bundle,
        ByteBudget::new(usize::MAX),
        GatewaySettings::default(),
    );
    until(clock, 0).await;
    gateway
}

// Each answer given with nothing to fix has its line at DEBUG.
#[tokio::test(start_paused = true)]
async fn a_call_forwarded_as_it_should_be_is_said_at_debug() {
    let passing = one_policy(json!({"path": "ticket", "op": "existing"}), "block");
    let unjudging = bundles::denying_unticketed(json!({"enforcement": {"mode": "none"}}));
    for (bundle, said) in [
        (passing, "allowed endpoint="),
        (unjudging, "forwarded unjudged, at enforcement none"),
    ] {
        let logs = Logs::default();
        let _logging = logs.capture_at(Level::DEBUG);
        let gateway = held(&TestClock::new(), bundle).await;

        assert_eq!(
            handle(&gateway, call("POST", None)).await.0,
            Answer::Forward
        );

        let logs = logs.text();
        let lines = lines_with(&logs, said);
        assert!(
            lines.len() == 1 && lines[0].contains("DEBUG"),
            "{said}: {logs}"
        );
    }
}

// One line already says the policy can't be applied, whichever call met it.
#[tokio::test(start_paused = true)]
async fn a_policy_not_applied_is_an_error_said_once() {
    for (mode, answer, refused) in [
        ("enforce", Answer::CannotApply, "refused=true"),
        ("observe", Answer::Forward, "refused=false"),
    ] {
        let logs = Logs::default();
        let _logging = logs.capture();
        let mut unknown = one_policy(json!({"path": "ticket", "op": "a_newer_op"}), "block");
        unknown["enforcement"] = json!({"mode": mode});
        let gateway = held(&TestClock::new(), unknown).await;

        for _ in 0..2 {
            assert_eq!(handle(&gateway, call("POST", None)).await.0, answer);
        }

        let logs = logs.text();
        let lines = lines_with(&logs, "the policy can't be applied to the call");
        assert_eq!(lines.len(), 1, "{mode}: {logs}");
        for field in [
            "ERROR",
            r#"ticket="absent""#,
            "policy=",
            r#"undecided="unknown_op""#,
            refused,
        ] {
            assert!(lines[0].contains(field), "{mode} {field}: {logs}");
        }
        assert!(!lines[0].contains("stopped="), "{mode}: {logs}");
    }
}

// A judgement past the step limit is refused, its log line naming the budget in `stopped=`.
#[tokio::test(start_paused = true)]
async fn a_judgement_past_the_step_limit_says_it_stopped() {
    let logs = Logs::default();
    let _logging = logs.capture();
    let settings = GatewaySettings {
        unit: UnitSettings { step_limit: 0 },
        ..GatewaySettings::default()
    };
    let clock = TestClock::new();
    let gateway = holding(
        &clock,
        bundles::denying_unticketed(json!({})),
        ByteBudget::new(usize::MAX),
        settings,
    );
    until(&clock, 0).await;

    assert_eq!(
        handle(&gateway, call("POST", None)).await.0,
        Answer::CannotApply
    );

    let logs = logs.text();
    let lines = lines_with(&logs, "the policy can't be applied to the call");
    assert_eq!(lines.len(), 1, "{logs}");
    assert!(lines[0].contains(r#"stopped="steps""#), "{logs}");
    assert!(!lines[0].contains("undecided="), "{logs}");
}

// Judged on a worker, logged as the caller logs: what a policy concluded, and at observe what
// enforce would have done.
#[tokio::test(start_paused = true)]
async fn a_judged_calls_outcome_is_logged() {
    let mode = |mode: &str| bundles::denying_unticketed(json!({"enforcement": {"mode": mode}}));
    let alerting = one_policy(json!({"path": "ticket", "op": "not_existing"}), "alert");
    // The policy allows the call, the ticket fallback denies it.
    let fallback_denying = |mode: &str| {
        let mut bundle = one_policy(json!({"path": "ticket", "op": "existing"}), "block");
        bundle["enforcement"] = json!({"mode": mode});
        bundle["ticket_fallback"] = json!("block");
        bundle
    };
    for (bundle, answer, said, by, allowed) in [
        (
            mode("observe"),
            Answer::Forward,
            "would deny, by a policy; forwarded, at enforcement observe",
            "policy=",
            0,
        ),
        (
            mode("enforce"),
            Answer::Deny,
            "denied by a policy",
            "policy=",
            0,
        ),
        (alerting, Answer::Forward, "a policy alerts", "policy=", 1),
        (
            fallback_denying("observe"),
            Answer::Forward,
            "would deny, by a fallback; forwarded, at enforcement observe",
            "fallback=",
            0,
        ),
        (
            fallback_denying("enforce"),
            Answer::Deny,
            "denied by a fallback, naming no policy",
            "fallback=",
            0,
        ),
    ] {
        let logs = Logs::default();
        let _logging = logs.capture_at(Level::DEBUG);
        let gateway = held(&TestClock::new(), bundle).await;

        assert_eq!(handle(&gateway, call("POST", None)).await.0, answer);

        let logs = logs.text();
        let lines = lines_with(&logs, said);
        assert_eq!(lines.len(), 1, "{said}: {logs}");
        for field in ["WARN", r#"ticket="absent""#, by] {
            assert!(lines[0].contains(field), "{said} {field}: {}", lines[0]);
        }
        let allowed_lines = lines_with(&logs, "allowed endpoint=").len();
        assert_eq!(allowed_lines, allowed, "{said}: {logs}");
    }
}

// A host that can't be read is logged; at observe the call is still judged, its policy's decision
// logged too.
#[tokio::test(start_paused = true)]
async fn a_host_that_cant_be_read_is_logged() {
    for (mode, said, judged) in [
        ("enforce", "denied: its host can't be read", 0),
        ("observe", "would deny: its host can't be read", 1),
    ] {
        let logs = Logs::default();
        let _logging = logs.capture();
        let clock = TestClock::new();
        let bundle = bundles::denying_unticketed(json!({"enforcement": {"mode": mode}}));
        let gateway = holding(
            &clock,
            bundle,
            ByteBudget::new(usize::MAX),
            GatewaySettings::default(),
        );
        until(&clock, 0).await;
        let joined = Call {
            authority: "a.test,b.test".into(),
            ..call("POST", None)
        };

        handle(&gateway, joined).await;

        let logs = logs.text();
        let lines = lines_with(&logs, said);
        assert_eq!(lines.len(), 1, "{mode}: {logs}");
        assert!(lines[0].contains("WARN"), "{mode}: {}", lines[0]);
        assert_eq!(
            lines_with(&logs, "by a policy").len(),
            judged,
            "{mode}: {logs}"
        );
    }
}

// Which part passed the budget, so an operator knows whether the body or the headers did.
#[tokio::test(start_paused = true)]
async fn a_call_past_the_memory_budget_says_what_passed_it() {
    let reading_a_header = json!({"policies": [{
        "id": bundles::ONE,
        "name": "P",
        "priority": 1,
        "condition": {"path": "request.headers.x-a", "op": "existing"},
        "action": "block",
        "enabled": true,
    }]});
    for (with, budget, sent, said) in [
        // Adopted past the budget, the body is kept outside it, so its tree can't be read.
        (
            json!({}),
            1 << 10,
            Call {
                body: "0".repeat(2 << 10),
                ..call("POST", None)
            },
            "its body's tree is past the memory budget",
        ),
        (
            reading_a_header,
            64 << 10,
            Call {
                headers: vec![("x-a".into(), "a".repeat(128 << 10))],
                ..call("POST", None)
            },
            "its headers are past the memory budget",
        ),
    ] {
        let logs = Logs::default();
        let _logging = logs.capture();
        let clock = TestClock::new();
        let bundle = bundles::denying_unticketed(with);
        let gateway = holding(
            &clock,
            bundle,
            ByteBudget::new(budget),
            GatewaySettings::default(),
        );
        until(&clock, 0).await;

        // Twice, said once.
        handle(&gateway, sent.clone()).await;
        handle(&gateway, sent).await;

        let logs = logs.text();
        let lines = lines_with(&logs, said);
        assert!(
            lines.len() == 1 && lines[0].contains("WARN"),
            "{said}: {logs}"
        );
    }
}

// On real time: a worker holds back paused time, so a deadline can't pass while it runs. Judged,
// the calls would be forwarded too, so only the log shows they went unjudged.
#[tokio::test]
async fn a_call_with_no_decision_by_its_deadline_is_forwarded_at_observe() {
    let logs = Logs::default();
    let _logging = logs.capture();
    let clock = TestClock::new();
    let bundle = scanning("observe");
    let gateway = holding(
        &clock,
        bundle,
        ByteBudget::new(usize::MAX),
        scanning_settings(Duration::from_millis(100)),
    );
    until(&clock, 0).await;
    // Left unpolled once it holds the slot, so its deadline can't stop its judgement.
    let mut judged = pin!(handle(&gateway, scanned_call()));
    let unfinished = tokio::time::timeout(Duration::from_millis(20), judged.as_mut()).await;
    assert!(unfinished.is_err());
    let (waiting, _) = handle(&gateway, call("POST", None)).await;
    let (judged, _) = judged.await;

    assert_eq!(waiting, Answer::Forward);
    assert_eq!(judged, Answer::Forward);
    // In the order the calls were answered: the waiting one first.
    let logs = logs.text();
    let mut lines = logs
        .lines()
        .filter(|line| line.contains("the call went unjudged"));
    for why in [
        "its deadline passed waiting for a free slot",
        "its deadline passed while it was judged",
    ] {
        let line = lines.next().unwrap_or_default();
        assert!(line.contains(why), "{why}: {logs}");
        for field in ["WARN", r#"answer="Forward""#] {
            assert!(line.contains(field), "{field}: {line}");
        }
    }
    assert_eq!(lines.next(), None, "{logs}");
}
