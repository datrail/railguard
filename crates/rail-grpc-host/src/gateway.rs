//! The gateway role as both hosts serve it: its configuration, and starting and serving it.

use std::process::ExitCode;
use std::sync::Arc;

use rail_runtime::{
    BundleSettings, GATEWAY_MAX_BODY_MB, Gateway, GatewaySettings, RailCenterSettings, Refused,
    Settings, Startup, read_bundle_settings, read_rail_center_with, start_gateway,
};
use tonic::transport::server::Router;

use crate::command::Role;
use crate::health::check_held;
use crate::listener::Listener;
use crate::server::{BodyBound, Server, read_server};
use crate::{prepare, start_role};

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

/// Serves the gateway `config` describes, as `serving`, `add` adding the host's callouts on the
/// gateway, `None` with Rail Center disabled, and `names` their liveness; a body shorter than its
/// `Content-Length` cut short if `checks_declared_length`.
pub async fn serve_gateway(
    config: GatewayConfig,
    startup: &Startup,
    checks_declared_length: bool,
    serving: &'static str,
    names: &[&'static str],
    add: impl FnOnce(Router, Option<Arc<Gateway>>) -> Router,
) -> Result<ExitCode, ExitCode> {
    let prepared = prepare(&config.server, startup).await?;
    let settings = GatewaySettings {
        max_body_bytes: config.server.max_body_bytes,
        checks_declared_length,
        ..GatewaySettings::default()
    };
    let (gateway, stop) = start_role(config.rail_center, |rail_center| {
        start_gateway(rail_center, settings)
    })?
    .map(|role| (role.gateway, role.stop))
    .unzip();
    let check = check_held(gateway.clone(), Gateway::readiness);
    let add = |router| add(router, gateway);
    Ok(prepared
        .serve(serving, names, (Role::Gateway, check), add, stop)
        .await)
}
