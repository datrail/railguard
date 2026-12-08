# rail-model-py

The rules language as a Python package, `datrail-model`, for Rail Center, to check each rule and each capture plan
before publishing it, and to try a capture plan on sample calls, and for RailDash, to try a rule on a sample call. Both
then run the very code the gateways enforce rules with, instead of a Python copy that could drift from it. See the
[main README](../../README.md) for the system around it.

It's the Python binding of [`rail-model`](../rail-model/README.md), built with maturin into the `datrail-model` wheel,
for CPython 3.12 or later.

## Entry points

- **`validate_bundle`** says whether the proxy would apply a policy bundle: its schema version's major, then its shape
  (an object, never a list);
- **`check_condition`** reports every problem with a condition, read for a gateway policy or, with
  `use_case="capture_plan"`, a capture plan entry's match, and whether every reader refuses it or only Rail Center;
- **`compile_bundle`** and **`judge_sample`** judge a sample call against a bundle and trace the policies evaluated; a
  refusal names its cause:
  - `unknown_op`;
  - `invalid`;
  - `not_for_use` (a path a policy doesn't read);
  - `budget_exceeded`;
  - `past_budget` (the gateway's memory budget, never a sample call's);
- **`read_ticket`** reads an `x-rail` value into the claims `judge_sample` takes;
- **`validate_plan`** says whether the proxy would apply a capture plan: its schema version's major, its shape (the plan
  and each entry an object, never a list) and the proxy's ceilings, then its redaction version;
- **`check_plan`** reports every problem with a capture plan, located from its root: why the proxy refuses it, alone, if
  it does; else each entry's conditions as `check_condition` reads them, and the rules only Rail Center keeps (one
  endpoint per entry, none pinned twice, a host `eq`, no header condition, no path value the redaction rule changes);
- **`compile_plan`** compiles a plan the proxy would apply, with the entries it refuses (a condition it can't evaluate,
  and where) and the entries no call can reach (`entries_skipped`);
- **`simulate_window`** writes the call record document the proxy would send for one window of sample requests, each its
  request line, its body or why the proxy wouldn't have it, and when it's received; the document as Rail Center reads it
  from `POST /v1/call-records`, though the proxy drops one whose JSON is past 4 MiB, the most Rail Center takes.

Each result but the compiled bundle and the document is a frozen dataclass, and fields that don't apply are `None`.
Where a function returns one of several results, a tag field tells them apart (`kind`, `decision`, `verdict`); a
compiled bundle is told by its type.

## Install

No wheel is published yet. From a checkout, with a Rust toolchain:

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

## What it doesn't do

- **No fetching:** it reads what it's given, a bundle, a ticket or a capture plan; Rail Center has them already.
- **No call body for a rule:** `judge_sample` takes the endpoint key, not the request, for now.
- **No gateway's deny of a host that can't be read:** `judge_sample` reads it as `[unparseable]`, and a sample without a
  `host` header reads its host as absent, which a live call never does.
- **No header lines in a simulated window:** the proxy reads none yet.
- **No limit of the proxy's on a simulated body:** its cap and its memory budget are the caller's to apply, by giving
  `body_unread` with the length the call declares.

## Development

`make test-py`, from the repository root, builds the wheel and runs its tests; it needs
[uv](https://docs.astral.sh/uv/).
