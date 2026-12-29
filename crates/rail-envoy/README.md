# rail-envoy

The proxy, for AI agents whose calls go out through Envoy. When an agent calls a protected MCP server, rail-envoy adds
the ticket Rail Center issued, so the server's gateway can judge the call, and sends the call on to that server. It
removes any such header the agent set itself, so an agent can't present a ticket of its own making.

It's also the gateway for MCP servers behind Envoy or GCP's Application Load Balancer (through a Service Extension): it
judges each MCP `POST` against the bundle, as rail-apigee does (see [As the gateway](#as-the-gateway)). See the
[main README](../../README.md) for the system around it.

## Architecture

```mermaid
flowchart LR
  agent[Agent] -->|MCP call| filter
  subgraph envoy[Envoy]
    filter[ext_authz or ext_proc] --> route{x-rail-upstream}
    route -->|tls| tls[HTTPS forward proxy]
    route -->|plain| plain[plain forward proxy]
  end
  filter <-->|gRPC over a unix socket or TCP| ext[rail-envoy]
  tls --> server[MCP server]
  plain --> server
  center[Rail Center] <-->|ticket, capture plan, call records| ext
```

ext_authz and ext_proc over a unix socket, `RAIL_EXT_SOCKET`, or TCP, `RAIL_CALLOUT_PORT`: exactly one must be set.

## As the proxy

Whatever reaches it can ask for the ticket, so the proxy belongs on the socket; a port must be reachable only by Envoy.
For a request to a protected host, matched on its `:authority`, it sets:

- `x-rail` with this proxy's ticket from Rail Center, or `x-rail-status` with why there is none (neither under
  `RAIL_DISABLED=true`);
- `x-rail-upstream: tls`, or `plain` for an `http://` entry, for Envoy to route on;
- `:authority` to the host and port to connect to: the entry's port, else the agent's, where `:80` counts as none.

Any other request gets none of these. From every request it removes each `x-rail` and `x-rail-*` header the agent set,
and each header whose name has an `_`, then adds its own.

- **Allows every request:** judging is the gateway's.
- **Never logs the ticket,** only a fingerprint showing that it rotated.
- **Captures what the agent calls,** under the plan Rail Center serves (see [Capture](#capture)), never changing a call.

## Run the proxy beside Envoy

Envoy's configuration is the customer's, so we can only recommend it. The proxy needs at least:

- ext_authz or ext_proc on the request headers, over the unix socket;
- either fail closed (`failure_mode_allow: false`), or fail open with Envoy removing `x-rail`, `x-rail-*` and `_`
  headers before the route is picked and before the callout: `early_header_mutation_extensions` and
  `headers_with_underscores_action: DROP_HEADER` on the connection manager.
  - Otherwise, while rail-envoy is down, the agent's own headers cross, and its `x-rail-upstream` picks the route.
  - Failing open, while it's down a protected host's requests go as the agent sent them, over plain HTTP, usually at
    port 80, so they usually fail to connect, and no ticket is sent;
- every request header reported: no `allowed_headers` or `disallowed_headers` on ext_authz, no `forward_rules` on
  ext_proc. Otherwise only `x-rail`, `x-rail-status` and `x-rail-upstream` are sure to be removed, and capture reads a
  header Envoy leaves out as not sent;
- `allow_all_routing` (ext_authz's `decoder_header_mutation_rules`, ext_proc's `mutation_rules`), so it can rewrite
  `:authority`, and no rules that refuse its other changes, which Envoy may otherwise drop silently;
- the route picked again after the callout: `clear_route_cache: true` on ext_authz; ext_proc's answer asks for it;
- routes on `x-rail-upstream` to an HTTPS and a plain dynamic forward proxy cluster, each removing the header before the
  upstream;
- for capture, the request's body, as below. Without it, every call is counted with its body not sent.

[`e2e/envoy-proxy/envoy-ext-authz.yaml`](../../e2e/envoy-proxy/envoy-ext-authz.yaml) and
[`envoy-ext-proc.yaml`](../../e2e/envoy-proxy/envoy-ext-proc.yaml) are working examples; they fail open.

### The body, for capture

Recommended: a body within `RAIL_MAX_BODY_MB` sent whole, a larger one cut short, and no call ever refused for its size.
With the default cap, 1 MiB:

```yaml
# The listener: Envoy's buffer limit (1 MiB by default) above RAIL_MAX_BODY_MB, over HTTP/1. A
# route's or virtual host's `request_body_buffer_limit` can only raise it, the larger applying.
per_connection_buffer_limit_bytes: 2097152

# ext_authz: as bytes, so one that isn't UTF-8 arrives unchanged; cut at `max_request_bytes`,
# above RAIL_MAX_BODY_MB and no more than the buffer limit.
with_request_body:
  max_request_bytes: 2097152
  allow_partial_message: true
  pack_as_bytes: true

# Or ext_proc: the body held up to the buffer limit, then sent on; the trailers sent too, which
# over HTTP/1 Envoy keeps only with `http_protocol_options: {enable_trailers: true}`.
processing_mode:
  request_header_mode: SEND
  response_header_mode: SKIP
  request_body_mode: BUFFERED_PARTIAL
  request_trailer_mode: SEND
allow_content_length_header: true
```

Past these, Envoy answers 413 itself, in front of rail-envoy:

- ext_authz: without `allow_partial_message`, a body past `max_request_bytes`, which then replaces the buffer limit;
  with it, a body past the buffer limit when `max_request_bytes` is above it;
- ext_proc `BUFFERED`, which works too, to a body past the buffer limit.

Keep `max_request_bytes`, and the buffer limit with ext_proc, below `RAIL_CALLOUT_GRPC_MAX_MESSAGE_MB` (16 MiB by
default) with room for the headers: a message past it fails its stream, and the call goes on under Envoy's failure mode,
as [`CONFIGURATION.md`](../../CONFIGURATION.md#rail_callout_grpc_max_message_mb) says. Over HTTP/2, the buffer limit is
the stream's `initial_stream_window_size` (16 MiB by default), not the listener's: with ext_proc, set it below too.

`BUFFERED_PARTIAL` drops `Content-Length` without `allow_content_length_header`, so the upstream gets the body chunked;
without `request_trailer_mode: SEND`, a request with trailers and no body is counted as cut short. ext_proc's other
modes send no body capture reads.

### The path

Capture, and the gateway's endpoint, read a path normalised as [`GATEWAY.md`](../../GATEWAY.md#paths) says. Recommended
on the connection manager:

```yaml
# The upstream gets the path normalised: unreserved escapes decoded, dot segments resolved.
normalize_path: true
# Never UNESCAPE_AND_FORWARD, which decodes `%2F` before resolving dots: `/a/..%2fb` reaches the
# upstream as `/b`.
path_with_escaped_slashes_action: KEEP_UNCHANGED
```

Envoy hands ext_authz and ext_proc the path it forwards, under these as under its defaults. A path holding `#` or not
starting with `/` matches no capture entry (a `#` leaves the gateway's endpoint unrecognised), and Envoy refuses either
with 400 before any callout.

## At startup

It runs as `rail-envoy proxy` or `rail-envoy gateway` (`rail proxy`, `rail gateway` in its image), one role per process,
starting as [`CONFIGURATION.md`](../../CONFIGURATION.md#at-startup) says. A socket left by an earlier run is replaced,
and anything else at the path refused; the socket is made `0660`, since Envoy runs in its group as another user. It
starts fetching the ticket and the capture plan, or as the gateway the bundle and the signing keys, then logs
`serving Envoy`.

## When Rail Center is down

As the gateway, see [`GATEWAY.md`](../../GATEWAY.md#what-both-gateways-share). As the proxy, the ticket held is kept
while it's valid, and fetched again with a backoff. It's refreshed at half its remaining life, or after
`RAIL_TICKET_REFRESH_SECONDS`, whichever comes first, so a short one is replaced before it lapses. Without a valid
ticket, a protected host's calls carry `x-rail-status`:

- `issuer-unreachable`: no ticket held, and Rail Center hasn't answered yet, or last failed or refused (rather than
  saying there's none);
- `expired`: the ticket held lapsed with no valid one to replace it;
- `not-found`: Rail Center answered that this machine and sandbox have no ticket.

## Capture

With Rail Center on, the proxy fetches this agent's capture plan (`GET /v1/capture-plan`, every
`RAIL_CAPTURE_PLAN_REFRESH_SECONDS`) and, while it holds one, counts each call ext_authz or ext_proc sees in windows of
the plan's length, grouped by the plan's entry taking it and the values its record keeps, such as a tool's repository. A
changed plan closes its window, queued to post, and opens the next under the new one. Each window is posted as a call
record document (`POST /v1/call-records`), gzipped past 10 KiB (`Content-Encoding: gzip`), retried while Rail Center is
down. A call is never delayed by capture: it's handed to capture's own thread, and one past the 4096 waiting is dropped
and counted.

- An empty window, with no call recorded or dropped, is posted too, so a quiet agent can be told from capture not
  running. It's sent after the others, one at most waiting; losing it counts no window dropped.
- A document whose JSON is past 4 MiB, the most Rail Center takes, is dropped and counted in the next document.

While no plan is applied, it captures nothing, but still posts, as an empty window, a document for each window that
reaches its end, saying why:

- `no_plan`: before Rail Center answers, or after a 204;
- `plan_invalid`, `plan_unknown` or `redaction_mismatch`: a plan refused, with its hash.

These windows are the last applied plan's length, else 900 s. One cut short isn't posted: by a new plan (as at a
restart), another reason not to capture, the clock stepping back over a minute, or a stop. A plan refused while another
is applied is only logged, the one applied capturing on.

Capture logs its faults as [repeats are](../../GATEWAY.md#what-it-logs): a call the catch-all took for its body unread,
at `warn` per reason, and a recording that panicked, at `error`. An entry holding a condition the proxy can't use is
said once per plan, at `error`.

A plan can ask for two facts it doesn't ask the value for: `keyed_hash`, the value hashed under
[`RAIL_KEYED_HASH_KEY`](../../CONFIGURATION.md#rail_keyed_hash_key), and `is_set`, whether the call sent one, written
`"true"` or `"false"`. A header can be read for these two alone, `cookie` and `proxy-authorization` for `is_set` alone:

- an empty header counts as not sent;
- one sent twice, or holding a comma, as Envoy may join the two, is `{"lost": "ambiguous"}` hashed, and set.

Two more never keep a value, and read no header:

- `unlisted_key`, on an object of the body: its first key, in code-point order, that the plan's `listed` (1 to 200
  names, compared exactly) doesn't hold; `null` where all are listed. A key that is no plain name, such as an email
  address, is `{"lost": "replaced"}`, and a value that isn't an object is `{"lost": "not_text"}`.
- `sql_kind`, on a text of the body, the path or the query: whether it, as SQL, would `read` or `write`, or is `other`;
  `{"lost": "budget"}` past 200,000 characters. Ask it only of a field that carries SQL: prose can start with a verb
  too, and "Update me" is a `write`.

Every document names the key by its id, `keyed_hash_key_id`. Set the key, the same for all of an agent's proxies and out
of the agent's reach: without one, anyone can guess a value back from its hash.

The body read is the one Envoy sends, up to `RAIL_MAX_BODY_MB` (1 MiB by default): ext_authz's (`with_request_body`,
with `pack_as_bytes: true`, so a body that isn't UTF-8 arrives unchanged), or ext_proc's `BUFFERED` or
`BUFFERED_PARTIAL` body message, as [recommended](#the-body-for-capture). A body isn't read if it wasn't sent, was cut
short, or is past the cap or the 256 MiB all kept bodies share. The call is still counted, in `truncated.body_unread`,
under the catch-all where an entry would have read its body. ext_proc's `NONE`, or no mode named, sends no body, and its
streamed modes' bodies aren't kept. A body is cut short:

- with ext_authz, of its `Content-Length`, or when Envoy's `x-envoy-auth-partial-body` is `true`. It stays `false` when
  Envoy stops at `max_request_bytes`, so a chunked body cut there is told only by passing the cap: set
  `max_request_bytes` above `RAIL_MAX_BODY_MB`;
- with ext_proc, of its `Content-Length`, or, in `BUFFERED_PARTIAL` and chunked, when its message doesn't end the
  request, as one followed by trailers doesn't either;
- with ext_proc, when its stream ends before its body is sent.

Past the cap, a body without a `Content-Length` (chunked, or HTTP/2) is sized as what Envoy sent, about
`max_request_bytes` or the buffer limit, so a capture entry's size over the whole body (`["request", "body"]`) is a
lower bound.

## As the gateway

```mermaid
flowchart LR
  agent[Agent] -->|MCP call| filter
  subgraph lb[Envoy, or GCP's load balancer]
    filter[ext_proc or ext_authz]
  end
  filter <-->|gRPC over TCP or a unix socket| gw[rail-envoy gateway]
  filter -->|allowed| server[MCP server]
  center[Rail Center] -->|bundle, keys| gw
  gw -->|denials| center
```

`rail gateway` judges each `POST` whole, its headers and its body (any other request goes on unjudged, its body never
gathered), through the same gateway as rail-apigee: the same waits, deadline, enforcement, fallbacks, denial reports and
answers, in [`GATEWAY.md`](../../GATEWAY.md), with Envoy's own checks in [its tree](../../GATEWAY.md#rail-envoy).

Envoy's configuration:

- **ext_proc** must send the request's headers, and its body `FULL_DUPLEX_STREAMED` or `BUFFERED`:
  - **full duplex** (the load balancer's): a `POST`'s answers are held until its body ends, by its last chunk or the
    trailers (`request_trailer_mode: SEND`); then the headers are answered, the body sent back in chunks of at most 64
    KiB, and the trailers. A `POST`'s streamed body is refused as soon as it's past the cap or the memory budget;
  - **buffered:** the headers are answered at once, and the one body message judged; Envoy holds the body up to the
    listener's `per_connection_buffer_limit_bytes` (1 MiB by default), and answers 413 itself past it. Set
    `request_trailer_mode: SEND` too, or a request with trailers and no body goes on unjudged;
  - **any other body mode** (`STREAMED`, the load balancer's default, `BUFFERED_PARTIAL`, `NONE`, Envoy's), or a stream
    that doesn't say its mode: a `POST` is refused with 503 and an error line naming it (gated as
    [repeats are](../../GATEWAY.md#what-it-logs)), since the whole body can't be seen first. A stream in
    `observability_mode`, whose answers Envoy ignores, ends in a gRPC error instead.
- **ext_authz** must send the body: `with_request_body`, with `allow_partial_message: false`. A `POST`'s body Envoy
  flags as cut (`x-envoy-auth-partial-body`) is refused 413, and a `POST` with none, unless its `Content-Length` is 0,
  503: never judged as if whole.
- **Fail closed:** `failure_mode_allow: false`, on either filter, so a call the gateway didn't answer never reaches the
  server. A stream that fails before its call is answered, such as with a buffered body past
  `RAIL_CALLOUT_GRPC_MAX_MESSAGE_MB`, ends in an error, never as if answered.
- **Time:** Envoy's `message_timeout` (ext_proc) or `timeout` (ext_authz), both 200 ms by default, must be at least 6 s:
  above the gateway's 5 s, waits included ([`GATEWAY.md`](../../GATEWAY.md#what-both-gateways-share)).
- **Every request header reported:** no `forward_rules` or `allowed_headers`, or a rule reading a header can't see it.

[`e2e/envoy-gateway/envoy.yaml`](../../e2e/envoy-gateway/envoy.yaml) is a working example of each, and its `streamed`
listener shows a body mode refused.

### Behind GCP's load balancer

On Cloud Run, as a serverless NEG behind an HTTP/2 backend service, called by an `LbTrafficExtension`:

- `args = ["gateway"]`, `RAIL_CALLOUT_PORT` set to the container port, and HTTP/2 end to end, since it speaks gRPC over
  plaintext HTTP/2; its startup probe on `rail.Ready`;
- the extension's events `REQUEST_HEADERS`, `REQUEST_BODY` and `REQUEST_TRAILERS`,
  `request_body_send_mode: FULL_DUPLEX_STREAMED`, `failOpen: false`, and its `timeout` at least 6 s;
- the service's ingress internal and load balancing only: a Service Extension needs it to allow unauthenticated calls,
  so anything else that reaches it could drive judgements and denial reports.

## Configuration

It needs a listener, `RAIL_EXT_SOCKET` or `RAIL_CALLOUT_PORT`. Unless `RAIL_DISABLED=true`, it also needs, as the proxy,
`RAIL_CENTER_URL`, `RAIL_PROXY_PROTECTED_HOSTS`, `RAIL_HOST_ID` and `RAIL_SANDBOX_NAME`; as the gateway,
`RAIL_CENTER_URL` and `RAIL_GATEWAY_SLUG`; and `RAIL_AUTH_TOKEN` under `RAIL_AUTH_MODE=bearer`. Everything else has a
default. Every setting it reads is in `CONFIGURATION.md`: [those both hosts read](../../CONFIGURATION.md#both-hosts),
[rail-envoy's](../../CONFIGURATION.md#rail-envoy), and as the gateway
[the gateway's](../../CONFIGURATION.md#the-gateway).

## Health and shutdown

As [for both hosts](../../README.md#health-and-shutdown), on `RAIL_EXT_SOCKET` or `RAIL_CALLOUT_PORT`:

- ext_authz's and ext_proc's service names are liveness too;
- `rail.Ready` is SERVING while the proxy holds a valid ticket, or the gateway a bundle;
- its metadata: `rail-ready-proxy` `valid`, `expired`, `not-found` or `issuer-unreachable` (`x-rail-status`'s words),
  `rail-ready-gateway` `held` or `none`.

As the proxy, use readiness to hold traffic back until a ticket is held, never to restart it: a ticket that lapses turns
it not ready, and a restart wouldn't bring one. For an exec probe, `rail probe --ready`, with a timeout above 5 s.

The drain cuts the connections still open at 5 s, which matters here: Envoy keeps them, and an ext_proc stream lasts as
long as its request. With Rail Center on:

- the proxy then:
  1. counts the calls already handed to capture, untimed;
  2. closes the open window (one not capturing isn't sent);
  3. sends the documents waiting, for at most 2 s;
  4. gives its capture and Rail Center threads at most 1 s each to stop;

  so at most 9 s in all, plus the time to count those calls;

- the gateway's Rail Center thread has 1 s, so 6 s.

## Caveats

- **The proxy and ext_proc's full-duplex body mode:** the proxy doesn't send that body back, so Envoy answers 500 and
  nothing reaches the upstream. Every other body mode, and ext_authz with a body, passes the body whole. The gateway
  supports full duplex.
- **The gateway's memory:** beside [`GATEWAY.md`](../../GATEWAY.md#what-both-gateways-share)'s, each `POST`'s body is
  held until judged, up to about twice `RAIL_MAX_BODY_MB` per call in flight; size it for the calls served at once.
- **The proxy's memory:** each ext_authz request, and each ext_proc body message, is held whole, up to
  `RAIL_CALLOUT_GRPC_MAX_MESSAGE_MB`, while it's answered; the bodies kept for capture, up to `RAIL_MAX_BODY_MB` each,
  and the calls waiting for capture's thread are bounded as [Capture](#capture) says.
- **An encoded body isn't decoded:** a `Content-Encoding: gzip` call reads as naming no endpoint, so under
  `binding_fallback: pass` it escapes every rule on `request.endpoint_key`, and the proxy captures it as a body that
  isn't JSON. Apigee decompresses before its callout; Envoy and the load balancer don't.
- **The load balancer, failing open:** its docs say a full-duplex extension fails open on errors before the first body
  chunk. With a gateway it can't reach, it fails closed, answering 500
  ([the live harness](../../e2e/envoy-gateway/live/README.md)), and a body held back past the extension's timeout is
  waited for and judged; a gateway failing its stream after accepting it is untested.
- **An `http://` protected host** gets the ticket in the clear.

## The image

`ghcr.io/datrail/railguard-envoy`, released and built as [the images](../../README.md#images) are, with `/run/rail` a
volume to share the socket with Envoy (set `RAIL_EXT_SOCKET=/run/rail/ext.sock`): run it with `proxy` or `gateway`.

## From source

`cargo build --release -p rail-envoy` builds `target/release/rail-envoy`. `make test` runs its tests, and
`make e2e-envoy-proxy` and `make e2e-envoy-gateway` run it behind Envoy (see [the stacks](../../e2e/README.md)).
