use rail_apigee::{MAX_ANSWERED_BYTES, read_config};
use rail_grpc_host::GatewayConfig;
use rail_runtime::Level;

// Each setting logged at INFO, as (name, value).
type Entries = Vec<(&'static str, String)>;

fn read(pairs: &[(&str, &str)]) -> Result<(GatewayConfig, Entries), Vec<String>> {
    let (config, startup) = rail_test_support::read(pairs, read_config)?;
    let entries = startup
        .entries
        .into_iter()
        .filter(|entry| entry.level == Level::Info)
        .map(|entry| (entry.name, entry.value))
        .collect();
    Ok((config, entries))
}

#[test]
fn the_body_cap_is_described_with_apigees_lower_answer_limit() {
    let (_, entries) = read(&[("RAIL_DISABLED", "true"), ("RAIL_MAX_BODY_MB", "5")]).unwrap();

    let described = format!(
        "5 ({MAX_ANSWERED_BYTES} bytes in force: Apigee's answer limit, on the whole request)"
    );
    assert!(
        entries.contains(&("RAIL_MAX_BODY_MB", described)),
        "{entries:?}"
    );
}

#[test]
fn the_retired_port_is_refused_alongside_the_other_refusals() {
    let errors = read(&[("RAIL_DISABLED", "maybe"), ("RAIL_GATEWAY_PORT", "8080")]).unwrap_err();
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(
        errors.iter().any(|e| e.starts_with("RAIL_GATEWAY_PORT")),
        "{errors:?}"
    );
}

#[test]
fn the_retired_names_are_refused_each_naming_the_new_one() {
    let cases = [
        (
            "RAIL_GATEWAY_PORT",
            "8080",
            "RAIL_CALLOUT_PORT sets the port",
        ),
        (
            "RAIL_GATEWAY_GRPC_MAX_MESSAGE_MB",
            "16",
            "RAIL_CALLOUT_GRPC_MAX_MESSAGE_MB sets the limit",
        ),
    ];
    for (name, value, instead) in cases {
        let errors = read(&[("RAIL_DISABLED", "true"), (name, value)]).unwrap_err();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].starts_with(name), "{errors:?}");
        assert!(errors[0].contains(instead), "{errors:?}");
    }
}
