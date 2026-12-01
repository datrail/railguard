//! The Apigee host, in the gateway role: Apigee's ExternalCallout service over TCP, each `POST`
//! judged against the policy bundle held.
//!
//! `rail-apigee gateway` (`rail gateway` in its image) serves, with `grpc.health.v1` on the same
//! port; `rail-apigee probe [--ready]` asks it for liveness or readiness, and exits 0 if it
//! answers SERVING.
//!
//! The binary as a library: `run`, and the configuration and services it serves, which its tests
//! drive.

mod callout;
mod config;

use std::process::ExitCode;

use apigee_callout_proto::apigee::external_callout_service_server::ExternalCalloutServiceServer;
use rail_grpc_host::{Role, serve_gateway};
use rail_runtime::Settings;

use crate::callout::{Callout, SEND_HEADROOM_BYTES};
pub use crate::callout::{MAX_ANSWERED_BYTES, build_answer};
pub use crate::config::read_config;
use crate::config::read_listener;

/// The binary: serves as the role named, or with `probe [--ready]`, asks the server on the port
/// configured.
pub async fn run() -> ExitCode {
    rail_grpc_host::run(&[Role::Gateway], read_listener, serve).await
}

async fn serve(_: Role, settings: Settings<'_>) -> Result<ExitCode, ExitCode> {
    let (config, startup) = settings.finish_or_exit("RAIL_", read_config);
    let limit = config.server.max_message_bytes;
    // Apigee decodes a gzipped body before its callout, so its `content-length` may be the wire's.
    let checks_declared_length = false;
    serve_gateway(
        config,
        &startup,
        checks_declared_length,
        "serving the ExternalCallout service",
        &[],
        |router, gateway| {
            router.add_service(
                ExternalCalloutServiceServer::new(Callout { gateway })
                    .max_decoding_message_size(limit)
                    .max_encoding_message_size(limit + SEND_HEADROOM_BYTES),
            )
        },
    )
    .await
}
