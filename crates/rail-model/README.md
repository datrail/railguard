# rail-model

DatRail's rules language. Rail Center publishes the rules as a bundle: which calls to which MCP tools are allowed,
judged on what an agent's ticket says about it. This crate reads bundles, tickets and capture plans, compiles a plan and
matches calls against it, counts them in windows closed into call record documents, reads which endpoint and host a call
names, judges the call against the rules, and reads a call's request line, redacted, for capture. See the
[main README](../../README.md) for the system around it.

It's one crate, used everywhere a rule is read, so a rule means the same thing where it's written and where it's
enforced. The conformance cases in [`vectors/`](../../vectors/README.md) define its behaviour.

## Who uses it

- The hosts, through `rail-runtime`: the gateway judges calls against a bundle, the proxy captures them under a plan.
- From Python, through [`rail-model-py`](../rail-model-py/README.md): rules and plans checked with the code the hosts
  run, and tried on sample calls; RailDash tries a rule on a sample call.

## Entry points

By module; the terms are the [main README's](../../README.md#concepts), the details each item's rustdoc and the
[vectors](../../vectors/README.md).

- **`policy`:**
  - **`accept_bundle`** reads a bundle as the gateway applies it, refusing one it can't use with why
    (**`UnacceptedBundle`**): its `schema_version`'s major first, then its shape;
  - **`compile_bundle`** makes it a **`CompiledBundle`**, ready to judge with;
  - **`judge`** judges one call against it, its **`Outcome`** saying how judging ended (**`JudgingEnd`**);
    **`judge_traced`** also hands a `Tracer` each policy evaluated;
  - **`parse_ticket`** reads an `x-rail` header from its values, a signed JWT checked against a `TicketConfig`: none, or
    one empty, is `absent`; more than one is `undecodable`; one that isn't signed reads `bad_signature`.
    **`decode_ticket`**, then **`DecodedTicket::verify`**, is the same in two steps, for a caller that picks the key by
    `kid` in between;
  - **`parse_key_set`** reads Rail Center's signing keys.
- **`condition`:**
  - **`check_condition`** reports every problem with one condition, and whether no reader can use it or only the
    [authoring rules](#authoring-rules);
  - **`compile_condition`** and **`evaluate_condition`** evaluate one, as the judge does, for a **`ConditionUse`** (a
    gateway policy, a capture plan entry's match) in an **`Environment`** (**`Environment::of`** a request and its
    ticket's claims, **`Environment::for_judging`** a call as a policy reads it);
  - a **`Path`** is its source (the ticket, or a request field with its fixed part), then steps: a field (a key under
    `request`, held folded as a **`FoldedKey`**, or a claim under `ticket`, held as written), an index, or a transform
    (`{"op": "split", "on": …}`, `{"op": "join", "with": …}`); spelled as a dotted string, every step a field, or as a
    list. A field matches a key the client sends (a body's key, a header's or a query parameter's name) without letter
    case, and any other exactly. It resolves to a **`Lookup`**, a JSON value or a **`ValueMarker`** in its place, a list
    (**`Items`**) or an object (**`Fields`**) borrowed from where the call holds it, or what a transform gives;
  - a **`Predicate`** is a path and a **`Test`**: a comparing **`Op`**, `is_set`, or a node (`not`, `any`, `all`) over a
    `child`; a condition's top is its test under no node;
  - a **`Verdict`** is `True`, `False`, or `Undecided` with a reason (**`Undecided`**): a value that can't be told or a
    path stopped before its end, a body unread, or a condition this reader can't use (an unknown op, one invalid
    otherwise, or a path its use doesn't read); never false. An evaluation spending a budget stops before a verdict
    (**`Stop`**). Neither `true` nor `false`, `undecided` or stopped, is **`Unanswered`**.
- **`request`:** **`ObservedRequest`**, an agent's request as a host received it, each part read once, when first read:
  its request line, its **`Headers`** as conditions read them, its body, and the endpoint it names.
- **`endpoint`:** **`Endpoint`**, **`ResolvedKey`**, the endpoint a call asks for, keyed as a bundle binds it, and
  **`Resolution`**, whether a message is judged at all.
- **`agent`:** **`AgentId`**, which agent a host serves, as Rail Center names it.
- **`authority`:** **`parse_authority`** reads a host and port from an `:authority`, spelled one way wherever a host is
  compared.
- **`body`:** **`BodyBuffer`** keeps a body as it arrives, up to a cap and within a **`ByteBudget`** every kept body
  shares, as a **`RequestBody`**, read once into a JSON tree (**`tree`**) and an MCP reading (**`mcp`**); **`BodyRead`**
  is a body as a reader has it, kept whole or unread and why (**`Unread`**); **`keep_whole`** keeps a sample's body as a
  reader with no cap would.
- **`capture`:**
  - **`accept_plan`** reads a capture plan as the proxy applies it, each refusal its own case (**`UnacceptedPlan`**):
    its `schema_version`'s major, its shape against the capture plan contract (**`InvalidPlan`**) and the proxy's
    ceilings, its `redaction_version`;
  - **`check_plan`** finds every problem with a plan, the authoring rules included, each located from its root
    (**`PlanProblem`**);
  - **`compile_plan`** compiles a read plan's entries for matching calls (**`CompiledPlan`**), each entry's `match` an
    "and" by three-valued logic; an entry holding a condition this reader can't use takes no call
    (**`skipped_entries`**);
  - a **`Window`** counts the calls captured between two times into call records, each read within the step budget
    (**`record_within`** for another), and tells where the proxy closes it (**`end`**); **`close`** gives a
    **`ClosedWindow`**, which the sender makes the call record **`Document`**. It's opened with the **`HashKey`** its
    `keyed_hash` keys are hashed under, which its document names;
  - **`Held`** is what the proxy holds: a plan (**`Held::plan`**), or why none is applied (**`Held::NotCapturing`**,
    **`NotApplied`**, as **`UnacceptedPlan::not_applied`** names it), a window under it capturing nothing and its
    document saying why in `status`;
  - **`Windowing`** keeps the window open under what's held, told it and the time at each **`hold`**, and closes it when
    its time is over; **`record`** counts a call in the open window, or drops it with no plan applied
    (**`CallOutcome`**).
- **`schema_version`:** **`SchemaVersion`**, a bundle's or a plan's `MAJOR.MINOR`.
- **`timestamp`:** **`Timestamp`**, a moment as Rail Center's documents write one: RFC 3339 in UTC, `Z`, to the
  nanosecond the clock gives.
- **`request_line`,** inside the crate: a call's `:authority`, `:method` and `:path`, read once, as conditions read them
  under `request`, the path normalised as [`GATEWAY.md`](../../GATEWAY.md#paths) says and redacted; why a path can match
  no capture plan entry (**`Unmatchable`**); the **`Marker`** read in place of what the call sent.
- **`redaction`:** RailMon's rule for a path, at **`REDACTION_VERSION`**, as a capture plan's paths are written.
- **`sanitize`:** **`sanitize`**, **`sanitize_quoted`**, **`sanitize_unquoted`** and **`sanitize_for_json`** make text
  from a call safe to log.
- **`sql`:** **`SqlKind::of`** tells whether a SQL text reads, writes or is neither as far as the rule can tell, and
  doesn't judge one past **`MAX_CHARS`**. The rule is RailDash's, pinned by `tests/sql.rs`; the vectors hold a few of
  its cases.
- **`keyed_hash`:** **`HashKey`** hashes a text so that only the key's holder can compute the hash, and names itself by
  an **`id`**. **`HashKey::parse`** reads a key written as hex digits; **`HashKey::keyless`** has none, so anyone can
  compute its hashes.
- **`unlisted_name`:** **`UnlistedName::find`** gives the first of an object's names that a list doesn't hold, or that
  it isn't kept, being no plain name or shaped like a secret.
- **`conformance`,** with the `conformance` feature: the vectors' runner. **`run_vectors`** runs a file of **`FILES`**,
  given its text and **`SHARED`**'s, and gives each case's `expect` and what this reader found. Only the tests have it.

## Authoring rules

Stricter than what a host accepts: `check_condition` and `check_plan` report them, so a rule or a plan is written to
them, while a host applies one that breaks them.

- **A condition's:** an op this version knows; a ticket path whose fields, up to an index or a transform, the ticket
  claims schema holds; a header name not empty; an op that can hold for the path, checked at a condition's top only; in
  a capture plan, an `in` with at least one value; nesting no deeper than 32.
- **A plan's:** a header read only by a record's key, for `keyed_hash` or `is_set`, its name in lower case, and never
  `cookie` or `proxy-authorization` for `keyed_hash`, and 1 to 200 names `listed` for `unlisted_key` (else the plan is
  refused); one endpoint per entry, none pinned twice, a host `eq` at a condition's top, no header condition, no path
  value that normalising or redacting changes.

## What it doesn't do

- **No I/O:** no network, no files, no clock (the time is passed in), no log. So it behaves the same in a host, in
  another service and in a test, and its callers decide what to fetch and when.
- **No settings:** what a host is configured with is `rail-runtime`'s, and `rail-grpc-host`'s for those both gRPC hosts
  share.
