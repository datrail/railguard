use rail_model::body::{BodyRead, ByteBudget, Unread};
use rail_model::request::{Headers, ObservedRequest};

// Its path and headers can carry credentials.
#[test]
fn test_debugs_a_request_without_its_path_or_headers() {
    let header = vec![(b"authorization".to_vec(), b"Bearer sk-1".to_vec())];
    let body = BodyRead::Unread(Unread::NotSent);
    let request = ObservedRequest::new(
        b"a.test".to_vec(),
        b"GET".to_vec(),
        b"/sk-2".to_vec(),
        header,
        body,
        0,
        &ByteBudget::new(1 << 10),
    );
    let debug = format!("{request:?}");
    assert!(
        debug.contains("a.test") && !debug.contains("sk-"),
        "{debug}"
    );
}

#[test]
fn test_debugs_headers_by_their_names_alone() {
    let headers = Headers::from_lines([("Authorization", "Bearer sk-1"), ("x-a", "sk-2, sk-3")]);
    assert_eq!(
        format!("{headers:?}"),
        r#"Headers(["authorization", "x-a"])"#
    );
}
