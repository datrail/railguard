# rail-grpc-host

Both hosts are gRPC servers, and both need to answer health checks and to stop cleanly when told to. This crate does
that once for both, so they can't differ. See the [main README](../../README.md) for the system around it.

## Entry points

- **`run`** is a binary's whole process: it reads the command line (`parse_command`), `<role>` or `probe [--ready]`,
  against the `Role`s the binary carries, a role having no default; then serves the role, the host reading its own
  settings, or probes the listener the host reads;
- **`Statuses`** and **`Readiness`**, the health service:
  - `""` and the services a host names are liveness;
  - `rail.Ready` is readiness, SERVING while every role's `RoleCheck` says it's ready, read on each check, with each
    role's state in the answer's metadata (`rail-ready-<role>`);
  - a watch of `rail.Ready` hears a change only once a check has read it;
  - once stopping, all are NOT_SERVING for good;
- **`check_held`** builds a role's check on what it holds, a role with nothing held (Rail Center disabled) always ready;
- **`Listener`**, where a host listens: a unix socket (one left by an earlier run replaced, made group-writable for
  Envoy) or a port, on every interface;
- **`read_server`** reads the settings every host reads alike into a `Server`, in the startup line's order: the log's
  format and level, the listener as the host reads it, the largest gRPC message and the largest body;
- **`prepare`** sets the log level, logs the settings, handles SIGTERM and binds the listener, before the host starts
  its role; a listener it can't bind exits as a refused configuration does;
- **`start_role`** starts a role's Rail Center side, unless Rail Center is disabled, and exits if it can't;
- **`Prepared::serve`** serves until SIGTERM or Ctrl-C, then reports NOT_SERVING and lets the server finish what it's
  serving, for at most 5 s, before cutting the connections still open, and stops the role;
- **`probe`** asks the server's own `grpc.health.v1` on a `Listener`, over loopback for a port, for an exec probe, and
  exits 0 only on SERVING, printing each role's state the server gives after the status;
- **`ask_health`** is the same check, its answer returned.

## What it doesn't do

- **Nothing of what makes a role ready:** each host supplies its roles' checks.
- **Nothing of Rail Center:** what a role starts and stops is `rail-runtime`'s, as are the settings and the log it reads
  them through; `rail-runtime` stays free of gRPC.

## Testing

The probe and the health service are tested here, each role's states in its host; the drain and the SIGTERM wait through
`rail-envoy`'s binary (`tests/shutdown.rs`), so give cargo-mutants
`--test-package rail-grpc-host --test-package rail-envoy`. `rail-apigee`'s tests don't repeat them.
