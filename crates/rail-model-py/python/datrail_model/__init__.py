import json
import math
from collections.abc import Mapping, Sequence
from dataclasses import dataclass, field
from datetime import UTC, datetime, timedelta
from typing import Any, Literal, get_args
from uuid import UUID

from datrail_model import _native
from datrail_model._native import DEFAULT_STEP_LIMIT, CompiledBundle

_EPOCH = datetime(1970, 1, 1, tzinfo=UTC)
# Why a condition was refused, each cause its own.
_Refusal = Literal["unknown_op", "invalid", "not_for_use", "budget_exceeded", "past_budget"]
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
# Past it, a time is no u64 of nanoseconds.
_MAX_NANOS = 2**64
# Past what `rail-model` reads (128), and short of `json.dumps`'s recursion limit.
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
    "EntryRefusal",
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


# Rail Center's `_TICKET_SCHEMA`; read at call time, so a library can replace it.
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
    # `ambiguous` and `body_unread` only come from a body, which a sample never has.
    kind: Literal[
        "absent", "string", "number", "bool", "list", "object", "ambiguous", "body_unread"
    ]
    # The value as JSON; `None` for `absent`, `object`, `ambiguous` and `body_unread`.
    value: Any = None


@dataclass(frozen=True)
class TraceStep:
    policy: UUID
    # `None` when no path was resolved: the condition can't be read, or the step budget ran out first.
    resolved: ResolvedValue | None
    # `ambiguous` and `body_unread` as for `ResolvedValue`.
    verdict: Literal["holds", "does_not_hold", "ambiguous", "body_unread", "refused"]
    # Why the condition refused; `None` unless `refused`.
    refusal: _Refusal | None


@dataclass(frozen=True)
class ChainOutcome:
    decision: Literal["allowed", "denied", "refused"]
    # The deciding policy; `None` when allowed.
    policy: UUID | None
    refusal: _Refusal | None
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
    # `enforcement`: every reader refuses it. `authoring`: only the writer, since a reader may be
    # on another version.
    scope: Literal["enforcement", "authoring"]
    # The operand shape the op takes; `None` unless `operand_shape`.
    expected_shape: Literal["number", "list", "scalar", "string"] | None
    message: str


@dataclass(frozen=True)
class ConditionCheck:
    # Empty when every reader reads the condition and Rail Center would publish it.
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
            "sensitive_key",
            "sensitive_field_type",
        ]
    )
    # `enforcement`: the proxy refuses it, the plan or the entry. `authoring`: only Rail Center.
    scope: Literal["enforcement", "authoring"]
    # The operand shape a condition's op takes; `None` unless `operand_shape`.
    expected_shape: Literal["number", "list", "scalar", "string"] | None
    message: str


@dataclass(frozen=True)
class PlanCheckReport:
    # Empty when the proxy applies the plan whole and Rail Center would publish it.
    problems: tuple[PlanProblem, ...]


@dataclass(frozen=True)
class EntryRefusal:
    entry: str
    # Where its first condition the proxy can't evaluate is, from its `match`: `(3,)` for its fourth.
    location: tuple[str | int, ...]
    refusal: _Refusal


@dataclass(frozen=True)
class CompiledPlan:
    # The entries the proxy refuses, in plan order: a call whose walk reaches one is the catch-all's.
    refused: tuple[EntryRefusal, ...]
    # The entries no call can reach: the refused ones, and those a refused one before them hides.
    entries_skipped: int
    _window_seconds: int = field(repr=False, compare=False)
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
    """Whether the proxy would apply a capture plan: its schema version's major, its shape and the
    proxy's ceilings, then its redaction version. Its hash and agent are Rail Center's own."""
    problem = _native.validate_plan(json)
    return PlanCheck(usable=problem is None, problem=problem)


def check_plan(plan: Mapping[str, Any]) -> PlanCheckReport:
    """Every problem with a capture plan, as found: whether the proxy applies it, then entry by entry
    and the catch-all last, each condition as `check_condition` reads it for a plan's match and the
    rules only Rail Center keeps (one endpoint per entry, none pinned twice, a host `eq`, no header
    condition, no path value the redaction rule changes, no context key for a social security or
    card number). Those are found however much of the plan the proxy refuses.

    Odd input is reported as `check_condition` reports it: infinity or NaN as `unwritable_number`
    where it is, the rest still checked; nesting too deep, or a number JSON can't write, as
    `unreadable`.
    """
    non_finite: list[tuple[str | int, ...]] = []
    try:
        text = json.dumps(_review_condition(plan, non_finite))
    except _TooDeepError:
        return PlanCheckReport(problems=(_build_unreadable("nested too deep", PlanProblem),))
    except ValueError as error:
        return PlanCheckReport(problems=(_build_unreadable(str(error), PlanProblem),))
    problems = [
        PlanProblem(**{**problem, "location": tuple(problem["location"])})
        for problem in json.loads(_native.check_plan(text))
    ]
    problems += [_build_unwritable(location, PlanProblem) for location in non_finite]
    return PlanCheckReport(problems=tuple(problems))


def compile_plan(json: str) -> CompiledPlan | UnusablePlan:
    compiled = _native.compile_plan(json)
    if isinstance(compiled, str):
        return UnusablePlan(problem=compiled)
    handle, description = compiled
    return _build_compiled_plan(handle, description)


def _build_compiled_plan(handle: Any, description: str) -> CompiledPlan:
    read = json.loads(description)
    return CompiledPlan(
        refused=tuple(
            EntryRefusal(**{**refused, "location": tuple(refused["location"])})
            for refused in read["refused"]
        ),
        entries_skipped=read["entries_skipped"],
        _window_seconds=read["window_seconds"],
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
    Center reads it from `POST /v1/call-records`.

    The window runs from `start` (where `None`, now, aligned to the plan's `window_seconds` as the
    proxy aligns it) to `end` (where `None`, the next multiple of `window_seconds` since the Unix
    epoch, as the proxy ends a window), and every request is received within it. A body is read past any memory budget and the proxy's cap; one the proxy
    wouldn't have is given as `body_unread`, with the length the call declares as `body_bytes`. What
    a sender fills: `document_id` (the nil UUID where `None`), `generated_at` (the window's end where
    `None`), `windows_dropped`, always 0. A value out of range raises `ValueError`.
    """
    window = plan._window_seconds * 1_000_000_000
    if start is None:
        now = _to_nanos(datetime.now(UTC), "now")
        start_nanos = now - now % window
    else:
        start_nanos = _to_nanos(start, "start")
    end_nanos = (start_nanos // window + 1) * window if end is None else _to_nanos(end, "end")
    if end_nanos <= start_nanos:
        raise ValueError("end must be after start")
    if end_nanos >= _MAX_NANOS:
        raise ValueError("end is past the latest time a window holds")
    if not 0 <= step_limit < _MAX_NANOS:
        raise ValueError(f"step_limit {step_limit}: not from 0 to 2**64 - 1")
    calls = [_build_call(request, start_nanos, end_nanos) for request in requests]
    generated = end_nanos if generated_at is None else _to_nanos(generated_at, "generated_at")
    document = _native.simulate_window(
        plan._handle,
        calls=calls,
        start=start_nanos,
        end=end_nanos,
        step_limit=step_limit,
        document_id=str(document_id or UUID(int=0)),
        generated_at=generated,
    )
    return json.loads(document)


def _build_call(
    request: SampleRequest, start: int, end: int
) -> tuple[bytes, bytes, bytes, bytes | str, int, int]:
    """A request as the native call takes it: its body as bytes, or the name of why it's unread."""
    unread, body_bytes = request.body_unread, request.body_bytes
    if unread is None:
        if body_bytes is not None:
            raise ValueError("body_bytes is given only with body_unread: a body's is its length")
        body: bytes | str = _to_bytes(request.body or b"")
        body_bytes = len(body)
    elif request.body is not None:
        raise ValueError("a request has a body or a body_unread, not both")
    elif unread not in get_args(_BodyUnread):
        raise ValueError(f"body_unread {unread!r}: not a reason a body is unread")
    elif body_bytes is None:
        raise ValueError("body_unread needs body_bytes, the length the call declares")
    elif not 0 <= body_bytes < _MAX_NANOS:
        raise ValueError(f"body_bytes {body_bytes}: not from 0 to 2**64 - 1")
    elif body_bytes == 0 and unread != "not_sent":
        raise ValueError(f"a body of 0 bytes is never {unread}")
    else:
        body = unread
    at = start if request.at is None else _to_nanos(request.at, "at")
    if not start <= at < end:
        raise ValueError("a request's at must be within the window")
    return (
        _to_bytes(request.authority),
        _to_bytes(request.method),
        _to_bytes(request.path),
        body,
        body_bytes,
        at,
    )


def _to_bytes(text: str | bytes) -> bytes:
    return text.encode() if isinstance(text, str) else bytes(text)


def _to_nanos(moment: datetime, name: str) -> int:
    if not isinstance(moment, datetime):
        raise TypeError(f"{name} must be a datetime, not {type(moment).__name__}")
    if moment.utcoffset() is None:
        raise ValueError(f"{name} must be timezone-aware")
    nanos = (moment - _EPOCH) // timedelta(microseconds=1) * 1_000
    if not 0 <= nanos < _MAX_NANOS:
        raise ValueError(f"{name} must be from the Unix epoch to 2554")
    return nanos


def check_condition(
    condition: Any,
    *,
    use_case: Literal["gateway_policy", "capture_plan"] = "gateway_policy",
    ticket_claims_schema: Mapping[str, Any] | None = None,
) -> ConditionCheck:
    """Every problem with a condition, read for a gateway policy or a capture plan entry's match, as
    found: first as a reader parses it, then as Rail Center alone checks it.

    `ticket_claims_schema` defaults to `TICKET_CLAIMS_SCHEMA`, and only a gateway policy reads it. A
    malformed one, or another `use_case`, raises `ValueError`.
    """
    schema_text = _write_schema(
        TICKET_CLAIMS_SCHEMA if ticket_claims_schema is None else ticket_claims_schema
    )
    # JSON can't carry them to Rust, so a stand-in keeps the other checks running.
    non_finite: list[tuple[str | int, ...]] = []
    try:
        text = json.dumps(_review_condition(condition, non_finite))
    except _TooDeepError:
        return ConditionCheck(problems=(_build_unreadable("nested too deep", ConditionProblem),))
    except ValueError as error:
        # Such as an int past Python's digit limit.
        return ConditionCheck(problems=(_build_unreadable(str(error), ConditionProblem),))
    native = _native.check_condition(text, use_case=use_case, ticket_claims_schema=schema_text)
    problems = [
        ConditionProblem(**{**problem, "location": tuple(problem["location"])})
        for problem in json.loads(native)
    ]
    problems += [_build_unwritable(location, ConditionProblem) for location in non_finite]
    return ConditionCheck(problems=tuple(problems))


class _TooDeepError(Exception):
    pass


def _review_condition(condition: Any, found: list[tuple[str | int, ...]]) -> Any:
    """A copy of plain dicts and lists, with each non-finite float's location in `found`."""
    root = [condition]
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
        refusal=chain["refusal"],
        alerts=tuple(UUID(alert) for alert in chain["alerts"]),
    )


def _read_step(step: dict[str, Any]) -> TraceStep:
    resolved = step["resolved"]
    return TraceStep(
        policy=UUID(step["policy"]),
        resolved=None if resolved is None else ResolvedValue(**resolved),
        verdict=step["verdict"],
        refusal=step["refusal"],
    )


def read_ticket(
    raw_ticket: str | None,
    *,
    now: datetime,
    keys: Mapping[str, bytes] | None = None,
    issuer: str | None = None,
    audience: str | None = None,
) -> TicketReading:
    """Classifies an `x-rail` value as the gateway does: a signed ticket if it holds a `.`.

    `keys` maps each `kid` to its 32-byte Ed25519 public key. A repeated header is the caller's
    to read as `undecodable`.
    """
    if not isinstance(now, datetime):
        raise TypeError(f"now must be a datetime, not {type(now).__name__}")
    if now.utcoffset() is None:
        raise ValueError("now must be timezone-aware")
    if keys is not None and not isinstance(keys, Mapping):
        raise TypeError(f"keys must be a mapping, not {type(keys).__name__}")
    reading = json.loads(
        _native.read_ticket(
            raw_ticket,
            # Exact, where `timestamp()` goes through a float.
            now_epoch_seconds=(now - _EPOCH) // timedelta(seconds=1),
            keys=dict(keys or {}),
            issuer=issuer,
            audience=audience,
        )
    )
    return TicketReading(**reading)
