use rail_grpc_host::{BodyBound, GatewayConfig, Listener, read_callout_port};
use rail_runtime::{Refused, Settings};

fn read_config(settings: &mut Settings) -> Result<GatewayConfig, Refused> {
    let read_listener = |settings: &mut Settings| {
        read_callout_port(settings, Some(1)).map(|port| Listener::Tcp(port.unwrap()))
    };
    GatewayConfig::read(settings, read_listener, BodyBound::Message)
}

#[test]
fn rail_center_is_read_with_the_gateways_bundle_settings() {
    let pairs = [
        ("RAIL_CENTER_URL", "https://rail-center.example"),
        ("RAIL_GATEWAY_SLUG", "gw-1"),
    ];

    let entries = rail_test_support::describe(&pairs, read_config);

    let slug = entries
        .iter()
        .find(|(name, ..)| *name == "RAIL_GATEWAY_SLUG")
        .map(|(_, value, _)| value.as_str());
    assert_eq!(slug, Some("gw-1"));
}

#[test]
fn a_refused_server_setting_and_a_refused_rail_center_setting_are_both_reported() {
    let pairs = [
        ("RAIL_MAX_BODY_MB", "0"),
        ("RAIL_CENTER_URL", "ftp://rc"),
        ("RAIL_GATEWAY_SLUG", "gw-1"),
    ];

    let errors = rail_test_support::read(&pairs, read_config).unwrap_err();

    assert_eq!(errors.len(), 2, "{errors:?}");
}
