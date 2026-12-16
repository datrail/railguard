use std::collections::HashMap;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ed25519_dalek::VerifyingKey;
use rail_model::policy::{TicketConfig, TicketState, parse_ticket};
use serde_json::json;

// With the identity point as the key, `[s]B = R + [k]A` holds for `R` the identity and `s` zero,
// whatever the message: `verify` accepts that, `verify_strict` doesn't.
#[test]
fn test_refuses_a_signature_for_a_weak_key() {
    let mut identity = [0; 32];
    identity[0] = 1;
    let key = VerifyingKey::from_bytes(&identity).unwrap();
    let keys = HashMap::from([("k".to_string(), key)]);
    let config = TicketConfig {
        keys: &keys,
        issuer: Some("i"),
        audience: Some("a"),
    };
    let header = URL_SAFE_NO_PAD.encode(json!({"alg": "EdDSA", "kid": "k"}).to_string());
    let payload = json!({"exp": 60, "nbf": 0, "iss": "i", "aud": "a"}).to_string();
    let payload = URL_SAFE_NO_PAD.encode(payload);
    let mut signature = [0; 64];
    signature[0] = 1;
    let signature = URL_SAFE_NO_PAD.encode(signature);

    let ticket = format!("{header}.{payload}.{signature}");
    assert_eq!(
        parse_ticket([ticket.as_str()], &config, 0),
        TicketState::BadSignature
    );
}

// Hosts collapse repeated headers differently, so two values read alike whatever they hold.
#[test]
fn test_reads_a_header_of_more_than_one_value_as_undecodable() {
    let keys = HashMap::new();
    let config = TicketConfig {
        keys: &keys,
        issuer: None,
        audience: None,
    };
    let read = |values: &[&str]| parse_ticket(values.iter().copied(), &config, 0);
    let header = URL_SAFE_NO_PAD.encode(json!({"alg": "EdDSA", "kid": "k"}).to_string());
    let payload = URL_SAFE_NO_PAD.encode(json!({"exp": 60, "nbf": 0}).to_string());
    let signature = URL_SAFE_NO_PAD.encode([0; 64]);
    let ticket = format!("{header}.{payload}.{signature}");
    // Alone, it decodes: read without a key, it's a bad signature.
    assert_eq!(read(&[&ticket]), TicketState::BadSignature);

    assert_eq!(read(&[&ticket, &ticket]), TicketState::Undecodable);
    assert_eq!(read(&["", &ticket]), TicketState::Undecodable);
    assert_eq!(read(&["", ""]), TicketState::Undecodable);
}
