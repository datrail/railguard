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
use rail_grpc_host::{Listener, Role, Statuses, check_held, prepare};
use rail_runtime::{Gateway, GatewaySettings, Settings, start_gateway};
use tonic_health::pb::health_server::HealthServer;

use crate::callout::{Callout, SEND_HEADROOM_BYTES};
pub use crate::callout::{MAX_ANSWERED_BYTES, build_answer};
pub use crate::config::Config;
use crate::config::read_port;

/// The binary: serves as the role named, or with `probe [--ready]`, asks the server on the port
/// configured.
pub async fn run() -> ExitCode {
    let read_listener = |settings: &mut Settings| read_port(settings).map(Listener::Tcp);
    rail_grpc_host::run(&[Role::Gateway], read_listener, serve).await
}

async fn serve(role: Role, settings: Settings<'_>) -> ExitCode {
    let (config, startup) = settings.finish_or_exit("RAIL_", Config::read);
    rail_runtime::logging::set_level(config.log_level);
    let prepared = match prepare(&Listener::Tcp(config.port), &startup).await {
        Ok(prepared) => prepared,
        Err(code) => return code,
    };
    let settings = GatewaySettings {
        max_body_bytes: config.max_body_bytes,
        // Apigee decodes a gzipped body before its callout, so its `content-length` may be the wire's.
        checks_declared_length: false,
        ..GatewaySettings::default()
    };
    let started = config
        .rail_center
        .map(|rail_center| start_gateway(rail_center, settings))
        .transpose();
    let started = match started {
        Ok(started) => started,
        Err(error) => {
            tracing::error!(error = %error, "can't start fetching from Rail Center");
            return ExitCode::FAILURE;
        }
    };
    let (rail_center, gateway) = started.unzip();
    let callout = Callout {
        gateway: gateway.clone(),
    };
    let check = check_held(gateway, Gateway::readiness);
    let (statuses, readiness) = Statuses::start(&[], vec![(role, check)]).await;
    tracing::info!(port = config.port, "serving the ExternalCallout service");
    let callout = ExternalCalloutServiceServer::new(callout)
        .max_decoding_message_size(config.max_message_bytes)
        .max_encoding_message_size(config.max_message_bytes + SEND_HEADROOM_BYTES);
    let router = tonic::transport::Server::builder()
        .add_service(HealthServer::new(readiness))
        .add_service(callout);
    let stop = rail_center.map(|thread| move || thread.stop());
    prepared.serve(router, statuses, stop).await
}
