# Configuration

Every setting `rail-apigee` and `rail-envoy` read, in one place. See the [main README](README.md) for what each host
does.

Each host reads its settings from environment variables. A blank value is unset; a value is trimmed, since one written
to a file keeps its trailing newline. A boolean is `true` or `false`, in any case.

## At startup

Each host runs one role per process, named on its command line (`rail gateway` or `rail proxy` in its image). In order:

1. the role is checked: none, or another, is a usage error, exit 2;
2. it logs `starting`, with its `version` (the release tag, `sha-<12 hex>` for a manual release run, `dev` from source),
   `revision` (the commit) and `role`;
3. it reads every setting, and prints every refusal at once and exits 2, so they're all fixed in one round;
4. it logs a `setting` line for each one it uses, with its value and whether it came from the environment or the
   default, a secret only as `set` or `unset`, the hash key as `random` too, with its id; a warning for a value that
   weakens something (`RAIL_DISABLED=true`, an `http://` Rail Center, no `RAIL_KEYED_HASH_KEY`), and one for a `RAIL_…`
   variable nothing reads, as a likely typo;
5. it listens: an address it can't listen on exits 2;
6. it starts fetching from Rail Center, unless `RAIL_DISABLED=true`: if it can't, it exits 1.

Every line, `starting` included, is in the format `RAIL_LOG_FORMAT` names: JSON by default, Cloud Logging's on Cloud
Run, or text.

## Both hosts

### `RAIL_DISABLED`

Runs the host without Rail Center: nothing is fetched from it and nothing reported to it.

- **Default:** `false`.
- **Accepted:** a boolean.
- **Read by:** both hosts.
- Both hosts are then ready at once.
  - `rail-apigee` forwards every call it can answer, unjudged.
  - `rail-envoy`'s proxy still routes the protected hosts, but sets neither `x-rail` nor `x-rail-status`, and captures
    nothing.
  - `rail-envoy`'s gateway forwards every call, with `x-rail`, `x-rail-*` and `_` headers removed.
- The other settings are still judged if they're set, so a mistake in one shows before Rail Center is turned on. It's
  logged as a warning when `true`.

### `RAIL_CENTER_URL`

Where Rail Center is: the base URL each route, such as `/v1/policy-bundle`, is appended to.

- **Required** unless `RAIL_DISABLED=true`.
- **Accepted:** an `http://` or `https://` URL naming a host, in printable ASCII, with no credential, query or fragment,
  and no percent-encoded host. A trailing `/` is dropped.
- **Read by:** both hosts.
- **`http://` is refused** unless `RAIL_CENTER_ALLOW_HTTP=true`: the credential and what Rail Center returns would cross
  in the clear.
- A host other URL parsers would read differently (`0x7f.1`, which is `127.0.0.1`) is refused, so the host reached is
  the one read in the value. A refusal never quotes the value, which may hold a credential.
- The routes called are in the [README](README.md#rail-centers-routes).

### `RAIL_CENTER_ALLOW_HTTP`

Allows an `http://` `RAIL_CENTER_URL`, for a local stack or a network that's private end to end.

- **Default:** `false`.
- **Accepted:** a boolean.
- **Read by:** both hosts.
- An `http://` URL is still logged as a warning.

### `RAIL_AUTH_MODE`

Which credential is sent to Rail Center.

- **Default:** `none`.
- **Accepted:** `none` or `bearer`, in any case.
- **Read by:** both hosts.
- `none` with `RAIL_AUTH_TOKEN` set is refused, so a token isn't ignored by mistake. Another value is refused without
  being quoted, since it may be a token pasted into the wrong variable.

### `RAIL_AUTH_TOKEN`

**A secret.** The Rail Center service token sent as a bearer credential under `RAIL_AUTH_MODE=bearer`.

- **Required** under `RAIL_AUTH_MODE=bearer`, unless `RAIL_DISABLED=true`.
- **Accepted:** what Rail Center mints for a component: `rc_svc_` then 43 URL-safe base64 characters.
- **Read by:** both hosts.
- A refusal says where the token is wrong without quoting any of it.

### `RAIL_LOG_LEVEL`

The level of the hosts' own log lines, on stderr.

- **Default:** `info`.
- **Accepted:** `error`, `warn`, `info`, `debug` or `trace`, in any case.
- **Read by:** both hosts.
- The libraries' lines stay at `warn`: below it they log the wire itself, reqwest's and rustls' included. At `debug`,
  `rail-envoy` logs each request's decision: the host, and for a protected one the header set (`x-rail`, or
  `x-rail-status` with its reason), the route and where it connects; and the headers removed. Never the ticket.
- What's fetched from Rail Center (the ticket, the capture plan, the bundle, the signing keys), and what's sent to it:
  - `info`: another one arriving, or a fault ending;
  - `warn`: Rail Center holding no ticket or plan, or publishing no signing keys; call records it fails to take when
    tried once at shutdown;
  - `error`: no answer, an error status, or an answer refused, whole or in part; call records and denial reports it
    fails to take;
  - `debug`: each exchange: the method, the route, the status or why there's none, the bytes read and how long it took;
    never the credential, the query or a body.

  A fault's repeats are logged [as the gateway's are](GATEWAY.md#what-it-logs), but its end is logged once, at `info`.

- What the gateway logs of each call, and at which level, is in [`GATEWAY.md`](GATEWAY.md#what-it-logs).

### `RAIL_LOG_FORMAT`

How each log line is written, on stderr.

- **Default:** `json`, or `gcp` on Cloud Run (`K_SERVICE` or `CLOUD_RUN_JOB` set), logged as `source="detected"`. A
  value set always wins. Nothing else is detected: on GKE or GCE, set `gcp` for Cloud Logging to read each line's
  severity.
- **Accepted:** `text`, `json` or `gcp`, in any case.
- **Read by:** both hosts, before anything is logged, so the `starting` line is already in it; an invalid value is
  refused, its refusal written in the default format. `rail probe` uses it too, but doesn't judge it: it falls back to
  the default.
- `text` is the message then `name="value"` fields. `json` and `gcp` write one JSON object per line: `timestamp` (RFC
  3339, UTC; `time` in `gcp`, the name Cloud Logging reads it by), the level, `target`, `message`, then each field, a
  number or a bool bare.
  - `json` names the level `level` (`ERROR`, `WARN`, `INFO`, `DEBUG`, `TRACE`);
  - `gcp` names it `severity`, as Cloud Logging reads it (`WARN` as `WARNING`, `TRACE` as `DEBUG`).
- In every format, a field is cut at 1024 characters, but not the message.
- In either JSON format:
  - hidden characters and `\` are escaped as in `text`, `"` is left to JSON;
  - a field named `message`, `timestamp`, `level`, `severity`, `target`, or one Cloud Logging reads (`time`,
    `timestampSeconds`, `timestampNanos`, `httpRequest`, or under `logging.googleapis.com/`), or already starting
    `field.`, is written `field.<name>`.
  - each refusal is an `ERROR` line of its own, `invalid configuration` with the reason in `refusal`, and a usage error
    is one too, `invalid arguments` with the reason in `reason`.
- In `text`, the refusals are printed as one block, and a usage error as it is.

### `RAIL_CALLOUT_PORT`

The TCP port the callout and its health checks are served on, on every IPv4 interface (`0.0.0.0`); `rail probe` asks
`127.0.0.1`.

- **Default:** `8080` in `rail-apigee`; none in `rail-envoy`, which needs exactly one of it and `RAIL_EXT_SOCKET`.
- **Accepted:** `1` to `65535`.
- **Read by:** both hosts; `rail probe` reads it to find the server (with `RAIL_EXT_SOCKET` in `rail-envoy`).
- Whatever reaches it reaches the callout: in `rail-envoy`'s proxy role, that's the ticket, so only Envoy may reach it.

### `RAIL_CALLOUT_GRPC_MAX_MESSAGE_MB`

The largest gRPC message read, in MiB: from Apigee, a whole request; from Envoy, one ext_authz request, or one ext_proc
message, which holds a whole buffered body.

- **Default:** `16`, above Apigee's 10 MB request limit.
- **Accepted:** `1` to `100`, a whole number of MiB; the maximum is high enough that no limit a deployment already sets
  is refused.
- **Read by:** both hosts, `rail-envoy` in either role.
- **In `rail-apigee`, past 4 MiB less 1 KiB, a request is refused unjudged** (413), whatever this allows: its
  [caveats](crates/rail-apigee/README.md#caveats) say why.
- **In `rail-envoy`, a message past it** fails its stream while the call is unanswered, so Envoy applies its failure
  mode:
  - closed (`failure_mode_allow: false`), as the gateway must, it refuses the call;
  - open, as the proxy may, it forwards the call as the agent sent it, with no ticket, and uncaptured. There, an
    ext_proc body message past it comes after the headers were answered: the call keeps its ticket and is counted, its
    body unread.

### `RAIL_MAX_BODY_MB`

The largest request body judged or captured, in MiB, as sent (an encoded body isn't decoded).

- **Default:** `15` for the gateways; `1` for `rail-envoy`'s proxy, since most calls an agent makes are small.
- **Accepted:** `1` to `100`, a whole number of MiB; in `rail-envoy`, below `RAIL_CALLOUT_GRPC_MAX_MESSAGE_MB`, since a
  buffered body arrives as one message.
- **Read by:** both hosts, `rail-envoy` in either role.
- **In the gateways, past it, a `POST` is refused unjudged,** 413 `{"error": "request body too large"}`, with a warning
  logged, and isn't reported; with `RAIL_DISABLED=true`, nothing is judged, and this isn't applied.
  - Apigee's own limits come first: rail-apigee's cap (above), and past 10 MB Apigee answers 413 itself
    ([caveats](crates/rail-apigee/README.md#caveats)), so a value of 4 or more is logged with the limit in force.
  - In `rail-envoy`, a `POST`'s body streamed in full duplex is refused as soon as it's past it.
- **In `rail-envoy`'s proxy, past it, a body isn't read:** the call is forwarded as ever, and captured with its body
  counted as past the cap (`truncated.body_unread.past_cap`). Envoy's limits go above it, as its README
  [recommends](crates/rail-envoy/README.md#the-body-for-capture).

## The gateway

Read by `rail-apigee`, and by `rail-envoy` as the gateway (`rail gateway`).

### `RAIL_GATEWAY_SLUG`

Which gateway this is in Rail Center, and so whose bundle it fetches.

- **Required** unless `RAIL_DISABLED=true`.
- **Accepted:** ASCII letters, digits, `-` and `_`, up to 64 characters, as Rail Center's slugs are; another it would
  refuse on each fetch.
- **Read by:** both hosts' gateways.

### `RAIL_GATEWAY_BUNDLE_REFRESH_SECONDS`

How often the bundle held is fetched again.

- **Default:** `60`, so a rule changed in Rail Center reaches every gateway within about a minute.
- **Accepted:** `5` to `86400`, whole seconds: a bundle polled less often than daily is surely a mistake.
- **Read by:** both hosts' gateways.
- Each wait is scaled by 0.8 to 1.2, so a fleet doesn't poll in step.
- After a failure that may pass (no answer, a timeout, a 408, 429 or 5xx), the next attempt comes in 5 s, doubling to at
  most 320 s or the interval, whichever is less.
- Any other answer that isn't held (a bundle refused, a body not JSON or too large, a 401, 403, 404 or another status)
  would be repeated, so:
  - while a bundle is held, it's asked again after the interval;
  - while none is held, it's asked again as after a failure, so the first bundle comes soon after Rail Center can give
    it.
- The floor of 5 s isn't a setting: a lower one would let a fleet hammer Rail Center.

## rail-envoy

### `RAIL_EXT_SOCKET`

The unix socket ext_authz, ext_proc and the health checks are served on, for an Envoy sharing it.

- **Required** unless `RAIL_CALLOUT_PORT` is set, and refused with it: exactly one says where it listens. No default, so
  a deployment can't serve on a socket where it meant a port; the image sets none either. To share it with Envoy in the
  image's `/run/rail` volume, set `/run/rail/ext.sock`.
- **Accepted:** an absolute path.
- **Read by:** `rail-envoy`, either role; with `RAIL_CALLOUT_PORT`, the only settings `rail probe` judges, to ask the
  server.

### `RAIL_PROXY_PROTECTED_HOSTS`

The hosts the ticket is attached for, and how a request to each is routed.

- **Required** unless `RAIL_DISABLED=true`: the proxy attaches the agent's identity, so it must name where to send it.
  With Rail Center disabled, it's still read and routed.
- **Accepted:** comma-separated entries, each `[http(s)://]host[:port]`: HTTPS unless it says `http://`, and the entry's
  port if it names one, else the agent's. A host is a name or an IP address; a port is `1` to `65535`.
- **Read by:** `rail-envoy` as the proxy (`rail proxy`).
- **Refused:** an empty entry, a path, another scheme, and a host listed twice, since a host is matched without its
  scheme or port. A credential, query or fragment is refused without being quoted, since it may hold a secret.
- Over `http://`, the ticket crosses in the clear.

### `RAIL_HOST_ID`

Which machine this proxy runs on, as Rail Center names it, for the ticket and capture plan fetches.

- **Required** unless `RAIL_DISABLED=true`.
- **Accepted:** up to 64 characters, Rail Center's bound.
- **Read by:** `rail-envoy` as the proxy (`rail proxy`).

### `RAIL_SANDBOX_NAME`

The one sandbox this proxy serves, for the ticket and capture plan fetches.

- **Required** unless `RAIL_DISABLED=true`.
- **Accepted:** up to 255 characters, Rail Center's bound.
- **Read by:** `rail-envoy` as the proxy (`rail proxy`).

### `RAIL_TICKET_REFRESH_SECONDS`

The longest a valid ticket goes without being fetched again.

- **Default:** `3600`.
- **Accepted:** `5` to `86400`, whole seconds: a ticket lives no longer than a day.
- **Read by:** `rail-envoy` as the proxy (`rail proxy`).
- A ticket is fetched again sooner as it nears its expiry, as rail-envoy's
  [README](crates/rail-envoy/README.md#when-rail-center-is-down) says. The waits are scaled as the bundle's are
  (`RAIL_GATEWAY_BUNDLE_REFRESH_SECONDS`), and every answer but a valid ticket is backed off, a refusal too, since a
  ticket lapses and must be replaced in time.

### `RAIL_CAPTURE_PLAN_REFRESH_SECONDS`

How often the proxy's capture plan is fetched again, which says which calls it records and how.

- **Default:** `300`: a plan has no expiry.
- **Accepted:** `5` to `86400`, whole seconds.
- **Read by:** `rail-envoy` as the proxy (`rail proxy`).
- The waits are scaled as the bundle's are (`RAIL_GATEWAY_BUNDLE_REFRESH_SECONDS`). The plan held is kept through
  failures and plans refused, until Rail Center sends another the proxy applies, or says there's none (a 204); while
  none is applied, a refusal is backed off as a failure is. What the proxy sends meanwhile is in rail-envoy's
  [capture](crates/rail-envoy/README.md#capture).

### `RAIL_KEYED_HASH_KEY`

**A secret.** The key the proxy hashes the call values a capture plan marks `keyed_hash` under, such as a session id, so
Rail Center can tell equal values without learning them. Every call record document names the key by its id
(`keyed_hash_key_id`), whether or not it holds such a hash, so hashes under two keys aren't compared.

- **Default:** none. Hashes are then made with HMAC's empty key: they match across restarts and proxies, but whoever
  reads one can guess its value, as with a plain hash. It's logged as a warning, as is a key of 64 zeros, which is the
  same key.
- **Accepted:**
  - 32 random bytes written as 64 hex digits, in either case, as `openssl rand -hex 32` gives. Never a passphrase: the
    key's id, which is logged and sent, lets anyone check a guess. Never a key this repository publishes in its
    `vectors/`, tests or `e2e/`.
  - `random`, in any case: a key drawn at each start. Its hashes match neither those from before a restart nor another
    proxy's, so it's logged as a warning.
- **Read by:** `rail-envoy` as the proxy (`rail proxy`).
- Another value is refused without being quoted, since it may be a key mistyped.
- It's logged only as `set`, `unset` or `random`, with the key's id: 8 hex digits that tell keys apart.
- **Where to keep it:** in the proxy's own environment, never in the agent's environment or files; whoever holds it can
  check a guess at a hashed value.
- **Which proxies share it:** all of one agent's, so their hashes match. Give each agent its own, since a shared key
  lets values be matched between agents.
- **To rotate it,** set a new value and restart all of the agent's proxies together. Hashes made before and after don't
  match, so do it when few sessions are open; after a suspected leak, do it at once. Hashes already sent stay guessable
  to whoever holds the old key.
