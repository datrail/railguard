//! The gateway role's callouts: each call it judges judged whole, any other passed on unjudged;
//! each forwarded without the agent's withheld headers, or refused with the gateway's status and
//! body.

use std::sync::Arc;

use envoy_types::ext_authz::v3::CheckResponseExt;
use envoy_types::ext_authz::v3::pb::{
    Authorization, CheckRequest, CheckResponse, DeniedHttpResponse, OkHttpResponse,
};
use envoy_types::pb::envoy::extensions::filters::http::ext_proc::v3::processing_mode::BodySendMode;
use envoy_types::pb::envoy::service::ext_proc::v3::body_mutation::Mutation;
use envoy_types::pb::envoy::service::ext_proc::v3::external_processor_server::ExternalProcessor;
use envoy_types::pb::envoy::service::ext_proc::v3::processing_request::Request;
use envoy_types::pb::envoy::service::ext_proc::v3::processing_response::Response;
use envoy_types::pb::envoy::service::ext_proc::v3::{
    BodyMutation, BodyResponse, CommonResponse, HeaderMutation, HeadersResponse, HttpBody,
    HttpHeaders, ImmediateResponse, ProcessingRequest, ProcessingResponse, StreamedBodyResponse,
    TrailersResponse,
};
use envoy_types::pb::envoy::r#type::v3::HttpStatus;
use rail_runtime::{
    Answer, BodyEnding, Gate, Gateway, Gathering, JudgedCall, log_at, withheld_headers,
};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tracing::Level;

use crate::check::{allow, check_lines, take_body, take_http};
use crate::process::{
    ProcessStream, continue_unchanged, ends_body, process_lines, read_body_mode, reply, take_phase,
};
use crate::xrail::{raw_value_option, value_option};
use tokio_stream::StreamExt;
use tonic::{Status, Streaming};

// Envoy recommends full-duplex chunks of at most 64 KiB; GCP's load balancer takes 128 kB.
const CHUNK_BYTES: usize = 64 * 1024;

/// Both callouts in the gateway role; with no gateway, Rail Center is disabled and every request
/// forwarded.
#[derive(Clone)]
pub(crate) struct GatewayCallouts {
    pub(crate) gateway: Option<Arc<Gateway>>,
    pub(crate) faults: Arc<ConfigFaults>,
}

/// Envoy configured so no call can be judged: met by every call, each said through its gate.
#[derive(Default)]
pub(crate) struct ConfigFaults {
    no_body: Gate,
    observability: Gate,
    body_mode: Gate,
    body_first: Gate,
}

/// ext_authz: judges a `POST` with the body Envoy sends (`with_request_body`); any other call goes
/// on unjudged.
#[tonic::async_trait]
impl Authorization for GatewayCallouts {
    async fn check(
        &self,
        request: tonic::Request<CheckRequest>,
    ) -> Result<tonic::Response<CheckResponse>, Status> {
        let mut http = take_http(request).unwrap_or_default();
        let removed = withheld_headers(check_lines(&http).map(|(name, _)| name));
        let answer = match &self.gateway {
            None => Answer::Forward,
            Some(gateway) => match gateway.gather(check_lines(&http)) {
                Gathering::Unjudged => Answer::Forward,
                Gathering::Judged(mut call) => {
                    let (body, ending) = take_body(&mut http);
                    if ending == BodyEnding::NotSent {
                        let said = self.faults.no_body.said(Level::ERROR);
                        log_at!(
                            said.level,
                            repeats = said.repeats,
                            "refused unjudged: Envoy sent no body; its ext_authz filter needs with_request_body"
                        );
                    }
                    call.adopt(body);
                    gateway.handle(call, ending).await.0
                }
            },
        };
        let response = match answer.refusal() {
            None => allow(OkHttpResponse {
                headers_to_remove: removed,
                ..Default::default()
            }),
            Some((status, body)) => {
                let mut response = CheckResponse::with_status(Status::permission_denied(""));
                response.set_http_response(DeniedHttpResponse {
                    status: Some(HttpStatus {
                        code: i32::from(status),
                    }),
                    headers: vec![value_option("content-type", "application/json")],
                    body: body.to_owned(),
                });
                response
            }
        };
        Ok(tonic::Response::new(response))
    }
}

/// ext_proc: gathers the headers and the whole body, then answers them in order, or refuses.
#[tonic::async_trait]
impl ExternalProcessor for GatewayCallouts {
    type ProcessStream = ProcessStream;

    async fn process(
        &self,
        request: tonic::Request<Streaming<ProcessingRequest>>,
    ) -> Result<tonic::Response<ProcessStream>, Status> {
        let mut inbound = request.into_inner();
        let (replies, outbound) = mpsc::channel(16);
        let gateway = self.gateway.clone();
        let faults = Arc::clone(&self.faults);
        // Several answers can follow one message, so they go through a channel.
        tokio::spawn(async move {
            // Ending the stream OK would tell Envoy to forward the request unjudged.
            let first = match inbound.next().await {
                Some(Ok(first)) => first,
                Some(Err(status)) => {
                    refuse_stream(&replies, status).await;
                    return;
                }
                None => return,
            };
            if first.observability_mode {
                let said = faults.observability.said(Level::ERROR);
                log_at!(
                    said.level,
                    repeats = said.repeats,
                    "ext_proc in observability mode: its answers are ignored, so nothing could be enforced"
                );
                let refused = Status::failed_precondition(
                    "rail-envoy's gateway enforces, so it can't run in observability mode",
                );
                let _ = replies.send(Err(refused)).await;
                return;
            }
            let mut exchange = Exchange {
                gateway,
                faults,
                mode: read_body_mode(&first),
                stage: Stage::Headers,
            };
            let mut messages = tokio_stream::once(Ok(first)).chain(inbound);
            let failed = loop {
                let message = match messages.next().await {
                    Some(Ok(message)) => message,
                    Some(Err(status)) => break Some(status),
                    None => break None,
                };
                let answers = match exchange.on(message).await {
                    Ok(answers) => answers,
                    Err(status) => {
                        let _ = replies.send(Err(status)).await;
                        return;
                    }
                };
                if send(&replies, answers).await.is_none() {
                    return;
                }
            };
            if matches!(exchange.stage, Stage::Headers | Stage::Gathering(_)) {
                let status = failed.unwrap_or_else(|| {
                    Status::aborted("the stream ended before its request was answered")
                });
                refuse_stream(&replies, status).await;
            }
        });
        Ok(tonic::Response::new(Box::pin(ReceiverStream::new(
            outbound,
        ))))
    }
}

type Replies = mpsc::Sender<Result<ProcessingResponse, Status>>;

// Ends the stream with an error, which Envoy fails closed on (`failure_mode_allow: false`).
async fn refuse_stream(replies: &Replies, status: Status) {
    tracing::warn!(error = %status, "refused unjudged: ext_proc's stream failed");
    let _ = replies.send(Err(status)).await;
}

// What one message is answered with: answers ready now, or a full-duplex request forwarded,
// whose body goes back a chunk at a time, so it's never copied whole.
enum Answers {
    Now(Vec<Response>),
    BodyBack {
        removed: Vec<String>,
        body: Vec<u8>,
        trailers: bool,
    },
}

// None once nobody reads the answers.
async fn send(replies: &Replies, answers: Answers) -> Option<()> {
    let send_one = |response| replies.send(Ok(reply(response)));
    match answers {
        Answers::Now(responses) => {
            for response in responses {
                send_one(response).await.ok()?;
            }
        }
        Answers::BodyBack {
            removed,
            body,
            trailers,
        } => {
            send_one(headers_response(removed)).await.ok()?;
            // With trailers, they end the stream; without, the last chunk does, even an empty one.
            let mut chunks: Vec<&[u8]> = body.chunks(CHUNK_BYTES).collect();
            if chunks.is_empty() && !trailers {
                chunks.push(&[]);
            }
            let last = chunks.len().saturating_sub(1);
            for (index, chunk) in chunks.into_iter().enumerate() {
                let chunk = StreamedBodyResponse {
                    body: chunk.to_vec(),
                    end_of_stream: !trailers && index == last,
                    ..Default::default()
                };
                send_one(streamed(chunk)).await.ok()?;
            }
            if trailers {
                send_one(Response::RequestTrailers(TrailersResponse::default()))
                    .await
                    .ok()?;
            }
        }
    }
    Some(())
}

// One request's stream: how Envoy sends its body, and where the request is.
struct Exchange {
    gateway: Option<Arc<Gateway>>,
    faults: Arc<ConfigFaults>,
    mode: Option<BodySendMode>,
    stage: Stage,
}

enum Stage {
    Headers,
    // Its headers held, its body growing, until it ends.
    Gathering(Box<Pending>),
    // Disabled, or a call it doesn't judge: every phase goes on as it came.
    Passing,
    // Answered whole, by a refusal or its last phase: later headers or body are ignored.
    Done,
}

struct Pending {
    gateway: Arc<Gateway>,
    removed: Vec<String>,
    call: JudgedCall,
}

impl Exchange {
    async fn on(&mut self, message: ProcessingRequest) -> Result<Answers, Status> {
        Ok(match take_phase(message)? {
            Request::RequestHeaders(headers) => self.on_headers(headers).await,
            Request::RequestBody(body) => self.on_body(body).await,
            Request::RequestTrailers(_) => self.on_trailers().await,
            response_phase => Answers::Now(vec![continue_unchanged(response_phase)]),
        })
    }

    async fn on_headers(&mut self, headers: HttpHeaders) -> Answers {
        if !matches!(self.stage, Stage::Headers) {
            return Answers::Now(Vec::new());
        }
        let sent = process_lines(&headers);
        let removed = withheld_headers(sent.clone().map(|(name, _)| name));
        let judged = self.gateway.clone().and_then(|gateway| {
            let call = gateway.gather(sent).judged()?;
            Some((gateway, call))
        });
        let Some((gateway, call)) = judged else {
            // Disabled, or a call it doesn't judge: nothing to gather.
            self.stage = Stage::Passing;
            return Answers::Now(vec![headers_response(removed)]);
        };
        let pending = Pending {
            call,
            gateway,
            removed,
        };
        if headers.end_of_stream {
            self.stage = Stage::Done;
            return judge(pending, EndedBy::Headers, self.mode).await;
        }
        match self.mode {
            Some(BodySendMode::Buffered) => {
                let answer = headers_response(pending.removed.clone());
                self.stage = Stage::Gathering(Box::new(pending));
                Answers::Now(vec![answer])
            }
            Some(BodySendMode::FullDuplexStreamed) => {
                self.stage = Stage::Gathering(Box::new(pending));
                Answers::Now(Vec::new())
            }
            mode => {
                let mode = mode.map_or("unknown", |mode| mode.as_str_name());
                let said = self.faults.body_mode.said(Level::ERROR);
                log_at!(
                    said.level,
                    mode,
                    repeats = said.repeats,
                    "refused unjudged: ext_proc must send the body BUFFERED or FULL_DUPLEX_STREAMED"
                );
                self.refuse(Answer::CannotApply)
            }
        }
    }

    async fn on_body(&mut self, body: HttpBody) -> Answers {
        match std::mem::replace(&mut self.stage, Stage::Done) {
            Stage::Done => Answers::Now(Vec::new()),
            Stage::Passing => {
                self.stage = Stage::Passing;
                Answers::Now(vec![pass_body(body, self.mode)])
            }
            Stage::Headers => {
                let said = self.faults.body_first.said(Level::ERROR);
                log_at!(
                    said.level,
                    repeats = said.repeats,
                    "refused unjudged: ext_proc sent a body before its headers"
                );
                self.refuse(Answer::CannotApply)
            }
            Stage::Gathering(mut pending) => {
                // Past the cap or the budget, it's refused as soon as it is.
                let ends = ends_body(&body, self.mode);
                let kept = pending.call.adopt(body.body);
                if kept && !ends {
                    self.stage = Stage::Gathering(pending);
                    return Answers::Now(Vec::new());
                }
                judge(*pending, EndedBy::Body, self.mode).await
            }
        }
    }

    // The trailers end a request still gathered: full duplex's body, or no body at all.
    async fn on_trailers(&mut self) -> Answers {
        match std::mem::replace(&mut self.stage, Stage::Done) {
            Stage::Gathering(pending) => judge(*pending, EndedBy::Trailers, self.mode).await,
            _ => Answers::Now(vec![Response::RequestTrailers(TrailersResponse::default())]),
        }
    }

    fn refuse(&mut self, answer: Answer) -> Answers {
        self.stage = Stage::Done;
        Answers::Now(vec![immediate(answer)])
    }
}

// The answers to every phase held, in order, or a refusal.
async fn judge(pending: Pending, ending: EndedBy, mode: Option<BodySendMode>) -> Answers {
    let Pending {
        gateway,
        removed,
        call,
    } = pending;
    let (answer, body) = gateway.handle(call, BodyEnding::Whole).await;
    if answer != Answer::Forward {
        return Answers::Now(vec![immediate(answer)]);
    }
    let full_duplex = mode == Some(BodySendMode::FullDuplexStreamed);
    match ending {
        EndedBy::Headers => Answers::Now(vec![headers_response(removed)]),
        EndedBy::Body | EndedBy::Trailers if full_duplex => Answers::BodyBack {
            removed,
            body,
            trailers: ending == EndedBy::Trailers,
        },
        // Buffered, its headers were answered when they came.
        EndedBy::Body => Answers::Now(vec![Response::RequestBody(BodyResponse::default())]),
        EndedBy::Trailers => {
            Answers::Now(vec![Response::RequestTrailers(TrailersResponse::default())])
        }
    }
}

// What ended the request: its headers, its last body chunk, or its trailers.
#[derive(Clone, Copy, PartialEq, Eq)]
enum EndedBy {
    Headers,
    Body,
    Trailers,
}

fn streamed(chunk: StreamedBodyResponse) -> Response {
    Response::RequestBody(BodyResponse {
        response: Some(CommonResponse {
            body_mutation: Some(BodyMutation {
                mutation: Some(Mutation::StreamedResponse(chunk)),
            }),
            ..Default::default()
        }),
    })
}

// With nothing gathered, a chunk goes on as it came: echoed in full duplex, else continued.
fn pass_body(body: HttpBody, mode: Option<BodySendMode>) -> Response {
    if mode == Some(BodySendMode::FullDuplexStreamed) {
        streamed(StreamedBodyResponse {
            body: body.body,
            end_of_stream: body.end_of_stream,
            ..Default::default()
        })
    } else {
        Response::RequestBody(BodyResponse::default())
    }
}

fn headers_response(removed: Vec<String>) -> Response {
    Response::RequestHeaders(HeadersResponse {
        response: Some(CommonResponse {
            header_mutation: Some(HeaderMutation {
                remove_headers: removed,
                ..Default::default()
            }),
            ..Default::default()
        }),
    })
}

fn immediate(answer: Answer) -> Response {
    let (status, body) = answer
        .refusal()
        .expect("only a refusal is answered at once");
    Response::ImmediateResponse(ImmediateResponse {
        status: Some(HttpStatus {
            code: i32::from(status),
        }),
        headers: Some(HeaderMutation {
            set_headers: vec![raw_value_option("content-type", "application/json")],
            ..Default::default()
        }),
        body: body.as_bytes().to_vec(),
        ..Default::default()
    })
}
