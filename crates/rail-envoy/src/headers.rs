//! A request header's value as Envoy sends it to either callout.

use envoy_types::pb::envoy::config::core::v3::HeaderValue;

/// A header's value: Envoy sends it in `raw_value`, or in `value` when not asked for raw headers.
pub(crate) fn value_of(header: &HeaderValue) -> &[u8] {
    match header.raw_value.as_slice() {
        [] => header.value.as_bytes(),
        raw => raw,
    }
}
