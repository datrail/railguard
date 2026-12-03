import copy
import json
from dataclasses import replace
from datetime import UTC, datetime, timedelta
from pathlib import Path
from types import MappingProxyType
from typing import get_args
from uuid import UUID

import pytest

from datrail_model import (
    CompiledPlan,
    EntryRefusal,
    PlanCheck,
    PlanCheckReport,
    PlanProblem,
    SampleRequest,
    UnusablePlan,
    check_plan,
    compile_plan,
    simulate_window,
    validate_plan,
)

_VECTORS = Path(__file__).parents[3] / "vectors" / "capture"
_PLAN_FILE = json.loads((_VECTORS / "plan.json").read_text())
_PLANS = json.loads((_VECTORS / "plans.json").read_text())["plans"]
# Layer 8's first case of each set of refusals, none among them: the binding only carries them.
_MATCHING_CASES = list(
    {
        tuple(refused["refusal"] for refused in case["expect"]["refused"]): case
        for case in reversed(json.loads((_VECTORS / "matching.json").read_text())["cases"])
    }.values()
)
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
# Why the proxy doesn't apply a plan: `check_plan`'s only problem, where it has one.
_REFUSALS = {"other_major", "invalid_plan", "other_redaction"}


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


def _build_patched_plan(case):
    """plan.json's plan, with a case's patch applied."""
    plan = copy.deepcopy(_PLAN_FILE["plan"])
    for operation in case.get("patch", []):
        _patch(plan, operation)
    return plan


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
        # A body's own length is the one it declares, in every case.
        body_bytes=None if unread is None else call["body_bytes"],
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
    assert len(_MATCHING_CASES) > 1
    assert _SIMULATED_WINDOW_CASES


def test_validates_a_plan_it_would_apply():
    assert validate_plan(json.dumps(_PLAN_FILE["plan"])) == PlanCheck(usable=True, problem=None)


def test_says_why_a_plan_is_refused():
    plan = copy.deepcopy(_PLAN_FILE["plan"])
    plan["redaction_version"] = 2

    check = validate_plan(json.dumps(plan))

    assert not check.usable
    assert check.problem.startswith("redaction_version 2:")


def test_compiles_only_a_plan_it_would_apply():
    compiled = compile_plan("{}")

    assert isinstance(compiled, UnusablePlan)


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
    step_limit = {"step_limit": case["step_limit"]} if "step_limit" in case else {}

    document = simulate_window(
        compiled,
        requests,
        start=_to_time(case["start"]),
        end=_to_time(case["end"]),
        document_id=UUID(case["sent"]["document_id"]),
        generated_at=_to_time(case["sent"]["generated_at"]),
        **step_limit,
    )

    assert document == case["expect"]


def test_simulates_a_window_from_its_start_to_the_next_boundary():
    compiled = _compile(_PLANS["worked-example"])
    start = _START + timedelta(seconds=60)

    document = simulate_window(compiled, [SampleRequest("api.github.com", "GET", "/")], start=start)

    assert document["window"] == {"start": "2026-12-01T00:01:00Z", "end": "2026-12-01T00:15:00Z"}
    assert document["generated_at"] == "2026-12-01T00:15:00Z"
    assert document["document_id"] == "00000000-0000-0000-0000-000000000000"
    assert document["sequence"] == [{"at": "2026-12-01T00:01:00Z", "record_id": "r1"}]


def test_simulates_a_window_aligned_to_window_seconds_by_default():
    compiled = _compile(_PLANS["worked-example"])

    window = simulate_window(compiled, [])["window"]

    start = datetime.fromisoformat(window["start"])
    assert start.timestamp() % 900 == 0
    assert datetime.fromisoformat(window["end"]) - start == timedelta(seconds=900)


def test_simulates_each_reason_a_body_is_unread():
    compiled = _compile(_PLANS["worked-example"])
    # The names `body_unread` takes, from its `_BodyUnread | None`.
    reasons = get_args(get_args(SampleRequest.__annotations__["body_unread"])[0])
    # A count of its own each, so no two reasons can be mistaken for each other.
    counts = {reason: count for count, reason in enumerate(reasons, 1)}
    requests = [
        SampleRequest("api.github.com", "POST", "/mcp", body_unread=reason, body_bytes=10)
        for reason, count in counts.items()
        for _ in range(count)
    ]

    document = simulate_window(compiled, requests, start=_START)

    counted = document["truncated"]["body_unread"]
    assert {reason: counted[reason] for reason in reasons} == counts


@pytest.mark.parametrize(
    ("request_", "said"),
    [
        (SampleRequest("a.example", "GET", "/", at=_START - timedelta(seconds=1)), "within"),
        (SampleRequest("a.example", "GET", "/", at=_START + timedelta(seconds=900)), "within"),
        (SampleRequest("a.example", "POST", "/", body="{}", body_unread="past_cap"), "not both"),
        (SampleRequest("a.example", "POST", "/", body_bytes=0), "only with"),
        (SampleRequest("a.example", "POST", "/", body_unread="past_cap"), "needs body_bytes"),
        (SampleRequest("a.example", "POST", "/", body_unread="past_cap", body_bytes=0), "never"),
        (SampleRequest("a.example", "POST", "/", body_unread="past_cap", body_bytes=-1), "from 0"),
        (
            SampleRequest("a.example", "POST", "/", body_unread="past_cap", body_bytes=2**64),
            "from 0",
        ),
        (SampleRequest("a.example", "POST", "/", body_unread="lost", body_bytes=1), "not a reason"),  # type: ignore[arg-type]
        (SampleRequest("a.example", "GET", "/", at=datetime(2026, 12, 1)), "timezone-aware"),
    ],
)
def test_refuses_a_request_the_proxy_never_receives(request_, said):
    compiled = _compile(_PLANS["worked-example"])

    with pytest.raises(ValueError, match=said):
        simulate_window(compiled, [request_], start=_START)


@pytest.mark.parametrize(
    ("options", "said"),
    [
        ({"end": _START}, "after start"),
        ({"end": _START + timedelta(seconds=901)}, "past where the proxy closes"),
        ({"step_limit": -1}, "from 0"),
        ({"step_limit": 2**64}, "from 0"),
        ({"end": datetime(2600, 1, 1, tzinfo=UTC)}, "to 2554"),
        ({"generated_at": datetime(1969, 1, 1, tzinfo=UTC)}, "from the Unix epoch"),
    ],
)
def test_refuses_a_window_out_of_range(options, said):
    compiled = _compile(_PLANS["worked-example"])

    with pytest.raises(ValueError, match=said):
        simulate_window(compiled, [], start=_START, **options)


# A limit of 0 is one, as the proxy's: the call's matching spends what there is, none.
def test_simulates_a_window_with_no_step_to_spend():
    compiled = _compile(_PLANS["worked-example"])
    request = SampleRequest("api.github.com", "POST", "/mcp", body=b"{}")

    document = simulate_window(compiled, [request], start=_START, step_limit=0)

    assert document["truncated"]["body_unread"]["step_budget"] == 1


def test_simulates_a_window_from_the_unix_epoch():
    compiled = _compile(_PLANS["worked-example"])

    document = simulate_window(compiled, [], start=datetime(1970, 1, 1, tzinfo=UTC))

    assert document["window"] == {"start": "1970-01-01T00:00:00Z", "end": "1970-01-01T00:15:00Z"}


@pytest.mark.parametrize("case", _PLAN_FILE["cases"], ids=lambda case: case["id"])
def test_checks_the_plans_layer_reads(case):
    problems = check_plan(_build_patched_plan(case)).problems

    want = case["expect"]
    refusals = [problem.code for problem in problems if problem.code in _REFUSALS]
    assert refusals == ([want["refusal"]] if "refusal" in want else [])
    found = [
        {"location": list(problem.location), "code": problem.code}
        for problem in problems
        if problem.code not in _REFUSALS
    ]
    assert found == want.get("problems", [])


def test_reports_a_plans_problem_as_data():
    plan = copy.deepcopy(_PLAN_FILE["plan"])
    plan["entries"][0]["match"][0]["op"] = "matches"

    (problem,) = check_plan(plan).problems

    assert replace(problem, message="") == PlanProblem(
        location=("entries", 0, "match"),
        code="no_host_eq",
        scope="authoring",
        expected_shape=None,
        message="",
    )


def test_reports_infinity_where_it_is_and_checks_the_rest():
    plan = copy.deepcopy(_PLAN_FILE["plan"])
    plan["entries"][0]["match"][0]["value"] = float("nan")

    codes = [(problem.location, problem.code) for problem in check_plan(plan).problems]

    assert (("entries", 0, "match"), "no_host_eq") in codes
    assert codes[-1] == (("entries", 0, "match", 0, "value"), "unwritable_number")


def test_reads_any_mapping_as_an_object():
    plan = copy.deepcopy(_PLAN_FILE["plan"])
    plan["budget"] = MappingProxyType(plan["budget"])

    assert check_plan(MappingProxyType(plan)) == PlanCheckReport(problems=())


def _nest(depth):
    plan = copy.deepcopy(_PLAN_FILE["plan"])
    deep: list = []
    plan["deep"] = deep
    for _ in range(depth):
        deep.append([])
        deep = deep[0]
    return plan


# Past what `rail-model` reads as a value, in a field the proxy passes over.
def test_checks_a_plan_nested_past_what_rust_reads_as_the_proxy_applies_it():
    assert check_plan(_nest(150)) == PlanCheckReport(problems=())


@pytest.mark.parametrize(
    "plan", [_nest(300), {**_PLAN_FILE["plan"], "big": 10**5000}], ids=["deep", "big"]
)
def test_reports_a_plan_json_cant_carry_as_unreadable(plan):
    (problem,) = check_plan(plan).problems

    assert (problem.location, problem.code, problem.scope) == ((), "unreadable", "enforcement")


# What else is wrong is checked once the proxy would apply the plan.
def test_reports_only_the_refusal_of_a_plan_the_proxy_refuses():
    plan = copy.deepcopy(_PLAN_FILE["plan"])
    plan["window_seconds"] = 1
    plan["entries"][0]["match"][0]["path"] = ["request", "headers", "a"]

    codes = [problem.code for problem in check_plan(plan).problems]

    assert codes == ["invalid_plan"]
