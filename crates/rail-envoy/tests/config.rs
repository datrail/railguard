use std::time::Duration;

use rail_envoy::{ProxyConfig, read_gateway_config};
use rail_runtime::{Level, Source, Startup};

const TOKEN: &str = "rc_svc_abcdefghijklmnopqrstuvwxyzABCDEFGHIJK-_0123";
// For these tests alone, public as it is.
const HASH_KEY: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";

// Every setting, set.
const COMPLETE: [(&str, &str); 11] = [
    ("RAIL_EXT_SOCKET", "/tmp/rail/ext.sock"),
    ("RAIL_DISABLED", "false"),
    ("RAIL_CENTER_URL", "http://rail-center.internal:8080"),
    ("RAIL_CENTER_ALLOW_HTTP", "true"),
    ("RAIL_AUTH_MODE", "bearer"),
    ("RAIL_AUTH_TOKEN", TOKEN),
    ("RAIL_HOST_ID", "host-1"),
    ("RAIL_SANDBOX_NAME", "sandbox-1"),
    ("RAIL_TICKET_REFRESH_SECONDS", "600"),
    (
        "RAIL_PROXY_PROTECTED_HOSTS",
        "mcp.example.com:8443,http://gw.internal",
    ),
    ("RAIL_KEYED_HASH_KEY", HASH_KEY),
];

const ENABLED: [(&str, &str); 7] = [
    ("RAIL_CENTER_URL", "https://rail-center.example"),
    ("RAIL_PROXY_PROTECTED_HOSTS", "mcp.example.com:8443"),
    ("RAIL_HOST_ID", "host-1"),
    ("RAIL_SANDBOX_NAME", "sandbox-1"),
    ("RAIL_TICKET_REFRESH_SECONDS", "600"),
    ("RAIL_CAPTURE_PLAN_REFRESH_SECONDS", "120"),
    ("RAIL_KEYED_HASH_KEY", HASH_KEY),
];

// Where a case names no listener, the socket: one is required.
fn listening<'a>(pairs: &[(&'a str, &'a str)]) -> Vec<(&'a str, &'a str)> {
    let mut pairs = pairs.to_vec();
    let names_one = pairs
        .iter()
        .any(|(name, _)| ["RAIL_EXT_SOCKET", "RAIL_CALLOUT_PORT"].contains(name));
    if !names_one {
        pairs.insert(0, ("RAIL_EXT_SOCKET", "/run/rail/ext.sock"));
    }
    pairs
}

fn read_startup(pairs: &[(&str, &str)]) -> Result<(ProxyConfig, Startup), Vec<String>> {
    rail_test_support::read(&listening(pairs), ProxyConfig::read)
}

// The settings every host reads alike, whose entries rail-grpc-host's tests pin.
const SHARED: [&str; 4] = [
    "RAIL_LOG_FORMAT",
    "RAIL_LOG_LEVEL",
    "RAIL_CALLOUT_GRPC_MAX_MESSAGE_MB",
    "RAIL_MAX_BODY_MB",
];

// Each entry but the shared settings'.
fn describe(pairs: &[(&str, &str)]) -> Vec<(&'static str, String, Level)> {
    rail_test_support::describe(&listening(pairs), ProxyConfig::read)
        .into_iter()
        .filter(|(name, ..)| !SHARED.contains(name))
        .collect()
}

fn read(pairs: &[(&str, &str)]) -> Result<ProxyConfig, Vec<String>> {
    read_startup(pairs).map(|(config, _)| config)
}

fn assert_no_token(entries: &[(&'static str, String, Level)]) {
    let secret = TOKEN.strip_prefix("rc_svc_").unwrap();
    for (name, value, _) in entries {
        assert!(!value.contains(secret), "{name} shows the token");
    }
}

#[test]
fn disabled_describes_every_setting_set_though_its_group_is_incomplete() {
    let pairs = [
        ("RAIL_DISABLED", "true"),
        ("RAIL_TICKET_REFRESH_SECONDS", "600"),
        ("RAIL_CENTER_ALLOW_HTTP", "true"),
        ("RAIL_AUTH_MODE", "bearer"),
        ("RAIL_AUTH_TOKEN", TOKEN),
    ];

    let entries = describe(&pairs);

    let entries_of = |name| entries.iter().filter(move |(named, ..)| *named == name);
    for (name, _) in pairs {
        assert_eq!(entries_of(name).count(), 1, "{name}");
    }
    assert_eq!(
        entries,
        [
            (
                "RAIL_EXT_SOCKET",
                "/run/rail/ext.sock".to_owned(),
                Level::Info
            ),
            (
                "RAIL_DISABLED",
                "true".to_owned(),
                Level::Warn("Rail Center isn't used: nothing is fetched from it")
            ),
            ("RAIL_PROXY_PROTECTED_HOSTS", "none".to_owned(), Level::Info),
            ("RAIL_AUTH_MODE", "bearer".to_owned(), Level::Info),
            ("RAIL_AUTH_TOKEN", "set".to_owned(), Level::Info),
            ("RAIL_CENTER_ALLOW_HTTP", "true".to_owned(), Level::Info),
            ("RAIL_TICKET_REFRESH_SECONDS", "600".to_owned(), Level::Info),
        ]
    );
    assert_no_token(&entries);
}

#[test]
fn without_a_credential_the_token_is_described_as_unset() {
    let pairs: Vec<_> = COMPLETE
        .into_iter()
        .filter_map(|(name, value)| match name {
            "RAIL_AUTH_MODE" => Some((name, "none")),
            "RAIL_AUTH_TOKEN" => None,
            _ => Some((name, value)),
        })
        .collect();

    let entries = describe(&pairs);

    let auth: Vec<_> = entries
        .into_iter()
        .filter(|(name, ..)| name.starts_with("RAIL_AUTH_"))
        .collect();
    assert_eq!(
        auth,
        [
            ("RAIL_AUTH_MODE", "none".to_owned(), Level::Info),
            ("RAIL_AUTH_TOKEN", "unset".to_owned(), Level::Info),
        ]
    );
}

#[test]
fn the_description_says_each_value_as_used_and_never_the_token() {
    let described = describe(&COMPLETE);

    let entries: Vec<_> = described
        .iter()
        .map(|(name, value, level)| (*name, value.as_str(), *level))
        .collect();
    assert_eq!(
        entries,
        [
            ("RAIL_EXT_SOCKET", "/tmp/rail/ext.sock", Level::Info),
            ("RAIL_DISABLED", "false", Level::Info),
            (
                "RAIL_CENTER_URL",
                "http://rail-center.internal:8080",
                Level::Warn("the credential and what Rail Center returns cross in the clear")
            ),
            ("RAIL_CENTER_ALLOW_HTTP", "true", Level::Info),
            ("RAIL_AUTH_MODE", "bearer", Level::Info),
            ("RAIL_AUTH_TOKEN", "set", Level::Info),
            ("RAIL_HOST_ID", "host-1", Level::Info),
            ("RAIL_SANDBOX_NAME", "sandbox-1", Level::Info),
            ("RAIL_TICKET_REFRESH_SECONDS", "600", Level::Info),
            ("RAIL_CAPTURE_PLAN_REFRESH_SECONDS", "300", Level::Info),
            ("RAIL_KEYED_HASH_KEY", "set, key id f8f0dd96", Level::Info),
            (
                "RAIL_PROXY_PROTECTED_HOSTS",
                "gw.internal, at the agent's port (HTTP)",
                Level::Warn("the ticket crosses in the clear")
            ),
            (
                "RAIL_PROXY_PROTECTED_HOSTS",
                "mcp.example.com:8443 (HTTPS)",
                Level::Info
            ),
        ]
    );
    assert_no_token(&described);
}

#[test]
fn the_defaults_are_described_as_used_and_disabled_as_a_warning() {
    let (_, startup) = read_startup(&[("RAIL_DISABLED", "true")]).unwrap();

    let entries: Vec<_> = startup
        .entries
        .iter()
        .filter(|entry| !SHARED.contains(&entry.name))
        .map(|entry| (entry.name, entry.value.as_str(), entry.level, entry.source))
        .collect();
    assert_eq!(
        entries,
        [
            (
                "RAIL_EXT_SOCKET",
                "/run/rail/ext.sock",
                Level::Info,
                Source::Env
            ),
            (
                "RAIL_DISABLED",
                "true",
                Level::Warn("Rail Center isn't used: nothing is fetched from it"),
                Source::Env
            ),
            (
                "RAIL_PROXY_PROTECTED_HOSTS",
                "none",
                Level::Info,
                Source::Default
            ),
        ]
    );
}

#[test]
fn disabled_warns_of_no_hash_key_though_its_group_is_complete() {
    let set = [("RAIL_KEYED_HASH_KEY", "set".to_owned(), Level::Info)];
    for (key, expected) in [(" ", &[][..]), ("random", &set), (HASH_KEY, &set)] {
        let pairs = COMPLETE.map(|(name, value)| match name {
            "RAIL_DISABLED" => (name, "true"),
            "RAIL_KEYED_HASH_KEY" => (name, key),
            _ => (name, value),
        });

        let mut entries = describe(&pairs);

        entries.retain(|(name, ..)| *name == "RAIL_KEYED_HASH_KEY");
        assert_eq!(entries, expected, "{key:?}");
    }
}

#[test]
fn a_rail_variable_set_and_never_read_is_found() {
    let mut pairs = COMPLETE.to_vec();
    pairs.extend([
        ("RAIL_PROXY_PROTECTED_HOST", "mcp.example.com"),
        ("RAIL_BLANK", " "),
        ("HOME", "/root"),
    ]);

    let (_, startup) = read_startup(&pairs).unwrap();

    assert_eq!(startup.unread, ["RAIL_PROXY_PROTECTED_HOST"]);
}

#[test]
fn nothing_set_and_unused_is_unread() {
    let disabled: Vec<_> = COMPLETE
        .into_iter()
        .map(|(name, value)| match name {
            "RAIL_DISABLED" => (name, "true"),
            _ => (name, value),
        })
        .collect();
    let no_credential: Vec<_> = COMPLETE
        .into_iter()
        .filter_map(|(name, value)| match name {
            "RAIL_AUTH_MODE" => Some((name, "none")),
            "RAIL_AUTH_TOKEN" => None,
            _ => Some((name, value)),
        })
        .collect();
    for pairs in [&COMPLETE[..], &disabled, &no_credential] {
        let (_, startup) = read_startup(pairs).unwrap();
        assert!(startup.unread.is_empty(), "{pairs:?}: {:?}", startup.unread);
    }
}

#[test]
fn rail_center_and_the_ticket_are_read_together() {
    let config = read(&ENABLED).unwrap();

    let (rail_center, proxy) = config.rail_center.unwrap();
    let ticket = &proxy.ticket;
    assert_eq!(rail_center.url.to_string(), "https://rail-center.example");
    assert_eq!(ticket.agent.host_id, "host-1");
    assert_eq!(ticket.agent.sandbox_name, "sandbox-1");
    assert_eq!(ticket.refresh_interval, Duration::from_secs(600));
    assert_eq!(proxy.capture_plan_refresh, Duration::from_secs(120));
    assert_eq!(proxy.hash_key.id(), "f8f0dd96");
    let protected = config.protected_hosts.get("mcp.example.com").unwrap();
    assert_eq!((protected.tls, protected.port), (true, Some(8443)));
}

#[test]
fn rail_center_on_requires_a_protected_host() {
    let unprotected: Vec<_> = ENABLED
        .into_iter()
        .filter(|(name, _)| *name != "RAIL_PROXY_PROTECTED_HOSTS")
        .collect();

    let errors = read(&unprotected).unwrap_err();

    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(
        errors[0].starts_with("RAIL_PROXY_PROTECTED_HOSTS is required because"),
        "{errors:#?}"
    );
}

#[test]
fn disabled_still_reads_the_protected_hosts() {
    let config = read(&[
        ("RAIL_DISABLED", "true"),
        ("RAIL_PROXY_PROTECTED_HOSTS", "http://gw.internal"),
    ])
    .unwrap();
    assert!(config.rail_center.is_none());
    assert!(!config.protected_hosts.get("gw.internal").unwrap().tls);

    let errors = read(&[
        ("RAIL_DISABLED", "true"),
        ("RAIL_PROXY_PROTECTED_HOSTS", "ftp://gw.internal"),
    ])
    .unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:#?}");
}

#[test]
fn disabled_reads_no_ticket_but_judges_what_is_set() {
    assert!(
        read(&[("RAIL_DISABLED", "true")])
            .unwrap()
            .rail_center
            .is_none()
    );
    let mut set = ENABLED.to_vec();
    set.push(("RAIL_DISABLED", "true"));
    assert!(read(&set).unwrap().rail_center.is_none());

    let long = "s".repeat(256);
    let errors = read(&[
        ("RAIL_DISABLED", "true"),
        ("RAIL_CENTER_URL", "ftp://rail-center"),
        ("RAIL_SANDBOX_NAME", &long),
    ])
    .unwrap_err();

    assert_eq!(errors.len(), 2, "{errors:#?}");
    assert!(
        errors[0].starts_with("RAIL_CENTER_URL must start with"),
        "{errors:#?}"
    );
    assert!(
        errors[1].starts_with("RAIL_SANDBOX_NAME has 256 characters"),
        "{errors:#?}"
    );
}

#[test]
fn an_unreadable_disabled_flag_requires_nothing_but_judges_the_rest() {
    assert_eq!(
        read(&[("RAIL_DISABLED", "maybe")]).unwrap_err(),
        ["RAIL_DISABLED must be true or false, got: maybe"]
    );
    assert_eq!(
        read(&[("RAIL_DISABLED", "maybe"), ("RAIL_CENTER_URL", "ftp://x")])
            .unwrap_err()
            .len(),
        2
    );
}

#[test]
fn the_socket_path_is_set_absolute() {
    let (_, startup) = read_startup(&[
        ("RAIL_DISABLED", "true"),
        ("RAIL_EXT_SOCKET", "/tmp/x.sock"),
    ])
    .unwrap();
    assert!(
        startup
            .entries
            .iter()
            .any(|entry| entry.name == "RAIL_EXT_SOCKET" && entry.value == "/tmp/x.sock"),
        "{:?}",
        startup.entries
    );

    let errors = read(&[("RAIL_DISABLED", "true"), ("RAIL_EXT_SOCKET", "x.sock")]).unwrap_err();
    assert_eq!(errors, ["RAIL_EXT_SOCKET must be an absolute path"]);
}

#[test]
fn it_listens_on_exactly_one_of_the_socket_and_the_port() {
    let (_, startup) =
        read_startup(&[("RAIL_DISABLED", "true"), ("RAIL_CALLOUT_PORT", "8080")]).unwrap();
    let described: Vec<_> = startup.entries.iter().map(|entry| entry.name).collect();
    assert!(described.contains(&"RAIL_CALLOUT_PORT"), "{described:?}");
    assert!(!described.contains(&"RAIL_EXT_SOCKET"), "{described:?}");

    let both = read(&[
        ("RAIL_DISABLED", "true"),
        ("RAIL_EXT_SOCKET", "/tmp/x.sock"),
        ("RAIL_CALLOUT_PORT", "8080"),
    ])
    .unwrap_err();
    assert_eq!(
        both,
        [
            "RAIL_EXT_SOCKET and RAIL_CALLOUT_PORT are both set: set only one, the socket or the port to listen on"
        ]
    );
    let neither =
        rail_test_support::read(&[("RAIL_DISABLED", "true")], ProxyConfig::read).unwrap_err();
    assert_eq!(
        neither,
        [
            "RAIL_EXT_SOCKET or RAIL_CALLOUT_PORT is required, the socket or the port to listen on, and neither is set"
        ]
    );
    // A port refused is refused for itself, not as a second listener.
    let refused = read(&[
        ("RAIL_DISABLED", "true"),
        ("RAIL_EXT_SOCKET", "/tmp/x.sock"),
        ("RAIL_CALLOUT_PORT", "0"),
    ])
    .unwrap_err();
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(
        refused[0].starts_with("RAIL_CALLOUT_PORT must be a port"),
        "{refused:?}"
    );
}

#[test]
fn every_refusal_is_listed_at_once() {
    let errors = read(&[
        ("RAIL_CENTER_URL", "http://rail-center"),
        ("RAIL_TICKET_REFRESH_SECONDS", "0"),
        ("RAIL_EXT_SOCKET", "x.sock"),
        ("RAIL_KEYED_HASH_KEY", "x"),
    ])
    .unwrap_err();

    assert_eq!(errors.len(), 7, "{errors:#?}");
}

// Both roles hand the shared reader the message as the body's bound.
#[test]
fn both_roles_refuse_a_cap_at_the_message_limit() {
    let pairs = listening(&[
        ("RAIL_DISABLED", "true"),
        ("RAIL_CALLOUT_GRPC_MAX_MESSAGE_MB", "2"),
        ("RAIL_MAX_BODY_MB", "2"),
    ]);

    let proxy = rail_test_support::read(&pairs, ProxyConfig::read).map(|_| ());
    let gateway = rail_test_support::read(&pairs, read_gateway_config).map(|_| ());

    for errors in [proxy.unwrap_err(), gateway.unwrap_err()] {
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].starts_with("RAIL_MAX_BODY_MB"), "{errors:?}");
    }
}
