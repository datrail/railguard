//! A fault said once, then every 10 minutes while it lasts, told through the ticket holder.

use std::time::Duration;

use reqwest::StatusCode;
use tracing::Level;

use crate::capture_plans::{self, no_plan};
use crate::holder::{HOUR, TestClock, until};
use crate::logs::{self, Logs, lines_with};
use crate::scripted::{answer, failed};
use crate::tickets::{Script, no_ticket, start, ticket};

#[tokio::test(start_paused = true)]
async fn a_fault_is_said_once_then_again_past_10_minutes_with_its_repeats() {
    let logs = Logs::default();
    let _logging = logs.capture();
    let clock = TestClock::new();
    let script = Script::new(&clock, |_| no_ticket());

    let _holder = start(&clock, &script, HOUR);
    // Asked at 0, 5, 15, 35, 75, 155, 315 and 635, past the window; then 955, and 1275 past the
    // next.
    until(&clock, 1275).await;

    let logs = logs.text();
    let lines = lines_with(&logs, "Rail Center holds no ticket");
    assert_eq!(lines.len(), 3, "{logs}");
    assert!(lines.iter().all(|line| line.contains("WARN")), "{logs}");
    assert!(!lines[0].contains("repeats="), "{logs}");
    assert!(lines[1].ends_with("repeats=6"), "{logs}");
    // Counted since the line before.
    assert!(lines[2].ends_with("repeats=1"), "{logs}");
}

#[tokio::test(start_paused = true)]
async fn a_repeat_10_minutes_on_is_said_at_its_level_with_no_count() {
    // A plan polled every 10 minutes: nothing comes between two answers.
    let every = Duration::from_secs(600);
    let logs = logs::log_of(vec![no_plan(), no_plan()], |script| {
        capture_plans::start(script, every)
    })
    .await;

    let lines = lines_with(&logs, "Rail Center holds no capture plan");
    assert_eq!(lines.len(), 2, "{logs}");
    assert!(!lines[1].contains("repeats="), "{logs}");
}

#[tokio::test(start_paused = true)]
async fn another_cause_is_said_at_once() {
    let logs = Logs::default();
    let _logging = logs.capture();
    let clock = TestClock::new();
    let script = Script::new(&clock, |n| match n {
        0 => failed(),
        _ => answer(StatusCode::SERVICE_UNAVAILABLE, b""),
    });

    let _holder = start(&clock, &script, HOUR);
    until(&clock, 15).await;

    let logs = logs.text();
    let lines = lines_with(&logs, "ticket fetch failed; none is held");
    assert_eq!(lines.len(), 2, "{logs}");
    assert!(lines[0].contains("10s deadline"), "{logs}");
    assert!(lines[1].contains("503"), "{logs}");
}

#[tokio::test(start_paused = true)]
async fn losing_the_value_held_is_said_at_once() {
    let logs = Logs::default();
    let _logging = logs.capture();
    let clock = TestClock::new();
    let expiry = clock.at(300);
    let script = Script::new(&clock, move |n| match n {
        0 => ticket("a", expiry),
        _ => failed(),
    });

    let _holder = start(&clock, &script, HOUR);
    // Failing from 150, half the ticket's life; it lapses at 300.
    until(&clock, 320).await;

    let logs = logs.text();
    let kept = lines_with(&logs, "ticket fetch failed; keeping the one held");
    let lost = lines_with(&logs, "ticket fetch failed; none is held");
    assert_eq!((kept.len(), lost.len()), (1, 1), "{logs}");
    assert!(lost[0].contains("ERROR"), "{logs}");
}

#[tokio::test(start_paused = true)]
async fn the_end_of_a_fault_is_said_once_at_info() {
    let logs = Logs::default();
    let _logging = logs.capture_at(Level::DEBUG);
    let clock = TestClock::new();
    let expiry = clock.at(5000);
    // Fetched at 0, at 2500 (half its life), failing at 3750, and again at 3755.
    let script = Script::new(&clock, move |n| match n {
        2 => failed(),
        _ => ticket("a", expiry),
    });

    let _holder = start(&clock, &script, HOUR);
    until(&clock, 3755).await;

    let logs = logs.text();
    let lines = lines_with(&logs, "ticket fetched again, unchanged");
    assert_eq!(lines.len(), 1, "{logs}");
    assert!(lines[0].contains("INFO"), "{logs}");
    // Before the fault, the same ticket is said at DEBUG.
    let unchanged = lines_with(&logs, "ticket unchanged");
    assert!(
        unchanged.len() == 1 && unchanged[0].contains("DEBUG"),
        "{logs}"
    );
}
