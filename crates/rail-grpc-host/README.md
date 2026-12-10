# rail-grpc-host

Both hosts are gRPC servers, and both need to read the same settings, listen, answer health checks and stop cleanly when
told to. This crate does that once for both, so they can't differ. See the [main README](../../README.md) for the system
around it.

## Entry points

- **`run`** is a binary's whole process:
  1. it reads the command line, `<role>` or `probe [--ready]`, against the `Role`s the binary carries, with no default
     role;
  2. for a role, it serves it, the host reading its own settings;
  3. for `probe`, it asks the listener the host reads, over loopback for a port, and exits 0 only on SERVING; with
     `--ready`, it prints the role's state after the status;
- **`Statuses`**, the health service:
  - `""` and the services a host names are liveness;
  - `rail.Ready` is readiness, SERVING while the process's one role's `RoleCheck` says it's ready, read on each check,
    with the role's state in the answer's metadata (`rail-ready-<role>`);
  - a watch of `rail.Ready` hears a change only once a check has read it;
  - once stopping, all are NOT_SERVING for good;
- **`Listener`**, where a host listens: a unix socket (one left by an earlier run replaced, made group-writable for
  Envoy) or a port, on every IPv4 interface;
- **`read_server`** reads the settings every host reads alike into a `Server`, in the startup line's order: the log's
  format and level, the listener as the host reads it (`read_callout_port` for a port), the largest gRPC message and the
  largest body, which must be below the message (`BodyBound::Message`) or is described with a lower limit of the host's
  own (`BodyBound::Host`);
- **`serve_role`** serves a host's role as its `Serving` says (the line it logs, its own services):
  1. it sets the log level, logs the settings, handles SIGTERM and binds the listener; one it can't bind exits 2, as a
     refused configuration does;
  2. it starts the role's Rail Center side, unless Rail Center is disabled (the role then always ready); one that can't
     start exits 1;
  3. it logs that it's serving, and serves until SIGTERM or Ctrl-C;
  4. it reports NOT_SERVING, lets the server finish what it's serving for at most 5 s, cuts the connections still open,
     and stops the role;
- **`GatewayConfig`** and **`serve_gateway`**, the gateway role as both hosts read and serve it, each adding its own
  callouts;
- **`ask_health`** asks the server's own `grpc.health.v1` on a `Listener`, as the probe does, its answer returned.

## What it doesn't do

- **Nothing of what a role does:** judging, capture, what makes a role ready, and talking to Rail Center are
  `rail-runtime`'s, as are `Settings` and the log; this crate reads settings through them, starts, serves and stops the
  roles, and `rail-runtime` stays free of gRPC.

## Testing

The shared settings (`tests/server.rs`), the gateway's configuration (`tests/gateway.rs`), the probe's answers and the
health service are tested here; the proxy's states in `rail-runtime`'s ticket holder, the gateway's in the hosts. The
command line and the socket listener are tested through `rail-envoy`'s binary (`tests/startup.rs`), the drain and the
SIGTERM wait through both binaries' (`rail-envoy`'s `tests/shutdown.rs`, `rail-apigee`'s `tests/serve.rs`), the port
listener also through `rail-apigee`'s, so give cargo-mutants
`--test-package rail-grpc-host --test-package rail-envoy --test-package rail-apigee`.
