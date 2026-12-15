use std::future::poll_fn;
use std::pin::pin;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use rail_model::body::ByteBudget;
use rail_model::policy::Fallback;
use rail_runtime::{Answer, BodyEnding, Gateway, GatewaySettings};
use serde_json::json;
use tokio::time::Instant;
use tokio::time::timeout;

use crate::bundles::{self, Script};
use crate::calls::{Call, call, handle, judged_post, scanned_call};
use crate::holder::{TestClock, until};
use crate::keys;
use crate::scanning::{scanning, scanning_settings};
use crate::sink::Sink;

// Signed, naming the key `new`, and signed by nobody: only the key it names is read here.
const NAMING_NEW: &str = "eyJhbGciOiAiRWREU0EiLCAia2lkIjogIm5ldyJ9.e30.AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
// An unsigned ticket's form, which names no key.
const UNSIGNED: &str = "eyJleHAiOiAxODAwMDAwMDAwfQ";
// As `NAMING_NEW`, but `alg: none`.
const NAMING_NEW_UNSIGNABLE: &str = "eyJhbGciOiAibm9uZSIsICJraWQiOiAibmV3In0.e30.AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

// The issuer and audience the tickets here are for.
fn build_tenant() -> serde_json::Value {
    json!({"ticket_issuer": keys::ISSUER, "ticket_audience": keys::AUDIENCE})
}

// A gateway on `bundles`, its reports, and the key source it fetches from.
struct Started {
    gateway: Gateway,
    sink: Sink,
    keys: Script,
}

fn start(clock: &TestClock, bundles: Script, settings: GatewaySettings) -> Started {
    start_within(clock, bundles, settings, ByteBudget::new(usize::MAX))
}

fn start_within(
    clock: &TestClock,
    bundles: Script,
    settings: GatewaySettings,
    budget: Arc<ByteBudget>,
) -> Started {
    // Slow, so a wait for a key not held lasts its limit.
    let keys = Script {
        takes: Duration::from_secs(10),
        ..Script::new(clock, |_| keys::ok(&["old"]))
    };
    let sink = Sink::accepting();
    let gateway = Gateway::new(
        Arc::new(bundles::start(&bundles, bundles::MINUTE)),
        Arc::new(keys::start(clock, &keys)),
        Arc::new(sink.start()),
        clock.wall(),
        budget,
        settings,
    );
    Started {
        gateway,
        sink,
        keys,
    }
}

// Every header line but the pseudo-headers, for the policies: `:scheme` is no header.
#[tokio::test(start_paused = true)]
async fn the_gateways_request_keeps_no_pseudo_header() {
    let clock = TestClock::new();
    for (op, answer) in [
        ("existing", Answer::Forward),
        ("not_existing", Answer::Deny),
    ] {
        let bundle = bundles::denying_unticketed(json!({"policies": [{
            "id": bundles::ONE,
            "name": "P",
            "priority": 1,
            "condition": {"path": "request.headers.:scheme", "op": op},
            "action": "block",
            "enabled": true,
        }]}));
        let started = start(
            &clock,
            Script::new(&clock, move |_| bundles::ok(&bundle)),
            GatewaySettings::default(),
        );
        until(&clock, 0).await;
        let sent = Call {
            headers: vec![(":scheme".into(), "https".into())],
            ..call("POST", None)
        };
        assert_eq!(handle(&started.gateway, sent).await.0, answer, "{op}");
    }
}

// The first `:method` sent that isn't empty is the call's, as for its path and authority.
#[tokio::test(start_paused = true)]
async fn the_first_method_sent_is_the_calls() {
    let clock = TestClock::new();
    let started = start(
        &clock,
        Script::new(&clock, |_| bundles::failed()),
        GatewaySettings::default(),
    );
    for (first, second, is_judged) in [("", "POST", true), ("GET", "POST", false)] {
        let lines = [(":method", first), (":method", second), (":path", "/mcp")];
        let gathering = started.gateway.gather(lines);
        assert_eq!(
            gathering.judged().is_some(),
            is_judged,
            "{first:?} {second:?}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn with_no_bundle_a_call_takes_the_setting() {
    // A bundle is waited for 2 s, or to the deadline if sooner.
    for (fallback, deadline, answered, waited) in [
        (Fallback::Pass, 5, Answer::Forward, 2),
        (Fallback::Block, 1, Answer::CannotApply, 1),
        // A deadline past any `Instant` reads as a day.
        (Fallback::Pass, u64::MAX, Answer::Forward, 2),
    ] {
        let clock = TestClock::new();
        let settings = GatewaySettings {
            deadline: Duration::from_secs(deadline),
            no_bundle_fallback: fallback,
            ..GatewaySettings::default()
        };
        let never = Script {
            takes: Duration::from_secs(3600),
            ..Script::new(&clock, |_| bundles::failed())
        };
        let started = start(&clock, never, settings);
        until(&clock, 0).await;

        let sent = call("POST", None);
        let arrived = Instant::now();
        let (answer, back) = handle(&started.gateway, sent.clone()).await;

        assert_eq!(answer, answered, "{fallback:?} {deadline}");
        assert_eq!(
            arrived.elapsed(),
            Duration::from_secs(waited),
            "{fallback:?}"
        );
        assert_eq!(back, sent.body.as_bytes());
    }
}

#[tokio::test(start_paused = true)]
async fn a_judged_body_past_the_cap_or_cut_short_is_refused_unjudged() {
    let clock = TestClock::new();
    let bundle = bundles::denying_unticketed(json!({}));
    let at_cap = call("POST", None);
    let settings = GatewaySettings {
        max_body_bytes: at_cap.body.len(),
        ..GatewaySettings::default()
    };
    let started = start(
        &clock,
        Script::new(&clock, move |_| bundles::ok(&bundle)),
        settings,
    );
    until(&clock, 0).await;
    let past = Call {
        body: format!("{} ", at_cap.body),
        ..call("POST", None)
    };

    let (answer, back) = handle(&started.gateway, past).await;
    assert_eq!(answer, Answer::TooLarge);
    assert!(back.is_empty());
    let cut = judged_post(&started.gateway);
    let cut_answer = started.gateway.handle(cut, BodyEnding::CutShort).await.0;
    assert_eq!(cut_answer, Answer::TooLarge);
    // Only an exact `POST` is judged: any other method, a lower-case one too, is never gathered.
    let lower = started
        .gateway
        .gather([(":method", "post"), (":path", "/mcp")]);
    assert!(lower.judged().is_none());
    assert_eq!(handle(&started.gateway, at_cap).await.0, Answer::Deny);
    // Reports are sent on a task of their own: only the judged call's arrives.
    started.sink.until_sent(1).await;
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    assert_eq!(started.sink.reports().len(), 1);
}

// A host a rule can't match, such as two `Host` lines joined, is denied unreported at enforce.
#[tokio::test(start_paused = true)]
async fn a_host_that_cant_be_read_is_denied_at_enforce() {
    for (mode, answer) in [
        ("enforce", Answer::Deny),
        ("observe", Answer::Forward),
        ("none", Answer::Forward),
    ] {
        let clock = TestClock::new();
        let bundle = bundles::denying_unticketed(json!({
            "enforcement": {"mode": mode},
            "policies": [],
        }));
        let started = start(
            &clock,
            Script::new(&clock, move |_| bundles::ok(&bundle)),
            GatewaySettings::default(),
        );
        until(&clock, 0).await;
        let joined = Call {
            authority: "a.test,b.test".into(),
            ..call("POST", None)
        };

        assert_eq!(handle(&started.gateway, joined).await.0, answer, "{mode}");
        // Only a denial could be reported: it isn't.
        if answer == Answer::Deny {
            for _ in 0..10 {
                tokio::task::yield_now().await;
            }
            assert!(started.sink.reports().is_empty());
        }
    }
}

// Kept past the memory budget, it's unjudged by the fallback, and its bytes sent back.
#[tokio::test(start_paused = true)]
async fn a_body_kept_past_the_budget_is_unjudged_and_sent_back() {
    let clock = TestClock::new();
    let bundle = bundles::denying_unticketed(json!({"enforcement": {"mode": "enforce"}}));
    let started = start_within(
        &clock,
        Script::new(&clock, move |_| bundles::ok(&bundle)),
        GatewaySettings::default(),
        ByteBudget::new(1 << 10),
    );
    until(&clock, 0).await;
    let mut judged = judged_post(&started.gateway);
    assert!(judged.adopt(vec![0; 2 << 10]));
    let (answer, back) = started.gateway.handle(judged, BodyEnding::Whole).await;
    assert_eq!(answer, Answer::CannotApply);
    assert_eq!(back.len(), 2 << 10);
}

#[tokio::test(start_paused = true)]
async fn a_key_not_held_is_waited_for_only_where_the_bundle_can_accept_a_ticket() {
    let tenant = build_tenant();
    let issuer_only = json!({"ticket_issuer": keys::ISSUER});
    let empty = json!({"ticket_issuer": "", "ticket_audience": ""});
    // The key never arrives, so it's waited for 2 s.
    for (with, x_rail, fetches, waited) in [
        (tenant.clone(), Some(NAMING_NEW), 2, 2),
        (json!({}), Some(NAMING_NEW), 1, 0),
        (issuer_only, Some(NAMING_NEW), 1, 0),
        (empty, Some(NAMING_NEW), 1, 0),
        (tenant.clone(), Some(NAMING_NEW_UNSIGNABLE), 1, 0),
        (tenant.clone(), Some(UNSIGNED), 1, 0),
        (tenant, None, 1, 0),
    ] {
        let clock = TestClock::new();
        let bundle = bundles::denying_unticketed(with.clone());
        let started = start(
            &clock,
            Script::new(&clock, move |_| bundles::ok(&bundle)),
            GatewaySettings::default(),
        );
        // Past the 30 s a refetch for a key not held waits after the last fetch.
        until(&clock, 31).await;

        let arrived = Instant::now();
        handle(&started.gateway, call("POST", x_rail)).await;

        assert_eq!(
            started.keys.fetched_at().len(),
            fetches,
            "{with} {x_rail:?}"
        );
        assert_eq!(
            arrived.elapsed(),
            Duration::from_secs(waited),
            "{with} {x_rail:?}"
        );
    }
}

// On real time: a worker holds back paused time, so a deadline can't pass while it runs.
#[tokio::test]
async fn a_call_answered_unjudged_or_dropped_has_its_judgement_stopped() {
    // The gateway's deadline passing, or the host dropping the call at 10 ms.
    for (deadline, dropped) in [
        (Duration::from_millis(10), false),
        (Duration::from_secs(5), true),
    ] {
        let clock = TestClock::new();
        let bundle = scanning("enforce");
        let started = start(
            &clock,
            Script::new(&clock, move |_| bundles::ok(&bundle)),
            scanning_settings(deadline),
        );
        until(&clock, 0).await;
        let huge = scanned_call();

        let handled = handle(&started.gateway, huge.clone());
        if dropped {
            assert!(timeout(Duration::from_millis(10), handled).await.is_err());
        } else {
            let (answer, back) = handled.await;
            assert_eq!(answer, Answer::CannotApply);
            assert_eq!(back, huge.body.as_bytes());
        }

        // Judged once the slot is free, and reported alone.
        let judged =
            async { while handle(&started.gateway, call("POST", None)).await.0 != Answer::Deny {} };
        let freed = timeout(Duration::from_secs(5), judged).await;
        assert!(freed.is_ok(), "{deadline:?}");
        for _ in 0..100 {
            tokio::task::yield_now().await;
        }
        assert_eq!(started.sink.reports().len(), 1, "{deadline:?}");
    }
}

// On real time, as above; at `observe`, where the answer is the same judged or not, in gateway_logs.
#[tokio::test]
async fn a_call_with_no_verdict_by_its_deadline_is_refused_at_enforce() {
    let clock = TestClock::new();
    let bundle = scanning("enforce");
    let started = start(
        &clock,
        Script::new(&clock, move |_| bundles::ok(&bundle)),
        scanning_settings(Duration::from_millis(100)),
    );
    until(&clock, 0).await;
    // The bundle held, so the first poll below gets as far as the slot.
    let held =
        async { while handle(&started.gateway, call("POST", None)).await.0 != Answer::Deny {} };
    timeout(Duration::from_secs(5), held)
        .await
        .expect("the bundle held");

    // Polled once, which takes the slot, then left unpolled, so its deadline can't stop its
    // judgement.
    let mut judged = pin!(handle(&started.gateway, scanned_call()));
    let first = poll_fn(|context| Poll::Ready(judged.as_mut().poll(context))).await;
    assert!(first.is_pending());
    // Bounded only so a gateway waiting past its deadline fails here, not after the whole scan.
    let (waiting, _) = timeout(
        Duration::from_secs(5),
        handle(&started.gateway, call("POST", None)),
    )
    .await
    .expect("answered by its deadline");
    let (judged, _) = judged.await;

    assert_eq!(waiting, Answer::CannotApply);
    assert_eq!(judged, Answer::CannotApply);
}

#[tokio::test(start_paused = true)]
async fn a_ticket_is_read_at_the_wall_clocks_time() {
    // Signed under `old` for `build_tenant()`, their `exp` the time judged and a second later.
    for (x_rail, answered) in [
        (
            "eyJhbGciOiAiRWREU0EiLCAia2lkIjogIm9sZCJ9.eyJleHAiOiAxODAwMDAwMDExLCAibmJmIjogMTcwMDAwMDAwMCwgImlzcyI6ICJodHRwczovL3JhaWwtY2VudGVyLmV4YW1wbGUvdGVuYW50cy8wMDAwMDAwMC0wMDAwLTQwMDAtODAwMC0wMDAwMDAwMDAwYWEiLCAiYXVkIjogIjAwMDAwMDAwLTAwMDAtNDAwMC04MDAwLTAwMDAwMDAwMDBhYSJ9.jzfTQAs-Gd89aNrqcaP4VKxyNv8PdztVsebnX9BEjoubzjy-EQAyJnYFlzlBtwMlEEpSc2bTi5RPOlH-Bd9QBg",
            Answer::Deny,
        ),
        (
            "eyJhbGciOiAiRWREU0EiLCAia2lkIjogIm9sZCJ9.eyJleHAiOiAxODAwMDAwMDEyLCAibmJmIjogMTcwMDAwMDAwMCwgImlzcyI6ICJodHRwczovL3JhaWwtY2VudGVyLmV4YW1wbGUvdGVuYW50cy8wMDAwMDAwMC0wMDAwLTQwMDAtODAwMC0wMDAwMDAwMDAwYWEiLCAiYXVkIjogIjAwMDAwMDAwLTAwMDAtNDAwMC04MDAwLTAwMDAwMDAwMDBhYSJ9.Z4x45Igqkm0Lefql5uRACscUbSNFuEP6T5FuhRKjgS3a3bDj846ZouOx6bjpdi9ZhtrnsmTROBBfTGFL6SQEDA",
            Answer::Forward,
        ),
    ] {
        let clock = TestClock::new();
        let bundle = bundles::denying_unticketed(build_tenant());
        let started = start(
            &clock,
            Script::new(&clock, move |_| bundles::ok(&bundle)),
            GatewaySettings::default(),
        );
        // Past the key set's 10 s fetch.
        until(&clock, 11).await;

        let (answer, _) = handle(&started.gateway, call("POST", Some(x_rail))).await;

        assert_eq!(answer, answered, "{x_rail}");
    }
}
