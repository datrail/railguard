//! The proxy's capture, started as the binary starts it, and by the binary, against a stub Rail
//! Center serving a capture plan, its ext_authz and ext_proc called as Envoy calls them.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use envoy_types::ext_authz::v3::pb::{Authorization, CheckRequest};
use envoy_types::pb::envoy::config::core::v3::{HeaderMap, HeaderValue};
use envoy_types::pb::envoy::extensions::filters::http::ext_proc::v3::processing_mode::BodySendMode;
use envoy_types::pb::envoy::service::auth::v3::AttributeContext;
use envoy_types::pb::envoy::service::auth::v3::attribute_context::{HttpRequest, Request};
use envoy_types::pb::envoy::service::auth::v3::authorization_client::AuthorizationClient;
use envoy_types::pb::envoy::service::ext_proc::v3::external_processor_client::ExternalProcessorClient;
use envoy_types::pb::envoy::service::ext_proc::v3::processing_request::Request as Phase;
use envoy_types::pb::envoy::service::ext_proc::v3::{
    HttpBody, HttpHeaders, HttpTrailers, ProcessingRequest, ProtocolConfiguration,
};
use rail_envoy::{Callouts, ProxyConfig};
use rail_runtime::{Proxy, RoleStop, start_proxy};
use rail_test_support::{RailCenter, protect};
use serde_json::Value;
use tonic::transport::{Channel, Endpoint};

use crate::common::{TempSocket, rail_envoy, serve, serve_ext_proc};

const PLANS: &str = include_str!("../../../vectors/capture/plan.json");

// The plan vectors' base plan: `e1` takes a `create_or_update_file` call to GitHub's `/mcp`, its
// record keyed by the repository; its windows a day long, so a run straddles two only at midnight
// UTC.
fn worked_example() -> &'static str {
    let vectors: Value = serde_json::from_str(PLANS).unwrap();
    let mut plan = vectors["plan"].clone();
    plan["window_seconds"] = Value::from(86_400);
    Box::leak(plan.to_string().into_boxed_str())
}

fn mcp_call(repo: &str, content: &str) -> Vec<u8> {
    serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "create_or_update_file",
            "arguments": {"repo": repo, "content": content},
        },
    })
    .to_string()
    .into_bytes()
}

// The worked example's agent's settings, against `url`, with a 2 MiB cap.
fn settings(url: &str) -> [(&str, &str); 7] {
    [
        ("RAIL_DISABLED", "false"),
        ("RAIL_CENTER_URL", url),
        ("RAIL_CENTER_ALLOW_HTTP", "true"),
        ("RAIL_HOST_ID", "host-7f3c"),
        ("RAIL_SANDBOX_NAME", "agent-finretail"),
        ("RAIL_PROXY_PROTECTED_HOSTS", "mcp.example.com"),
        ("RAIL_MAX_BODY_MB", "2"),
    ]
}

// Published here, so never one to deploy.
const HASH_KEY: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";

// The proxy for the worked example's agent, against `rail_center`, as its settings start it.
fn start(rail_center: &RailCenter) -> (Proxy, RoleStop) {
    let url = rail_center.url();
    let mut pairs = settings(&url).to_vec();
    pairs.push(("RAIL_EXT_SOCKET", "/run/rail/ext.sock"));
    pairs.push(("RAIL_KEYED_HASH_KEY", HASH_KEY));
    let (config, _) = rail_test_support::read(&pairs, ProxyConfig::read).unwrap();
    start_proxy(config.rail_center.unwrap(), config.server.max_body_bytes).unwrap()
}

// A POST of `sent` to GitHub's `/mcp`, as Envoy sends it with `pack_as_bytes`, declaring
// `Content-Length` as `declared`, if any.
fn post(sent: &[u8], declared: Option<usize>) -> HttpRequest {
    let headers: HashMap<String, String> = declared
        .map(|length| ("content-length".to_owned(), length.to_string()))
        .into_iter()
        .collect();
    HttpRequest {
        method: "POST".to_owned(),
        path: "/mcp".to_owned(),
        host: "api.github.com".to_owned(),
        headers,
        raw_body: sent.to_vec(),
        size: i64::try_from(sent.len()).unwrap(),
        ..Default::default()
    }
}

async fn check(callouts: &Callouts, http: HttpRequest) {
    let request = CheckRequest {
        attributes: Some(AttributeContext {
            request: Some(Request {
                http: Some(http),
                ..Default::default()
            }),
            ..Default::default()
        }),
    };
    callouts.check(tonic::Request::new(request)).await.unwrap();
}

const MIB: usize = 1024 * 1024;

#[tokio::test(flavor = "multi_thread")]
async fn ext_authz_calls_are_counted_and_their_window_sent_when_stopped() {
    let rail_center = RailCenter::start_with_plan(worked_example()).await;
    let (proxy, stop) = start(&rail_center);
    // A call is handed over only once the plan is held.
    tokio::task::block_in_place(|| rail_test_support::wait_until(|| proxy.capture.is_capturing()));
    let callouts = Callouts {
        proxy: Some(proxy),
        protected_hosts: Arc::new(protect("mcp.example.com")),
    };
    let whole = mcp_call("docs", "x");

    check(&callouts, post(&whole, Some(whole.len()))).await;
    // Sent as text, without `pack_as_bytes`.
    let as_text = HttpRequest {
        raw_body: Vec::new(),
        body: String::from_utf8(whole.clone()).unwrap(),
        ..post(&whole, Some(whole.len()))
    };
    check(&callouts, as_text).await;
    // Empty, of a size Envoy knows is 0: read, so not counted.
    check(&callouts, post(b"", None)).await;
    // Cut short of a `Content-Length` sent raw in `header_map`.
    let raw_length = HeaderMap {
        headers: vec![HeaderValue {
            key: "content-length".to_owned(),
            raw_value: whole.len().to_string().into_bytes(),
            ..Default::default()
        }],
    };
    let in_header_map = HttpRequest {
        header_map: Some(raw_length),
        ..post(&whole[..10], None)
    };
    check(&callouts, in_header_map).await;
    // As the binary stops it, once its server has drained.
    tokio::task::spawn_blocking(move || stop.stop())
        .await
        .unwrap();

    let documents = documents(&rail_center);
    let [document] = documents.as_slice() else {
        panic!("{documents:?}");
    };
    let records = document["records"].as_array().unwrap();
    let e1 = |destination: &str| {
        records
            .iter()
            .find(|record| record["context_keys"]["destination"] == destination)
            .unwrap_or_else(|| panic!("{document}"))
    };
    assert_eq!(e1("docs")["entry_id"], "e1");
    assert_eq!(e1("docs")["measures"]["call_count"], 2);
    assert_eq!(e1("docs")["measures"]["request_bytes"], 2 * whole.len());
    let unread = &document["truncated"]["body_unread"];
    assert_eq!(
        (&unread["not_sent"], &unread["cut_short"]),
        (&Value::from(0), &Value::from(1)),
        "{document}"
    );
}

// A POST to GitHub's `/mcp` as ext_proc sends its headers, declaring `Content-Length` as
// `declared`, if any, and ending the stream if `ended`.
fn headers(declared: Option<usize>, ended: bool) -> Phase {
    let header = |key: &str, value: &str| HeaderValue {
        key: key.to_owned(),
        raw_value: value.as_bytes().to_vec(),
        ..Default::default()
    };
    let mut sent = vec![
        header(":authority", "api.github.com"),
        header(":method", "POST"),
        header(":path", "/mcp"),
    ];
    sent.extend(declared.map(|length| header("content-length", &length.to_string())));
    Phase::RequestHeaders(HttpHeaders {
        headers: Some(HeaderMap { headers: sent }),
        end_of_stream: ended,
        ..Default::default()
    })
}

fn body(sent: &[u8], ended: bool) -> Phase {
    Phase::RequestBody(HttpBody {
        body: sent.to_vec(),
        end_of_stream: ended,
        ..Default::default()
    })
}

// One stream's phases as Envoy sends them, its first message naming `mode`, if any; returns once
// the stream has ended.
async fn process(channel: &Channel, mode: Option<BodySendMode>, phases: Vec<Phase>) {
    let config = mode.map(|mode| ProtocolConfiguration {
        request_body_mode: mode.into(),
        ..Default::default()
    });
    let messages: Vec<ProcessingRequest> = phases
        .into_iter()
        .enumerate()
        .map(|(index, phase)| ProcessingRequest {
            request: Some(phase),
            protocol_config: config.filter(|_| index == 0),
            ..Default::default()
        })
        .collect();
    let mut replies = ExternalProcessorClient::new(channel.clone())
        .process(tokio_stream::iter(messages))
        .await
        .unwrap()
        .into_inner();
    while replies.message().await.unwrap().is_some() {}
}

#[tokio::test(flavor = "multi_thread")]
async fn ext_proc_calls_are_kept_from_their_buffered_body() {
    let rail_center = RailCenter::start_with_plan(worked_example()).await;
    let (proxy, stop) = start(&rail_center);
    tokio::task::block_in_place(|| rail_test_support::wait_until(|| proxy.capture.is_capturing()));
    let callouts = Callouts {
        proxy: Some(proxy),
        protected_hosts: Arc::new(protect("mcp.example.com")),
    };
    let (_socket, channel) = serve_ext_proc("ext-proc-capture", callouts).await;
    let whole = mcp_call("docs", "x");
    let partial = Some(BodySendMode::BufferedPartial);
    let buffered = Some(BodySendMode::Buffered);
    let sized = || headers(Some(whole.len()), false);

    // Ended before its body, handed over when the server drops its stream: first, so well before
    // capture stops.
    process(&channel, buffered, vec![sized()]).await;
    // Partial, chunked, its message ending the stream: whole.
    let ended = body(&whole, true);
    process(&channel, partial, vec![headers(None, false), ended]).await;
    // Buffered, the one message is the whole body, though it doesn't end the stream, as when
    // trailers follow.
    let trailed = body(&whole, false);
    process(&channel, buffered, vec![headers(None, false), trailed]).await;
    // An empty body, ending the stream at its headers, or at its trailers: counted, its body read.
    process(&channel, partial, vec![headers(Some(0), true)]).await;
    let trailers = Phase::RequestTrailers(HttpTrailers::default());
    process(&channel, buffered, vec![headers(None, false), trailers]).await;
    // Partial, chunked, not ending the stream: cut short.
    let chunked = body(&mcp_call("chunked", "x"), false);
    process(&channel, partial, vec![headers(None, false), chunked]).await;
    // Not sent: `NONE`, as when no mode is named, and a streamed mode, whose body isn't kept.
    process(&channel, None, vec![sized()]).await;
    let streamed = Some(BodySendMode::Streamed);
    let chunk = body(&whole, true);
    process(&channel, streamed, vec![sized(), chunk]).await;
    tokio::task::spawn_blocking(move || stop.stop())
        .await
        .unwrap();

    let documents = documents(&rail_center);
    let [document] = documents.as_slice() else {
        panic!("{documents:?}");
    };
    let records = document["records"].as_array().unwrap();
    let docs = records
        .iter()
        .find(|record| record["context_keys"]["destination"] == "docs")
        .unwrap_or_else(|| panic!("{document}"));
    assert_eq!(docs["measures"]["call_count"], 2);
    assert_eq!(docs["measures"]["request_bytes"], 2 * whole.len());
    let calls: u64 = records
        .iter()
        .map(|record| record["measures"]["call_count"].as_u64().unwrap())
        .sum();
    assert_eq!(calls, 8, "{document}");
    let unread = &document["truncated"]["body_unread"];
    assert_eq!(
        (&unread["not_sent"], &unread["cut_short"]),
        (&Value::from(2), &Value::from(2)),
        "{document}"
    );
}

// The header lines a callout is sent, kept for the plan's keys, whichever callout sends them; hashed
// under the key set, which the document names.
#[tokio::test(flavor = "multi_thread")]
async fn both_callouts_calls_keep_the_facts_of_their_headers() {
    let mut plan: Value = serde_json::from_str(worked_example()).unwrap();
    plan["schema_version"] = "1.1".into();
    plan["entries"][0]["record"]["context_keys"] = serde_json::json!([
        {"name": "session", "path": ["request", "headers", "mcp-session-id"], "function": "keyed_hash"},
        {"name": "credential_sent", "path": ["request", "headers", "authorization"], "function": "is_set"},
    ]);
    let plan = Box::leak(plan.to_string().into_boxed_str());
    let rail_center = RailCenter::start_with_plan(plan).await;
    let (proxy, stop) = start(&rail_center);
    tokio::task::block_in_place(|| rail_test_support::wait_until(|| proxy.capture.is_capturing()));
    let callouts = Callouts {
        proxy: Some(proxy),
        protected_hosts: Arc::new(protect("mcp.example.com")),
    };
    let whole = mcp_call("docs", "x");

    let mut http = post(&whole, Some(whole.len()));
    let lines = [
        ("mcp-session-id", "session-1"),
        ("authorization", "Bearer x"),
    ];
    http.headers
        .extend(lines.map(|(name, value)| (name.to_owned(), value.to_owned())));
    check(&callouts, http).await;
    let (_socket, channel) = serve_ext_proc("ext-proc-headers", callouts).await;
    let mut phase = headers(Some(whole.len()), false);
    if let Phase::RequestHeaders(sent) = &mut phase {
        sent.headers.as_mut().unwrap().headers.push(HeaderValue {
            key: "mcp-session-id".to_owned(),
            raw_value: b"session-1".to_vec(),
            ..Default::default()
        });
    }
    let buffered = Some(BodySendMode::Buffered);
    process(&channel, buffered, vec![phase, body(&whole, true)]).await;
    tokio::task::spawn_blocking(move || stop.stop())
        .await
        .unwrap();

    let documents = documents(&rail_center);
    let [document] = documents.as_slice() else {
        panic!("{documents:?}");
    };
    // `HASH_KEY`'s, as OpenSSL's HMAC gives both.
    assert_eq!(document["keyed_hash_key_id"], "f8f0dd96");
    let mut kept: Vec<_> = document["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|record| {
            let keys = &record["context_keys"];
            assert_eq!(keys["session"], "f65997b7934de32d", "{document}");
            keys["credential_sent"].as_str().unwrap()
        })
        .collect();
    kept.sort_unstable();
    assert_eq!(kept, ["false", "true"], "{document}");
}

// Each call record document Rail Center was sent.
fn documents(rail_center: &RailCenter) -> Vec<Value> {
    let posted = rail_center.posted.lock().unwrap();
    posted
        .iter()
        .filter(|(line, _)| line.starts_with("POST /v1/call-records"))
        .map(|(_, body)| serde_json::from_slice(body).unwrap())
        .collect()
}

// The binary's own wiring: its cap, past the default and kept, the sender its ext_authz hands calls
// to, and the window sent at SIGTERM.
#[tokio::test(flavor = "multi_thread")]
async fn the_binary_captures_within_its_cap_and_sends_the_window_at_sigterm() {
    let rail_center = RailCenter::start_with_plan(worked_example()).await;
    let socket = TempSocket::new("capture");
    let mut command = rail_envoy(&socket.path);
    command.envs(settings(&rail_center.url()));
    let mut server = tokio::task::block_in_place(|| serve(command, &socket.path));
    tokio::task::block_in_place(|| server.wait_for_log("holding a capture plan"));
    let within = mcp_call("uploads", &"w".repeat(3 * MIB / 2));
    let past = mcp_call("uploads", &"p".repeat(3 * MIB));
    let channel = Endpoint::from_shared(format!("unix:{}", socket.path.display()))
        .unwrap()
        .connect()
        .await
        .unwrap();
    let mut client = AuthorizationClient::new(channel);
    for body in [&within, &past] {
        let request = CheckRequest {
            attributes: Some(AttributeContext {
                request: Some(Request {
                    http: Some(post(body, Some(body.len()))),
                    ..Default::default()
                }),
                ..Default::default()
            }),
        };
        client.check(request).await.unwrap();
    }

    server.terminate();

    assert_eq!(server.wait_for_exit(Duration::from_secs(5)), Some(Some(0)));
    let documents = documents(&rail_center);
    let [document] = documents.as_slice() else {
        panic!("{documents:?}");
    };
    assert_eq!(
        document["records"][0]["context_keys"]["destination"],
        "uploads"
    );
    assert_eq!(
        document["records"][0]["measures"]["request_bytes"],
        within.len()
    );
    assert_eq!(document["truncated"]["body_unread"]["past_cap"], 1);
}
