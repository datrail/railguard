use std::path::PathBuf;

use rail_grpc_host::{Listener, Server, read_server};
use rail_runtime::{
    BodyBound, BundleSettings, GATEWAY_MAX_BODY_MB, ProtectedHosts, ProxySettings,
    RailCenterSettings, Refused, Settings, read_bundle_settings, read_callout_port,
    read_protected_hosts, read_proxy_settings, read_rail_center_with,
};

const EXT_SOCKET: &str = "RAIL_EXT_SOCKET";
// Most calls an agent makes are small JSON; past it, the body is captured as unread.
const PROXY_MAX_BODY_MB: usize = 1;

/// What the proxy runs with.
#[derive(Debug)]
pub struct ProxyConfig {
    /// Where it listens, its log level and its limits, the largest body captured.
    pub server: Server,
    /// Where this proxy's ticket and capture plan come from and its call records go; `None`
    /// when Rail Center is disabled.
    pub rail_center: Option<(RailCenterSettings, ProxySettings)>,
    /// The hosts the ticket goes to, and how; routed even when Rail Center is disabled.
    pub protected_hosts: ProtectedHosts,
}

impl ProxyConfig {
    /// The configuration, every setting judged, or `Err` if anything is refused; `settings` keeps
    /// the refusals.
    pub fn read(settings: &mut Settings) -> Result<Self, Refused> {
        let server = read_server(
            settings,
            read_listener,
            PROXY_MAX_BODY_MB,
            BodyBound::Message,
        );
        let (enabled, rail_center) = read_rail_center_with(settings, read_proxy_settings);
        let protected_hosts = read_protected_hosts(settings, enabled);
        Ok(Self {
            server: server?,
            rail_center: rail_center?,
            protected_hosts: protected_hosts?,
        })
    }
}

/// What the gateway runs with.
#[derive(Debug)]
pub struct GatewayConfig {
    /// Where it listens, its log level and its limits, the largest body judged.
    pub server: Server,
    /// Where the bundle and keys come from and denials go; `None` when Rail Center is disabled.
    pub rail_center: Option<(RailCenterSettings, BundleSettings)>,
}

impl GatewayConfig {
    /// The configuration, every setting judged, or `Err` if anything is refused; `settings` keeps
    /// the refusals.
    pub fn read(settings: &mut Settings) -> Result<Self, Refused> {
        let server = read_server(
            settings,
            read_listener,
            GATEWAY_MAX_BODY_MB,
            BodyBound::Message,
        );
        let (_, rail_center) = read_rail_center_with(settings, read_bundle_settings);
        Ok(Self {
            server: server?,
            rail_center: rail_center?,
        })
    }
}

/// `RAIL_EXT_SOCKET` or `RAIL_CALLOUT_PORT`, exactly one, where the server listens: all
/// `rail probe` reads.
// No default: a socket where a port was meant, or the reverse, would serve where nothing calls.
pub(crate) fn read_listener(settings: &mut Settings) -> Result<Listener, Refused> {
    let socket = settings.get(EXT_SOCKET).parsed(|text| {
        let path = PathBuf::from(text);
        path.is_absolute()
            .then_some(path)
            .ok_or_else(|| "must be an absolute path".to_owned())
    });
    if let Ok(Some(socket)) = &socket {
        settings.describe(EXT_SOCKET, socket.display());
    }
    let port = read_callout_port(settings, None);
    match (socket?, port?) {
        (Some(socket), None) => Ok(Listener::Unix(socket)),
        (None, Some(port)) => Ok(Listener::Tcp(port)),
        (Some(_), Some(_)) => Err(settings.get(EXT_SOCKET).refuse(
            "and RAIL_CALLOUT_PORT are both set: set only one, the socket or the port to listen on",
        )),
        (None, None) => Err(settings.get(EXT_SOCKET).refuse(
            "or RAIL_CALLOUT_PORT is required, the socket or the port to listen on, and neither is set",
        )),
    }
}
