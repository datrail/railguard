use std::time::Duration;

use rail_runtime::{CallRecordSink, Limits, PostBody, RailCenterCallRecords};

use crate::common::{Reply, client, response, serve};
use crate::logs::{Logs, lines_with};

const LIMITS: Limits = Limits {
    deadline: Duration::from_secs(5),
    silence: Duration::from_secs(5),
    max_bytes: 1024,
};

#[tokio::test]
async fn each_exchange_is_logged_at_debug_without_its_query_or_body() {
    let logs = Logs::default();
    let _logging = logs.capture_json(false);
    let server = serve(|n| match n {
        0 => Reply::Raw(response("200 OK", &[], b"{}")),
        1 | 3 => Reply::Raw(response("202 Accepted", &[], b"")),
        _ => Reply::Close,
    })
    .await;
    let client = client(&server.url);

    let _ = client.get("/v1/x", &[("host_id", "host-q")], LIMITS).await;
    let body = PostBody::new(br#"{"secret":"body-b"}"#.to_vec());
    let _ = client.post("/v1/y", body, LIMITS).await;
    let _ = client
        .post("/v1/z", PostBody::new(b"{}".to_vec()), LIMITS)
        .await;
    // Read for its status alone: no bytes read to say.
    let records = RailCenterCallRecords { client };
    let _ = records.send(PostBody::new(b"{}".to_vec())).await;

    let logs = logs.text();
    let answered = lines_with(&logs, "Rail Center answered");
    assert_eq!(answered.len(), 3, "{logs}");
    for (line, fields) in answered.iter().zip([
        [
            r#""method":"GET""#,
            r#""route":"/v1/x""#,
            r#""status":200"#,
            r#""bytes":2"#,
        ],
        [
            r#""method":"POST""#,
            r#""route":"/v1/y""#,
            r#""status":202"#,
            r#""bytes":0"#,
        ],
        [
            r#""method":"POST""#,
            r#""route":"/v1/call-records""#,
            r#""status":202"#,
            "elapsed_ms",
        ],
    ]) {
        assert!(line.contains(r#""level":"DEBUG""#), "{line}");
        for field in fields {
            assert!(line.contains(field), "{field}: {line}");
        }
    }
    assert!(!answered[2].contains("bytes"), "{logs}");
    let unanswered = lines_with(&logs, "Rail Center gave no answer");
    assert_eq!(unanswered.len(), 1, "{logs}");
    for field in [
        r#""level":"DEBUG""#,
        r#""method":"POST""#,
        r#""route":"/v1/z""#,
    ] {
        assert!(unanswered[0].contains(field), "{field}: {logs}");
    }
    assert!(
        !logs.contains("host-q") && !logs.contains("body-b"),
        "{logs}"
    );
}
