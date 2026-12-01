//! ext_proc's request as both roles read it: its header lines, and how its body is sent.

use envoy_types::pb::envoy::extensions::filters::http::ext_proc::v3::processing_mode::BodySendMode;
use envoy_types::pb::envoy::service::ext_proc::v3::{HttpBody, HttpHeaders, ProcessingRequest};

use crate::headers::value_of;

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
    headers
        .headers
        .iter()
        .flat_map(|map| &map.headers)
        .map(|header| (header.key.as_str(), value_of(header)))
}
