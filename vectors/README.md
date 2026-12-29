# Conformance vectors

The behaviours of `rail-model`, the reader of the bundle and the capture plan, written as data: each case an input and
what this reader answers. They're for two things:

- **Other implementations, and the `datrail-model` wheel,** checked by the same cases.
- **Reviewing a behaviour as data:** a case is named by its `id`, so a doc or a proposal can point at it, and a change
  to a behaviour shows as the `expect`s it changes.

Run them with `cargo test -p rail-model -- vectors::` (`make coverage-vectors` for what they alone cover);
[Adding a case](#adding-a-case) says how to add one. `make test-py` runs these through the wheel's Python interface:

- the `policy/` files;
- layer 3's judging paths and layer 4's conditions;
- `capture/plan.json`;
- layer 8's entries skipped;
- layer 9's documents a simulation takes: no call or window dropped, none past the window's span, no byte budget.

`gateway_enforcement_conformance_cases.json` is `rail-runtime`'s, of the gateway role, in a format of its own. Its
`key_sets` are named key sets; a case's `key_set` is a name, a set written whole, or `null` for none held.

## The format

Every file holds `cases`, each:

- **`id`:** a kebab-case slug saying what the case checks, unique across the files. A case whose meaning changes gets a
  new id; an id is renamed only together with everything that cites it.
- **`note`,** where the `id` can't say all: why the answer is what it is, or an input spelled out that the file can't
  show (bytes that aren't UTF-8).
- **its inputs, then `expect`,** the whole of what this reader answers: a case states this implementation's answer only;
  where another answers otherwise is the contract's to say. These ported files keep their sources' fields, their answers
  in named fields, as the layers table says, not under `expect`: `authority.json`, `redaction.json`,
  `policy/bundle.json` and `policy/ticket.json`.

A file may also hold the inputs its cases share. In a ported file, `added` marks a case that is this reader's own.

**Formatting:** every file as Prettier writes it (`make fmt-vectors`; `make lint-vectors` checks). Keys keep their
order, which no formatter checks: an expected document's in the order the proxy writes it, an input's in the capture
plan contract's. A file is edited as text: a JSON library's load and dump sorts keys if told to (`jq -S`, Python's
`sort_keys=True`), and rewrites literals (escapes, an exponent's spelling, a number past a double as `Infinity`).

**Whose a behaviour is** follows from where it lives: `bundle`, the bundle's language, shared by the gateway's policies
and the capture plan's matches (a change reaches the gateway's enforcement); or `capture`, capture's own (a change
reaches only the call records).

| Where                                                                                                            | Whose     |
| ---------------------------------------------------------------------------------------------------------------- | --------- |
| `case`, `request_line` but how a path is spelled, `redaction`, `capture/*`                                       | `capture` |
| `mcp` and how `request_line` spells a path, which the gateway resolves a call's endpoint by too                  | `bundle`  |
| `case`, `condition/condition`, `condition/op`, `policy/*`                                                        | `bundle`  |
| `condition/path`: `request`, `request.host`, and paths under `ticket`, `request.headers`, `request.endpoint_key` | `bundle`  |
| `condition/path`: `request.method`, `path`, `redacted_path`, `query`, `mcp`, `body`                              | `capture` |

A transform's rules are `bundle`'s, whichever field it's on: a policy's path takes one too.

## The layers

A call is read first (its request line, its MCP message); then a condition and a record share a path's resolution. A
condition's op tests the value, and an entry's "and" joins its conditions' verdicts; a record's keys and measures read
the call, and a window writes them.

| File                       | Layer                                                        | A case's inputs                                                                                                                                                   | `expect`                                                                                                                                                                                                                                                                                                                                                                                   |
| -------------------------- | ------------------------------------------------------------ | ----------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `request_line.json`        | 1. A call's request line                                     | `authority`, `method`, `path` as sent                                                                                                                             | `host`, `method` and each of `redacted_segments` as read, `path`, `redacted_path`, `segments`, `query` (each name's values), each a path's value in place of one that can't be read, `unmatchable`                                                                                                                                                                                         |
| `mcp.json`                 | 2. What a body names as an MCP message                       | `body`; `path` as sent, read as the gateway reads it                                                                                                              | `mcp`, the reading; `endpoint`, what it and the path resolve to                                                                                                                                                                                                                                                                                                                            |
| `condition/path.json`      | 3. A path, read for a use, resolved                          | `environment`; `use`: `gateway_policy`, `capture_plan` or `record`; `path`, either spelling; `step_limit`                                                         | the value, a stop, or a refusal as read                                                                                                                                                                                                                                                                                                                                                    |
| `condition/condition.json` | 4. A condition read, compiled for a use, checked             | `condition` as sent; `use`; the file's `ticket_claims_schema`                                                                                                     | `reading`; `compiled`: `evaluable`, or the verdict it gives wherever evaluated; `problems`, `check_condition`'s, each without its wording                                                                                                                                                                                                                                                  |
| `condition/op.json`        | 5. An op, or a node, on a value                              | `value`; `op`; `operand`, none for no operand; `child`, a node's; `step_limit`                                                                                    | a verdict or a stop                                                                                                                                                                                                                                                                                                                                                                        |
| `capture/entry.json`       | 6. An entry's "and"                                          | `environment`; `match`, an entry's conditions; `step_limit`                                                                                                       | a verdict or a stop                                                                                                                                                                                                                                                                                                                                                                        |
| `capture/record.json`      | 7. What a record reads of a call                             | `environment`; `record`, as a plan writes it, an entry's and the catch-all's read alike; `hash_key`, as `RAIL_KEYED_HASH_KEY` is written, else none; `step_limit` | `context_keys` and `measures`, each reading by its name                                                                                                                                                                                                                                                                                                                                    |
| `capture/matching.json`    | 8. A plan compiled, and the record taking a call             | `plan`; `entries`; `call`; `step_limit`                                                                                                                           | `entries_skipped`, `taken`                                                                                                                                                                                                                                                                                                                                                                 |
| `capture/window.json`      | 9. A window's calls, closed into its document                | `plan`; `entries`; `start`, `end`; `calls`, each at a time; `step_limit`; `calls_dropped`; `sent`, the sender's values                                            | the whole document                                                                                                                                                                                                                                                                                                                                                                         |
| `capture/windowing.json`   | 10. Windowing over chosen times                              | `plans`, those its events name; `events`                                                                                                                          | each event's output                                                                                                                                                                                                                                                                                                                                                                        |
| `case.json`                | Two keys without letter case                                 | `a`, `b`                                                                                                                                                          | whether they are one key, each folded per character, with no whole-string rule such as the final sigma                                                                                                                                                                                                                                                                                     |
| `authority.json`           | An authority read                                            | `authority`                                                                                                                                                       | `host`, `port`, `null` for none                                                                                                                                                                                                                                                                                                                                                            |
| `redaction.json`           | A path normalised, then redacted                             | `path`                                                                                                                                                            | `redacted`                                                                                                                                                                                                                                                                                                                                                                                 |
| `policy/bundle.json`       | A bundle read                                                | `bundle`                                                                                                                                                          | `usable`; a usable one's `chain`, its enabled policies in evaluation order, and their `chain_priorities`                                                                                                                                                                                                                                                                                   |
| `policy/judge.json`        | A call judged against a bundle: the fallbacks, then the walk | `bundle`, `mode`, `endpoint`, `ticket`, `headers`                                                                                                                 | `expect.fallbacks`, those that deny, in the order asked; `expect.chain`, the walk's decision                                                                                                                                                                                                                                                                                               |
| `policy/ticket.json`       | A ticket read                                                | `header`, `now_in_seconds`; `reader`, in place of the file's                                                                                                      | `state`; a valid one's `token`                                                                                                                                                                                                                                                                                                                                                             |
| `capture/plan.json`        | A capture plan read                                          | `patch` on the file's `plan`, none for the plan as written                                                                                                        | `refusal`, why the proxy doesn't apply it (`other_major`, `invalid_plan` or `other_redaction`, checked in that order), none where it does; `conditions`, the first entry's as read where the proxy applies it: `valid`, `unknown` or `invalid`, each checked when compiled; `problems`, `check_plan`'s for a plan the proxy applies (each its `location` and `code`), none where not given |

Times are Unix seconds. A value's whole number below 2^53 is written as an integer (`1`, never `1.0`), from 2^53 as a
double; every number is compared as written. An object's keys are compared in any order, so a document's field order is
a Rust test's.

### Shared inputs

- **`environments.json`:** named environments.
  - One `for` judging, a policy's sample as `for_judging` builds it (the gateway builds its own from the request): the
    ticket's claims (`null` for no usable ticket, so every ticket path is absent), the `endpoint` (`keyless`,
    `unrecognised` or `{"resolved": key}`) and the `headers` as sent; `request.host` and `request.headers.host` read
    from its `host` header (two parts name none), the rest of its request line absent, its body as not sent.
  - One `for` capture: a call, with no ticket, its endpoint the one its path and body name; a body unread reads its
    endpoint key as unread.
- **A call:**
  - its `authority`, `method` and `path` as sent;
  - its `headers`, each line a `[name, value]`, in order; none where not given;
  - its `body` as text, as `{"hex": …}` for bytes that aren't UTF-8, as `{"unread": why}` (`past_cap`, `past_budget`,
    `not_sent`, `cut_short`), or as `{"text": …, "bytes": n}`, where `<N bytes>` stands for N bytes of `x` and the text
    is padded with spaces to `bytes`;
  - `body_bytes`, its length as the call declares it;
  - `byte_budget`, where a case is about passing the bytes a body, its tree and the headers share (where none is given,
    a finite one past any case's body).
- **`capture/plans.json`:** named plans. A case's `plan` is a name, its `entries`, where given, in place of the plan's;
  or a plan written whole.
  - `one-entry` is the plan layers 6 and 7 write their `match` or `record` into;
  - `matching`, layer 8's, two MCP tools on one host and an HTTP operation on another, their records without measures;
  - `worked-example` is the reference plan, `capture/plan.json`'s, with its measures, and its catch-all's keys, each a
    name and a path (`segment`, on `request.redacted_path`'s first segment);
  - `two-groups` is `worked-example` with a smaller budget;
  - `sixty-seconds` and `five-minutes` are `worked-example` with another window and their own `plan_version`s, 1 and 2,
    by which layer 10 tells their windows apart.

### Values

A value is plain JSON, a marker `{"marker": name}`, a verdict `true`, `false` or `{"undecided": reason}`, and an
evaluation stopped before one `{"stopped": budget}`; a marker and an undecided verdict also hold the metadata their kind
needs. An object with a `marker` key is a marker; an object whose only key is `number` is a number past a double. The
other encodings write a variant holding nothing as its snake-case name, one holding something as a one-key object of it:

| Type                     | Encoded                                                                                                                                                                                                                                                                                                                                                     |
| ------------------------ | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| A path's value           | `null`, `"…"`, `1.5`, `true`, `[<value>, …]`, `{"key": <value>, …}`; `{"number": "inf"}`, `{"number": "-inf"}` past a double; `{"marker": name}`: `absent`, `ambiguous`, `type_mismatch`, `body_unread` with `why`, a request line's marker                                                                                                                 |
| A request line's marker  | `"unparseable_host"`, `"host_past_longest"`, `"unparseable_target"` (each compared as `[unparseable]`), `"other_method"` (`[other]`), `"redacted_segment"` (`[redacted]`)                                                                                                                                                                                   |
| Why a body isn't read    | `{"unread": "past_cap" \| "past_budget" \| "not_sent" \| "cut_short"}`, `{"unparsed": "malformed" \| "past_budget"}`, `"batch"`                                                                                                                                                                                                                             |
| A verdict                | `true`, `false`, `{"undecided": "ambiguous"}`, `{"undecided": "body_unread", "why": why}`, `{"undecided": "unknown_op" \| "invalid" \| "not_for_use"}`                                                                                                                                                                                                      |
| A stop                   | `{"stopped": "steps" \| "bytes"}` as resolved or evaluated: the step budget spent, or headers past the byte budget                                                                                                                                                                                                                                          |
| A path refused as read   | layer 3's `{"refused_reading": "invalid" \| "not_for_use" \| "not_for_record"}`, never resolved                                                                                                                                                                                                                                                             |
| A record's path          | `{"found": <kept>}`, `{"marker": "absent"}`, `{"marker": "ambiguous"}`, `{"marker": "body_unread", "why": why}`, `{"stopped": "steps" \| "bytes"}`                                                                                                                                                                                                          |
| What a key keeps         | `{"string": "…"}`, `{"hashed": "<64 hex digits>"}` (16 under a key), `{"replaced": "key_shape" \| "past_longest" \| "unlisted_key"}`, `{"marker": marker}`, `"not_text"`; a size's `{"bytes": n}`, an `is_set`'s `{"set": true \| false}`, an `unlisted_key`'s `{"unlisted_key": "…" \| null}`, a `sql_kind`'s `{"sql_kind": "read" \| "write" \| "other"}` |
| A request line's reading | `{"read": "…"}`, `{"marker": marker}`: a host, a method, a redacted segment                                                                                                                                                                                                                                                                                 |
| Why a path never matches | `null`, or `"not_utf8"`, `"not_absolute"`, `"fragment"`, `"encoded_slash"`, `"dot_segment"`, `"empty_segment"`, `"nul"` (a raw one told right after `"not_utf8"`), `"bracket"`, the first that applies in that order                                                                                                                                        |
| An MCP reading           | `{"read": {"method": …, "tool": …}}`, each `null` where it names none; `{"unparsed": why}`, `"batch"`, `"ambiguous"`                                                                                                                                                                                                                                        |
| An endpoint              | `"discovery"`, or `{"judged": "keyless" \| "unrecognised" \| {"resolved": key}}`                                                                                                                                                                                                                                                                            |
| A condition read         | `reading`: `"valid"`, `"unknown"`, `"invalid"`; each problem's `location`, `code`, `scope`, and `expected_shape` where it has one                                                                                                                                                                                                                           |
| A record's key           | `<a record's path>`                                                                                                                                                                                                                                                                                                                                         |
| A record's measure       | `{"size_in_bytes": [<a record's path>, …]}`, `{"is_set": [<a record's path>, …]}`, one per path                                                                                                                                                                                                                                                             |
| Taken, and why not       | `{"entry": id}`, `{"catch_all": id, "why": …}`: `"no_entry"`, `{"unmatchable": why}`, or the entry's undecided verdict or stop with its `entry` id                                                                                                                                                                                                          |

Resolving a path stops only on `steps`, or `bytes` for headers past a byte budget, which no vector has. `unknown_op`,
`invalid` and `not_for_use` come from a compiled condition, as evaluated.

A path's value:

- An object is written whole, without its absent members. The whole request holds each field as its own path reads it:
  `endpoint_key`, `host`, `method`, `path`, `redacted_path`, `query`, `headers`, `body`, `mcp`.
- A marker where the path stopped, before its last step, also holds `"stopped": true`.
- `type_mismatch` and `"stopped"` appear only in a path's answer, never in an input.

A list or an object given as a value is written as a body and read as one, so an item that can't be told is a string
that doesn't decode, and one past a double is written past it; an item is never absent.

Layer 10's events: `{"hold": {plan, at}}` and `{"record": {plan, at, call}}` (a `hold` at its time, then the call
recorded), `plan` a plan's name, `null` once capture stops, or a placeholder for no plan applied,
`{"not_capturing": why, "window_seconds": n}`, `why` `"no_plan"` or
`{"plan_invalid" | "plan_unknown" | "redaction_mismatch": content_hash}`, for the worked example's agent, held as one
however often it's written; and `{"count_dropped": n}`. Each one's output: a `hold`'s or a `record`'s the window it
closed (`closed`: its plan, `start`, `end`, `calls_at`, `calls_dropped`; a placeholder's whole `document`, as written
with the nil `document_id`, `generated_at` the epoch and no window dropped; `null` for none); a `record`'s the call's
`outcome` (`"dropped"`, or `{"counted": {"body_unread": reason}}`, the reason as a document's `truncated.body_unread`
names it, `null` for a body read or no entry's); and every event's `open_until`, when the open window ends.

Layer 9's `sent` is what the sender gives the document: `document_id`, `generated_at`, `windows_dropped`; each of its
`calls` is `{"at": …, "call": …}`. Layers 9 and 10 hash with no key, so their documents' `keyed_hash_key_id` is
`3d35829e`. A `hash_key` written here is public, never one to deploy.

### Order, and what a layer leaves to another

- **Layer 6** compiles a one-entry plan, which puts the request line's conditions before the body's; within a step limit
  that order decides whether the body is read at all. It never decides the answer: of the conditions `undecided`, the
  lowest in `match` is. A condition this reader can't use is evaluated with the request line's conditions, first.
- **Layer 5** wraps the op, with its operand or its `child`, in a condition on `ticket.value` for a gateway policy,
  never resolved; an unknown op is undecided before the value is looked at. A path that stopped before its end isn't a
  value, so `is_set` and the nodes on one are layer 6's.
- **Old forms:** `existing`, `not_existing` and `ne` are read as `is_set`, `not(is_set)` and `any(not(eq))`; layer 5's
  cases spelled both ways (`existing-on-…` and `is-set-on-…`, `not-existing-on-…` and `not-is-set-on-…`, `ne-on-…` and
  `any-not-eq-on-…`) show where the two agree.
- **A record's `is_set` measure** differs from the condition:
  - on a path stopped before its end, the condition is `undecided`; the measure says not set where it stopped at a
    `type_mismatch`, else reads the marker it stopped at (`ambiguous`, `body_unread`, or set);
  - on `ambiguous` outside the body, the measure says `ambiguous`; the condition holds.
- **What stays a Rust test,** not a vector:
  - the Rust API (types, sharing, never panicking);
  - this reader's own limits' arithmetic (a vector pins a boundary's outcome, not its charges);
  - invariants over generated inputs;
  - log lines and an error's wording;
  - layers below these (the body's tree, an authority refused), but where a layer above reads their outcome.

## Where the ported files come from

What changed on the way:

- **`authority.json`:** RailMon's host spelling (`schemas/vectors/destination-hosts.json`, datrail/railmon#173 at
  `3c9cb74`), each case given the `port` this reader keeps beside the host; a `port-dropped` id means dropped from the
  host, the port still read. Like the source, only authorities every reader accepts: what this reader refuses, RailMon
  reads as a host, so those stay a Rust test.
- **`redaction.json`:** RailMon's rule for a path (`asp_redaction`, datrail/railmon#229 at `82860ac`), the path
  normalised first, its tests written as paths; a change to the rule updates both, even one that keeps
  `REDACTION_VERSION`. Shapes whose shortest key is 20 characters or more are redacted by length here, whatever their
  shape.
- **`policy/bundle.json`:** bundles filled in to the shape Rail Center publishes; the gateway's other expectations
  (names, conditions, actions, bindings, `ticket_fallback`) aren't asserted. Removed: 24 cases this reader answers
  otherwise, all input Rail Center doesn't publish or a check made elsewhere:
  - an `enabled` missing or not a boolean;
  - a priority written as a float;
  - a name missing or not a string;
  - an id of a shape this reader refuses and another reads: odd hyphens, a leading minus, a braced URN, an upper-case
    URN prefix on an undashed id;
  - a duplicate id beside a disabled twin, or a bad id or priority on a disabled policy;
  - a binding naming an unknown policy;
  - an endpoint key not of the form `<slug>#<path>#<method>#<call>`;
  - a `content_hash` this reader reads opaque;
  - a major version other than 2, refused before what the bundle holds, as a Rust test checks.
- **`policy/judge.json`:** the whole-bundle cases of datrail/gateway's `decide.json` and those of its `fallback.json`.
  Removed: 5 with an action other than block or alert, 2 with an `enabled` missing or not a boolean (this reader refuses
  the bundle; Rail Center publishes neither), 2 at enforcement `none`, where the caller never judges. What changed:
  - bundles filled in to 2.0, both fallbacks `pass` unless a case is about one, a ticket the claims Rail Center mints
    where a case gives none;
  - `fallback.json`'s `<slug>.<tool>` keys rewritten `<slug>#/mcp#tools/call#<tool>`, its cases with no chain given one
    inert alert;
  - an `endpoint` is `keyless`, `unrecognised` or `{"resolved": key}`, the key without its slug;
  - a chain is `null` where a fallback denies at enforce; a refusal names the policy it was reached at.
- **`policy/ticket.json`:** the file's headers verbatim, the ticket's reading asserted, not the source's decision; a
  valid case's token is the payload as sent; an `added` case that verifies is signed with the same key, whose seed the
  source publishes. The file's reader is its `kid` and `public_key`, the key it holds, and its `issuer` and `audience`;
  a case's `reader` replaces it: `holds_keys` false is an empty key set, a `null` issuer or audience one not configured.
  A value with no `.` reads `bad_signature`; the source's case for a reader not requiring signatures is removed. Some
  `added` cases check how a payload is read: an `exp`'s forms, JSON's edge cases, a part's base64. The keys sign nothing
  but test tickets.
- **`capture/plan.json`:** the worked example, a record's `measure` named `measures`, its paths under `request`, its
  catch-all's keys each a name and a path; each case that plan with its RFC 6902 `patch` applied (add, remove, replace).
  A field the reader doesn't know is passed over. The plan and each entry are read only from an object, a list refused.
  A context key is a name, a `path` and, optionally, a `field_type` and a `function`, `none` (also absent or `null`),
  `sha256`, `keyed_hash`, `is_set`, `unlisted_key` or `sql_kind`; no name is special. `unlisted_key` requires `listed`,
  1 to 200 names, which any other function passes over. Only `keyed_hash` and `is_set` read a header,
  `["request", "headers", "<lower-case name>"]`, and only `is_set` reads `cookie` or `proxy-authorization`; but
  `["request", "headers", "host"]`, in any case, is `["request", "host"]`, read as that path is. `overflow` names no
  entry nor the catch-all: it's the overflow record's. The proxy's ceilings: `window_seconds` 60 to 86400,
  `max_groups_per_window` up to 100000, `max_steps_per_window` up to 1000000, `max_unsent_windows` up to 1000. `refusal`
  adds the `schema_version`'s major and the `redaction_version`. Not here, since they're the caller's to check: the
  `content_hash`'s form, the agent.

Layers 3 to 5 hold, among their own, the condition cases of datrail/gateway's
`gateway-core/tests/vectors/v2/decide.json` at `041c92f`, each split into its path, its reading and its op. Four of
them, an operand past a double, are refused here as read.

## Adding a case

1. Pick the file by its layer (the table above), and give the case a new kebab-case `id`, unique across the files (a
   test checks).
2. Write its inputs and its `expect` as the file's other cases do. In a `FILES` file a field the reader doesn't know is
   refused, so a misspelt one fails the run; an `OWN_TESTS` file's test ignores it.
3. A new file goes in `FILES` (`crates/rail-model/src/conformance/mod.rs`), which the runner reads, or, for one with
   tests of its own, `OWN_TESTS` (`crates/rail-model/tests/vectors/mod.rs`).
4. `make fmt-vectors`, then `cargo test -p rail-model -- vectors::`; `make test-py` too for a file it runs (above).

## Queries

The files are JSON, so a question about the behaviours is a query:

```sh
# Every op on a list, and what it answers
jq -c '.cases[] | select(.value | type == "array") | {id, op, operand, child, expect}' vectors/condition/op.json
# Every case where a value can't be told
jq -c '.cases[] | select(.expect | tostring | test("ambiguous")) | .id' vectors/condition/path.json
# Every bundle-language path case: ticket, headers, endpoint key, host
jq -c '.cases[] | select(.path | tostring | test("ticket|headers|endpoint_key|host")) | .id' vectors/condition/path.json
```

`condition/condition.json` holds a lone surrogate and numbers past a double on purpose, which `jq` refuses; read it with
Python's `json`.
