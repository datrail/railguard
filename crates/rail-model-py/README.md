# rail-model-py

The rules language as a Python package, `datrail-model`: rules and capture plans checked, and tried on sample calls,
from Python, with the very code the hosts run. See the [main README](../../README.md) for the system around it, and its
[concepts](../../README.md#concepts) for the terms.

It's the Python binding of [`rail-model`](../rail-model/README.md), built with maturin into the `datrail-model` wheel,
for CPython 3.12 or later.

## Entry points

A bundle or a plan to apply is given as JSON text, as a host reads it; one to check, or a condition, as a `dict`.

- **`validate_bundle(json)`** says whether the gateway would apply a bundle (`BundleCheck`): its schema version's major,
  then its shape (an object, never a list);
- **`check_condition(condition, *, use_case, ticket_claims_schema)`** reports every problem with a condition
  (`ConditionCheck`), read for a gateway policy or, with `use_case="capture_plan"`, a capture plan entry's match; a
  policy's ticket paths are checked against `TICKET_CLAIMS_SCHEMA` by default. Each problem's `scope` says whether no
  reader can use it (`enforcement`) or only the [authoring rules](../rail-model/README.md#authoring-rules)
  (`authoring`);
- **`compile_bundle(json)`** gives a `CompiledBundle`, or `UnusableBundle` with why;
  **`judge_sample(bundle, *, endpoint_key, headers, claims, mode, step_limit)`** judges a sample call against it and
  traces the policies evaluated (`Judgement`, `NotJudged` or `UnreadableSample`), each condition's verdict `true`,
  `false` or `undecided`; a policy `undecided` refuses the call, and so does an evaluation stopped. A refusal says why:
  - the `reason` the condition is `undecided`: `unknown_op`, `invalid` (failing the rest of the syntax check),
    `not_for_use` (a path a policy doesn't read) or `ambiguous` (a path stopped before its end); `body_unread` never
    comes from a sample;
  - or the budget its evaluation `stopped` on: `steps`, or `bytes` (the gateway's memory budget, never a sample call's);
- **`read_ticket(raw_ticket, *, now, keys, issuer, audience)`** reads an `x-rail` value into the claims `judge_sample`
  takes (`TicketReading`); `now` is a timezone-aware `datetime`, `keys` each `kid`'s 32-byte Ed25519 public key,
  `issuer` and `audience` the tenant's, an empty one accepting no ticket; an unsigned ticket reads `bad_signature`;
- **`validate_plan(json)`** says whether the proxy would apply a capture plan (`PlanCheck`): its schema version's major,
  its shape (the plan and each entry an object, never a list) and the proxy's ceilings, then its redaction version;
- **`check_plan(plan)`** reports every problem with a capture plan, located from its root (`PlanCheckReport`): why the
  proxy refuses it, alone, if it does; else each entry's conditions as `check_condition` reads them, and the authoring
  rules;
- **`compile_plan(json)`** compiles a plan the proxy would apply (`CompiledPlan`), or gives `UnusablePlan` with why; it
  counts the entries holding a condition the proxy can't use, which take no call (`entries_skipped`);
- **`simulate_window(plan, requests, *, start, end, step_limit, ...)`** writes the call record document the proxy would
  send for one window of `SampleRequest`s, each its request line, its body or why the proxy wouldn't have it
  (`body_unread`), and when it's received; the document as Rail Center reads it from `POST /v1/call-records`, though the
  proxy drops one whose JSON is past 4 MiB, the most Rail Center takes.

A condition's path takes fields, indexes and transforms (`split`, `join`); a key the client sends matches without letter
case, and any other exactly.

`step_limit` defaults to `DEFAULT_STEP_LIMIT`, the hosts' own. A bundle or plan that can't be used is a result
(`UnusableBundle`, `UnusablePlan`), never an exception; an argument of the wrong type or out of range raises `TypeError`
or `ValueError`. Each result but the compiled bundle and the document is a frozen dataclass, and fields that don't apply
are `None`. Where a function returns one of several results, a tag field tells them apart (`kind`, `decision`,
`verdict`); a compiled bundle is told by its type.

## Install

No wheel is published. From a checkout, with a Rust toolchain:

```sh
pip install crates/rail-model-py
```

The wheel carries its dependencies' licences in its `.dist-info/licenses/THIRD-PARTY-NOTICES`.

## Usage

```python
import json

from datrail_model import check_condition, compile_bundle, judge_sample

condition = {"path": "ticket.posture.overall.score", "op": "lt", "value": 50}
assert check_condition(condition).problems == ()

bundle = compile_bundle(
    json.dumps(
        {
            "schema_version": "2.0",
            "content_hash": "sample",
            "enforcement": {"mode": "enforce"},
            "policies": [
                {
                    "id": "5c8f1e42-0000-4000-8000-000000000001",
                    "name": "Low posture",
                    "priority": 1,
                    "condition": condition,
                    "action": "block",
                    "enabled": True,
                }
            ],
            "bindings": [],
            "binding_fallback": "pass",
            "ticket_fallback": "pass",
        }
    )
)
judgement = judge_sample(
    bundle,
    endpoint_key="/mcp#tools/call#search",
    claims={"posture": {"overall": {"score": 30, "level": "low"}}},
)
print(judgement.chain.decision)  # denied
```

A capture plan, tried on one sample call:

```python
import json
from datetime import UTC, datetime

from datrail_model import SampleRequest, compile_plan, simulate_window

plan = compile_plan(
    json.dumps(
        {
            "schema_version": "1.0",
            "content_hash": "sha256:" + "0" * 64,
            "generated_at": "2026-12-01T00:00:00Z",
            "agent": {"host_id": "host-1", "sandbox_name": "sample"},
            "plan_version": 1,
            "redaction_version": 1,
            "window_seconds": 900,
            "budget": {
                "max_groups_per_window": 100,
                "max_steps_per_window": 1000,
                "on_max_groups": "coarsen_to_catch_all",
                "max_unsent_windows": 8,
            },
            "entries": [
                {
                    "id": "search",
                    "match": [
                        {"path": ["request", "host"], "op": "eq", "value": "mcp.example.com"},
                        {"path": ["request", "mcp", "tool"], "op": "eq", "value": "search"},
                    ],
                    "record": {
                        "context_keys": [],
                        "measures": [
                            {
                                "name": "call_count",
                                "type": "sum",
                                "function": "is_set",
                                "paths": [["request"]],
                            }
                        ],
                    },
                }
            ],
            "catch_all": {
                "id": "catch_all",
                "record": {
                    "context_keys": [{"name": "host", "path": ["request", "host"]}],
                    "measures": [],
                },
            },
        }
    )
)
call = {"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "search"}}
document = simulate_window(
    plan,
    [SampleRequest(authority="mcp.example.com", method="POST", path="/mcp", body=json.dumps(call))],
    start=datetime(2026, 12, 1, tzinfo=UTC),
)
record = document["records"][0]
print(record["entry_id"], record["measures"])  # search {'call_count': 1}
```

## What it doesn't do

- **No fetching:** it reads what it's given, a bundle, a ticket or a capture plan.
- **No call body for a rule:** `judge_sample` takes the endpoint key, not the request.
- **No gateway's deny of a host that can't be read:** `judge_sample` reads it as `[unparseable]`, and a sample without a
  `host` header reads its host as absent, which a live call never does.
- **No deployed hash key:** `simulate_window` makes a `keyed_hash` as a proxy without `RAIL_KEYED_HASH_KEY` does, so its
  `keyed_hash_key_id` is always `3d35829e`.
- **No limit of the proxy's on a simulated body:** its cap and its memory budget are the caller's to apply, by giving
  `body_unread` with the length the call declares.

## Development

`make test-py`, from the repository root, builds the wheel and runs its tests; it needs
[uv](https://docs.astral.sh/uv/).
