# Security Policy

RailGuard enforces DatRail's rules on the network. The gateway, rail-apigee, or rail-envoy as `rail gateway`, judges
each call to an MCP server against Rail Center's rules; the proxy, rail-envoy as `rail proxy`, attaches its own ticket
from Rail Center to the agent's calls, and records them under Rail Center's capture plan. The
[README's concepts](README.md#concepts) define the terms used here. Two things are worth attacking:

- **A call past the gateway that its rules deny.** The highest-severity class of report we accept: every other component
  exists to put a trustworthy ticket and a policy in front of it.
- **A call attributed to an agent it didn't come from, or a ticket that escapes.** The gateway then enforces the wrong
  policy, and the audit trail records the wrong agent.

## Reporting a vulnerability

**Please don't open a public issue for a security problem.**

Use the repository's **Security** tab to open a private vulnerability report.

Include what an attacker can do (not only what is wrong), the version or commit, the smallest reproduction you have, and
whether you've told anyone else.

## What to expect

|                  |                                                |
| ---------------- | ---------------------------------------------- |
| Acknowledgement  | within 3 working days                          |
| First assessment | within 10 working days                         |
| Progress         | at least every 10 working days until it closes |

We ask for **90 days** before public disclosure, and will usually be much faster. You'll be credited unless you'd rather
not be. If we disagree that a report is a vulnerability, we'll say so.

## The gateway (rail-apigee, rail-envoy)

Anything that gets a call past the gateway that its rules deny:

- **a ticket read as what it isn't:** a ticket accepted though unsigned, expired, malformed, or signed with a key Rail
  Center didn't publish, or for another issuer or audience than the bundle names;
- **a parser disagreement:** the gateway reading a ticket, a bundle or a call differently from Rail Center, or from the
  MCP server behind it, so what's judged isn't what's sent:
  - Apigee splits a header on commas, so a ticket holding one reads as undecodable;
  - a key the client sends (a body key, a header or query name) is read without letter case, so a server that folds case
    can't be sent a key the rules miss;
  - a call repeating `method`, `params`, `params.name` or `params.arguments` (without letter case) names nothing, so
    `binding_fallback` decides it; so does one with a key a lenient reader may take for one of them, such as
    `"\method"`;
  - a call holding a NUL in a key, its `method` or its tool name, which a reader cutting strings there reads short, is
    decided by `binding_fallback` too; a NUL in any other value is compared as written;
  - a call whose host can't be read, such as none or two `Host` lines, which a rule on one host can't match while the
    MCP server may read one, is denied at `enforce`, logged and not reported; `request.headers.host` reads as
    `request.host`, lowercased and without a port or a trailing dot;
- **a hostile call or bundle** that crashes the gateway, or holds it past its deadline or its step budget (a judgement
  past 100,000 steps is refused, 503, at `enforce`);
- **a call forwarded unjudged** other than in the cases below;
- **header smuggling:** a call that presents differently to the gateway than to the MCP server. The gateway removes
  every `x-rail` and `x-rail-*` header, and every header whose name has an `_`, whatever the decision, so an MCP server
  never sees the ticket;
- **the denial reports:** anything that suppresses or forges them, since they're the audit trail. Past 64 reports in
  flight, 16 of them naming no policy, a report is dropped and logged; the call stays denied.

A denial or a refusal names no policy:

- 403 for a denial, and for a call whose host can't be read;
- 503 for a call the rules can't be applied to;
  - at `enforce`, also: not judged within 5 s, judging panicked, or past the gateway's 256 MiB memory budget (logged as
    a warning, a panic as an error);
  - whatever the enforcement, also: a `POST`'s full-duplex body dropped past that budget;
- 413, unjudged, for a `POST`'s body past `RAIL_MAX_BODY_MB`, or cut short (on Envoy: flagged by it, or shorter than its
  `Content-Length` but not empty); on Apigee, also for a request past 4 MiB less 1 KiB.

Those 256 MiB, one budget per process, bound what the gateway keeps of the calls in flight once gRPC hands them over, so
many large calls at once can't grow it without bound:

- **inside it:** the calls' bodies, their trees and the headers conditions read;
- **outside it:** the messages gRPC decodes, bounded only per message by `RAIL_CALLOUT_GRPC_MAX_MESSAGE_MB`;
- **adopted past it:** a first body message past the budget, which the host already holds: kept outside the budget until
  judged, unless a later chunk joins it;
- **past the deadline:** a judgement keeps what it read charged until its worker stops; meanwhile the gateway hands its
  host the body as a copy, outside the budget (sent on by rail-apigee, and by rail-envoy in full duplex).

If the callout is down or answers no decision, the reference Apigee proxy refuses the call, 503; rail-envoy's gateway
must be configured to fail closed (`failure_mode_allow: false`, or the extension's `failOpen: false`), so Envoy or GCP's
Application Load Balancer refuses it; the load balancer's own docs say otherwise for a full-duplex error before the
first chunk (rail-envoy's [Caveats](crates/rail-envoy/README.md#caveats)).

**The callout's port.** It receives every header and the body, bearer token included, and logs no header value. Neither
gateway authenticates its caller, so only Apigee, Envoy or the load balancer in front of it may reach it: a caller could
otherwise ask for decisions, and send denial reports under this gateway's name.

- rail-apigee on Cloud Run: grant `roles/run.invoker` to the Apigee proxy's service account alone.
- rail-envoy behind the load balancer: the Service Extension needs the service to allow unauthenticated calls, so its
  ingress must be internal and load balancing only, as its
  [README](crates/rail-envoy/README.md#behind-gcps-load-balancer) says.
- Elsewhere, keep it reachable from Apigee, or Envoy, only.

**Not a report: forwarded unjudged, by design.**

- every call while `RAIL_DISABLED=true`, at enforcement `none`, or at `observe`, which only logs what it would deny;
- a request other than a `POST`, whatever its body, and a session message (`initialize`, `tools/list`, a notification);
- a call that arrives before the first bundle is held, after waiting 2 s for it, the bundle's failed fetch logged.

## The proxy (rail-envoy)

- **The identity boundary.** No `x-rail` or `x-rail-*` header the agent wrote, nor any header whose name has an `_`
  (many servers read `x_rail` as `x-rail`), may reach an upstream: rail-envoy removes them from every request. The
  agent's other headers, `Authorization` included, are forwarded as sent, by design. An Envoy config that fails open
  must remove them too, before the callout, as the reference configs in `e2e/envoy-proxy` do. An agent-written `x-rail`
  header reaching an upstream is a report.
- **The ticket.** It's a bearer credential for its lifetime. It must not reach a log, an error, or any host but a
  protected one. It's attached only for a host in `RAIL_PROXY_PROTECTED_HOSTS`, at the address Envoy resolves for that
  name, over TLS unless the entry says `http://`; the reference configs check the certificate against that name. An
  entry without a port sends it to whatever port the agent names on that host. A ticket reaching a host the config
  didn't name is a report.
- **Capture.**
  - **What's read:** a call record carries counts and the values the plan names, read from a call's host, method, path,
    query and body (up to `RAIL_MAX_BODY_MB`), within bounds on their length and shape, and hashed where the plan says
    `sha256` or `keyed_hash`. A value leaving that the plan didn't name, or any other value unhashed where it said to
    hash, is a report.
  - **Headers:** of a header a plan may ask only for its `keyed_hash`, or whether it was sent (`is_set`); of `cookie`
    and `proxy-authorization`, only the second. A plan asking for more is refused whole. A header's value, or its plain
    hash, leaving the proxy is a report. `host` isn't one of them: a plan naming it as a header reads the call's host.
  - **`unlisted_key`** lets one key a caller sent leave, the first of an object's that the plan doesn't list, and only
    where it's 1 to 64 letters, digits, `_` and `-` and not shaped like a secret. Another key leaving, or its value, is
    a report. **`sql_kind`** lets `read`, `write` or `other` leave, never the statement; the reading is a best effort,
    so a write judged a read isn't a report.
  - **A keyed hash** hides a value from whoever doesn't hold `RAIL_KEYED_HASH_KEY`. Whoever does can guess values from a
    small set back from their hashes, so keep the key from the agent and from Rail Center. Proxies sharing a key let one
    value be matched between their agents. Without a key, anyone can guess, as from a plain hash; the document's
    `keyed_hash_key_id` is then `3d35829e`. RailMon's hashes are made under its own key, so they don't match these.
  - **Losses:** a value not kept is written as `{"lost": <reason>}`, never hashed: `replaced` past those bounds, or for
    an unlisted key not kept, `redacted` for a path segment RailMon's rule replaces, `unparseable` for a host that
    doesn't parse or is past DNS's longest name, a path not starting with `/`, or a path or query of a request holding a
    raw `#`, `other` for a non-standard method, `ambiguous` for one readers may read differently, such as a header sent
    twice, `not_text` for a list or an object, or for anything but an object asked its unlisted key, `body_unread` where
    the body wasn't read, `budget` where the step budget ran out first, for a text of over 200,000 characters asked its
    `sql_kind`, or the memory budget for a header.
  - **Memory:** the bodies kept and their trees share the proxy's 256 MiB budget. At most 4096 calls wait for capture,
    each holding its body's charge, so a backlog reads later bodies past the budget (counted in
    `truncated.body_unread`); the request line and the header lines of each call waiting are bounded by Envoy's header
    limit. An agent can't grow the proxy's memory through capture without bound.
- **The socket, or the port.** Whatever can connect to it can ask what rail-envoy would attach to a request, ticket
  included. The socket is made `0660`, for rail-envoy's own user and group; Envoy reaches it by sharing the group: don't
  put the agent in it. A port (`RAIL_CALLOUT_PORT`) is bound on every IPv4 interface, so anything that reaches it can
  read the ticket, the agent included if it shares the pod or network: the proxy should listen on the socket, and a port
  must be reachable only by Envoy.

## Both hosts

- **The Rail Center fetch.** It carries the service token, the denial reports and the proxy's call records out (one past
  10 KiB gzipped, none past 4 MiB), and a ticket, a capture plan, a bundle or the signing keys back. Its client refuses
  an `http://` Rail Center unless `RAIL_CENTER_ALLOW_HTTP=true`, reads no proxy setting from the environment, follows no
  redirect, caps what it reads, before and after decoding, and bounds the whole fetch. A way past one of these is a
  report.
- **The log.** Each field is quoted, or a JSON string, with what hides escaped, so a call's text can't forge a line or
  pass for an escape, and a secret is logged only as `set` or `unset`, the hash key as `random` too, with its id. The
  ticket is logged only as a fingerprint. A ticket, a token, the hash key, or a header value other than the host
  reaching the log is a report.

## Scope

In scope: this repository, its images, and the `datrail-model` package built from it.

Out of scope:

- vulnerabilities in our dependencies: report those upstream, and we'll help;
- rules that are permissive because they were written that way;
- a setting that weakens a host by design (`RAIL_DISABLED=true`, an `http://` Rail Center or protected host, no
  `RAIL_KEYED_HASH_KEY`), each logged as a warning at startup, or an Envoy or Apigee config that leaves out what the
  hosts' READMEs say it must do.
