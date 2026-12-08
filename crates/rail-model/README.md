# rail-model

DatRail's rules language. Rail Center publishes the rules as a policy bundle: which calls to which MCP tools are
allowed, judged on what an agent's ticket says about it. This crate reads bundles, tickets and capture plans, compiles a
plan and matches calls against it, counts them in windows closed into call record documents, reads which endpoint and
host a call names, judges the call against the rules, and reads a call's request line, redacted, for capture. See the
[main README](../../README.md) for the system around it.

It's one crate, used everywhere a rule is read, so a rule means the same thing where it's written and where it's
enforced. The conformance cases in [`vectors/`](../../vectors/README.md) define its behaviour.

## Who uses it

Rail Center and RailDash, outside this workspace, are to use it through the Python package
[`rail-model-py`](../rail-model-py/README.md): Rail Center to check each rule and each capture plan before publishing
it, and to try a capture plan on sample calls, and RailDash to try a rule on a sample call.

## Entry points

By module:

- **`policy`:**
  - **`accept_bundle`** reads a policy bundle as the proxy applies it: its `schema_version`'s major (another refused for
    its version, before what it holds), then its shape, refusing one it can't use with why (**`UnacceptedBundle`**), the
    bundle read only from an object; its `content_hash` stays the caller's;
  - **`compile_bundle`** makes it a `CompiledBundle`, ready to judge with;
  - **`judge`** judges one call against a `CompiledBundle`, its `Outcome` telling how judging ended (`JudgingEnd`): the
    policies walked, a fallback denying at `enforce`, or the byte budget passed, by the body's tree (after any ticket
    fallback) or by the headers (**`PassedBudget`**);
  - **`judge_traced`** also hands a `Tracer` each policy evaluated;
  - **`parse_ticket`** reads an `x-rail` value: base64, or a signed JWT checked against a `SignedTicketConfig`'s keys,
    issuer and audience;
  - **`parse_key_set`** reads Rail Center's signing keys.
- **`condition`:**
  - **`check_condition`** reports every problem with one condition, read for its use, and whether every reader refuses
    it or only Rail Center;
  - **`compile_condition`** and **`evaluate_condition`** evaluate one, as the judge does;
  - a **`Path`** is spelled as a dotted string or as a list, in a bundle or a plan; it's read for a **`ConditionUse`**
    (a gateway policy, a capture plan entry's match), which decides the paths it reads;
  - a condition is compiled for a `ConditionUse` and evaluated in an **`Environment`**:
    - **`Environment::of`** an **`ObservedRequest`** and its ticket's claims;
    - `for_judging` a call given as a policy reads it (its claims, endpoint and headers), its host read from its `host`
      header, the rest of its request line as absent and its body as not sent;
  - a body value that can't be told, or isn't read, is a verdict of its own (`Ambiguous`, `BodyUnread`), never false; a
    refusal keeps its cause;
  - a marker read in a value's place (`Lookup::Marker`) is compared as its spelling: `eq "[other]"` holds for a
    non-standard method.
- **`request`:**
  - **`ObservedRequest`**, an agent's request as a host received it, before any rewrite: its request line as sent, the
    header lines its host passes (capture's carry none), its body as a `BodyRead` and its length, and the `ByteBudget`
    charged for what's read from it;
  - each read once, when first read: its request line as below, its **`Headers`** as conditions read them (names
    lowercased, values split on commas, `request.headers.host` read as `request.host`; charged to the budget whatever
    the body's state, refused past it) and the endpoint it names, from its path read as capture reads it (a `#` in it
    leaving the endpoint unrecognised).
- **`endpoint`:** **`Endpoint`** and **`ResolvedKey`**, the endpoint a call asks for, keyed as a bundle binds it, and
  **`Resolution`**, whether a message is judged at all.
- **`agent`:** **`AgentId`**, which agent a host serves, as Rail Center names it: its tickets are fetched for it, and a
  capture plan names it.
- **`authority`:** **`parse_authority`** reads a host and port from an `:authority`, spelled one way wherever a host is
  compared.
- **`body`:**
  - **`BodyBuffer`** keeps a body as it arrives, up to a cap and within a **`ByteBudget`** every kept body shares (or,
    for a host that sends it back, a first body adopted past it outside it, `keeping_past_budget`), as a
    **`RequestBody`**, read once into:
    - a JSON tree (**`json`**, walked with `tree::Node`, a walk finding a value, nothing, or one that can't be told;
      charged to the budget, refused past it);
    - an MCP reading (**`mcp`**, or why it names nothing);
  - **`BodyRead`** is a call's body as a reader has it: kept whole, or unread and why (**`Unread`**, also read from its
    name);
  - **`keep_whole`** keeps a sample's body as a reader with no cap would.
- **`capture`:**
  - **`accept_plan`** reads a capture plan as the proxy applies it, each refusal its own case (**`UnacceptedPlan`**):
    - its `schema_version`'s major, another refused for its version, before what it holds;
    - then its shape, passing over fields it doesn't know and refusing one that breaks the field reference with why
      (**`InvalidPlan`**), and the proxy's ceilings; the plan and each entry are read only from an object, since serde
      reads a list into a struct by position;
    - then its `redaction_version`;
    - leaving to the caller its `content_hash`'s form and its agent;
  - a **`Plan`**'s entries keep their conditions as written, checked when compiled; its values are as Rail Center writes
    them;
  - **`check_plan`** finds every problem with a plan, as Rail Center checks one before publishing it, each located from
    its root, coded and scoped as `check_condition`'s are (**`PlanProblem`**): why the proxy refuses it (`accept_plan`),
    alone, if it does; else, entry by entry, each condition as `check_condition` reads it for a plan's match, and Rail
    Center's own rules, which the proxy doesn't check (one endpoint per entry, none pinned twice, a host `eq`, no header
    condition, no path value the redaction rule changes);
  - **`compile_plan`** compiles a read plan's entries for matching calls (**`CompiledPlan`**):
    - an entry with a condition it can't evaluate for a plan is refused with why (**`EntryRefusal`**, each with its
      entry from `refused`), and a call reaching it goes to the catch-all;
    - nothing else is checked, Rail Center's own rules for a plan being its own (`check_plan`'s);
    - an entry is tried only for the host an `eq` on `request.host` among its conditions names, as written, or for every
      host if none does;
  - a call, an **`ObservedRequest`**, what the callout hands over, is matched against a compiled plan:
    - taken by the first entry whose conditions all hold, or by the catch-all: no entry took it, its path can't match
      one, or its walk stopped at an entry refused, one whose conditions read a body value that can't be told or a body
      unread, or one that spent the step budget;
    - what that record, the entry's or the catch-all's, reads of the call, within the step budget its matching left:
      each key and measure the plan lists, each path's finding kept apart (a value, nothing, one that can't be told, a
      body unread, the step budget spent); a key's string kept, or its SHA-256, as its `function`, `none` or `sha256`,
      says, a number or a bool as the body writes it, a list or an object not kept, a marker never hashed, the host and
      the method kept whole;
  - a **`Window`** counts the calls captured between two times, each read within the step budget (or one given,
    `record_within`), and tells where the proxy closes it (**`end`**):
    - grouped into call records by their record and its context keys' values, up to the plan's group ceiling (past it,
      an entry's new group in the catch-all, a catch-all's in the `overflow` record, which holds no key);
    - each key's value the string found, `null` for nothing there, or `{"lost": <reason>}`: `redacted`, `replaced`,
      `ambiguous`, `unparseable`, `other`, `not_text`, `body_unread` or `budget`, so no string a call sends reads as a
      loss;
    - with each host's total (as many hosts as groups, a host first seen past either under `[overflow]`);
    - with what its calls lost, a path that found nothing counted for an entry's record, not the catch-all's, whose
      calls are of any kind, and one the step budget refused counted for both;
    - with the calls' order, up to the plan's `max_steps_per_window`;
  - **`close`** gives a **`ClosedWindow`**, which tells:
    - its records and steps;
    - whether it's empty, holding no call recorded or dropped;
    - its plan's `max_unsent_windows`, for its queue, 0 for a window not capturing;
  - the sender makes a `ClosedWindow` the call record **`Document`**, given its id, when it was built and the windows
    dropped before it, saying `status: capturing`;
  - while no plan is applied, what's held is **`Held::NotCapturing`**, why (**`NotApplied`**: no plan, or a refused
    plan's hash under its status, as `UnacceptedPlan::not_applied` names it) and its windows' length, beside
    **`Held::Plan`** (**`Held::plan`**); a window under it captures nothing, and its document says why in `status`
    (`no_plan`, `plan_invalid`, `plan_unknown`, `redaction_mismatch`), names a refused plan's `plan_hash`, and has no
    `plan_version`, `sequence` nor `truncated.steps_dropped`;
  - **`Windowing`** keeps the window open under what's held, told it and the time at each **`hold`**, which closes the
    window when its time is over:
    - it tells when the open window ends (**`end`**): at the next multiple of the `window_seconds` held since the Unix
      epoch, in UTC, or sooner, when what's held changes, the clock steps back more than a minute, or capture stops;
    - a window not capturing is given only once it reaches its end: one cut short, as at a restart by the first plan
      fetched, is dropped;
    - a window starts when it's opened, never stretched back, so windows may leave gaps;
    - a clock stepped back up to a minute behind the latest time written reads as that time, so windows never overlap;
      further back, it reads as it is, the open window closing at its latest time written and the next opening then,
      overlapping it;
    - **`record`**, after a `hold` told the same time, counts a call in the open window, or, with no plan applied, drops
      it, and tells which (**`CallOutcome`**).
- **`schema_version`:** **`SchemaVersion`**, a document's `MAJOR.MINOR`, a bundle's or a plan's.
- **`timestamp`:** **`Timestamp`**, a moment as Rail Center's documents write one: RFC 3339 in UTC, `Z`, to the
  nanosecond the clock gives.
- **`request_line`:** a call's `:authority`, `:method` and `:path`, read once, inside the crate:
  - as conditions read them under `request` (a record writing a marker as a loss): the host as `parse_authority` spells
    it, or `[unparseable]`; a standard method as sent, any other `[other]`; the path up to its query (`/` if empty, and
    for a `CONNECT`), normalised as RFC 3986 does (an unreserved character's escape decoded, every other escape's hex
    upper case, a `%` beginning no escape written `%25`, nothing else decoded), and redacted, its segments, and its
    query up to a `#`, read as a form's;
  - why a path can match no capture plan entry (**`Unmatchable`**): bytes that aren't UTF-8, a path not starting with
    `/`, a `#`, a bracket, an encoded slash, a dot segment (`%2e%2e` included) or an empty one;
  - the marker the host, the method or a redacted segment reads as in place of what the call sent (**`Marker`**).
- **`redaction`:** RailMon's rule for a path, at **`REDACTION_VERSION`**, as Rail Center writes a capture plan's paths.
- **`sanitize`:** **`sanitize`**, **`sanitize_quoted`**, **`sanitize_unquoted`** and **`sanitize_for_json`** make text
  from a call safe to log.
- **`conformance`,** with the `conformance` feature: the [vectors](../../vectors/README.md)' runner. **`run_vectors`**
  runs a file of **`FILES`**, given its text and **`SHARED`**'s, and gives each case's `expect` and what this reader
  found. Only the tests have it.

## What it doesn't do

- **No I/O:** no network, no files, no clock (the time is passed in), no log. So it behaves the same in a gateway, in
  Rail Center and in a test, and its callers decide what to fetch and when.
- **No settings:** what a host is configured with is `rail-runtime`'s, and `rail-grpc-host`'s for those both gRPC hosts
  share.
