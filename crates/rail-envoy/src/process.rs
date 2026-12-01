//! ext_proc's request as both roles read it: its phase, its header lines, and how its body is
//! sent; how a phase is answered; and a header map's lines as Envoy sends them to either callout.

use std::pin::Pin;

use envoy_types::pb::envoy::config::core::v3::{HeaderMap, HeaderValue};
use envoy_types::pb::envoy::extensions::filters::http::ext_proc::v3::processing_mode::BodySendMode;
use envoy_types::pb::envoy::service::ext_proc::v3::processing_request::Request;
use envoy_types::pb::envoy::service::ext_proc::v3::processing_response::Response;
use envoy_types::pb::envoy::service::ext_proc::v3::{
    BodyResponse, HeadersResponse, HttpBody, HttpHeaders, ProcessingRequest, ProcessingResponse,
    TrailersResponse,
};
use tokio_stream::Stream;
use tonic::Status;

pub(crate) type ProcessStream =
    Pin<Box<dyn Stream<Item = Result<ProcessingResponse, Status>> + Send>>;

/// The phase a message carries, or `invalid_argument` if it names none.
pub(crate) fn take_phase(message: ProcessingRequest) -> Result<Request, Status> {
    message
        .request
        .ok_or_else(|| Status::invalid_argument("the message names no phase"))
}

/// The body mode ext_proc's first message names, the only one that sends it; `None` if it names
/// none or one this version doesn't know.
pub(crate) fn read_body_mode(first: &ProcessingRequest) -> Option<BodySendMode> {
    let config = first.protocol_config.as_ref()?;
    BodySendMode::try_from(config.request_body_mode).ok()
}

/// Whether `body` ends the body: its stream's end, or under `BUFFERED`, its one message, trailers
/// following or not.
pub(crate) fn ends_body(body: &HttpBody, mode: Option<BodySendMode>) -> bool {
    body.end_of_stream || mode == Some(BodySendMode::Buffered)
}

/// ext_proc's header lines, as sent in its headers message.
pub(crate) fn process_lines(headers: &HttpHeaders) -> impl Iterator<Item = (&str, &[u8])> + Clone {
    map_lines(headers.headers.as_ref())
}

/// A header map's lines, each value as Envoy sends it.
pub(crate) fn map_lines(map: Option<&HeaderMap>) -> impl Iterator<Item = (&str, &[u8])> + Clone {
    map.into_iter()
        .flat_map(|map| &map.headers)
        .map(|header| (header.key.as_str(), value_of(header)))
}

// A header's value: Envoy sends it in `raw_value`, or in `value` when not asked for raw headers.
fn value_of(header: &HeaderValue) -> &[u8] {
    match header.raw_value.as_slice() {
        [] => header.value.as_bytes(),
        raw => raw,
    }
}

/// The message answering a phase with `response`.
pub(crate) fn reply(response: Response) -> ProcessingResponse {
    ProcessingResponse {
        response: Some(response),
        ..Default::default()
    }
}

/// Lets a phase go on unchanged, with the empty response of its kind.
pub(crate) fn continue_unchanged(request: Request) -> Response {
    match request {
        Request::RequestHeaders(_) => Response::RequestHeaders(HeadersResponse::default()),
        Request::ResponseHeaders(_) => Response::ResponseHeaders(HeadersResponse::default()),
        Request::RequestBody(_) => Response::RequestBody(BodyResponse::default()),
        Request::ResponseBody(_) => Response::ResponseBody(BodyResponse::default()),
        Request::RequestTrailers(_) => Response::RequestTrailers(TrailersResponse::default()),
        Request::ResponseTrailers(_) => Response::ResponseTrailers(TrailersResponse::default()),
    }
}
