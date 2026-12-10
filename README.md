# RailGuard

DatRail lets an organisation decide what its AI agents may do with the MCP servers they call. Rail Center, a separate
service, keeps the rules, and issues each agent a ticket saying what it knows about that agent. RailGuard enforces those
rules on the network: a gateway in front of MCP servers judges each call against the rules, and a proxy beside the
agents attaches their tickets to the calls they make, and records those calls for Rail Center.

It's one Rust workspace for both, and for the rules language they share. The language is also built as a Python package,
so Rail Center can check a rule or a capture plan, and try a plan on sample calls, with the code the gateway and the
proxy run.

## Architecture

```mermaid
flowchart LR
  agent[Agent] -->|MCP call| envoy[Envoy]
  envoy <-->|ext_authz or ext_proc| railenvoy[rail-envoy]
  envoy -->|MCP call plus x-rail| apigee[Apigee]
  apigee <-->|ExternalCallout| railapigee[rail-apigee]
  apigee -->|allowed call| server[MCP server]
  center[Rail Center] <-->|ticket, capture plan, call records| railenvoy
  center -->|policy bundle, signing keys| railapigee
  railapigee -->|denials| center
```

- **Agent to proxy.** The agent's own calls, which rail-envoy doesn't trust: it removes any `x-rail` header the agent
  set, so an agent can't present a ticket of its own making, and adds this host's ticket for a protected MCP server.
- **Proxy to gateway.** The call with its ticket in `x-rail`. rail-apigee checks a signed ticket against Rail Center's
  keys; an unsigned one is read as it is, so it's only as good as the path from the proxy.
- **Gateway to MCP server.** A call the rules deny gets rail-apigee's refusal instead; any other is forwarded, with the
  `x-rail` headers removed. Where the MCP servers are behind Envoy, or GCP's Application Load Balancer, rail-envoy is
  the gateway instead (`rail gateway`), judging each call the same way.
- **Rail Center to both.** Each host fetches what it needs and keeps it through an outage: the proxy its ticket while
  it's valid and its capture plan, the gateway its bundle, and the keys tickets are signed with for 900 s. The gateway
  reports each denial back, so people can see what was stopped and why, and the proxy posts its call records.

Each host's README has its own flow: [rail-apigee](crates/rail-apigee/README.md#architecture) and
[rail-envoy](crates/rail-envoy/README.md#architecture).

## What's here

| Path                                                                   | What it is                                                                                                             |
| ---------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------- |
| [`crates/rail-model`](crates/rail-model/README.md)                     | The rules language: reads bundles, tickets and capture plans, judges a call, and writes its call records.              |
| [`crates/rail-model-py`](crates/rail-model-py/README.md)               | The language as a Python package, `datrail-model`, for Rail Center and RailDash.                                       |
| [`crates/rail-runtime`](crates/rail-runtime/README.md)                 | What a running host does around the language: its settings, Rail Center, and the gateway's judging of each call.       |
| [`crates/rail-grpc-host`](crates/rail-grpc-host/README.md)             | What both gRPC hosts share: their command line, the shared settings, listening, the gateway role, health and shutdown. |
| [`crates/rail-apigee`](crates/rail-apigee/README.md)                   | The gateway, as an Apigee callout.                                                                                     |
| [`crates/apigee-callout-proto`](crates/apigee-callout-proto/README.md) | Apigee's callout interface, as Rust code.                                                                              |
| [`crates/rail-envoy`](crates/rail-envoy/README.md)                     | The proxy, and the gateway, as an Envoy extension.                                                                     |
| [`crates/rail-test-support`](crates/rail-test-support/README.md)       | What the tests share.                                                                                                  |
| [`e2e`](e2e/README.md)                                                 | End-to-end tests: each host's image in front of the software it plugs into.                                            |
| [`CONFIGURATION.md`](CONFIGURATION.md)                                 | Every setting both hosts read.                                                                                         |
| [`GATEWAY.md`](GATEWAY.md)                                             | What the gateway does with each request, and what both gateways share.                                                 |
| [`vectors`](vectors/README.md)                                         | The conformance cases that define `rail-model`, one file per layer of the evaluation, and the gateway role.            |

## Development

```sh
make lint         # rustfmt and clippy
make test         # the Rust tests
make test-py      # builds the datrail-model wheel and runs its tests; needs uv
make check        # all three, plus the Python lint
make fmt-md       # formats the markdown with Prettier; make lint-md checks it; needs npx
make fmt-vectors  # formats the conformance vectors with Prettier; make lint-vectors checks it; needs npx
```

The end-to-end stacks need Docker and run separately; see [`e2e`](e2e/README.md).

## Images

Each host ships as an image: `ghcr.io/datrail/railguard-apigee` and `ghcr.io/datrail/railguard-envoy`. Release `vX.Y.Z`
is tagged `X.Y.Z`, for linux/amd64 and linux/arm64, also `X.Y`, and `latest` if it's the highest stable release; a
prerelease is tagged only `X.Y.Z-…`. Each carries an SBOM and a signed provenance attestation, which
`gh attestation verify oci://ghcr.io/datrail/railguard-<host>:X.Y.Z --owner datrail` checks, and its dependencies'
licences in `/THIRD-PARTY-NOTICES`. Its first log line, `starting`, gives the release tag and the commit.

`docker build -f crates/rail-<host>/Dockerfile .` builds one, from the repository root: distroless, as uid 10001. The
binary is `/usr/local/bin/rail`, the entrypoint, with no default role: run the image with its role, and for a health
check, see [Health and shutdown](#health-and-shutdown). Each host's README says what's its own.

## Health and shutdown

Each host serves `grpc.health.v1` on its listener:

- `""`, and the services the host names, are liveness, SERVING while it serves;
- `rail.Ready` is readiness, SERVING while its role is ready, as the host's README says, or with Rail Center disabled;
- all are NOT_SERVING once it's stopping;
- a readiness answer gives the role's state in its metadata, `rail-ready-<role>`: one of the role's own, `disabled`, or
  `stopping`.

`rail probe [--ready]` (`rail-<host> probe` built from source) asks it, for an exec probe, and exits 0 only on SERVING;
it waits at most 5 s, so give the probe a longer timeout. It names no role, since the server answers for its own, and
reads only the host's listener settings, asking `127.0.0.1` for a port. With `--ready` it prints the state after the
status, e.g. `serving (gateway: held)` or `not serving: NOT_SERVING (proxy: expired)`.

On SIGTERM or Ctrl-C a host reports NOT_SERVING and drains for at most 5 s, then cuts the connections still open; with
Rail Center on, its role then has more time to stop, as the host's README says.

## Related

- [datrail-project](https://github.com/datrail/datrail-project#readme) is the entry point to DatRail: how its components
  fit together.
- [RailMon](https://github.com/datrail/railmon) scans an agent's environment; its redaction rule for a URL's path is the
  one `rail-model` ports.
- [RailDash](https://github.com/datrail/raildash) presents captures locally, and is to try a rule on a sample call
  through `datrail-model`.

## Security

To report a vulnerability, see [SECURITY.md](SECURITY.md): privately, through the repository's Security tab, not as an
issue.

## License

Apache-2.0. See [LICENSE](LICENSE).
