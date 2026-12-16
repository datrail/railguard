# The gateway

What the gateway, `rail-apigee` or `rail-envoy` as `rail gateway`, does with each request, in the order it decides. Each
host's own tree runs first, then the two shared trees; after them, what both gateways share. See the
[main README](README.md) for the system around it and the [terms](README.md#concepts) used here (enforcement, the
fallbacks, gated and open bindings, alert policies), and [`CONFIGURATION.md`](CONFIGURATION.md) for the settings named.

Outcomes are coloured by what happens to the call: green forwarded, red denied (403), orange the rules can't be applied
(503), yellow too large (413), grey a gRPC error the host acts on.

## rail-envoy

```mermaid
flowchart TD
  arrive([A request arrives])
  grpc{"Its gRPC stream fails?"}
  disabled{RAIL_DISABLED}
  post{POST?}
  whole{"The whole body gathered?"}
  both([Both hosts, below])
  e1["A gRPC error:<br>Envoy's failure_mode_allow decides"]:::grpcError
  e2["Forwarded unjudged by Envoy,<br>which ignores the answer;<br>logged as an error"]:::forwarded
  f1[Forwarded unjudged]:::forwarded
  f2[Forwarded unjudged]:::forwarded
  f3["Forwarded unjudged,<br>its body never gathered"]:::forwarded
  r1[503]:::cannotApply
  r2[413]:::tooLarge

  arrive --> grpc
  grpc -->|"yes: a message past RAIL_CALLOUT_GRPC_MAX_MESSAGE_MB,<br>or a stream ending before its answer"| e1
  grpc -->|"yes: ext_proc in observability mode"| e2
  grpc -->|no| disabled
  disabled -->|true| f1
  disabled -->|false| post
  post -->|no| f3
  post -->|yes| whole
  whole -->|"no: ext_proc's body mode isn't full duplex or buffered,<br>ext_proc sent the body before its headers,<br>ext_authz sent a POST without its body,<br>a POST sent no body though its Content-Length isn't 0,<br>or a full-duplex body whose later chunk passes the 256 MiB memory budget"| r1
  whole -->|"no: ext_authz sent part of the body,<br>the body is shorter than its Content-Length but not empty,<br>or ext_proc's body gathered past RAIL_MAX_BODY_MB"| r2
  whole -->|"no: buffered, with trailers and no body,<br>and request_trailer_mode isn't SEND"| f2
  whole -->|yes| both

  classDef forwarded fill:#d4edda,stroke:#2e7d32,color:#1b5e20
  classDef denied fill:#f8d7da,stroke:#c62828,color:#7f0000
  classDef cannotApply fill:#ffe0b2,stroke:#ef6c00,color:#7a3e00
  classDef tooLarge fill:#fff9c4,stroke:#f9a825,color:#5d4a00
  classDef grpcError fill:#e0e0e0,stroke:#616161,color:#212121
```

## rail-apigee

```mermaid
flowchart TD
  arrive([A request arrives])
  grpc{"Its message past<br>RAIL_CALLOUT_GRPC_MAX_MESSAGE_MB?"}
  answerable{"The whole request past 4 MiB less 1 KiB,<br>more than an answer can carry back?"}
  disabled{RAIL_DISABLED}
  post{POST?}
  both([Both hosts, below])
  e1["A gRPC error:<br>the Apigee proxy's FaultRule answers 503"]:::grpcError
  r1[413]:::tooLarge
  f1[Forwarded unjudged]:::forwarded
  f2["Forwarded unjudged,<br>its content as it came"]:::forwarded

  arrive --> grpc
  grpc -->|yes| e1
  grpc -->|no| answerable
  answerable -->|yes| r1
  answerable -->|no| disabled
  disabled -->|true| f1
  disabled -->|false| post
  post -->|no| f2
  post -->|yes| both

  classDef forwarded fill:#d4edda,stroke:#2e7d32,color:#1b5e20
  classDef denied fill:#f8d7da,stroke:#c62828,color:#7f0000
  classDef cannotApply fill:#ffe0b2,stroke:#ef6c00,color:#7a3e00
  classDef tooLarge fill:#fff9c4,stroke:#f9a825,color:#5d4a00
  classDef grpcError fill:#e0e0e0,stroke:#616161,color:#212121
```

## Both hosts: whether a call is judged

```mermaid
flowchart TD
  start([A POST, from either host])
  cap{"Body past RAIL_MAX_BODY_MB?"}
  subgraph deadline["Within 5 s from the bundle wait on, the judging below included"]
    bundle{"A bundle held,<br>waiting up to 2 s?"}
    key["Read x-rail; wait up to 2 s for the key it names,<br>if the bundle names an issuer and an audience<br>and enforcement isn't none"]
    slot["Wait for a free judging slot"]
    session{"A session message?<br>initialize, ping, tools/list, prompts/list,<br>resources/list, resources/templates/list, notifications/…"}
    mode{enforcement}
    judged([Judged, below])
  end
  r1[413]:::tooLarge
  f2[Forwarded unjudged]:::forwarded
  f3[Forwarded unjudged]:::forwarded
  f4[Forwarded unjudged]:::forwarded
  r2["503, logged as a warning,<br>or an error if it panicked"]:::cannotApply
  f5["Forwarded, logged as a warning,<br>or an error if it panicked"]:::forwarded

  start --> cap
  cap -->|yes| r1
  cap -->|no| bundle
  bundle -->|no| f2
  bundle -->|yes| key
  key --> slot
  slot --> session
  session -->|yes| f3
  session -->|no| mode
  mode -->|none| f4
  mode -->|observe or enforce| judged
  deadline -->|"past it, or judging panicked,<br>at enforce"| r2
  deadline -->|"past it, or judging panicked,<br>at observe or none"| f5

  style deadline fill:#eceff1,stroke:#90a4ae,color:#263238

  classDef forwarded fill:#d4edda,stroke:#2e7d32,color:#1b5e20
  classDef cannotApply fill:#ffe0b2,stroke:#ef6c00,color:#7a3e00
  classDef tooLarge fill:#fff9c4,stroke:#f9a825,color:#5d4a00
```

## Both hosts: how a call is judged

```mermaid
flowchart TD
  subgraph deadline["Within the same 5 s, as above"]
    start([Judged, at observe or enforce])
    host{"Its host readable?<br>Not none, nor two Host lines"}
    ticket{"A valid ticket?"}
    endpoint{"What the call names"}
    bf{binding_fallback}
    chain["Every enabled policy"]
    bound["The binding's enabled policies"]
    walk{"Walked in priority order,<br>each alert policy that holds logged"}
    deny{"Denied, at"}
    refused{"Refused, at"}
    allow[Allowed]
  end
  r0["403, logged, not reported"]:::denied
  r1["403, reported to Rail Center"]:::denied
  f1["Forwarded, logged as it would be denied"]:::forwarded
  r2["503, logged as an error,<br>or a warning past the memory budget"]:::cannotApply
  f2["Forwarded, logged as an error,<br>or a warning past the memory budget"]:::forwarded
  f3[Forwarded]:::forwarded

  start --> host
  host -->|"no, at enforce"| r0
  host -->|"no, at observe:<br>logged as it would be denied"| ticket
  host -->|yes| ticket
  ticket -->|"no, ticket_fallback is block, at enforce"| deny
  ticket -->|"no, ticket_fallback is block, at observe:<br>logged as it would be denied"| endpoint
  ticket -->|"yes, or ticket_fallback is pass"| endpoint
  endpoint -->|"its body's tree past<br>the 256 MiB memory budget"| refused
  endpoint -->|"another method, naming no tool"| chain
  endpoint -->|"a tool whose key is bound, gated"| bound
  endpoint -->|"a tool whose key is bound, open"| allow
  endpoint -->|"a tool with no binding,<br>or nothing readable"| bf
  bf -->|"block, at enforce"| deny
  bf -->|"block, at observe:<br>logged as it would be denied"| chain
  bf -->|pass| chain
  chain --> walk
  bound --> walk
  walk -->|"a block policy holds"| deny
  walk -->|"a condition can't be read, 100,000 steps spent,<br>or the headers past the 256 MiB memory budget;<br>no alert logged"| refused
  walk -->|"no block policy holds"| allow
  deny -->|enforce| r1
  deny -->|observe| f1
  refused -->|enforce| r2
  refused -->|observe| f2
  allow --> f3

  style deadline fill:#f8f9fa,stroke:#cfd8dc,color:#455a64

  classDef forwarded fill:#d4edda,stroke:#2e7d32,color:#1b5e20
  classDef denied fill:#f8d7da,stroke:#c62828,color:#7f0000
  classDef cannotApply fill:#ffe0b2,stroke:#ef6c00,color:#7a3e00
```

## What both gateways share

- **What a call the gateway forwards loses:** the agent's `x-rail` and `x-rail-*` headers, and every header whose name
  holds `_` (some upstreams read `_` as `-`). Nothing else changes.
- **A denial or a refusal names no policy,** so a caller can't map the rules one attempt at a time: 403
  `{"error": "denied by policy"}`, 503 `{"error": "policy ruleset cannot be applied"}`, 413
  `{"error": "request body too large"}`.
- **Not judged:** a request other than a `POST` goes on, and so does a session message, since judging it would let a
  rule bound to one tool close the session.
- **Tickets:** only a signed one, for the issuer and audience the bundle names, is valid; a bundle that doesn't name
  both accepts none. An unsigned one reads as a bad signature, as a forged one does, and the bundle's `ticket_fallback`
  decides the call.
- **Time:** a call is answered within 5 s of its whole body arriving, waits included: up to 2 s for a bundle, and up to
  2 s for a ticket's key. Envoy's or Apigee's timeout for the callout must be at least 6 s.
- **When Rail Center is down:**
  - **the bundle:** the last usable one is kept for ever, and fetched again with a backoff. Until the first one is held,
    readiness is NOT_SERVING; a call that arrives anyway waits up to 2 s for it, then is forwarded unjudged, the
    bundle's failed fetch logged;
  - **the signing keys:** held for at most 900 s after the last good fetch. Past that, every ticket that decodes reads
    as a bad signature, and the bundle's `ticket_fallback` decides the call;
  - **denials:** each 403 is reported without the call waiting, in one attempt, but for a host that can't be read, only
    logged. A report that fails, or that would be past 64 in flight (16 of them naming no policy), is dropped.
- **Memory** (size it for the calls served at once):
  - reading a call's endpoint parses its body into a tree of up to 16 times the body, for a body of small array items;
  - the bodies held, their trees and the headers conditions read share 256 MiB per process;
  - a tree or headers past it leave the call unjudged: refused (503) at `enforce`, forwarded at `observe` and `none`;
  - a full-duplex body whose later chunk passes it is refused (503) whatever the enforcement, since its bytes are gone;
  - a body adopted past it is still held, to send on.

### Paths

The gateway's endpoint, and the proxy's capture, read a path normalised, as Rail Center spells an endpoint key's and as
RailMon normalises one before redacting it:

- an unreserved character's escape is decoded (`/m%63p` is `/mcp`);
- every other escape is kept, its hex upper-cased;
- a `%` that starts no escape is written `%25`;
- any other character RFC 3986 doesn't allow in a path is escaped as UTF-8 (`/café` is `/caf%C3%A9`, `/a|b` is
  `/a%7Cb`).

A path servers may read differently keeps its endpoint key, so the policies bound to it apply, but capture reads no
value from it, and it matches no capture entry:

- ambiguous: one that isn't UTF-8, or with an escaped `/` (`%2F`), a `.` or `..` segment, an empty segment or a NUL;
- unparseable: one not starting with `/`, or a raw `#` anywhere, which leaves the query unread too.

A raw `#` before the `?` leaves the endpoint unrecognised, so `binding_fallback` decides. An upstream that decodes `%2F`
may route `/a%2Fb/mcp` as `/a/b/mcp`, but its key is another: bound to no server, `binding_fallback` decides. What
reaches a host first, Envoy's normalisation or Apigee's and GCP's Application Load Balancer's, is in each host's README.

### What it logs

Why it answered each call it judges:

- at `warn`: a denial, a would-deny, an alert, a body refused as too large;
- at `debug`: a call allowed, forwarded unjudged, or refused for a body not read whole; a call forwarded unjudged for no
  bundle, the bundle holder saying why.

A fault every call meets is logged once at its level, its repeats at `debug`, and again at its level every 10 minutes
while it lasts, with `repeats=` counting those in between; its end isn't logged:

- at `warn`: a call left unjudged by load (its deadline, the memory budget);
- at `error`: a call left unjudged by a bug; policy drift, one gate for every policy, so another policy drifting within
  those 10 minutes is at `debug`; `rail-envoy`'s filter configured so nothing can be judged.
