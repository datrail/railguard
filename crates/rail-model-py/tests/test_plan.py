import copy
import json
from datetime import UTC, datetime, timedelta
from pathlib import Path
from uuid import UUID

import pytest

from datrail_model import (
    CompiledPlan,
    EntryRefusal,
    PlanCheck,
    SampleRequest,
    UnusablePlan,
    compile_plan,
    simulate_window,
    validate_plan,
)

_VECTORS = Path(__file__).parents[3] / "vectors" / "capture"
_PLAN_FILE = json.loads((_VECTORS / "plan.json").read_text())
_PLANS = json.loads((_VECTORS / "plans.json").read_text())["plans"]
_MATCHING_CASES = json.loads((_VECTORS / "matching.json").read_text())["cases"]
_WINDOW_CASES = json.loads((_VECTORS / "window.json").read_text())["cases"]
# Not what the proxy's capture task, its queue or its memory budget add, nor a call past the
# window's span, which a simulation doesn't take.
_SIMULATED_WINDOW_CASES = [
    case
    for case in _WINDOW_CASES
    if case["calls_dropped"] == 0
    and case["sent"]["windows_dropped"] == 0
    and all(
        case["start"] <= received["at"] < case["end"] and "byte_budget" not in received["call"]
        for received in case["calls"]
    )
]
_START = datetime(2026, 12, 1, tzinfo=UTC)


def _patch(document, operation):
    """Applies one RFC 6902 `add`, `remove` or `replace`, as the vectors write them."""
    *parents, last = [
        step.replace("~1", "/").replace("~0", "~") for step in operation["path"][1:].split("/")
    ]
    target = document
    for step in parents:
        target = target[int(step) if isinstance(target, list) else step]
    if isinstance(target, list):
        index = len(target) if last == "-" else int(last)
        if operation["op"] == "add":
            target.insert(index, operation["value"])
        elif operation["op"] == "remove":
            del target[index]
        else:
            target[index] = operation["value"]
    elif operation["op"] == "remove":
        del target[last]
    else:
        target[last] = operation["value"]


def _build_plan(case):
    """A case's plan as written: named, its `entries` in place of the plan's, or written whole."""
    if isinstance(case["plan"], dict):
        return case["plan"]
    plan = copy.deepcopy(_PLANS[case["plan"]])
    if "entries" in case:
        plan["entries"] = case["entries"]
    return plan


def _read_bytes(written):
    return bytes.fromhex(written["hex"]) if isinstance(written, dict) else written.encode()


def _build_request(call, at):
    """A vector's call as a sample: a body as text, as hex, unread, or as `<N bytes>` padded."""
    body = call["body"]
    unread = None
    if isinstance(body, dict) and "unread" in body:
        unread, body = body["unread"], None
    elif isinstance(body, dict) and "text" in body:
        text = body["text"]
        while "<" in text:
            before, _, rest = text.partition("<")
            count, _, after = rest.partition(" bytes>")
            text = before + "x" * int(count) + after
        body = text.ljust(body.get("bytes") or len(text)).encode()
    else:
        body = _read_bytes(body)
    return SampleRequest(
        authority=_read_bytes(call["authority"]),
        method=_read_bytes(call["method"]),
        path=_read_bytes(call["path"]),
        body=body,
        body_unread=unread,
        body_bytes=call["body_bytes"],
        at=at,
    )


def _to_time(seconds):
    return datetime.fromtimestamp(seconds, UTC)


def _compile(plan):
    compiled = compile_plan(json.dumps(plan))
    assert isinstance(compiled, CompiledPlan), compiled
    return compiled


def test_has_cases():
    assert _PLAN_FILE["cases"]
    assert _MATCHING_CASES
    assert _SIMULATED_WINDOW_CASES


@pytest.mark.parametrize("case", _PLAN_FILE["cases"], ids=lambda case: case["id"])
def test_validates_the_plans_layer_reads(case):
    plan = copy.deepcopy(_PLAN_FILE["plan"])
    for operation in case.get("patch", []):
        _patch(plan, operation)

    check = validate_plan(json.dumps(plan))

    accepted = case["expect"].get("accepted", case["expect"]["valid"])
    assert check.usable is accepted, check.problem


def test_says_why_a_plan_is_refused():
    plan = copy.deepcopy(_PLAN_FILE["plan"])
    plan["redaction_version"] = 2

    assert validate_plan(json.dumps(plan)) == PlanCheck(
        usable=False,
        problem="redaction_version 2: its paths were redacted by another version of the "
        "redaction rule than this proxy's 1",
    )


def test_compiles_only_a_plan_it_would_apply():
    assert compile_plan("{}") == UnusablePlan(
        problem="invalid capture plan: missing field `schema_version` at line 1 column 2"
    )


@pytest.mark.parametrize("case", _MATCHING_CASES, ids=lambda case: case["id"])
def test_compiles_the_refusals_layer_8_finds(case):
    compiled = _compile(_build_plan(case))

    want = case["expect"]
    assert compiled.refused == tuple(
        EntryRefusal(
            entry=refused["entry"],
            location=tuple(refused["location"]),
            refusal=refused["refusal"],
        )
        for refused in want["refused"]
    )
    assert compiled.entries_skipped == want["entries_skipped"]


@pytest.mark.parametrize("case", _SIMULATED_WINDOW_CASES, ids=lambda case: case["id"])
def test_simulates_the_documents_layer_9_writes(case):
    compiled = _compile(_build_plan(case))
    requests = [
        _build_request(received["call"], _to_time(received["at"])) for received in case["calls"]
    ]

    document = simulate_window(
        compiled,
        requests,
        start=_to_time(case["start"]),
        end=_to_time(case["end"]),
        step_limit=case.get("step_limit") or 100_000,
        document_id=UUID(case["sent"]["document_id"]),
        generated_at=_to_time(case["sent"]["generated_at"]),
    )

    assert document == case["expect"]


def test_simulates_a_window_from_its_start_by_the_plans_length():
    compiled = _compile(_PLANS["worked-example"])

    document = simulate_window(
        compiled, [SampleRequest("api.github.com", "GET", "/")], start=_START
    )

    assert document["window"] == {"start": "2026-12-01T00:00:00Z", "end": "2026-12-01T00:15:00Z"}
    assert document["generated_at"] == "2026-12-01T00:15:00Z"
    assert document["document_id"] == "00000000-0000-0000-0000-000000000000"
    assert document["sequence"] == [{"at": "2026-12-01T00:00:00Z", "record_id": "r1"}]


def test_simulates_a_window_aligned_as_the_proxy_aligns_it():
    compiled = _compile(_PLANS["sixty-seconds"])

    window = simulate_window(compiled, [])["window"]

    start = datetime.fromisoformat(window["start"])
    assert start.second == 0
    assert start.microsecond == 0
    assert datetime.fromisoformat(window["end"]) - start == timedelta(seconds=60)


@pytest.mark.parametrize(
    "request_",
    [
        SampleRequest("a.example", "GET", "/", at=_START - timedelta(seconds=1)),
        SampleRequest("a.example", "GET", "/", at=_START + timedelta(seconds=900)),
    ],
)
def test_refuses_a_request_outside_the_window(request_):
    compiled = _compile(_PLANS["worked-example"])

    with pytest.raises(ValueError, match="within the window"):
        simulate_window(compiled, [request_], start=_START)


def test_refuses_a_body_beside_why_it_is_unread():
    compiled = _compile(_PLANS["worked-example"])
    request = SampleRequest("a.example", "POST", "/", body="{}", body_unread="past_cap")

    with pytest.raises(ValueError, match="not both"):
        simulate_window(compiled, [request], start=_START)


def test_refuses_a_naive_time():
    compiled = _compile(_PLANS["worked-example"])

    with pytest.raises(ValueError, match="timezone-aware"):
        simulate_window(compiled, [], start=datetime(2026, 12, 1))
