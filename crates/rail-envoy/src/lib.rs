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
mod process;
mod services;
mod xrail;

use std::process::ExitCode;
use std::sync::Arc;

use envoy_types::ext_authz::v3::pb::{Authorization, AuthorizationServer};
use envoy_types::pb::envoy::service::ext_proc::v3::external_processor_server::{
    ExternalProcessor, ExternalProcessorServer,
};
use rail_grpc_host::{Role, Serving, serve_gateway, serve_role};
use rail_runtime::{Proxy, Settings, start_proxy};
use tonic::server::NamedService;
use tonic::transport::server::Router;

use crate::config::read_listener;
pub use crate::config::{ProxyConfig, read_gateway_config};
use crate::gateway::GatewayCallouts;
pub use crate::services::Callouts;

// Liveness for each callout, by the names Envoy's health checks give.
const CALLOUTS: &[&str] = &[
    AuthorizationServer::<Callouts>::NAME,
    ExternalProcessorServer::<Callouts>::NAME,
];

const PROXY: Serving = Serving {
    role: Role::Proxy,
    line: "serving Envoy",
    names: CALLOUTS,
};

const GATEWAY: Serving = Serving {
    role: Role::Gateway,
    ..PROXY
};

/// The binary: serves as the role named, or with `probe [--ready]`, asks the server where it's
/// configured to listen.
pub async fn run() -> ExitCode {
    rail_grpc_host::run(
        &[Role::Proxy, Role::Gateway],
        read_listener,
        async |role, settings| match role {
            Role::Proxy => serve_proxy(settings).await,
            Role::Gateway => {
                let add = |router, gateway, limit| {
                    add_callouts(router, GatewayCallouts { gateway }, limit)
                };
                let checks_declared_length = true;
                serve_gateway(
                    settings,
                    read_gateway_config,
                    checks_declared_length,
                    GATEWAY,
                    add,
                )
                .await
            }
        },
    )
    .await
}

async fn serve_proxy(settings: Settings<'_>) -> Result<ExitCode, ExitCode> {
    let (config, startup) = settings.finish_or_exit("RAIL_", ProxyConfig::read);
    let server = config.server;
    let protected_hosts = Arc::new(config.protected_hosts);
    serve_role(
        &server,
        &startup,
        PROXY,
        config.rail_center,
        |rail_center| start_proxy(rail_center, server.max_body_bytes),
        |proxy: &Proxy| proxy.tickets.readiness(),
        |router, proxy| {
            let (tickets, capture) = proxy.map(|proxy| (proxy.tickets, proxy.capture)).unzip();
            let callouts = Callouts {
                tickets,
                protected_hosts,
                capture,
            };
            add_callouts(router, callouts, server.max_message_bytes)
        },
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
