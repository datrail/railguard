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

use std::net::{Ipv4Addr, SocketAddr};
use std::process::ExitCode;

use apigee_callout_proto::apigee::external_callout_service_server::ExternalCalloutServiceServer;
use rail_grpc_host::{Address, Command, Role, Statuses, check_held};
use rail_runtime::{
    Gateway, GatewaySettings, Settings, Startup, Variables, new_memory_budget, start_gateway,
};
use tokio::net::TcpListener;
use tokio::signal::unix::{SignalKind, signal};
use tokio_stream::wrappers::TcpListenerStream;
use tonic_health::pb::health_server::HealthServer;

use crate::callout::{Callout, SEND_HEADROOM_BYTES};
pub use crate::callout::{MAX_ANSWERED_BYTES, build_answer};
pub use crate::config::Config;
use crate::config::read_port;

/// The binary: serves as the role named, or with `probe [--ready]`, asks the server on the port
/// configured.
pub async fn run() -> ExitCode {
    rail_runtime::logging::init();
    let command_line: Vec<String> = std::env::args().collect();
    let command = match rail_grpc_host::parse_command(&[Role::Gateway], &command_line) {
        Ok(command) => command,
        Err(usage) => {
            rail_runtime::logging::log_usage(&usage);
            // A usage error shares the exit status of a refused configuration.
            return ExitCode::from(rail_runtime::EXIT_CODE);
        }
    };
    let variables = Variables::from_process();
    let settings = Settings::new(&variables);
    match command {
        Command::Serve(role) => {
            // Before the settings, so a refused configuration names the build.
            rail_runtime::logging::log_build(role.as_str());
            let (config, startup) = settings.finish_or_exit("RAIL_", Config::read);
            rail_runtime::logging::set_level(config.log_level);
            serve(role, config, &startup).await
        }
        // Only the port: the rest is the server's to judge, and the probe names no role.
        Command::Probe { ready } => {
            let (port, _) = settings.finish_or_exit("RAIL_", read_port);
            let local = Address::Tcp(SocketAddr::from((Ipv4Addr::LOCALHOST, port)));
            rail_grpc_host::probe(&local, ready).await
        }
    }
}

async fn serve(role: Role, config: Config, startup: &Startup) -> ExitCode {
    rail_runtime::logging::log_settings(startup);
    // SIGTERM is how a container is stopped; as PID 1 nothing handles it unless we do.
    let terminate = match signal(SignalKind::terminate()) {
        Ok(terminate) => terminate,
        Err(error) => {
            tracing::error!(error = %error, "can't handle SIGTERM");
            return ExitCode::FAILURE;
        }
    };
    let listener = match TcpListener::bind((Ipv4Addr::UNSPECIFIED, config.port)).await {
        Ok(listener) => listener,
        Err(error) => {
            tracing::error!(error = %error, port = config.port, "can't listen on the port");
            // The port is configuration, so it fails as a refused configuration does.
            return ExitCode::from(rail_runtime::EXIT_CODE);
        }
    };
    let settings = GatewaySettings {
        max_body_bytes: config.max_body_bytes,
        // Apigee decodes a gzipped body before its callout, so its `content-length` may be the wire's.
        checks_declared_length: false,
        ..GatewaySettings::default()
    };
    let started = config
        .rail_center
        .map(|rail_center| start_gateway(rail_center, settings, new_memory_budget()))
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
    let incoming = TcpListenerStream::new(listener);
    rail_grpc_host::serve_until_stopped(router, incoming, statuses, terminate, stop).await
}
