//! The settings every host reads alike, in the order the startup line gives them.

use rail_runtime::{
    BodyBound, Refused, Settings, read_log_format, read_log_level, read_max_body_bytes,
    read_max_message_bytes,
};

use crate::listener::Listener;

/// What every host serves with.
#[derive(Debug)]
pub struct Server {
    /// The level of this workspace's own log lines.
    pub log_level: tracing::Level,
    pub listener: Listener,
    /// The largest gRPC message received, in bytes.
    pub max_message_bytes: usize,
    /// The largest body judged or captured, in bytes.
    pub max_body_bytes: usize,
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
    let max_body_bytes = read_max_body_bytes(settings, default_body_mb, bound, &max_message_bytes);
    log_format?;
    Ok(Server {
        log_level: log_level?,
        listener: listener?,
        max_message_bytes: max_message_bytes?,
        max_body_bytes: max_body_bytes?,
    })
}
