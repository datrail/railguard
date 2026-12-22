import base64
import json
import math
from datetime import UTC, datetime
from pathlib import Path
from uuid import UUID

import pytest

from datrail_model import (
    ChainOutcome,
    CompiledBundle,
    Judgement,
    NotJudged,
    ResolvedValue,
    TraceStep,
    UnreadableSample,
    UnusableBundle,
    compile_bundle,
    judge_sample,
    read_ticket,
)

_VECTORS = Path(__file__).parents[3] / "vectors"
_WALK_CASES = json.loads((_VECTORS / "policy" / "judge.json").read_text())["cases"]
_ENVIRONMENTS = json.loads((_VECTORS / "environments.json").read_text())["environments"]
# Layer 3's paths a policy reads, in an environment a sample can be.
_PATH_CASES = [
    case
    for case in json.loads((_VECTORS / "condition" / "path.json").read_text())["cases"]
    if case["use"] == "gateway_policy"
    and _ENVIRONMENTS[case["environment"]]["for"] == "judging"
    # A step limit is the native reader's; `test_refuses_past_the_step_limit` passes one through.
    and "step_limit" not in case
]
# What an op reads as absent.
_READ_AS_ABSENT = {"absent", "type_mismatch"}
# A trace step with no path resolved, told apart from one that resolved to `null`.
_NOTHING_RESOLVED = object()

# A trace writes a marker as its spelling: the only one a policy can read.
_MARKER_SPELLINGS = {"unparseable_host": "[unparseable]"}


def _build_policy(n, condition, action="block", enabled=True):
    return {
        "id": str(_get_policy_id(n)),
        "name": f"P-{n}",
        "priority": n,
        "condition": condition,
        "action": action,
        "enabled": enabled,
    }


def _compile_bundle(policies, *, mode="enforce", bindings=(), ticket_fallback="pass"):
    compiled = compile_bundle(
        json.dumps(
            {
                "schema_version": "2.0",
                "content_hash": "wheel",
                "enforcement": {"mode": mode},
                "policies": policies,
                "bindings": list(bindings),
                "binding_fallback": "pass",
                "ticket_fallback": ticket_fallback,
            }
        )
    )
    assert isinstance(compiled, CompiledBundle), compiled
    return compiled


def _get_policy_id(n):
    return UUID(f"5c8f1e42-0000-4000-8000-0000000000{n:02}")


def _format_outcome(judgement):
    # In the walk vectors' own shape, so a failure shows both sides alike.
    assert isinstance(judgement, Judgement), judgement
    chain = judgement.chain
    if chain is not None:
        decision = (
            chain.decision if chain.decision == "allowed" else {chain.decision: str(chain.policy)}
        )
        chain = {"decision": decision, "alerts": [str(alert) for alert in chain.alerts]}
    return {"fallbacks": list(judgement.fallback_denials), "chain": chain}


def _get_expected(expect):
    # The decision, refusal and trace's value a case expects: `existing` holds on whatever is
    # found, but for what it reads as absent, so the block policy denies; a refusal refuses the
    # call with nothing resolved. A trace holds no marker's `why`.
    if isinstance(expect, dict) and expect.keys() == {"refused_reading"}:
        return "refused", expect["refused_reading"], _NOTHING_RESOLVED
    expect = _drop_whys(expect)
    if expect is None:
        return "allowed", None, None
    if isinstance(expect, dict) and expect.get("marker") in _READ_AS_ABSENT:
        return "allowed", None, expect
    if isinstance(expect, dict) and expect.get("marker") in _MARKER_SPELLINGS:
        return "denied", None, _MARKER_SPELLINGS[expect["marker"]]
    return "denied", None, expect


def _drop_whys(value):
    if isinstance(value, list):
        return [_drop_whys(item) for item in value]
    if isinstance(value, dict):
        return {key: _drop_whys(item) for key, item in value.items() if key != "why"}
    return value


def _write_resolved(resolved):
    # As the vectors write a value, so a whole value is compared, not only its kind.
    if resolved is None:
        return _NOTHING_RESOLVED
    if resolved.kind == "null":
        return None
    if resolved.value is None:
        marker = {"marker": resolved.kind}
        return {**marker, "stopped": True} if resolved.stopped else marker
    return resolved.value


def _tag_bools(value):
    # Since `True == 1`, a bool is told from a number only when tagged.
    if isinstance(value, bool):
        return {"bool": value}
    if isinstance(value, list):
        return [_tag_bools(item) for item in value]
    if isinstance(value, dict):
        return {key: _tag_bools(item) for key, item in value.items()}
    return value


def test_has_cases():
    assert _WALK_CASES
    assert _PATH_CASES


@pytest.mark.parametrize("case", _WALK_CASES, ids=lambda case: case["id"])
def test_walk_vectors(case):
    endpoint = case["endpoint"]
    judgement = judge_sample(
        compile_bundle(json.dumps(case["bundle"])),
        endpoint_key=endpoint if isinstance(endpoint, str) else endpoint["resolved"],
        headers=[tuple(line) for line in case["headers"]],
        claims=case["ticket"],
        mode=case["mode"],
    )

    assert _format_outcome(judgement) == case["expect"]


@pytest.mark.parametrize("case", _PATH_CASES, ids=lambda case: case["id"])
def test_judges_each_path_as_layer_3_resolves_it(case):
    environment = _ENVIRONMENTS[case["environment"]]
    endpoint = environment["endpoint"]
    compiled = _compile_bundle([_build_policy(1, {"path": case["path"], "op": "existing"})])

    judgement = judge_sample(
        compiled,
        endpoint_key=endpoint if isinstance(endpoint, str) else endpoint["resolved"],
        headers=[tuple(line) for line in environment["headers"]],
        claims=environment["ticket"],
    )

    decision, refusal, resolved = _get_expected(case["expect"])
    assert (judgement.chain.decision, judgement.chain.refusal) == (decision, refusal)
    assert _tag_bools(_write_resolved(judgement.trace[0].resolved)) == _tag_bools(resolved)


def test_traces_each_policy_evaluated_until_one_decides():
    compiled = _compile_bundle(
        [
            _build_policy(1, {"path": "ticket.admin", "op": "existing"}, action="alert"),
            _build_policy(2, {"path": "ticket.missing", "op": "existing"}),
            _build_policy(3, {"path": "request.headers.x-a", "op": "contains", "value": "c"}),
            _build_policy(4, {"path": "ticket.score", "op": "lt", "value": 40}),
        ]
    )

    judgement = judge_sample(
        compiled,
        endpoint_key="/mcp#tools/call#t",
        headers=[("X-A", "b, c")],
        claims={"admin": True, "score": 10},
    )

    assert judgement == Judgement(
        mode="enforce",
        fallback_denials=(),
        chain=ChainOutcome(
            decision="denied", policy=_get_policy_id(3), refusal=None, alerts=(_get_policy_id(1),)
        ),
        trace=(
            TraceStep(
                policy=_get_policy_id(1),
                resolved=ResolvedValue(kind="bool", value=True),
                verdict="holds",
                refusal=None,
            ),
            TraceStep(
                policy=_get_policy_id(2),
                resolved=ResolvedValue(kind="absent"),
                verdict="does_not_hold",
                refusal=None,
            ),
            TraceStep(
                policy=_get_policy_id(3),
                resolved=ResolvedValue(kind="list", value=["b", "c"]),
                verdict="holds",
                refusal=None,
            ),
        ),
    )


def test_traces_what_each_path_resolved_to():
    conditions = [
        {"path": "ticket.name", "op": "eq", "value": "x"},
        {"path": "ticket.score", "op": "eq", "value": 1},
        {"path": "ticket.posture", "op": "eq", "value": 1},
        {"path": "request.endpoint_key", "op": "eq", "value": 1},
        {"path": "ticket.flag", "op": "eq", "value": 1},
        {"path": "ticket.note", "op": "eq", "value": 1},
        {"path": "ticket.roles.admin", "op": "eq", "value": 1},
    ]
    compiled = _compile_bundle(
        [_build_policy(n, c, action="alert") for n, c in enumerate(conditions, 1)]
    )

    judgement = judge_sample(
        compiled,
        endpoint_key="/mcp#tools/call#t",
        claims={
            "name": "a",
            "score": 1.5,
            "posture": {"level": 2, "tags": ["x", None]},
            "flag": False,
            "note": None,
            "roles": ["reader"],
        },
    )

    assert [step.resolved for step in judgement.trace] == [
        ResolvedValue(kind="string", value="a"),
        ResolvedValue(kind="number", value=1.5),
        ResolvedValue(kind="object", value={"level": 2, "tags": ["x", None]}),
        ResolvedValue(kind="string", value="/mcp#tools/call#t"),
        ResolvedValue(kind="bool", value=False),
        ResolvedValue(kind="null"),
        ResolvedValue(kind="type_mismatch", stopped=True),
    ]


def test_traces_a_claims_numbers_as_sent():
    compiled = _compile_bundle(
        [_build_policy(1, {"path": "ticket.ids", "op": "eq", "value": 1}, action="alert")]
    )

    judgement = judge_sample(
        compiled, endpoint_key="keyless", claims={"ids": [9007199254740993, 2, {"n": 3}]}
    )

    items = judgement.trace[0].resolved.value
    assert items == [9007199254740993, 2, {"n": 3}]
    assert [type(item) for item in (items[0], items[1], items[2]["n"])] == [int, int, int]


def test_traces_a_claims_object_with_its_numbers_as_sent():
    compiled = _compile_bundle(
        [_build_policy(1, {"path": "ticket.o", "op": "eq", "value": 1}, action="alert")]
    )

    judgement = judge_sample(
        compiled, endpoint_key="keyless", claims={"o": {"n": 9007199254740993}}
    )

    members = judgement.trace[0].resolved.value
    assert members == {"n": 9007199254740993}
    assert type(members["n"]) is int


def test_traces_a_request_lines_marker_as_its_spelling():
    compiled = _compile_bundle([_build_policy(1, {"path": "request.host", "op": "existing"})])

    judgement = judge_sample(compiled, endpoint_key="keyless", headers=[("Host", "")])

    assert judgement.trace[0].resolved == ResolvedValue(kind="string", value="[unparseable]")


def test_traces_a_refusal_with_nothing_resolved():
    compiled = _compile_bundle(
        [
            _build_policy(1, {"path": "ticket.score", "op": "lt", "value": "x"}),
            _build_policy(2, {"path": "ticket.score", "op": "lt", "value": 40}),
        ]
    )

    judgement = judge_sample(compiled, endpoint_key="keyless", claims={"score": 10})

    assert judgement.chain == ChainOutcome(
        decision="refused", policy=_get_policy_id(1), refusal="invalid", alerts=()
    )
    assert judgement.trace == (
        TraceStep(
            policy=_get_policy_id(1),
            resolved=None,
            verdict="refused",
            refusal="invalid",
        ),
    )


@pytest.mark.parametrize(
    ("condition", "refusal"),
    [
        ({"path": "ticket.score", "op": "newer_op", "value": 1}, "unknown_op"),
        ({"path": "request.method", "op": "existing"}, "not_for_use"),
    ],
)
def test_refuses_with_each_cause(condition, refusal):
    compiled = _compile_bundle([_build_policy(1, condition)])
    judgement = judge_sample(compiled, endpoint_key="keyless", claims={"score": 10})
    assert judgement.chain.refusal == refusal


def test_refuses_past_the_step_limit():
    compiled = _compile_bundle(
        [_build_policy(n, {"path": "ticket.score", "op": "gt", "value": 40}) for n in (1, 2)]
    )

    judgement = judge_sample(compiled, endpoint_key="keyless", claims={"score": 10}, step_limit=1)

    assert judgement.chain == ChainOutcome(
        decision="refused", policy=_get_policy_id(2), refusal="budget_exceeded", alerts=()
    )
    assert judgement.trace[-1] == TraceStep(
        policy=_get_policy_id(2), resolved=None, verdict="refused", refusal="budget_exceeded"
    )


def test_traces_a_path_resolved_before_the_budget_ran_out():
    compiled = _compile_bundle(
        [_build_policy(1, {"path": "request.headers.x-a", "op": "contains", "value": "c"})]
    )

    # One step for the condition, then three for the list: past a limit of 2.
    judgement = judge_sample(
        compiled, endpoint_key="keyless", headers=[("x-a", "a, b, c")], step_limit=2
    )

    assert judgement.trace == (
        TraceStep(
            policy=_get_policy_id(1),
            resolved=ResolvedValue(kind="list", value=["a", "b", "c"]),
            verdict="refused",
            refusal="budget_exceeded",
        ),
    )
    assert judgement.chain.refusal == "budget_exceeded"


def test_mode_defaults_to_the_bundle_and_can_be_overridden():
    compiled = _compile_bundle(
        [_build_policy(1, {"path": "ticket.score", "op": "gt", "value": 40})],
        mode="observe",
        ticket_fallback="block",
    )

    observed = judge_sample(compiled, endpoint_key="keyless")
    enforced = judge_sample(compiled, endpoint_key="keyless", mode="enforce")

    assert observed.mode == "observe"
    assert observed.fallback_denials == ("ticket",)
    assert observed.chain is not None
    assert enforced == Judgement(mode="enforce", fallback_denials=("ticket",), chain=None, trace=())


def test_judges_nothing_at_mode_none():
    compiled = _compile_bundle([], mode="none")

    assert judge_sample(compiled, endpoint_key="keyless") == NotJudged(reason="mode_none")
    assert isinstance(judge_sample(compiled, endpoint_key="keyless", mode="enforce"), Judgement)


@pytest.mark.parametrize(
    ("endpoint_key", "claims", "problem"),
    [
        ("/mcp#tools/call", None, 'endpoint key "/mcp#tools/call": not <path>#<method>#<call>'),
        ("a\nb", None, 'endpoint key "a\\u{a}b"'),
        ("keyless", {"score": math.nan}, "claims: Out of range float values"),
        ("keyless", {"score": math.inf}, "claims: Out of range float values"),
        ("keyless", {"score": 10**400}, "claims: number out of range"),
    ],
    ids=["two parts", "a newline", "nan", "infinity", "past a double"],
)
def test_reads_an_unreadable_sample_as_such(endpoint_key, claims, problem):
    judgement = judge_sample(_compile_bundle([]), endpoint_key=endpoint_key, claims=claims)

    assert isinstance(judgement, UnreadableSample)
    assert judgement.problem.startswith(problem), judgement.problem


def test_explains_a_long_endpoint_key_after_cutting_it():
    judgement = judge_sample(_compile_bundle([]), endpoint_key="a" * 300)

    assert judgement.problem.endswith('…": not <path>#<method>#<call>, keyless or unrecognised')


def test_reads_an_unreadable_sample_whatever_the_mode():
    compiled = _compile_bundle([], mode="none")

    assert isinstance(judge_sample(compiled, endpoint_key="x"), UnreadableSample)
    assert isinstance(
        judge_sample(compiled, endpoint_key="keyless", claims={"a": 10**400}), UnreadableSample
    )
    with pytest.raises(ValueError, match="mode"):
        judge_sample(compiled, endpoint_key="keyless", claims={"a": math.nan}, mode="bogus")


def test_reads_an_unusable_bundle_as_such():
    assert compile_bundle("{}") == UnusableBundle(
        problem="unusable policy bundle: missing field `schema_version` at line 1 column 2"
    )


@pytest.mark.parametrize(
    ("arguments", "error"),
    [
        ({"mode": "none"}, ValueError),
        ({"mode": "Enforce"}, ValueError),
        ({"claims": [("a", 1)]}, TypeError),
        ({"headers": [("a", 1)]}, TypeError),
        ({"headers": "ab"}, TypeError),
        ({"step_limit": -1}, OverflowError),
    ],
)
def test_raises_on_the_wrong_type(arguments, error):
    with pytest.raises(error):
        judge_sample(_compile_bundle([]), endpoint_key="keyless", **arguments)


def test_raises_on_a_bundle_not_compiled():
    with pytest.raises(TypeError):
        judge_sample("{}", endpoint_key="keyless")


def test_judges_the_claims_read_from_a_ticket():
    compiled = _compile_bundle(
        [_build_policy(1, {"path": "ticket.posture.overall.score", "op": "lt", "value": 95})]
    )
    tickets = json.loads((_VECTORS / "policy" / "ticket.json").read_text())
    # Its score is 92.
    valid = "a-ticket-signed-with-a-key-the-reader-holds-for-its-tenant-is-valid"
    (case,) = [case for case in tickets["cases"] if case["id"] == valid]
    reading = read_ticket(
        case["header"],
        now=datetime.fromtimestamp(case["now_in_seconds"], UTC),
        keys={tickets["kid"]: base64.urlsafe_b64decode(tickets["public_key"] + "=")},
        issuer=tickets["issuer"],
        audience=tickets["audience"],
    )

    judgement = judge_sample(compiled, endpoint_key="keyless", claims=reading.claims)

    assert judgement.chain.decision == "denied"
