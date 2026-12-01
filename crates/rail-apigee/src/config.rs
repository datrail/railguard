use rail_grpc_host::{BodyBound, GatewayConfig, Listener, read_callout_port};
use rail_runtime::{Refused, Settings};

use crate::callout::MAX_ANSWERED_BYTES;

const DEFAULT_PORT: u16 = 8080;

// The answer echoes the request, so Apigee's 4 MiB answer limit can refuse before the cap.
const APIGEE_LIMIT: BodyBound = BodyBound::Host {
    bytes: MAX_ANSWERED_BYTES,
    why: "Apigee's answer limit, on the whole request",
};

/// What this process runs with, every setting judged, or `Err` if anything is refused; `settings`
/// keeps the refusals.
pub fn read_config(settings: &mut Settings) -> Result<GatewayConfig, Refused> {
    GatewayConfig::read(settings, read_listener, APIGEE_LIMIT)
}

/// `RAIL_CALLOUT_PORT`, where the server listens: all `rail probe` reads.
pub(crate) fn read_listener(settings: &mut Settings) -> Result<Listener, Refused> {
    read_callout_port(settings, Some(DEFAULT_PORT))
        .map(|port| Listener::Tcp(port.expect("a default is given")))
}
