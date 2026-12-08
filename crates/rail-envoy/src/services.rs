use std::sync::Arc;

use envoy_types::ext_authz::v3::pb::{Authorization, CheckRequest, CheckResponse, OkHttpResponse};
use envoy_types::pb::envoy::service::ext_proc::v3::external_processor_server::ExternalProcessor;
use envoy_types::pb::envoy::service::ext_proc::v3::processing_request::Request;
use envoy_types::pb::envoy::service::ext_proc::v3::processing_response::Response;
use envoy_types::pb::envoy::service::ext_proc::v3::{
    CommonResponse, HeaderMutation, HeadersResponse, ProcessingRequest,
};
use rail_runtime::{
    ProtectedHosts, Proxy, Route, TicketHolder, XRailHeader, XRailHeaders, read_authority,
};
use tokio_stream::StreamExt;
use tonic::{Status, Streaming};

use crate::capture::{StreamCapture, hand_over};
use crate::check::{allow, check_lines, take_http};
use crate::process::{
    ProcessStream, continue_unchanged, process_lines, read_body_mode, reply, take_phase,
};
use crate::xrail::{as_raw_value, as_value};

/// Both callouts, which change a request alike: one clone serves each.
#[derive(Clone)]
pub struct Callouts {
    /// Its tickets and where calls are handed over, when Rail Center is used.
    pub proxy: Option<Proxy>,
    pub protected_hosts: Arc<ProtectedHosts>,
}

/// ext_authz: allows every request, with its x-rail headers and, to a protected host, its route;
/// with a capture plan applied, hands the call to capture.
#[tonic::async_trait]
impl Authorization for Callouts {
    async fn check(
        &self,
        request: tonic::Request<CheckRequest>,
    ) -> Result<tonic::Response<CheckResponse>, Status> {
        let owned = take_http(request);
        let lines = owned.iter().flat_map(check_lines);
        let tickets = self.proxy.as_ref().map(|proxy| &*proxy.tickets);
        let headers = decide("ext_authz", lines, tickets, &self.protected_hosts);
        if let (Some(proxy), Some(http)) = (&self.proxy, owned) {
            hand_over(&proxy.capture, http);
        }
        Ok(tonic::Response::new(allow(OkHttpResponse {
            headers: as_value(&headers),
            headers_to_remove: headers.remove,
            ..Default::default()
        })))
    }
}

/// ext_proc: lets every phase continue, changing the request's headers as ext_authz does; with a
/// capture plan applied at its headers, hands the call to capture once its body is sent, or at its
/// headers when none will be kept.
#[tonic::async_trait]
impl ExternalProcessor for Callouts {
    type ProcessStream = ProcessStream;

    async fn process(
        &self,
        request: tonic::Request<Streaming<ProcessingRequest>>,
    ) -> Result<tonic::Response<ProcessStream>, Status> {
        let tickets = self.proxy.as_ref().map(|proxy| Arc::clone(&proxy.tickets));
        let protected_hosts = Arc::clone(&self.protected_hosts);
        // Taken at the first message, which names the body mode.
        let mut sender = self.proxy.as_ref().map(|proxy| proxy.capture.clone());
        let mut capture = None;
        let replies = request.into_inner().map(move |message| {
            let message = message?;
            if let Some(sender) = sender.take() {
                capture = Some(StreamCapture::new(sender, read_body_mode(&message)));
            }
            let mut request = take_phase(message)?;
            if let Some(capture) = &mut capture {
                capture.on(&mut request);
            }
            Ok(reply(continue_after(
                request,
                tickets.as_deref(),
                &protected_hosts,
            )))
        });
        Ok(tonic::Response::new(Box::pin(replies)))
    }
}

// Each phase gets its own kind of response (full-duplex bodies, never asked for, would need more).
fn continue_after(
    request: Request,
    tickets: Option<&TicketHolder>,
    protected_hosts: &ProtectedHosts,
) -> Response {
    match request {
        Request::RequestHeaders(request) => {
            let lines = process_lines(&request);
            let headers = decide("ext_proc", lines, tickets, protected_hosts);
            Response::RequestHeaders(HeadersResponse {
                response: Some(CommonResponse {
                    header_mutation: Some(HeaderMutation {
                        set_headers: as_raw_value(&headers),
                        remove_headers: headers.remove,
                    }),
                    // The route is picked again, from `x-rail-upstream` as set or removed.
                    clear_route_cache: true,
                    ..Default::default()
                }),
            })
        }
        other => continue_unchanged(other),
    }
}

// The x-rail headers a request gets, from its header lines as capture reads them.
fn decide<'a>(
    callout: &'static str,
    lines: impl Iterator<Item = (&'a str, &'a [u8])> + Clone,
    tickets: Option<&TicketHolder>,
    protected_hosts: &ProtectedHosts,
) -> XRailHeaders {
    let authority = read_authority(lines.clone());
    let ticket = tickets.map(TicketHolder::current);
    let names = lines.map(|(name, _)| name);
    let headers = XRailHeaders::of(ticket, authority, protected_hosts, names);
    log_request(callout, authority, &headers);
    headers
}

// What a request gets, and never its ticket; one line per request, so at DEBUG.
fn log_request(callout: &'static str, authority: &str, headers: &XRailHeaders) {
    let status = match &headers.set {
        Some(XRailHeader::Status(reason)) => Some(*reason),
        _ => None,
    };
    tracing::debug!(
        callout,
        authority,
        set = headers.set.as_ref().map(XRailHeader::name),
        status,
        upstream = headers.route.as_ref().map(Route::upstream),
        connect = headers.route.as_ref().map(|route| route.authority.as_str()),
        removed = %headers.remove.join(","),
        "request headers decided"
    );
}
