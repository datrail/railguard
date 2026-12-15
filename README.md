# RailGuard

DatRail lets an organisation decide what its AI agents may do with the MCP servers they call. Rail Center, a separate
service, keeps the rules, and issues each agent a ticket saying what it knows about that agent. RailGuard enforces those
rules on the network: a gateway in front of MCP servers judges each call against the rules, and a proxy beside the
agents attaches their tickets to the calls they make, and records those calls for Rail Center.

One Rust workspace holds both hosts and the rules language they share. The language also ships as a Python package,
`datrail-model`, so rules and capture plans can be checked, and a plan tried on sample calls, from Python, with the code
the hosts run.

## Concepts

- **Host:** a binary, `rail-apigee` or `rail-envoy`, each serving one **role** per process: the **gateway**, in front of
  MCP servers, or the **proxy**, beside the agents (`rail-envoy` only). "The proxy" is always that role; Apigee's API
  proxy is **the Apigee proxy**.
- **Machine:** where an agent runs, `RAIL_HOST_ID`; with its sandbox, `RAIL_SANDBOX_NAME`, it names the proxy's ticket.
- **Ticket:** what Rail Center says about an agent, sent in `x-rail`: a JWT signed with Ed25519, checked against Rail
  Center's signing keys; an unsigned one reads as a bad signature. Its **posture** is one of its claims, not the
  gateway's enforcement.
- **Bundle:** a gateway's rules, fetched from Rail Center: its policies, its bindings, its enforcement and its two
  fallbacks.
- **Policy:** a condition on the call and its ticket, with an action, `block` or `alert` (an **alert policy** only logs
  that it holds); policies are walked in priority order.
- **Endpoint key:** what a call names, `<gateway slug>#<path>#<method>#<tool>`, e.g.
  `edge#/mcp#tools/call#track_package`; a gateway matches it without the slug, which is always its own.
- **Binding:** an endpoint key's policies: **gated** applies only the policies it names, **open** applies none.
- **Enforcement:** `none` judges nothing, `observe` judges and logs what it would deny, `enforce` denies.
- **`binding_fallback`:** for a call naming an endpoint with no binding, or naming nothing readable: `block` denies,
  `pass` walks every enabled policy.
- **`ticket_fallback`:** for a call without a usable ticket: `block` denies, `pass` judges it without one.
- **Deny, refuse:** a denial is a 403 from the rules; a refusal is a 503 or a 413 given without a verdict.
- **Unjudged:** a call given no verdict; whether it's forwarded or refused depends on why (see
  [`GATEWAY.md`](GATEWAY.md)'s trees).
- **Capture plan:** which calls the proxy records, and what of each, fetched from Rail Center.
- **Call record:** what the proxy sends Rail Center of the calls a capture plan names, one document per window.

## Architecture

```mermaid
flowchart LR
  agent[Agent] -->|MCP call| envoy[Envoy]
  envoy <-->|ext_authz or ext_proc| railenvoy[rail-envoy]
  envoy -->|MCP call plus x-rail| apigee[Apigee]
  apigee <-->|ExternalCallout| railapigee[rail-apigee]
  apigee -->|allowed call| server[MCP server]
  envoy -.->|or: MCP call plus x-rail| gwenvoy[Envoy, or GCP's Application Load Balancer]
  gwenvoy <-.->|ext_proc or ext_authz| railenvoygw[rail-envoy as the gateway]
  gwenvoy -.->|allowed call| server
  center[Rail Center] <-->|ticket, capture plan, call records| railenvoy
  center -->|bundle, signing keys| railapigee
  railapigee -->|denials| center
```

- **Agent to proxy.** The agent's own calls, which rail-envoy doesn't trust: it removes any `x-rail` header the agent
  set, so an agent can't present a ticket of its own making, and adds this machine's ticket for a protected MCP server.
- **Proxy to gateway.** The call with its ticket in `x-rail`. rail-apigee checks the ticket against Rail Center's keys;
  one that isn't signed reads as a bad signature, as a forged one does.
- **Gateway to MCP server.** A call the rules deny gets rail-apigee's 403 instead, one it refuses a 503 or 413; any
  other is forwarded, with the `x-rail` headers removed. Where the MCP servers are behind Envoy, or GCP's Application
  Load Balancer, rail-envoy is the gateway instead (`rail gateway`, dashed), judging each call the same way.
- **Rail Center to both.** Each host fetches what it needs and keeps it through an outage. The proxy keeps its ticket
  while it's valid, and its capture plan; the gateway keeps its bundle, and the signing keys for up to 900 s. The
  gateway reports each denial back, and the proxy posts its call records.

Each host's README has its own flow: [rail-apigee's](crates/rail-apigee/README.md#architecture), and rail-envoy's
[as the proxy](crates/rail-envoy/README.md#architecture) and
[as the gateway](crates/rail-envoy/README.md#as-the-gateway).

## What's here

| Path                                                                   | What it is                                                                                                             |
| ---------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------- |
| [`crates/rail-model`](crates/rail-model/README.md)                     | The rules language: reads bundles, tickets and capture plans, judges a call, and writes its call records.              |
| [`crates/rail-model-py`](crates/rail-model-py/README.md)               | The language as a Python package, `datrail-model`.                                                                     |
| [`crates/rail-runtime`](crates/rail-runtime/README.md)                 | What a running host does around the language: its settings, Rail Center, and the gateway's judging of each call.       |
| [`crates/rail-grpc-host`](crates/rail-grpc-host/README.md)             | What both gRPC hosts share: their command line, the shared settings, listening, the gateway role, health and shutdown. |
| [`crates/rail-apigee`](crates/rail-apigee/README.md)                   | The gateway, as an Apigee callout.                                                                                     |
| [`crates/apigee-callout-proto`](crates/apigee-callout-proto/README.md) | Apigee's callout interface, as Rust code.                                                                              |
| [`crates/rail-envoy`](crates/rail-envoy/README.md)                     | The proxy, and the gateway, as an Envoy extension.                                                                     |
| [`crates/rail-test-support`](crates/rail-test-support/README.md)       | What the tests share.                                                                                                  |
| [`e2e`](e2e/README.md)                                                 | End-to-end tests: each host's image in front of the software it plugs into.                                            |
| [`e2e/apigee/apiproxy`](e2e/apigee/README.md)                          | The reference Apigee proxy, which calls rail-apigee: deployable as it is.                                              |
| [`CONFIGURATION.md`](CONFIGURATION.md)                                 | Every setting both hosts read, and what a host does at startup.                                                        |
| [`GATEWAY.md`](GATEWAY.md)                                             | What the gateway does with each request, and what both gateways share.                                                 |
| [`SECURITY.md`](SECURITY.md)                                           | What's worth attacking, what's a vulnerability, and how to report one.                                                 |
| [`vectors`](vectors/README.md)                                         | The conformance cases that define `rail-model`, one file per layer of the evaluation, and the gateway role.            |

## Images

Each host ships as an image: `ghcr.io/datrail/railguard-apigee` and `ghcr.io/datrail/railguard-envoy`.

- **Tags:** release `vX.Y.Z` is tagged `X.Y.Z`, for linux/amd64 and linux/arm64, also `X.Y`, and `latest` if it's the
  highest stable release; a prerelease only `X.Y.Z-…`. A manual run of the release workflow publishes a commit as
  `sha-<12 hex>`, to try it before a release.
- **Attestation:** an SBOM and a signed provenance attestation, which
  `gh attestation verify oci://ghcr.io/datrail/railguard-<host>:X.Y.Z --owner datrail` checks.
- **Notices:** its dependencies' licences in `/THIRD-PARTY-NOTICES`.
- **Its build:** its first log line, `starting`, gives its `version`, the release tag (`vX.Y.Z`) or `sha-<12 hex>` for a
  manual run, and its `revision`, the commit.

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
it waits at most 5 s, so give the probe a longer timeout. It takes no role: it reads only the listener settings, and
asks `127.0.0.1` when that's a port. With `--ready` it prints the state after the status, e.g. `serving (gateway: held)`
or `not serving: NOT_SERVING (proxy: expired)`.

On SIGTERM or Ctrl-C a host reports NOT_SERVING and drains for at most 5 s, then cuts the connections still open; with
Rail Center on, its role then has more time to stop, as the host's README says.

## Rail Center's routes

Each host calls Rail Center at `RAIL_CENTER_URL`, with `Authorization: Bearer <RAIL_AUTH_TOKEN>` under
`RAIL_AUTH_MODE=bearer`, accepting JSON, gzipped or not:

| Route                   | Called by   | Sends                                                      | Reads                                                                          |
| ----------------------- | ----------- | ---------------------------------------------------------- | ------------------------------------------------------------------------------ |
| `GET /v1/policy-bundle` | the gateway | `?gateway=<RAIL_GATEWAY_SLUG>`                             | the bundle                                                                     |
| `GET /v1/jwks.json`     | the gateway |                                                            | the signing keys, a JWK set: each `OKP` `Ed25519` key by its `kid`             |
| `POST /v1/denials`      | the gateway | a denial, [its fields below](#a-denial)                    | the status                                                                     |
| `GET /v1/tickets`       | the proxy   | `?host_id=<RAIL_HOST_ID>&sandbox_name=<RAIL_SANDBOX_NAME>` | `host_id` and `tickets`, each a `sandbox_name`, a `token` and its `expires_at` |
| `GET /v1/capture-plan`  | the proxy   | `?host_id=…&sandbox_name=…`, as above                      | the capture plan, or 204 for none                                              |
| `POST /v1/call-records` | the proxy   | a call record document                                     | the status                                                                     |

A body past 10 KiB is sent gzipped, with `Content-Encoding: gzip`.

### A denial

- `policy_id`: the policy that denied; absent where a fallback denied;
- `endpoint_key`: the endpoint key without its slug, null where the call named no endpoint;
- `denied_at`: when;
- `ticket_id`: the ticket's id, absent where there's none;
- `metadata.endpoint_resolution`: `resolved`, `unrecognised` or `keyless`;
- `metadata.x-rail-status`: the gateway's reading of the ticket, in `x-rail-status`'s words;
- `metadata.claimed-x-rail-status`: the `x-rail-status` the caller sent, if one value, never believed;
- `metadata.fallback`: `ticket` or `binding`, the fallback that denied, if one did.

## Development

```sh
make lint              # rustfmt and clippy
make test              # the Rust tests
make test-py           # builds the datrail-model wheel and runs its tests; needs uv
make check             # all three, plus the Python lint
make fmt-md            # formats the markdown with Prettier; make lint-md checks it; needs npx
make fmt-vectors       # formats the conformance vectors with Prettier; make lint-vectors checks it; needs npx
make coverage-vectors  # which of rail-model's lines the vectors reach; needs cargo-llvm-cov
make proto             # regenerates the Apigee callout's Rust code from its .proto
```

The end-to-end stacks need Docker and run separately: [their commands](e2e/README.md#commands). Mutation testing is
`cargo mutants --test-workspace true`, since crates are tested through others.

A change comes with:

- tests through the crate's public interface, one row per code path;
- for `rail-model`'s behaviour, the vectors first, then the code;
- `make check` and `make lint-md` passing.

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
