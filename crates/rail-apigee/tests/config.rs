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
