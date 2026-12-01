//! The Envoy host: ext_authz and ext_proc on a unix socket Envoy shares, or on a port. As the
//! proxy, it allows every request, with this proxy's ticket in `x-rail` to a protected host, and
//! hands each ext_authz or ext_proc call to capture under the plan held; as the gateway, it
//! judges each `POST` against the policy bundle held.
//!
//! `rail-envoy proxy` or `rail-envoy gateway` (`rail proxy`, `rail gateway` in its image)
//! serves, with `grpc.health.v1` on the same listener; `rail-envoy probe [--ready]` asks it for
//! liveness or readiness, and exits 0 if it answers SERVING, for a container health check in an
//! image with no shell.
//!
//! The binary as a library: `run`, and the configuration and callouts it serves, which its tests
//! drive.

mod capture;
mod check;
mod config;
mod gateway;
mod headers;
mod services;
mod xrail;

use std::process::ExitCode;
use std::sync::Arc;

use envoy_types::ext_authz::v3::pb::AuthorizationServer;
use envoy_types::pb::envoy::service::ext_proc::v3::external_processor_server::ExternalProcessorServer;
use rail_grpc_host::{Command, Role, Statuses, check_held, prepare};
use rail_runtime::{
    Gateway, GatewaySettings, Proxy, Settings, Startup, TicketHolder, Variables, start_gateway,
    start_proxy,
};
use tonic::server::NamedService;
use tonic_health::pb::health_server::HealthServer;

use crate::config::read_listener;
pub use crate::config::{GatewayConfig, ProxyConfig};
use crate::gateway::GatewayCallouts;
pub use crate::services::Callouts;

/// The binary: serves as the role named, or with `probe [--ready]`, asks the server where it's
/// configured to listen.
pub async fn run() -> ExitCode {
    rail_runtime::logging::init();
    let command_line: Vec<String> = std::env::args().collect();
    let command = match rail_grpc_host::parse_command(&[Role::Proxy, Role::Gateway], &command_line)
    {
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
            match role {
                Role::Proxy => {
                    let (config, startup) = settings.finish_or_exit("RAIL_", ProxyConfig::read);
                    rail_runtime::logging::set_level(config.log_level);
                    serve_proxy(config, &startup).await
                }
                Role::Gateway => {
                    let (config, startup) = settings.finish_or_exit("RAIL_", GatewayConfig::read);
                    rail_runtime::logging::set_level(config.log_level);
                    serve_gateway(config, &startup).await
                }
            }
        }
        // Only the listener: the rest is the server's to judge, and the probe names no role.
        Command::Probe { ready } => {
            let (listener, _) = settings.finish_or_exit("RAIL_", read_listener);
            rail_grpc_host::probe(&listener, ready).await
        }
    }
}

async fn serve_proxy(config: ProxyConfig, startup: &Startup) -> ExitCode {
    let prepared = match prepare(&config.listener, startup).await {
        Ok(prepared) => prepared,
        Err(code) => return code,
    };
    let started = config
        .rail_center
        .map(|rail_center| start_proxy(rail_center, config.max_body_bytes))
        .transpose();
    let (stop, tickets, capture) = match started {
        Ok(Some(Proxy {
            tickets,
            capture,
            stop,
        })) => (Some(move || stop.stop()), Some(tickets), Some(capture)),
        Ok(None) => (None, None, None),
        Err(error) => {
            tracing::error!(error = %error, "can't start fetching from Rail Center");
            return ExitCode::FAILURE;
        }
    };
    let callouts = Callouts {
        tickets,
        protected_hosts: Arc::new(config.protected_hosts),
        capture,
    };
    // Liveness never reads the ticket, so nothing restarts us for it; readiness does.
    let (statuses, readiness) = Statuses::start(
        &[
            AuthorizationServer::<Callouts>::NAME,
            ExternalProcessorServer::<Callouts>::NAME,
        ],
        vec![(
            Role::Proxy,
            check_held(callouts.tickets.clone(), TicketHolder::readiness),
        )],
    )
    .await;
    tracing::info!(listener = %config.listener, "serving Envoy");
    let limit = config.max_message_bytes;
    let router = tonic::transport::Server::builder()
        .add_service(HealthServer::new(readiness))
        .add_service(AuthorizationServer::new(callouts.clone()).max_decoding_message_size(limit))
        .add_service(ExternalProcessorServer::new(callouts).max_decoding_message_size(limit));
    prepared.serve(router, statuses, stop).await
}

async fn serve_gateway(config: GatewayConfig, startup: &Startup) -> ExitCode {
    let prepared = match prepare(&config.listener, startup).await {
        Ok(prepared) => prepared,
        Err(code) => return code,
    };
    let settings = GatewaySettings {
        max_body_bytes: config.max_body_bytes,
        ..GatewaySettings::default()
    };
    let started = config
        .rail_center
        .map(|rail_center| start_gateway(rail_center, settings))
        .transpose();
    let (rail_center, gateway) = match started {
        Ok(started) => started.unzip(),
        Err(error) => {
            tracing::error!(error = %error, "can't start fetching from Rail Center");
            return ExitCode::FAILURE;
        }
    };
    let callouts = GatewayCallouts {
        gateway: gateway.clone(),
    };
    let (statuses, readiness) = Statuses::start(
        &[
            AuthorizationServer::<GatewayCallouts>::NAME,
            ExternalProcessorServer::<GatewayCallouts>::NAME,
        ],
        vec![(Role::Gateway, check_held(gateway, Gateway::readiness))],
    )
    .await;
    tracing::info!(listener = %config.listener, "serving Envoy");
    let limit = config.max_message_bytes;
    let router = tonic::transport::Server::builder()
        .add_service(HealthServer::new(readiness))
        .add_service(AuthorizationServer::new(callouts.clone()).max_decoding_message_size(limit))
        .add_service(ExternalProcessorServer::new(callouts).max_decoding_message_size(limit));
    let stop = rail_center.map(|thread| move || thread.stop());
    prepared.serve(router, statuses, stop).await
}
