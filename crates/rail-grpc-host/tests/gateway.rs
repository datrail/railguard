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
fn rail_center_is_read_with_the_gateways_slug_unless_disabled() {
    let url = ("RAIL_CENTER_URL", "https://rail-center.example");

    assert!(
        read(&[("RAIL_DISABLED", "true")])
            .unwrap()
            .rail_center
            .is_none()
    );
    let enabled = read(&[url, ("RAIL_GATEWAY_SLUG", "gw-1")]).unwrap();
    assert_eq!(enabled.rail_center.unwrap().1.gateway_slug, "gw-1");
    assert!(read(&[url]).is_err());
}
