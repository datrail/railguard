use std::collections::HashMap;
use std::sync::Arc;

use envoy_types::ext_authz::v3::pb::{Authorization, CheckRequest, HttpResponse};
use envoy_types::pb::envoy::config::core::v3::{HeaderMap, HeaderValue, HeaderValueOption};
use envoy_types::pb::envoy::service::auth::v3::AttributeContext;
use envoy_types::pb::envoy::service::auth::v3::attribute_context::{HttpRequest, Request};
use envoy_types::pb::envoy::service::auth::v3::authorization_client::AuthorizationClient;
use envoy_types::pb::envoy::service::ext_proc::v3::external_processor_client::ExternalProcessorClient;
use envoy_types::pb::envoy::service::ext_proc::v3::processing_request::Request as Phase;
use envoy_types::pb::envoy::service::ext_proc::v3::processing_response::Response;
use envoy_types::pb::envoy::service::ext_proc::v3::{
    BodyResponse, HeadersResponse, HttpBody, HttpHeaders, HttpTrailers, ProcessingRequest,
    TrailersResponse,
};
use rail_envoy::Callouts;
use tonic::transport::Endpoint;

use rail_test_support::protect;

use crate::common::{TempSocket, serve_ext_proc, start_serving};

// Each header's name and value, from `value` or `raw_value`, whichever is set.
fn read_set(options: &[HeaderValueOption]) -> Vec<(String, String)> {
    options
        .iter()
        .map(|option| {
            let header = option.header.as_ref().unwrap();
            let raw = String::from_utf8(header.raw_value.clone()).unwrap();
            (header.key.clone(), format!("{}{raw}", header.value))
        })
        .collect()
}

fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
    expected
        .iter()
        .map(|&(name, value)| (name.to_owned(), value.to_owned()))
        .collect()
}

// With `authority` as a header line too, where given.
async fn check(
    host: &str,
    authority: Option<&str>,
    protected: &str,
) -> (Vec<(String, String)>, Vec<String>) {
    let allow = Callouts {
        proxy: None,
        protected_hosts: Arc::new(protect(protected)),
    };
    let lines = [("x-rail-upstream", "plain"), ("accept", "*/*")];
    let headers: HashMap<String, String> = lines
        .into_iter()
        .chain(authority.map(|authority| (":authority", authority)))
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect();
    let request = CheckRequest {
        attributes: Some(AttributeContext {
            request: Some(Request {
                http: Some(HttpRequest {
                    host: host.to_owned(),
                    headers,
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        }),
    };
    let response = allow
        .check(tonic::Request::new(request))
        .await
        .unwrap()
        .into_inner();
    let Some(HttpResponse::OkResponse(ok)) = response.http_response else {
        panic!("not allowed: {response:?}");
    };
    // ext_authz reads `value`.
    assert!(ok.headers.iter().all(|option| {
        option
            .header
            .as_ref()
            .is_some_and(|header| header.raw_value.is_empty())
    }));
    (read_set(&ok.headers), ok.headers_to_remove)
}

#[tokio::test]
async fn ext_authz_routes_a_protected_host_from_its_host() {
    let (set, remove) = check("MCP.example.com:9443", None, "mcp.example.com").await;

    assert_eq!(
        set,
        pairs(&[
            ("x-rail-upstream", "tls"),
            (":authority", "mcp.example.com:9443")
        ])
    );
    assert_eq!(remove, ["x-rail", "x-rail-status"]);
}

#[tokio::test]
async fn ext_authz_leaves_an_unprotected_host_unrouted() {
    let (set, remove) = check("open.example.com", None, "mcp.example.com").await;

    assert!(set.is_empty());
    assert_eq!(remove, ["x-rail", "x-rail-status", "x-rail-upstream"]);
}

// The lines' own `:authority` routes the request, before the `host` field, as capture reads it.
#[tokio::test]
async fn ext_authz_routes_from_a_header_lines_authority_first() {
    let (set, _) = check(
        "open.example.com",
        Some("mcp.example.com"),
        "mcp.example.com",
    )
    .await;

    assert_eq!(
        set,
        pairs(&[
            ("x-rail-upstream", "tls"),
            (":authority", "mcp.example.com")
        ])
    );
}

// Each phase's reply from a served ext_proc, the phases sent on one stream as Envoy sends them.
async fn send(phases: Vec<Phase>, protected: &str) -> Vec<Response> {
    let callouts = Callouts {
        proxy: None,
        protected_hosts: Arc::new(protect(protected)),
    };
    let (_socket, channel) = serve_ext_proc("ext-proc", callouts).await;
    let requests = phases.into_iter().map(|phase| ProcessingRequest {
        request: Some(phase),
        ..Default::default()
    });
    let mut replies = ExternalProcessorClient::new(channel)
        .process(tokio_stream::iter(requests.collect::<Vec<_>>()))
        .await
        .unwrap()
        .into_inner();
    let mut responses = Vec::new();
    while let Some(reply) = replies.message().await.unwrap() {
        responses.push(reply.response.unwrap());
    }
    responses
}

// One headers message, and the headers it sets and removes.
async fn process(authority: HeaderValue, protected: &str) -> (Vec<(String, String)>, Vec<String>) {
    let phase = Phase::RequestHeaders(HttpHeaders {
        headers: Some(HeaderMap {
            headers: vec![
                authority,
                HeaderValue {
                    key: "x-rail-upstream".to_owned(),
                    raw_value: b"tls".to_vec(),
                    ..Default::default()
                },
            ],
        }),
        ..Default::default()
    });
    let [Response::RequestHeaders(response)] = &send(vec![phase], protected).await[..] else {
        panic!("not one headers response");
    };
    let response = response.clone();
    let common = response.response.unwrap();
    assert!(common.clear_route_cache);
    let mutation = common.header_mutation.unwrap();
    // ext_proc reads `raw_value`.
    assert!(mutation.set_headers.iter().all(|option| {
        option
            .header
            .as_ref()
            .is_some_and(|header| header.value.is_empty())
    }));
    (read_set(&mutation.set_headers), mutation.remove_headers)
}

#[tokio::test]
async fn ext_proc_routes_a_protected_host_from_its_authority() {
    for authority in [
        HeaderValue {
            key: ":authority".to_owned(),
            raw_value: b"gw.internal".to_vec(),
            ..Default::default()
        },
        HeaderValue {
            key: ":authority".to_owned(),
            value: "gw.internal".to_owned(),
            ..Default::default()
        },
    ] {
        let (set, remove) = process(authority, "http://gw.internal:8080").await;

        assert_eq!(
            set,
            pairs(&[
                ("x-rail-upstream", "plain"),
                (":authority", "gw.internal:8080")
            ])
        );
        assert_eq!(remove, ["x-rail", "x-rail-status"]);
    }
}

#[tokio::test]
async fn ext_proc_removes_the_agents_route_to_an_unprotected_host() {
    let authority = HeaderValue {
        key: ":authority".to_owned(),
        raw_value: b"open.example.com".to_vec(),
        ..Default::default()
    };

    let (set, remove) = process(authority, "gw.internal").await;

    assert!(set.is_empty());
    assert_eq!(remove, ["x-rail", "x-rail-status", "x-rail-upstream"]);
}

#[tokio::test]
async fn ext_proc_lets_every_other_phase_through_unchanged() {
    let phases = vec![
        Phase::ResponseHeaders(HttpHeaders::default()),
        Phase::RequestBody(HttpBody::default()),
        Phase::ResponseBody(HttpBody::default()),
        Phase::RequestTrailers(HttpTrailers::default()),
        Phase::ResponseTrailers(HttpTrailers::default()),
    ];

    let responses = send(phases, "mcp.example.com").await;

    assert_eq!(
        responses,
        [
            Response::ResponseHeaders(HeadersResponse::default()),
            Response::RequestBody(BodyResponse::default()),
            Response::ResponseBody(BodyResponse::default()),
            Response::RequestTrailers(TrailersResponse::default()),
            Response::ResponseTrailers(TrailersResponse::default()),
        ]
    );
}

#[tokio::test]
async fn ext_proc_refuses_a_message_naming_no_phase() {
    let callouts = Callouts {
        proxy: None,
        protected_hosts: Arc::new(protect("mcp.example.com")),
    };
    let (_socket, channel) = serve_ext_proc("ext-proc-no-phase", callouts).await;

    let mut replies = ExternalProcessorClient::new(channel)
        .process(tokio_stream::iter([ProcessingRequest::default()]))
        .await
        .unwrap()
        .into_inner();

    let status = replies.message().await.unwrap_err();
    assert_eq!(status.code(), tonic::Code::InvalidArgument);
}

// As served by the binary, whose limit is `RAIL_CALLOUT_GRPC_MAX_MESSAGE_MB`, 16 by default.
#[tokio::test(flavor = "multi_thread")]
async fn ext_proc_reads_a_body_past_grpcs_own_4_mib_default() {
    let socket = TempSocket::new("large-body");
    let _server = tokio::task::block_in_place(|| start_serving(&socket.path));
    let channel = Endpoint::from_shared(format!("unix:{}", socket.path.display()))
        .unwrap()
        .connect()
        .await
        .unwrap();
    let body = HttpBody {
        body: vec![b' '; 5 * 1024 * 1024],
        end_of_stream: true,
        ..Default::default()
    };
    let requests = [Phase::RequestBody(body)].map(|phase| ProcessingRequest {
        request: Some(phase),
        ..Default::default()
    });

    let mut replies = ExternalProcessorClient::new(channel)
        .process(tokio_stream::iter(requests))
        .await
        .unwrap()
        .into_inner();

    let reply = replies.message().await.unwrap().unwrap();
    assert_eq!(
        reply.response,
        Some(Response::RequestBody(BodyResponse::default()))
    );
}

// As served by the binary, whose limit is `RAIL_CALLOUT_GRPC_MAX_MESSAGE_MB`, 16 by default.
#[tokio::test(flavor = "multi_thread")]
async fn ext_authz_reads_a_request_past_grpcs_own_4_mib_default() {
    let socket = TempSocket::new("large-check");
    let _server = tokio::task::block_in_place(|| start_serving(&socket.path));
    let channel = Endpoint::from_shared(format!("unix:{}", socket.path.display()))
        .unwrap()
        .connect()
        .await
        .unwrap();
    let request = CheckRequest {
        attributes: Some(AttributeContext {
            request: Some(Request {
                http: Some(HttpRequest {
                    raw_body: vec![b' '; 5 * 1024 * 1024],
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        }),
    };

    let response = AuthorizationClient::new(channel)
        .check(request)
        .await
        .unwrap()
        .into_inner();

    assert!(matches!(
        response.http_response,
        Some(HttpResponse::OkResponse(_))
    ));
}
