use rail_grpc_host::{BodyBound, GatewayConfig, Listener, read_callout_port};
use rail_runtime::Settings;

fn read(pairs: &[(&str, &str)]) -> Result<GatewayConfig, Vec<String>> {
    let read_listener = |settings: &mut Settings| {
        read_callout_port(settings, Some(1)).map(|port| Listener::Tcp(port.unwrap()))
    };
    rail_test_support::read(pairs, |settings| {
        GatewayConfig::read(settings, read_listener, BodyBound::Message)
    })
    .map(|(config, _)| config)
}

#[test]
fn rail_center_is_read_with_the_gateways_bundle_settings() {
    let pairs = [
        ("RAIL_CENTER_URL", "https://rail-center.example"),
        ("RAIL_GATEWAY_SLUG", "gw-1"),
    ];

    let config = read(&pairs).unwrap();

    assert_eq!(config.rail_center.unwrap().1.gateway_slug, "gw-1");
}
