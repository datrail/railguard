use rail_grpc_host::{BodyBound, HostLimit, Listener, Server, read_callout_port, read_server};
use rail_runtime::{Level, Refused, Settings};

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
    ];

    let entries =
        rail_test_support::describe(&pairs, |settings| read_within(settings, BodyBound::Message));

    assert_eq!(
        entries,
        [
            ("RAIL_LOG_FORMAT", "json".to_owned(), Level::Info),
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
        (
            server.listener,
            server.max_message_bytes,
            server.max_body_bytes
        ),
        (Listener::Tcp(9090), 3 * MB, 2 * MB)
    );
}

#[test]
fn a_port_or_limit_out_of_range_is_refused_for_itself() {
    for name in [
        "RAIL_CALLOUT_PORT",
        "RAIL_CALLOUT_GRPC_MAX_MESSAGE_MB",
        "RAIL_MAX_BODY_MB",
    ] {
        let errors = read(&[(name, "0")]).unwrap_err();

        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].starts_with(name), "{errors:?}");
    }
}

#[test]
fn within_the_message_a_cap_at_the_message_limit_is_refused() {
    let errors = read(&[("RAIL_MAX_BODY_MB", "16")]).unwrap_err();

    assert_eq!(
        errors,
        [
            "RAIL_MAX_BODY_MB must be below RAIL_CALLOUT_GRPC_MAX_MESSAGE_MB, the largest message \
             read: a body buffered arrives as one message, with the request's headers"
        ]
    );
}

#[test]
fn within_the_message_a_refused_message_limit_is_refused_once() {
    let errors = read(&[("RAIL_CALLOUT_GRPC_MAX_MESSAGE_MB", "0")]).unwrap_err();

    assert_eq!(errors.len(), 1, "{errors:?}");
}

#[test]
fn a_host_limit_is_described_with_the_cap_only_when_lower() {
    for (limit_mb, described) in [
        (1, "2 (1048576 bytes in force: the host's limit)"),
        (2, "2"),
    ] {
        let bound = BodyBound::Host(HostLimit {
            bytes: limit_mb * MB,
            why: "the host's limit",
        });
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
