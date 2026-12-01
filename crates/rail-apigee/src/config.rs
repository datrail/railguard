use rail_grpc_host::{Listener, Server, read_server};
use rail_runtime::{
    BodyBound, BundleSettings, GATEWAY_MAX_BODY_MB, HostLimit, RailCenterSettings, Refused,
    Settings, read_bundle_settings, read_callout_port, read_rail_center_with,
};

use crate::callout::MAX_ANSWERED_BYTES;

// The callout's settings are named for any host serving a callout, not the gateway's alone;
// the retired names are refused, so a deployment still setting one can't quietly lose it.
const PORT: &str = "RAIL_CALLOUT_PORT";
const RETIRED_PORT: &str = "RAIL_GATEWAY_PORT";
const DEFAULT_PORT: u16 = 8080;

const MAX_MESSAGE_MB: &str = "RAIL_CALLOUT_GRPC_MAX_MESSAGE_MB";
const RETIRED_MAX_MESSAGE_MB: &str = "RAIL_GATEWAY_GRPC_MAX_MESSAGE_MB";

// The answer echoes the request, so Apigee's 4 MiB answer limit can refuse before the cap.
const APIGEE_LIMIT: HostLimit = HostLimit {
    bytes: MAX_ANSWERED_BYTES,
    why: "Apigee's answer limit, on the whole request",
};

/// What this process runs with.
#[derive(Debug)]
pub struct Config {
    /// Its port, its log level and its limits, the largest body judged, which Apigee's answer
    /// limit refuses first when lower.
    pub server: Server,
    /// Where the bundle and keys come from and denials go; `None` when Rail Center is disabled.
    pub rail_center: Option<(RailCenterSettings, BundleSettings)>,
}

impl Config {
    /// The configuration, every setting judged, or `Err` if anything is refused; `settings` keeps
    /// the refusals.
    pub fn read(settings: &mut Settings) -> Result<Self, Refused> {
        let retired = [
            settings
                .get(RETIRED_PORT)
                .retired(&format!("{PORT} sets the port")),
            settings
                .get(RETIRED_MAX_MESSAGE_MB)
                .retired(&format!("{MAX_MESSAGE_MB} sets the limit")),
        ];
        let bound = BodyBound::Host(APIGEE_LIMIT);
        let server = read_server(settings, read_listener, GATEWAY_MAX_BODY_MB, bound);
        let (_, rail_center) = read_rail_center_with(settings, read_bundle_settings);
        retired.into_iter().try_for_each(|retired| retired)?;
        Ok(Self {
            server: server?,
            rail_center: rail_center?,
        })
    }
}

/// `RAIL_CALLOUT_PORT`, where the server listens: all `rail probe` reads.
pub(crate) fn read_listener(settings: &mut Settings) -> Result<Listener, Refused> {
    read_callout_port(settings, Some(DEFAULT_PORT))
        .map(|port| Listener::Tcp(port.expect("a default is given")))
}
