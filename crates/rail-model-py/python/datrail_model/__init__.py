import json
import math
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass, field
from datetime import UTC, datetime, timedelta
from typing import Any, Literal
from uuid import UUID

from datrail_model import _native
from datrail_model._native import DEFAULT_STEP_LIMIT, CompiledBundle

_EPOCH = datetime(1970, 1, 1, tzinfo=UTC)
# Why a condition's verdict is `undecided`.
_Undecided = Literal["ambiguous", "body_unread", "unknown_op", "invalid", "not_for_use"]
# The budget an evaluation stopped on, before a verdict: the steps, or the bytes headers are read in.
_Stop = Literal["steps", "bytes"]
# Why the proxy wouldn't have read a call's body.
_BodyUnread = Literal["past_cap", "past_budget", "not_sent", "cut_short"]
# What a condition is refused or questioned for, as `check_condition` and `check_plan` find it.
_ConditionCode = Literal[
    "not_an_object",
    "unknown_source",
    "unknown_op",
    "operand_shape",
    "unknown_path",
    "op_not_for_path",
    "unwritable_number",
    "too_deep",
    "unreadable",
]
# Past it, a value is no u64: a count, or a time in nanoseconds.
_U64_LIMIT = 2**64
# Past what `rail-model` reads as a value (128), and short of `json.dumps`'s recursion limit.
_MAX_WALK_DEPTH = 200

__all__ = [
    "DEFAULT_STEP_LIMIT",
    "TICKET_CLAIMS_SCHEMA",
    "BundleCheck",
    "ChainOutcome",
    "CompiledBundle",
    "CompiledPlan",
    "ConditionCheck",
    "ConditionProblem",
    "Judgement",
    "NotJudged",
    "PlanCheck",
    "PlanCheckReport",
    "PlanProblem",
    "ResolvedValue",
    "SampleRequest",
    "TicketReading",
    "TraceStep",
    "UnreadableSample",
    "UnusableBundle",
    "UnusablePlan",
    "check_condition",
    "check_plan",
    "compile_bundle",
    "compile_plan",
    "judge_sample",
    "read_ticket",
    "simulate_window",
    "validate_bundle",
    "validate_plan",
]


# The ticket claims Rail Center issues; read at call time, so a library can replace it.
TICKET_CLAIMS_SCHEMA: dict[str, Any] = {
    "id": "string",
    "agent_id": "string",
    "sandbox_id": "string",
    "sandbox_type": "string",
    "environment_fingerprint": "string",
    "skills": "list",
    "posture": {
        "overall": {"score": "number", "level": "string"},
        "categories": {
            name: {"score": "number", "capped": "bool"}
            for name in (
                "identity",
                "api_access",
                "data_reach",
                "containment",
                "data_flow",
                "injection_exposure",
                "grant_exercise_gap",
                "text_signals",
            )
        },
    },
    "alignment": {"baseline": {"id": "string", "label": "string"}, "drifted": "list"},
}


@dataclass(frozen=True)
class BundleCheck:
    usable: bool
    problem: str | None


@dataclass(frozen=True)
class UnusableBundle:
    problem: str
    kind: Literal["unusable_bundle"] = "unusable_bundle"


@dataclass(frozen=True)
class ResolvedValue:
    # `ambiguous` and `body_unread` only come from a body or a path, which a sample never has.
    kind: Literal[
        "null",
        "string",
        "number",
        "bool",
        "list",
        "object",
        "absent",
        "ambiguous",
        "type_mismatch",
        "body_unread",
    ]
    # The value as JSON, a marker in a list or an object as `{"marker": kind}`; `None` for `null`
    # and the markers. A request line's marker is a `string`: its spelling as a condition compares
    # it (`[unparseable]`).
    value: Any = None
    # Whether a marker is where the path stopped, before its last step.
    stopped: bool = False


@dataclass(frozen=True)
class TraceStep:
    policy: UUID
    # `None` when no path was resolved: the condition can't be used, or the evaluation stopped first.
    resolved: ResolvedValue | None
    # `None` when the evaluation stopped.
    verdict: Literal["true", "false", "undecided"] | None
    # Why `undecided`, `ambiguous` and `body_unread` as for `ResolvedValue`; `None` otherwise.
    reason: _Undecided | None
    # Where the condition the reader can't use sits, `()` for the policy's own; `None` unless
    # `unknown_op`, `invalid` or `not_for_use`.
    at: tuple[str | int, ...] | None
    # The budget the evaluation stopped on; `None` unless it stopped.
    stopped: _Stop | None


@dataclass(frozen=True)
class ChainOutcome:
    decision: Literal["allowed", "denied", "refused"]
    # The deciding policy; `None` when allowed.
    policy: UUID | None
    # Why `refused`, as `TraceStep`'s: the policy's condition `undecided`, or its evaluation
    # stopped; each `None` that doesn't apply.
    reason: _Undecided | None
    at: tuple[str | int, ...] | None
    stopped: _Stop | None
    alerts: tuple[UUID, ...]


@dataclass(frozen=True)
class Judgement:
    mode: Literal["observe", "enforce"]
    fallback_denials: tuple[Literal["ticket", "binding"], ...]
    # `None` when the policies weren't consulted: at `enforce`, after a fallback denied.
    chain: ChainOutcome | None
    # The policies the walk evaluated, in order; any other policy didn't run.
    trace: tuple[TraceStep, ...]
    kind: Literal["judged"] = "judged"


@dataclass(frozen=True)
class NotJudged:
    reason: Literal["mode_none"]
    kind: Literal["not_judged"] = "not_judged"


@dataclass(frozen=True)
class UnreadableSample:
    problem: str
    kind: Literal["unreadable_sample"] = "unreadable_sample"


@dataclass(frozen=True)
class ConditionProblem:
    # Where in the condition: keys and list indexes from its root; empty for the whole condition.
    location: tuple[str | int, ...]
    code: _ConditionCode
    # `enforcement`: no reader can use it. `authoring`: only the writer refuses it, since a reader
    # may be on another version.
    scope: Literal["enforcement", "authoring"]
    # The operand shape the op takes; `None` unless `operand_shape`.
    expected_shape: Literal["number", "list", "scalar", "string"] | None
    message: str


@dataclass(frozen=True)
class ConditionCheck:
    # Empty when every reader reads the condition and it keeps the authoring rules.
    problems: tuple[ConditionProblem, ...]


@dataclass(frozen=True)
class PlanCheck:
    usable: bool
    problem: str | None


@dataclass(frozen=True)
class UnusablePlan:
    problem: str
    kind: Literal["unusable_plan"] = "unusable_plan"


@dataclass(frozen=True)
class PlanProblem:
    # Where in the plan: keys and list indexes from its root; empty for the whole plan.
    location: tuple[str | int, ...]
    # A condition's codes as `ConditionProblem`'s; the plan's own after them.
    code: (
        _ConditionCode
        | Literal[
            "other_major",
            "invalid_plan",
            "other_redaction",
            "no_host_eq",
            "not_one_endpoint",
            "duplicate_endpoint",
            "header_condition",
            "redactable_path_value",
        ]
    )
    # `enforcement`: the proxy refuses the plan, or can't use the condition. `authoring`: the
    # authoring rules refuse it.
    scope: Literal["enforcement", "authoring"]
    # The operand shape a condition's op takes; `None` unless `operand_shape`.
    expected_shape: Literal["number", "list", "scalar", "string"] | None
    message: str


@dataclass(frozen=True)
class PlanCheckReport:
    # Empty when the proxy applies the plan whole, its hash and agent aside, and it keeps the
    # authoring rules.
    problems: tuple[PlanProblem, ...]


@dataclass(frozen=True)
class CompiledPlan:
    # The entries holding a condition the proxy can't use (`unknown_op`, `invalid` or
    # `not_for_use`): none takes a call.
    entries_skipped: int
    _handle: Any = field(repr=False, compare=False)
    kind: Literal["compiled_plan"] = "compiled_plan"


@dataclass(frozen=True)
class SampleRequest:
    # As the call sends them: the authority with any port, the path with any query.
    authority: str | bytes
    method: str | bytes
    path: str | bytes
    # As sent, whole, its length the one declared; `None` for an empty body, or with `body_unread`.
    body: str | bytes | None = None
    # Why the proxy wouldn't have the body; `None` for a body it reads.
    body_unread: _BodyUnread | None = None
    # The length the call declares, given only with `body_unread`: more than 0 but for `not_sent`.
    body_bytes: int | None = None
    # When the proxy receives it; `None` for the window's start.
    at: datetime | None = None


@dataclass(frozen=True)
class TicketReading:
    state: Literal[
        "absent", "undecodable", "bad_signature", "malformed", "wrong_audience", "expired", "valid"
    ]
    # The payload as sent, for `judge_sample`; `None` unless `valid`.
    claims: dict[str, Any] | None


def validate_bundle(json: str) -> BundleCheck:
    problem = _native.validate_bundle(json)
    return BundleCheck(usable=problem is None, problem=problem)


def compile_bundle(json: str) -> CompiledBundle | UnusableBundle:
    compiled = _native.compile_bundle(json)
    if isinstance(compiled, str):
        return UnusableBundle(problem=compiled)
    return compiled


def validate_plan(json: str) -> PlanCheck:
    """Whether the proxy would apply a capture plan: its schema version's major, its shape (the
    plan and each entry an object, never a list) and the proxy's ceilings, then its redaction
    version. Its hash and agent are its writer's."""
    problem = _native.validate_plan(json)
    return PlanCheck(usable=problem is None, problem=problem)


def check_plan(plan: Mapping[str, Any]) -> PlanCheckReport:
    """Every problem with a capture plan, as found: why the proxy refuses it, alone, if it does;
    else, entry by entry, each condition as `check_condition` reads it for a plan's match and the
    authoring rules, stricter than the proxy's (one endpoint per entry, none pinned twice, a host
    `eq`, no header condition, no path value that normalising or redacting changes).

    Odd input is reported as `check_condition` reports it: infinity or NaN as `unwritable_number`
    where it is, the rest still checked; nesting too deep, or a number JSON can't write, as
    `unreadable`.
    """
    return PlanCheckReport(problems=_run_check(plan, PlanProblem, _native.check_plan))


def compile_plan(json: str) -> CompiledPlan | UnusablePlan:
    compiled = _native.compile_plan(json)
    if isinstance(compiled, str):
        return UnusablePlan(problem=compiled)
    handle, description = compiled
    # Read apart, since `json` here is the plan.
    return _build_compiled_plan(handle, description)


def _build_compiled_plan(handle: Any, description: str) -> CompiledPlan:
    read = json.loads(description)
    return CompiledPlan(
        entries_skipped=read["entries_skipped"],
        _handle=handle,
    )


def simulate_window(
    plan: CompiledPlan,
    requests: Sequence[SampleRequest],
    *,
    start: datetime | None = None,
    end: datetime | None = None,
    step_limit: int = DEFAULT_STEP_LIMIT,
    document_id: UUID | None = None,
    generated_at: datetime | None = None,
) -> dict[str, Any]:
    """The call record document the proxy would send for one window holding `requests`, as Rail
    Center reads it from `POST /v1/call-records`, though the proxy drops one whose JSON is past 4 MiB,
    the most Rail Center takes.

    The window runs from `start` (where `None`, now, aligned to the plan's `window_seconds`) to
    `end` (where `None`, the next multiple of `window_seconds` since the Unix epoch, where the proxy
    closes a window, and never past it); each request is received at its `at` (the window's start
    where `None`), within it. A body is read past any memory budget and the proxy's cap; one the
    proxy wouldn't have is given as `body_unread`, with the length the call declares as
    `body_bytes`. What a sender fills: `document_id` (the nil UUID where `None`), `generated_at`
    (the window's end where `None`), `windows_dropped`, always 0. A value out of range raises
    `ValueError`.
    """
    if not 0 <= step_limit < _U64_LIMIT:
        raise ValueError(f"step_limit {step_limit}: not from 0 to 2**64 - 1")
    document = _native.simulate_window(
        plan._handle,
        calls=[_build_call(request) for request in requests],
        start=None if start is None else _to_nanos(start, "start"),
        end=None if end is None else _to_nanos(end, "end"),
        step_limit=step_limit,
        document_id=str(document_id or UUID(int=0)),
        generated_at=None if generated_at is None else _to_nanos(generated_at, "generated_at"),
    )
    return json.loads(document)


def _build_call(request: SampleRequest) -> dict[str, Any]:
    """A request as the native call takes it: its body as bytes, or the name of why it's unread."""
    unread, body_bytes = request.body_unread, request.body_bytes
    if unread is None:
        if body_bytes is not None:
            raise ValueError("body_bytes is given only with body_unread: a body's is its length")
        body: bytes | str = _to_bytes(request.body or b"")
        body_bytes = len(body)
    elif request.body is not None:
        raise ValueError("a request has a body or a body_unread, not both")
    elif body_bytes is None:
        raise ValueError("body_unread needs body_bytes, the length the call declares")
    elif not 0 <= body_bytes < _U64_LIMIT:
        raise ValueError(f"body_bytes {body_bytes}: not from 0 to 2**64 - 1")
    else:
        body = unread
    return {
        "authority": _to_bytes(request.authority),
        "method": _to_bytes(request.method),
        "path": _to_bytes(request.path),
        "body": body,
        "body_bytes": body_bytes,
        "at": None if request.at is None else _to_nanos(request.at, "at"),
    }


def _to_bytes(text: str | bytes) -> bytes:
    return text.encode() if isinstance(text, str) else bytes(text)


def _to_nanos(moment: datetime, name: str) -> int:
    if not isinstance(moment, datetime):
        raise TypeError(f"{name} must be a datetime, not {type(moment).__name__}")
    if moment.utcoffset() is None:
        raise ValueError(f"{name} must be timezone-aware")
    nanos = (moment - _EPOCH) // timedelta(microseconds=1) * 1_000
    if not 0 <= nanos < _U64_LIMIT:
        raise ValueError(f"{name} must be from the Unix epoch to 2554")
    return nanos


def check_condition(
    condition: Any,
    *,
    use_case: Literal["gateway_policy", "capture_plan"] = "gateway_policy",
    ticket_claims_schema: Mapping[str, Any] | None = None,
) -> ConditionCheck:
    """Every problem with a condition, read for a gateway policy or a capture plan entry's match, as
    found: first as a reader parses it, then against the authoring rules, stricter than a host's.

    `ticket_claims_schema` defaults to `TICKET_CLAIMS_SCHEMA`, and only a gateway policy reads it. A
    malformed one, or another `use_case`, raises `ValueError`.
    """
    schema_text = _write_schema(
        TICKET_CLAIMS_SCHEMA if ticket_claims_schema is None else ticket_claims_schema
    )
    return ConditionCheck(
        problems=_run_check(
            condition,
            ConditionProblem,
            lambda text: _native.check_condition(
                text, use_case=use_case, ticket_claims_schema=schema_text
            ),
        )
    )


def _run_check[P: (ConditionProblem, PlanProblem)](
    value: Any, problem: type[P], check: Callable[[str], str]
) -> tuple[P, ...]:
    """`check`'s problems with `value`, written as JSON text, and those of odd input."""
    # JSON can't carry them to Rust, so a stand-in keeps the other checks running.
    non_finite: list[tuple[str | int, ...]] = []
    try:
        text = json.dumps(_review_json(value, non_finite))
    except _TooDeepError:
        return (_build_unreadable("nested too deep", problem),)
    except ValueError as error:
        # Such as an int past Python's digit limit.
        return (_build_unreadable(str(error), problem),)
    problems = [
        problem(**{**found, "location": tuple(found["location"])})
        for found in json.loads(check(text))
    ]
    problems += [_build_unwritable(location, problem) for location in non_finite]
    return tuple(problems)


class _TooDeepError(Exception):
    pass


def _review_json(value: Any, found: list[tuple[str | int, ...]]) -> Any:
    """A copy of plain dicts and lists, with each non-finite float's location in `found`."""
    root = [value]
    stack: list[tuple[Any, Any, tuple[str | int, ...]]] = [(root, 0, ())]
    # Iterative, since depth is one of the things checked; children pushed in reverse, so
    # locations come in document order.
    while stack:
        parent, key, location = stack.pop()
        value = parent[key]
        if len(location) >= _MAX_WALK_DEPTH:
            raise _TooDeepError
        if isinstance(value, float) and not math.isfinite(value):
            found.append(location)
            parent[key] = 0.0
        elif isinstance(value, Mapping):
            copy = {}
            for item_key, item in value.items():
                if not isinstance(item_key, str):
                    raise TypeError(f"keys must be str, not {type(item_key).__name__}")
                copy[item_key] = item
            parent[key] = copy
            stack.extend((copy, k, (*location, k)) for k in reversed(list(copy)))
        elif isinstance(value, list | tuple):
            copy = list(value)
            parent[key] = copy
            stack.extend((copy, i, (*location, i)) for i in reversed(range(len(copy))))
    return root[0]


def _build_unreadable[P: (ConditionProblem, PlanProblem)](reason: str, problem: type[P]) -> P:
    return problem(
        location=(),
        code="unreadable",
        scope="enforcement",
        expected_shape=None,
        message=f"not JSON this reader can hold: {reason}",
    )


def _build_unwritable[P: (ConditionProblem, PlanProblem)](
    location: tuple[str | int, ...], problem: type[P]
) -> P:
    return problem(
        location=location,
        code="unwritable_number",
        scope="authoring",
        expected_shape=None,
        message="infinity or NaN can't be written back as the JSON it came from",
    )


def _write_schema(schema: Mapping[str, Any]) -> str:
    try:
        return json.dumps(schema, default=_read_mapping)
    except (TypeError, ValueError) as error:
        raise ValueError(f"ticket claims schema: {error}") from None


def _read_mapping(value: Any) -> dict[str, Any]:
    if isinstance(value, Mapping):
        return dict(value)
    raise TypeError(f"{type(value).__name__} is not a kind")


def judge_sample(
    bundle: CompiledBundle,
    *,
    endpoint_key: str,
    headers: Sequence[tuple[str, str]] = (),
    claims: Mapping[str, Any] | None = None,
    mode: Literal["observe", "enforce"] | None = None,
    step_limit: int = DEFAULT_STEP_LIMIT,
) -> Judgement | NotJudged | UnreadableSample:
    """Judges a call to `endpoint_key`: a key without its slug, `keyless` or `unrecognised`.

    `claims` is a usable ticket's payload, or `None` for no usable ticket. `mode` defaults to the
    bundle's.
    """
    # Before the claims are read, so a wrong mode raises whatever the claims hold.
    if mode not in (None, "observe", "enforce"):
        raise ValueError(f"mode {mode!r}: not observe or enforce")
    claims_text = None
    if claims is not None:
        if not isinstance(claims, Mapping):
            raise TypeError(f"claims must be a mapping, not {type(claims).__name__}")
        try:
            claims_text = json.dumps(dict(claims), allow_nan=False)
        except ValueError as error:
            return UnreadableSample(problem=f"claims: {error}")
    result = json.loads(
        _native.judge_sample(
            bundle,
            endpoint_key=endpoint_key,
            headers=headers,
            claims=claims_text,
            mode=mode,
            step_limit=step_limit,
        )
    )
    return _read_result(result)


def _read_result(result: dict[str, Any]) -> Judgement | NotJudged | UnreadableSample:
    if result["kind"] == "not_judged":
        return NotJudged(reason=result["reason"])
    if result["kind"] == "unreadable_sample":
        return UnreadableSample(problem=result["problem"])
    chain = result["chain"]
    return Judgement(
        mode=result["mode"],
        fallback_denials=tuple(result["fallback_denials"]),
        chain=None if chain is None else _read_chain(chain),
        trace=tuple(_read_step(step) for step in result["trace"]),
    )


def _read_chain(chain: dict[str, Any]) -> ChainOutcome:
    policy = chain["policy"]
    return ChainOutcome(
        decision=chain["decision"],
        policy=None if policy is None else UUID(policy),
        reason=chain["reason"],
        at=_read_at(chain["at"]),
        stopped=chain["stopped"],
        alerts=tuple(UUID(alert) for alert in chain["alerts"]),
    )


def _read_step(step: dict[str, Any]) -> TraceStep:
    resolved = step["resolved"]
    return TraceStep(
        policy=UUID(step["policy"]),
        resolved=None if resolved is None else ResolvedValue(**resolved),
        verdict=step["verdict"],
        reason=step["reason"],
        at=_read_at(step["at"]),
        stopped=step["stopped"],
    )


def _read_at(at: list[str | int] | None) -> tuple[str | int, ...] | None:
    return None if at is None else tuple(at)


def read_ticket(
    raw_ticket: str | None,
    *,
    now: datetime,
    keys: Mapping[str, bytes],
    issuer: str,
    audience: str,
) -> TicketReading:
    """Classifies an `x-rail` value as the gateway does; one with no `.` reads `bad_signature`.

    `keys` maps each `kid` to its 32-byte Ed25519 public key. `issuer` and `audience` are the
    tenant's, as its bundle names them; an empty one accepts no ticket. It reads one header line; a
    header sent more than once reads `undecodable`, whatever its values.
    """
    if not isinstance(now, datetime):
        raise TypeError(f"now must be a datetime, not {type(now).__name__}")
    if now.utcoffset() is None:
        raise ValueError("now must be timezone-aware")
    if not isinstance(keys, Mapping):
        raise TypeError(f"keys must be a mapping, not {type(keys).__name__}")
    reading = json.loads(
        _native.read_ticket(
            raw_ticket,
            # Exact, where `timestamp()` goes through a float.
            now_epoch_seconds=(now - _EPOCH) // timedelta(seconds=1),
            keys=dict(keys),
            issuer=issuer,
            audience=audience,
        )
    )
    return TicketReading(**reading)
