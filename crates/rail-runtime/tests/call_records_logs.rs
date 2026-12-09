use rail_runtime::FetchError;
use reqwest::StatusCode;

use crate::call_record_center::{Center, accepted, window, window_of};
use crate::holder::{TestClock, until};
use crate::logs::{Logs, lines_with};
use crate::scripted::{answer, failed};

#[tokio::test(start_paused = true)]
async fn a_failed_send_is_an_error_with_why_and_when_it_is_retried() {
    let logs = Logs::default();
    let _logging = logs.capture();
    let clock = TestClock::new();
    let center = Center::new(&clock, |n| if n == 0 { failed() } else { accepted() });
    let reporter = center.start(&clock);

    reporter.report(window(8, &["/a"]));
    until(&clock, 6).await;

    let logs = logs.text();
    let lines = lines_with(
        &logs,
        "call records send failed; keeping them to send again",
    );
    assert_eq!(lines.len(), 1, "{logs}");
    for field in [
        "ERROR",
        "the fetch ran past its 10s deadline",
        "document_id=",
        "queued=1",
        "retry=5",
    ] {
        assert!(lines[0].contains(field), "{field}: {logs}");
    }
    assert!(lines_with(&logs, "dropping").is_empty(), "{logs}");
}

#[tokio::test(start_paused = true)]
async fn failed_sends_are_said_once_per_cause_and_their_end_once() {
    let logs = Logs::default();
    let _logging = logs.capture();
    let clock = TestClock::new();
    // Sent at 0 and 5, failing alike though told otherwise; at 15, failing otherwise; taken at 35,
    // as is the next.
    let center = Center::new(&clock, |n| match n {
        0 => Err(FetchError::Transport("connection refused".to_owned())),
        1 => Err(FetchError::Transport("connection reset".to_owned())),
        2 => answer(StatusCode::SERVICE_UNAVAILABLE, b""),
        _ => accepted(),
    });
    let reporter = center.start(&clock);

    reporter.report(window(8, &["/a"]));
    until(&clock, 35).await;
    reporter.report(window(9, &["/b"]));
    until(&clock, 36).await;

    let logs = logs.text();
    let failed = lines_with(&logs, "call records send failed");
    assert_eq!(failed.len(), 2, "{logs}");
    assert!(
        failed[0].contains("connection refused") && failed[1].contains("503"),
        "{logs}"
    );
    let sent = lines_with(&logs, "call records sent");
    assert!(sent.len() == 1 && sent[0].contains("sent again"), "{logs}");
}

#[tokio::test(start_paused = true)]
async fn a_refused_document_is_an_error_and_its_drop_warned_of() {
    let logs = Logs::default();
    let _logging = logs.capture();
    let clock = TestClock::new();
    let center = Center::new(&clock, |_| answer(StatusCode::UNPROCESSABLE_ENTITY, b""));
    let reporter = center.start(&clock);

    reporter.report(window(8, &["/a"]));
    until(&clock, 1).await;

    let logs = logs.text();
    let refused = lines_with(&logs, "Rail Center refused call records");
    assert_eq!(refused.len(), 1, "{logs}");
    assert!(refused[0].contains("ERROR"), "{logs}");
    assert!(refused[0].contains("Rail Center answered 422"), "{logs}");
    let dropped = lines_with(&logs, "dropping a call record window");
    assert_eq!(dropped.len(), 1, "{logs}");
    for field in [
        "WARN",
        r#"why="Rail Center refused it""#,
        "windows_dropped=1",
    ] {
        assert!(dropped[0].contains(field), "{field}: {logs}");
    }
}

// An empty window loses no call: neither its refusal nor the flush it ends warns.
#[tokio::test(start_paused = true)]
async fn an_empty_window_refused_in_the_flush_is_an_error_and_no_warning() {
    let logs = Logs::default();
    let _logging = logs.capture();
    let clock = TestClock::new();
    let center = Center::new(&clock, |_| answer(StatusCode::UNPROCESSABLE_ENTITY, b""));
    let reporter = center.start(&clock);

    reporter.report(window(8, &[]));
    reporter.flush().await;

    let logs = logs.text();
    assert_eq!(
        lines_with(&logs, "Rail Center refused call records").len(),
        1,
        "{logs}"
    );
    assert!(lines_with(&logs, "WARN").is_empty(), "{logs}");
}

#[tokio::test(start_paused = true)]
async fn a_window_dropped_past_the_limit_is_warned_of() {
    let logs = Logs::default();
    let _logging = logs.capture();
    let clock = TestClock::new();
    let center = Center::accepting(&clock).holding();
    let reporter = center.start(&clock);

    reporter.report(window(0, &["/a"]));
    until(&clock, 1).await;
    reporter.report(window(0, &["/b"]));
    until(&clock, 2).await;

    let logs = logs.text();
    let dropped = lines_with(&logs, "dropping a call record window");
    assert_eq!(dropped.len(), 1, "{logs}");
    for field in [
        "WARN",
        r#"why="the queue is past its limits""#,
        "windows_dropped=1",
    ] {
        assert!(dropped[0].contains(field), "{field}: {logs}");
    }
}

// Two million calls recorded take a while in debug: run with `-- --ignored`. Told by the log, since
// a window this large is past the size Rail Center takes, so dropped when sent as well; which one
// the trim drops is the window limit's tests'.
#[ignore = "slow: records two million calls"]
#[tokio::test(start_paused = true)]
async fn past_two_million_records_and_steps_queued_the_oldest_not_in_flight_goes() {
    let logs = Logs::default();
    let _logging = logs.capture();
    let clock = TestClock::new();
    let center = Center::accepting(&clock).holding();
    let reporter = center.start(&clock);

    // In flight, 2 records and steps, then a million and one, then 999 999: past the cap only
    // with the one in flight counted.
    reporter.report(window_of(1));
    until(&clock, 1).await;
    reporter.report(window_of(1_000_000));
    reporter.report(window_of(999_998));
    until(&clock, 2).await;
    center.release.add_permits(2);
    until(&clock, 3).await;

    let logs = logs.text();
    let trimmed = lines_with(&logs, r#"why="the queue is past its limits""#);
    assert_eq!(trimmed.len(), 1, "{logs}");
    assert!(trimmed[0].contains("queued=2"), "{logs}");
}

#[tokio::test(start_paused = true)]
async fn a_document_past_the_size_is_warned_of_with_its_size() {
    let logs = Logs::default();
    let _logging = logs.capture();
    let clock = TestClock::new();
    let center = Center::accepting(&clock);
    let reporter = center.start(&clock);

    reporter.report(window_of(120_000));
    until(&clock, 1).await;

    let logs = logs.text();
    let past = lines_with(
        &logs,
        "a call record document is past the size Rail Center takes",
    );
    assert_eq!(past.len(), 1, "{logs}");
    for field in ["WARN", " bytes=", "max_bytes=", "document_id="] {
        assert!(past[0].contains(field), "{field}: {logs}");
    }
    let dropped = lines_with(&logs, "dropping a call record window");
    assert_eq!(dropped.len(), 1, "{logs}");
    assert!(
        dropped[0].contains(r#"why="it is past the size Rail Center takes""#),
        "{logs}"
    );
}

#[tokio::test(start_paused = true)]
async fn windows_left_when_the_flush_ends_are_warned_of() {
    let logs = Logs::default();
    let _logging = logs.capture();
    let clock = TestClock::new();
    let center = Center::accepting(&clock).holding();
    let reporter = center.start(&clock);

    reporter.report(window(8, &["/a"]));
    reporter.report(window(8, &["/b"]));
    // An empty one left loses no call, so isn't counted.
    reporter.report(window(8, &[]));
    reporter.flush().await;

    let logs = logs.text();
    let lines = lines_with(&logs, "call record windows left unsent at shutdown");
    assert_eq!(lines.len(), 1, "{logs}");
    assert!(lines[0].contains("WARN"), "{logs}");
    assert!(lines[0].contains("unsent=2"), "{logs}");
}
