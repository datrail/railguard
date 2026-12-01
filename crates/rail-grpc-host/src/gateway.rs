//! The gateway role as both hosts serve it: its configuration, and starting and serving it.

use std::process::ExitCode;
use std::sync::Arc;

use rail_runtime::{
    BundleSettings, Gateway, GatewaySettings, RailCenterSettings, Refused, Settings,
    read_bundle_settings, read_rail_center_with, start_gateway,
};
use tonic::transport::server::Router;

use crate::listener::Listener;
use crate::server::{BodyBound, Server, read_server};
use crate::{Role, Serving, serve_role};

// The gateway's default for `RAIL_MAX_BODY_MB`.
const GATEWAY_MAX_BODY_MB: usize = 15;

/// What the gateway runs with.
#[derive(Debug)]
pub struct GatewayConfig {
    /// Where it listens, its log level and its limits, the largest body judged.
    pub server: Server,
    /// Where the bundle and keys come from and denials go; `None` when Rail Center is disabled.
    pub rail_center: Option<(RailCenterSettings, BundleSettings)>,
}

impl GatewayConfig {
    /// The configuration, `read_listener` reading where it listens and the body cap within
    /// `bound`, every setting judged, or `Err` if anything is refused; `settings` keeps the
    /// refusals.
    pub fn read(
        settings: &mut Settings,
        read_listener: impl FnOnce(&mut Settings) -> Result<Listener, Refused>,
        bound: BodyBound,
    ) -> Result<Self, Refused> {
        let server = read_server(settings, read_listener, GATEWAY_MAX_BODY_MB, bound);
        let (_, rail_center) = read_rail_center_with(settings, read_bundle_settings);
        Ok(Self {
            server: server?,
            rail_center: rail_center?,
        })
    }
}

/// Reads the gateway's configuration with `read`, exiting on a refusal, and serves it as
/// `serving` says; `add` adds the host's callouts, given the gateway (`None` with Rail Center
/// disabled) and the largest message. A body shorter than its `Content-Length` is cut short if
/// `checks_declared_length`.
pub async fn serve_gateway(
    settings: Settings<'_>,
    read: impl FnOnce(&mut Settings) -> Result<GatewayConfig, Refused>,
    checks_declared_length: bool,
    serving: Serving,
    add: impl FnOnce(Router, Option<Arc<Gateway>>, usize) -> Router,
) -> Result<ExitCode, ExitCode> {
    let (config, startup) = settings.finish_or_exit("RAIL_", read);
    let server = config.server;
    let settings = GatewaySettings {
        max_body_bytes: server.max_body_bytes,
        checks_declared_length,
        ..GatewaySettings::default()
    };
    serve_role(
        &server,
        &startup,
        (Role::Gateway, serving),
        config.rail_center,
        |rail_center| start_gateway(rail_center, settings),
        |gateway: &Arc<Gateway>| gateway.readiness(),
        |router, gateway| add(router, gateway, server.max_message_bytes),
    )
    .await
}
