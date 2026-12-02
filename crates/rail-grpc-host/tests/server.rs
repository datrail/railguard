use rail_grpc_host::{BodyBound, Listener, Server, read_callout_port, read_server};
use rail_runtime::{Level, Refused, Settings, Variables};

const MB: usize = 1024 * 1024;

// The server as a host on a port reads it, its body cap 1 MiB unless set, within `bound`.
fn read_within(settings: &mut Settings, bound: BodyBound) -> Result<Server, Refused> {
    let read_listener = |settings: &mut Settings| {
        read_callout_port(settings, Some(1)).map(|port| Listener::Tcp(port.unwrap()))
    };
    read_server(settings, read_listener, 1, bound)
}

fn read(pairs: &[(&str, &str)]) -> Result<Server, Vec<String>> {
    rail_test_support::read(pairs, |settings| read_within(settings, BodyBound::Message))
        .map(|(server, _)| server)
}

#[test]
fn each_setting_is_described_in_the_startup_lines_order() {
    let pairs = [
        ("RAIL_MAX_BODY_MB", "2"),
        ("RAIL_CALLOUT_GRPC_MAX_MESSAGE_MB", "3"),
        ("RAIL_CALLOUT_PORT", "9090"),
        ("RAIL_LOG_LEVEL", "debug"),
        ("RAIL_LOG_FORMAT", "text"),
    ];

    let entries =
        rail_test_support::describe(&pairs, |settings| read_within(settings, BodyBound::Message));

    assert_eq!(
        entries,
        [
            ("RAIL_LOG_FORMAT", "text".to_owned(), Level::Info),
            ("RAIL_LOG_LEVEL", "debug".to_owned(), Level::Info),
            ("RAIL_CALLOUT_PORT", "9090".to_owned(), Level::Info),
            (
                "RAIL_CALLOUT_GRPC_MAX_MESSAGE_MB",
                "3".to_owned(),
                Level::Info
            ),
            ("RAIL_MAX_BODY_MB", "2".to_owned(), Level::Info),
        ]
    );
    let server = read(&pairs).unwrap();
    assert_eq!(
        (server.max_message_bytes, server.max_body_bytes),
        (3 * MB, 2 * MB)
    );
}

#[test]
fn unset_the_body_cap_takes_the_hosts_default() {
    let entries =
        rail_test_support::describe(&[], |settings| read_within(settings, BodyBound::Message));

    let described = |setting: &str| {
        entries
            .iter()
            .find(|(name, ..)| *name == setting)
            .map(|(_, value, _)| value.clone())
    };
    assert_eq!(described("RAIL_MAX_BODY_MB").as_deref(), Some("1"));
    assert_eq!(described("RAIL_CALLOUT_PORT").as_deref(), Some("1"));
    assert_eq!(read(&[]).unwrap().max_body_bytes, MB);
}

#[test]
fn a_port_or_limit_out_of_range_is_refused_for_itself() {
    // Far past any bound, so a bound is checked without pinning it.
    for (name, value) in [
        ("RAIL_CALLOUT_PORT", "0"),
        ("RAIL_CALLOUT_GRPC_MAX_MESSAGE_MB", "0"),
        ("RAIL_CALLOUT_GRPC_MAX_MESSAGE_MB", "100000"),
        ("RAIL_MAX_BODY_MB", "0"),
        ("RAIL_MAX_BODY_MB", "100000"),
    ] {
        let errors = read(&[(name, value)]).unwrap_err();

        assert_eq!(errors.len(), 1, "{name}={value}: {errors:?}");
        assert!(errors[0].starts_with(name), "{errors:?}");
    }
}

#[test]
fn a_cap_at_the_message_limit_is_refused_within_the_message_only() {
    let pairs = [
        ("RAIL_MAX_BODY_MB", "2"),
        ("RAIL_CALLOUT_GRPC_MAX_MESSAGE_MB", "2"),
    ];
    let variables: Variables = pairs.iter().copied().collect();

    let read_directly = read_within(&mut Settings::new(&variables), BodyBound::Message);
    let host = BodyBound::Host {
        bytes: MB,
        why: "the host's limit",
    };
    let within_a_host = read_within(&mut Settings::new(&variables), host);

    assert!(read_directly.is_err());
    assert!(within_a_host.is_ok());
    assert_eq!(
        read(&pairs).unwrap_err(),
        [
            "RAIL_MAX_BODY_MB must be below RAIL_CALLOUT_GRPC_MAX_MESSAGE_MB, the largest message \
             read: a buffered body arrives as one message, with the request's headers"
        ]
    );
}

#[test]
fn a_host_limit_is_described_with_the_cap_only_when_lower() {
    for (limit_mb, described) in [
        (1, "2 (1048576 bytes in force: the host's limit)"),
        (2, "2"),
    ] {
        let bound = BodyBound::Host {
            bytes: limit_mb * MB,
            why: "the host's limit",
        };
        let entries = rail_test_support::describe(&[("RAIL_MAX_BODY_MB", "2")], |settings| {
            read_within(settings, bound)
        });

        let body = entries
            .iter()
            .find(|(name, ..)| *name == "RAIL_MAX_BODY_MB")
            .map(|(_, value, _)| value.as_str());
        assert_eq!(body, Some(described), "{limit_mb}");
    }
}
