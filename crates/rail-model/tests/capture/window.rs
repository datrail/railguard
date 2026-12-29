use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rail_model::body::{BodyRead, ByteBudget, Unread};
use rail_model::capture::{Window, accept_plan, compile_plan};
use rail_model::keyed_hash::HashKey;
use rail_model::request::ObservedRequest;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{keep_body, observed};

const PLANS: &str = include_str!("../../../../vectors/capture/plans.json");

fn time(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(seconds)
}

#[test]
fn test_tells_what_a_closed_window_holds() {
    let plans: Value = serde_json::from_str(PLANS).unwrap();
    let plan = &plans["plans"]["worked-example"];
    let compiled = Arc::new(compile_plan(accept_plan(&plan.to_string()).unwrap()));
    let call = |path: &str| {
        observed(
            "api.github.com",
            "GET",
            path,
            BodyRead::Unread(Unread::NotSent),
            0,
        )
    };
    // (paths called, calls dropped) and what the closed window holds: its records and steps,
    // and whether it's empty.
    let cases: [(&[&str], u64, usize, bool); 2] =
        [(&[], 1, 0, false), (&["/a", "/a", "/b"], 0, 5, false)];
    for (paths, dropped, records_and_steps, empty) in cases {
        let mut window = Window::open(Arc::clone(&compiled), Arc::new(HashKey::keyless()), time(0));
        window.count_dropped(dropped);
        for path in paths {
            window.record(&call(path), time(1));
        }
        let closed = window.close(time(2));
        assert_eq!(closed.records_and_steps(), records_and_steps, "{paths:?}");
        assert_eq!(closed.is_empty(), empty, "{paths:?}, {dropped}");
    }
}

// A call of `session` to `host`, its headers read within `budget_bytes`.
fn call_of(session: &str, host: &str, budget_bytes: usize) -> ObservedRequest {
    ObservedRequest::new(
        host.into(),
        b"GET".to_vec(),
        b"/a".to_vec(),
        vec![(b"Mcp-Session-Id".to_vec(), session.into())],
        BodyRead::Unread(Unread::NotSent),
        0,
        &ByteBudget::new(budget_bytes),
    )
}

// The document of a window from `start` holding one call of `session`, its headers read within
// `budget_bytes`, under a plan keeping its session hashed and whether it sent one.
fn document_of(session: &str, hash_key: HashKey, start: u64, budget_bytes: usize) -> Value {
    let plans: Value = serde_json::from_str(PLANS).unwrap();
    let mut plan = plans["plans"]["worked-example"].clone();
    let path = ["request", "headers", "mcp-session-id"];
    plan["catch_all"]["record"]["context_keys"] = json!([
        {"name": "session", "path": path, "function": "keyed_hash"},
        {"name": "sent", "path": path, "function": "is_set"},
    ]);
    let plan = Arc::new(compile_plan(accept_plan(&plan.to_string()).unwrap()));
    let mut window = Window::open(plan, Arc::new(hash_key), time(start));
    let call = call_of(session, "api.github.com", budget_bytes);
    window.record(&call, time(start));
    let closed = window.close(time(start + 1));
    serde_json::to_value(closed.into_document(Uuid::nil(), time(start + 1), 0)).unwrap()
}

#[test]
fn test_one_session_hashes_alike_in_two_windows_and_apart_under_two_keys() {
    let read = |document: &Value| {
        let session = document["records"][0]["context_keys"]["session"].clone();
        (session, document["keyed_hash_key_id"].clone())
    };
    let key = |byte| HashKey::new([byte; 32]);
    let of = |session, key, start| read(&document_of(session, key, start, 1 << 10));

    let first = of("session-1", key(1), 0);

    assert_eq!(first, (json!(key(1).hash("session-1")), json!(key(1).id())));
    assert_eq!(of("session-1", key(1), 900), first);
    assert_ne!(of("session-2", key(1), 0).0, first.0);
    let other = of("session-1", key(2), 0);
    assert_ne!(other.0, first.0);
    assert_ne!(other.1, first.1);
}

// An entry's call past the group ceiling joins the group its session has in the catch-all.
#[test]
fn test_a_coarsened_call_is_hashed_under_the_windows_key() {
    let plans: Value = serde_json::from_str(PLANS).unwrap();
    let mut plan = plans["plans"]["one-entry"].clone();
    plan["budget"]["max_groups_per_window"] = json!(1);
    plan["entries"][0]["match"] =
        json!([{"path": ["request", "host"], "op": "eq", "value": "api.github.com"}]);
    plan["catch_all"]["record"]["context_keys"] = json!([
        {"name": "session", "path": ["request", "headers", "mcp-session-id"], "function": "keyed_hash"},
    ]);
    let plan = Arc::new(compile_plan(accept_plan(&plan.to_string()).unwrap()));
    let key = || HashKey::new([1; 32]);
    let mut window = Window::open(plan, Arc::new(key()), time(0));

    for host in ["other.example.com", "api.github.com"] {
        window.record(&call_of("session-1", host, 1 << 10), time(0));
    }

    let closed = window.close(time(1));
    let document = serde_json::to_value(closed.into_document(Uuid::nil(), time(1), 0)).unwrap();
    assert_eq!(document["truncated"]["calls_coarsened"], 1, "{document}");
    let records = document["records"].as_array().unwrap();
    assert_eq!(records.len(), 1, "{document}");
    assert_eq!(
        records[0]["context_keys"],
        json!({"session": key().hash("session-1")})
    );
}

// Not `false`, which would say that no header was sent.
#[test]
fn test_headers_past_the_byte_budget_are_a_loss() {
    let document = document_of("session-1", HashKey::keyless(), 0, 1);

    let lost = json!({"lost": "budget"});
    assert_eq!(
        document["records"][0]["context_keys"],
        json!({"session": lost, "sent": lost})
    );
    assert_eq!(document["truncated"]["path_unresolved"], 1);
}

// What a window's record holds of `body` asked `context_keys`, and its `path_unresolved`.
fn read_body(context_keys: Value, body: &Value) -> (Value, u64) {
    let plans: Value = serde_json::from_str(PLANS).unwrap();
    let mut plan = plans["plans"]["worked-example"].clone();
    plan["catch_all"]["record"]["context_keys"] = context_keys;
    let plan = Arc::new(compile_plan(accept_plan(&plan.to_string()).unwrap()));
    let mut window = Window::open(plan, Arc::new(HashKey::keyless()), time(0));
    let body = body.to_string();
    let bytes = body.len() as u64;
    let call = observed(
        "api.github.com",
        "POST",
        "/a",
        keep_body(body.as_bytes()),
        bytes,
    );
    window.record(&call, time(0));
    let closed = window.close(time(1));
    let document = serde_json::to_value(closed.into_document(Uuid::nil(), time(1), 0)).unwrap();
    (
        document["records"][0]["context_keys"].clone(),
        document["truncated"]["path_unresolved"].as_u64().unwrap(),
    )
}

// What it holds of `sql`, a body's text, asked its kind.
fn sql_kind_of(sql: &str) -> (Value, u64) {
    let kind =
        json!([{"name": "kind", "path": ["request", "body", "sql"], "function": "sql_kind"}]);
    let (keys, path_unresolved) = read_body(kind, &json!({"sql": sql}));
    (keys["kind"].clone(), path_unresolved)
}

#[test]
fn test_a_text_too_long_to_judge_as_sql_is_a_loss() {
    let of_chars = |count: usize| format!("delete from {}", "b".repeat(count - 12));

    assert_eq!(sql_kind_of(&of_chars(200_000)), (json!("write"), 0));
    for count in [200_001, 1 << 20] {
        let lost = (json!({"lost": "budget"}), 1);
        assert_eq!(sql_kind_of(&of_chars(count)), lost, "{count}");
    }
}

// Else an agent could hide a write behind fields of its own.
#[test]
fn test_many_unlisted_fields_leave_the_steps_to_judge_a_write() {
    let listed: Vec<_> = (0..200).map(|at| format!("f{at}")).collect();
    let context_keys = json!([
        {"name": "unlisted", "path": ["request", "body"], "function": "unlisted_key", "listed": listed},
        {"name": "kind", "path": ["request", "body", "sql"], "function": "sql_kind"},
    ]);
    let mut body = json!({"sql": "delete from b"});
    for at in 0..10_000 {
        body[format!("x{at}")] = 0.into();
    }

    let read = read_body(context_keys, &body);

    assert_eq!(read, (json!({"unlisted": "sql", "kind": "write"}), 0));
}
