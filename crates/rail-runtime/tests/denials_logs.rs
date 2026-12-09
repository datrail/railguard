use rail_model::policy::FallbackDenial;
use rail_runtime::DeniedBy;
use reqwest::StatusCode;

use crate::logs::{Logs, lines_with};
use crate::sink::{POLICY, Sink, denial};

#[tokio::test]
async fn a_report_not_accepted_is_an_error_with_why_and_what_it_reported() {
    for (answer, failed) in [(StatusCode::ACCEPTED, 0), (StatusCode::OK, 1)] {
        let logs = Logs::default();
        let _logging = logs.capture();
        let sink = Sink::answering(answer);

        sink.start().report(&denial(DeniedBy::Policy(POLICY)));
        sink.until_sent(1).await;
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }

        let logs = logs.text();
        let lines = lines_with(&logs, "denial report failed");
        assert_eq!(lines.len(), failed, "{answer}: {logs}");
        for line in lines {
            for field in [
                "ERROR",
                "Rail Center answered 200 OK",
                &format!(r#"denied_by="Policy({POLICY})""#),
                r#"endpoint_key="/mcp#tools/call#getPrice""#,
            ] {
                assert!(line.contains(field), "{field}: {line}");
            }
        }
    }
}

#[tokio::test]
async fn failing_reports_are_said_once_per_cause_and_their_end_at_info() {
    let logs = Logs::default();
    let _logging = logs.capture();
    let sink = Sink::answering(StatusCode::OK);
    let reporter = sink.start();

    for (count, answer) in [
        (1, StatusCode::OK),
        (2, StatusCode::OK),
        (3, StatusCode::SERVICE_UNAVAILABLE),
        (4, StatusCode::ACCEPTED),
        (5, StatusCode::ACCEPTED),
    ] {
        sink.answer_with(answer);
        reporter.report(&denial(DeniedBy::Policy(POLICY)));
        sink.until_sent(count).await;
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
    }

    let logs = logs.text();
    let failed = lines_with(&logs, "denial report failed");
    let again = lines_with(&logs, "denial reported again");
    // Once per cause: the 200, then the 503.
    assert_eq!((failed.len(), again.len()), (2, 1), "{logs}");
    assert!(failed[1].contains("503"), "{logs}");
    assert!(again[0].contains("INFO"), "{logs}");
}

#[tokio::test]
async fn a_dropped_report_is_warned_of_with_what_it_reported_and_the_count() {
    let logs = Logs::default();
    let _logging = logs.capture();
    let reporter = Sink::holding().start();

    for _ in 0..18 {
        reporter.report(&denial(DeniedBy::Fallback(FallbackDenial::Ticket)));
    }

    let logs = logs.text();
    let lines = lines_with(&logs, "dropping a denial report");
    assert_eq!(lines.len(), 2, "{logs}");
    for field in [
        "WARN",
        r#"denied_by="Fallback(Ticket)""#,
        r#"endpoint_key="/mcp#tools/call#getPrice""#,
        "dropped=2",
    ] {
        assert!(lines[1].contains(field), "{field}: {}", lines[1]);
    }
}
