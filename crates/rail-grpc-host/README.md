# rail-grpc-host

Both hosts are gRPC servers, and both need to read the same settings, listen, answer health checks and stop cleanly when
told to. This crate does that once for both, so they can't differ. See the [main README](../../README.md) for the system
around it.

## Entry points

- **`run`** is a binary's whole process: it reads the command line, `<role>` or `probe [--ready]`, against the `Role`s
  the binary carries, a role having no default; then serves the role, the host reading its own settings, or probes the
  listener the host reads, over loopback for a port, exiting 0 only on SERVING and printing each role's state the server
  gives after the status;
- **`Statuses`** and **`Readiness`**, the health service:
  - `""` and the services a host names are liveness;
  - `rail.Ready` is readiness, SERVING while the process's one role's `RoleCheck` says it's ready, read on each check,
    with the role's state in the answer's metadata (`rail-ready-<role>`);
  - a watch of `rail.Ready` hears a change only once a check has read it;
  - once stopping, all are NOT_SERVING for good;
- **`check_held`** builds a role's check on what it holds, a role with nothing held (Rail Center disabled) always ready;
- **`Listener`**, where a host listens: a unix socket (one left by an earlier run replaced, made group-writable for
  Envoy) or a port, on every interface;
- **`read_server`** reads the settings every host reads alike into a `Server`, in the startup line's order: the log's
  format and level, the listener as the host reads it (`read_callout_port` for a port), the largest gRPC message and the
  largest body, which must be below the message (`BodyBound::Message`) or is described with a lower limit of the host's
  own (`BodyBound::Host`);
- **`GatewayConfig`** and **`serve_gateway`**, the gateway role as both hosts read and serve it, each adding its own
  callouts;
- **`prepare`** sets the log level, logs the settings, handles SIGTERM and binds the listener, before the host starts
  its role; a listener it can't bind exits as a refused configuration does;
- **`start_role`** starts a role's Rail Center side, unless Rail Center is disabled, and exits if it can't;
- **`Prepared::serve`** builds the health service, logs that it's serving, then serves until SIGTERM or Ctrl-C, then
  reports NOT_SERVING and lets the server finish what it's serving, for at most 5 s, before cutting the connections
  still open, and stops the role;
- **`ask_health`** asks the server's own `grpc.health.v1` on a `Listener`, as the probe does, its answer returned.

## What it doesn't do

- **Nothing of what a role does:** judging, capture, readiness and Rail Center are `rail-runtime`'s, as are the settings
  and the log this crate reads them through; it starts, serves and stops them, and `rail-runtime` stays free of gRPC.

## Testing

The shared settings (`tests/server.rs`), the probe's answers and the health service are tested here; the proxy's states
in `rail-runtime`'s ticket holder, the gateway's in the hosts. The command line, the listener, the drain and the SIGTERM
wait are tested through the hosts' binaries (`rail-envoy`'s `tests/startup.rs` and `tests/shutdown.rs`, `rail-apigee`'s
`tests/serve.rs`), so give cargo-mutants
`--test-package rail-grpc-host --test-package rail-envoy --test-package rail-apigee`.
