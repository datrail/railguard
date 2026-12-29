# rail-runtime

What a running host does around the rules language: it reads the host's settings, talks to Rail Center, and keeps what
it fetched usable while Rail Center can't be reached. Both hosts, in both roles, are built on it, so they behave the
same. See the [main README](../../README.md) for the system around it.

## Entry points

- **Settings:** `Settings` reads typed settings from `Variables`, collecting every refusal so an operator fixes them in
  one round; each `read_…` function reads one group, the settings both gRPC hosts share (the port, the largest message,
  the body cap) read by [`rail-grpc-host`](../rail-grpc-host/README.md). The settings themselves are in
  [`CONFIGURATION.md`](../../CONFIGURATION.md).
- **Rail Center:** `RailCenterClient`, the one client every Rail Center call goes through, on the `RailCenterThread`, a
  runtime of its own, so a burst of calls can't delay a refresh and a refresh's work can't stall a call. Each route
  ([Rail Center's routes](../../README.md#rail-centers-routes)) sits behind a trait, `BundleSource`, `KeySource`,
  `TicketSource`, `CapturePlanSource`, `CallRecordSink` and `DenialSink`, with a `RailCenter…` implementation: tests
  pass their own.
- **Time:** `Clock`, the wall clock (a `WallClock`) and the time since boot, which a held value is aged on; tests pass
  their own.
- **The holders:** `BundleHolder`, `KeySetHolder`, `TicketHolder` and `CapturePlanHolder` keep the bundle, the signing
  keys, the ticket and the capture plan through Rail Center failures, refreshed on a jittered period, backing off:
  - after a failure that may pass;
  - after a refusal too, while nothing is held (no plan applied, for the capture plan), or at any time for the keys and
    the ticket, which lapse;
  - while no plan is applied, `CapturePlanHolder` holds why, as [the proxy's capture](../rail-envoy/README.md#capture)
    says; a plan refused while one is applied is only logged.
- **The gateway:**
  - `Gateway::gather` decides at a call's headers whether it's judged (a `POST`), as a `Gathering`: `judged()` gives the
    `JudgedCall`, which keeps its header lines and its body within `RAIL_MAX_BODY_MB`, or none for a call forwarded
    unjudged, its body never gathered;
  - `Gateway::handle` judges a `JudgedCall`, which only `gather` makes, against the bundle held, by its deadline, and
    hands its body back to send on; its answer is one of:
    - forward it;
    - deny it (403), for a policy, a fallback, or a host that can't be read;
    - refuse it as one the rules can't apply to (503), or one past the cap or cut short (413).
  - `DenialReporter` reports every denial except one for a host that can't be read (only logged), without the call
    waiting, gzipped past 10 KiB.
  - `is_withheld_header` and `withheld_headers`: the agent's headers a forwarded call loses.
- **The request:** a **`RequestGatherer`** reads a request once from its header lines and its body. The host says how
  the body ended (`BodyEnding`: whole, maybe cut, cut short, not sent); it's then read as one of:
  - whole, within its cap and the memory budget;
  - a first body message adopted past the budget by the gateway's gatherer: kept outside the budget, to send on, only
    its tree refused;
  - unread: not sent, cut short (of its declared length, or where Envoy may have cut it), or past the cap or the budget.

  The budget is one per process (256 MiB), made by `start_gateway` or `start_proxy`, as each process runs one role: the
  body, its tree and the headers conditions read are each charged to it. Both roles' gatherers keep every header line:
  the plan that counts a call can be newer than the one held at its headers. The gateway's, inside a `JudgedCall`,
  checks the declared length unless its host turns off `checks_declared_length`.

- **The proxy:**
  - `XRailHeaders` are the proxy's changes to a request, for a protected host or any other, by the `:authority`
    `read_authority` reads from its header lines, as the gatherer does.
  - `CallRecordReporter` sends each closed capture window to Rail Center as its call record document, gzipped past 10
    KiB, oldest first, one at a time, retrying with a backoff as the same bytes:
    - an empty window, with no call or drop, waits apart, outside the limits below, sent once no other waits: the newest
      only, until its document is written, carrying the drops not yet counted; losing it counts no drop;
    - a document whose JSON is past 4 MiB, the most Rail Center takes, is dropped, as is one Rail Center refuses (a 4xx
      other than 401, 403, 408 or 429);
    - besides the oldest, it keeps up to the newest window's plan's `max_unsent_windows` and up to two million records
      and steps, dropping the oldest past either; each drop is counted in the next document.
  - `Capture`, a task on the `CaptureThread`'s runtime, counts the calls the callouts hand over in windows under what
    the holder holds, hashing under the key `start_proxy` is given, each window it closes to the reporter, sent at once
    only when the plan goes; with no plan applied, it captures nothing, its windows still sent, empty, once they reach
    their end. Stopping it counts the calls already handed over (at most 4096 waiting, untimed), closes the open window
    (one not capturing isn't sent) and sends the windows waiting, waiting up to 2 s for them; dropping it does the same,
    unawaited.
  - `CaptureSender`, through which the callouts hand calls over:
    - `is_capturing`, a plan applied and the task taking calls, decides a call's capture at its headers;
    - `send` never waits, a call the full queue of 4096 turns away counted as dropped;
    - `hold` holds a call from its headers, as a `HeldRequest`, until the callout tells how its body ended; dropped
      first, as if its stream ended first.
  - `start_proxy` starts them all, with the ticket, as `start_gateway` starts the gateway's: each role's `RoleStop`
    stops capture, if it runs one, then its threads.
- **The log:** `logging` writes both hosts' log to stderr as JSON lines, Cloud Logging's on Cloud Run, or as text under
  `RAIL_LOG_FORMAT=text`, each field quoted or a JSON string, with what hides escaped, so a call's text can't forge a
  line. A fault said at each call (a call site's) goes through a `Gate` and `log_gated!`, said
  [as repeats are](../../GATEWAY.md#what-it-logs), with how many repeats (`Gated`).

## What it doesn't do

- **Nothing of Envoy, Apigee or gRPC:** each host's own crate adds them, with
  [`rail-grpc-host`](../rail-grpc-host/README.md) for what both gRPC hosts share.
- **No judging of its own:** the rules are [`rail-model`](../rail-model/README.md)'s.
