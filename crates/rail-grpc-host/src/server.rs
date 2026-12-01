//! The settings every host serving a callout reads alike, in the order the startup line gives
//! them: the log's format and level, where it listens, the largest gRPC message and the largest
//! body judged or captured.

use rail_model::sanitize::sanitize;
use rail_runtime::{Refused, Settings, read_log_format, read_log_level};

use crate::listener::Listener;

/// Where a host serving a callout listens, as a port.
pub const CALLOUT_PORT: &str = "RAIL_CALLOUT_PORT";

/// The largest gRPC message a host serving a callout reads, in MiB.
pub const MAX_MESSAGE_MB: &str = "RAIL_CALLOUT_GRPC_MAX_MESSAGE_MB";
// Apigee X takes request bodies up to 10 MB, and gRPC's own default is 4 MB.
const DEFAULT_MAX_MESSAGE_MB: usize = 16;
// High enough that no limit a deployment already sets is refused.
const MAX_MAX_MESSAGE_MB: usize = 100;

const MAX_BODY_MB: &str = "RAIL_MAX_BODY_MB";
const MAX_MAX_BODY_MB: usize = 100;

const MB: usize = 1024 * 1024;

/// What every host serves with.
#[derive(Debug)]
pub struct Server {
    // The level of this workspace's own log lines, set by `prepare`.
    pub(crate) log_level: tracing::Level,
    pub listener: Listener,
    /// The largest gRPC message received, in bytes.
    pub max_message_bytes: usize,
    /// The largest body judged or captured, in bytes.
    pub max_body_bytes: usize,
}

/// A limit of the host's own below which the body cap can't be reached, for the startup line.
#[derive(Clone, Copy, Debug)]
pub struct HostLimit {
    pub bytes: usize,
    /// What sets it, e.g. "Apigee's answer limit".
    pub why: &'static str,
}

/// What else bounds a body the host hands over, beside `RAIL_MAX_BODY_MB`.
#[derive(Clone, Copy, Debug)]
pub enum BodyBound {
    /// The largest gRPC message read, which a body buffered arrives in whole: the cap is refused
    /// unless below it.
    Message,
    /// A limit of the host's own, which refuses first when lower: described with the cap.
    Host(HostLimit),
}

/// The log's format and level, where `read_listener` says the host listens, the largest message,
/// and the largest body, `default_body_mb` MiB when unset, within `bound`; `Err` if any is refused.
pub fn read_server(
    settings: &mut Settings,
    read_listener: impl FnOnce(&mut Settings) -> Result<Listener, Refused>,
    default_body_mb: usize,
    bound: BodyBound,
) -> Result<Server, Refused> {
    let log_format = read_log_format(settings);
    let log_level = read_log_level(settings);
    let listener = read_listener(settings);
    let max_message_bytes = read_max_message_bytes(settings);
    let max_body_bytes = read_max_body_bytes(settings, default_body_mb, bound);
    let below_message = match (bound, &max_body_bytes, &max_message_bytes) {
        (BodyBound::Message, Ok(body), Ok(message)) if body >= message => {
            Err(settings.get(MAX_BODY_MB).refuse(format_args!(
                "must be below {MAX_MESSAGE_MB}, the largest message read: a body buffered \
                 arrives as one message, with the request's headers"
            )))
        }
        _ => Ok(()),
    };
    log_format?;
    below_message?;
    Ok(Server {
        log_level: log_level?,
        listener: listener?,
        max_message_bytes: max_message_bytes?,
        max_body_bytes: max_body_bytes?,
    })
}

/// `RAIL_CALLOUT_PORT`, where the server listens, or `default` when unset.
pub fn read_callout_port(
    settings: &mut Settings,
    default: Option<u16>,
) -> Result<Option<u16>, Refused> {
    let port = settings
        .get(CALLOUT_PORT)
        .parsed(parse_port)
        .map(|port| port.or(default));
    if let Ok(Some(port)) = &port {
        settings.describe(CALLOUT_PORT, port);
    }
    port
}

// `RAIL_CALLOUT_GRPC_MAX_MESSAGE_MB`, the largest gRPC message received, in bytes.
fn read_max_message_bytes(settings: &mut Settings) -> Result<usize, Refused> {
    let mb = settings.get(MAX_MESSAGE_MB).parsed_or(
        |text| parse_mb(text, MAX_MAX_MESSAGE_MB),
        DEFAULT_MAX_MESSAGE_MB,
    );
    if let Ok(mb) = &mb {
        settings.describe(MAX_MESSAGE_MB, mb);
    }
    mb.map(|mb| mb * MB)
}

// `RAIL_MAX_BODY_MB`, the largest request body read, in bytes, `default_mb` MiB when unset;
// described with a host limit that's lower, since it's then what refuses first.
fn read_max_body_bytes(
    settings: &mut Settings,
    default_mb: usize,
    bound: BodyBound,
) -> Result<usize, Refused> {
    let mb = settings
        .get(MAX_BODY_MB)
        .parsed_or(|text| parse_mb(text, MAX_MAX_BODY_MB), default_mb);
    if let Ok(mb) = &mb {
        match bound {
            BodyBound::Host(limit) if limit.bytes < mb * MB => settings.describe(
                MAX_BODY_MB,
                format_args!("{mb} ({} bytes in force: {})", limit.bytes, limit.why),
            ),
            _ => settings.describe(MAX_BODY_MB, mb),
        }
    }
    mb.map(|mb| mb * MB)
}

fn parse_port(text: &str) -> Result<u16, String> {
    match text.parse::<u16>() {
        Ok(port) if port != 0 => Ok(port),
        _ => Err(format!(
            "must be a port, from 1 to 65535, got: {}",
            sanitize(text)
        )),
    }
}

fn parse_mb(text: &str, max: usize) -> Result<usize, String> {
    match text.parse::<usize>() {
        Ok(mb) if (1..=max).contains(&mb) => Ok(mb),
        _ => Err(format!(
            "must be a whole number of MiB, from 1 to {max}, got: {}",
            sanitize(text)
        )),
    }
}
