//! ext_authz's request as both roles read it: its header lines, its body, and how the body ended;
//! and how a request it allows is answered.

use envoy_types::ext_authz::v3::CheckResponseExt;
use envoy_types::ext_authz::v3::pb::{CheckRequest, CheckResponse, OkHttpResponse};
use envoy_types::pb::envoy::service::auth::v3::attribute_context::HttpRequest;
use rail_runtime::BodyEnding;
use tonic::Status;

use crate::process::map_lines;

// Set by Envoy when `allow_partial_message` cut the body at `max_request_bytes`.
const PARTIAL_BODY: &str = "x-envoy-auth-partial-body";

/// The HTTP request a check names, if it names one.
pub(crate) fn take_http(request: tonic::Request<CheckRequest>) -> Option<HttpRequest> {
    request.into_inner().attributes?.request?.http
}

/// ext_authz's header lines, in `headers`, or in `header_map` when Envoy is asked for raw headers;
/// then its `:authority` (sent as `host`), `:method` and `:path` fields: the gatherer reads the
/// first, so the lines' own win.
pub(crate) fn check_lines(http: &HttpRequest) -> impl Iterator<Item = (&str, &[u8])> + Clone {
    let fields = [
        (":authority", &http.host),
        (":method", &http.method),
        (":path", &http.path),
    ];
    http.headers
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_bytes()))
        .chain(map_lines(http.header_map.as_ref()))
        .chain(fields.map(|(name, value)| (name, value.as_bytes())))
}

/// ext_authz's body, moved out: `raw_body` with `pack_as_bytes`, `body` without; and how it ended.
pub(crate) fn take_body(http: &mut HttpRequest) -> (Vec<u8>, BodyEnding) {
    let partial = check_lines(http)
        .any(|(name, value)| name.eq_ignore_ascii_case(PARTIAL_BODY) && value == b"true");
    let body = if http.raw_body.is_empty() {
        std::mem::take(&mut http.body).into_bytes()
    } else {
        std::mem::take(&mut http.raw_body)
    };
    // A POST sends a body: none, of a size not known to be 0, is one Envoy wasn't asked to send.
    let ending = if body.is_empty() && http.method == "POST" && http.size != 0 {
        BodyEnding::NotSent
    } else if partial {
        BodyEnding::MayBeCut
    } else {
        BodyEnding::Whole
    };
    (body, ending)
}

/// The answer allowing a request, changed as `ok` says.
pub(crate) fn allow(ok: OkHttpResponse) -> CheckResponse {
    let mut response = CheckResponse::with_status(Status::ok(""));
    response.set_http_response(ok);
    response
}
