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

    // The description's form is rail-grpc-host's; that Apigee's limit is handed in is ours.
    let body = entries.iter().find(|(name, _)| *name == "RAIL_MAX_BODY_MB");
    assert!(
        body.is_some_and(|(_, value)| value.contains(&MAX_ANSWERED_BYTES.to_string())),
        "{entries:?}"
    );
}
