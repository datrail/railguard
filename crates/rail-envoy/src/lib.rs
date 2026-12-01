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

use envoy_types::ext_authz::v3::pb::{Authorization, AuthorizationServer};
use envoy_types::pb::envoy::service::ext_proc::v3::external_processor_server::{
    ExternalProcessor, ExternalProcessorServer,
};
use rail_grpc_host::{Role, check_held, prepare, serve_gateway, start_role};
use rail_runtime::{Proxy, Settings, TicketHolder, start_proxy};
use tonic::server::NamedService;
use tonic::transport::server::Router;

use crate::config::read_listener;
pub use crate::config::{ProxyConfig, read_gateway_config};
use crate::gateway::GatewayCallouts;
pub use crate::services::Callouts;

const SERVING: &str = "serving Envoy";

// Liveness for each callout, by the names Envoy's health checks give.
const CALLOUTS: [&str; 2] = [
    AuthorizationServer::<Callouts>::NAME,
    ExternalProcessorServer::<Callouts>::NAME,
];

/// The binary: serves as the role named, or with `probe [--ready]`, asks the server where it's
/// configured to listen.
pub async fn run() -> ExitCode {
    let roles = [Role::Proxy, Role::Gateway];
    rail_grpc_host::run(&roles, read_listener, async |role, settings| match role {
        Role::Proxy => serve_proxy(settings).await,
        Role::Gateway => serve_gateway_callouts(settings).await,
    })
    .await
}

async fn serve_proxy(settings: Settings<'_>) -> Result<ExitCode, ExitCode> {
    let (config, startup) = settings.finish_or_exit("RAIL_", ProxyConfig::read);
    let prepared = prepare(&config.server, &startup).await?;
    let max_body_bytes = config.server.max_body_bytes;
    let started = start_role(config.rail_center, |rail_center| {
        start_proxy(rail_center, max_body_bytes)
    })?;
    let (tickets, capture, stop) = match started {
        Some(Proxy {
            tickets,
            capture,
            stop,
        }) => (Some(tickets), Some(capture), Some(stop)),
        None => (None, None, None),
    };
    // Liveness never reads the ticket, so nothing restarts us for it; readiness does.
    let check = check_held(tickets.clone(), TicketHolder::readiness);
    let callouts = Callouts {
        tickets,
        protected_hosts: Arc::new(config.protected_hosts),
        capture,
    };
    let limit = config.server.max_message_bytes;
    let add = |router| add_callouts(router, callouts, limit);
    Ok(prepared
        .serve(SERVING, &CALLOUTS, (Role::Proxy, check), add, stop)
        .await)
}

async fn serve_gateway_callouts(settings: Settings<'_>) -> Result<ExitCode, ExitCode> {
    let (config, startup) = settings.finish_or_exit("RAIL_", read_gateway_config);
    let limit = config.server.max_message_bytes;
    serve_gateway(
        config,
        &startup,
        true,
        SERVING,
        &CALLOUTS,
        |router, gateway| add_callouts(router, GatewayCallouts { gateway }, limit),
    )
    .await
}

// ext_authz and ext_proc, both roles' callouts, each message at most `limit` bytes.
fn add_callouts<C>(router: Router, callouts: C, limit: usize) -> Router
where
    C: Authorization + ExternalProcessor + Clone,
{
    router
        .add_service(AuthorizationServer::new(callouts.clone()).max_decoding_message_size(limit))
        .add_service(ExternalProcessorServer::new(callouts).max_decoding_message_size(limit))
}
