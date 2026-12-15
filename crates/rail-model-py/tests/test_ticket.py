import base64
import json
from datetime import UTC, datetime, timedelta, timezone
from pathlib import Path

import pytest

from datrail_model import TicketReading, read_ticket

_VECTORS = Path(__file__).parents[3] / "vectors"
_TICKETS = json.loads((_VECTORS / "policy" / "ticket.json").read_text())
_KEY = base64.urlsafe_b64decode(_TICKETS["public_key"] + "=")


def _get_time(seconds):
    return datetime.fromtimestamp(seconds, UTC)


def _read(raw_ticket, **arguments):
    # The reader by default: the vector key held, for the vector tenant.
    defaults = {
        "keys": {_TICKETS["kid"]: _KEY},
        "issuer": _TICKETS["issuer"],
        "audience": _TICKETS["audience"],
    }
    return read_ticket(raw_ticket, **{**defaults, **arguments})


def _read_case(case, now):
    reader = case.get("reader")
    if reader is None:
        return _read(case["header"], now=now)
    return _read(
        case["header"],
        now=now,
        keys={_TICKETS["kid"]: _KEY} if reader["holds_keys"] else {},
        # The wheel takes a string; an empty one is the reader's "not configured", as `null` is.
        issuer=reader["issuer"] or "",
        audience=reader["audience"] or "",
    )


def _read_vector_ticket(case_id, now):
    (case,) = [case for case in _TICKETS["cases"] if case["id"] == case_id]
    return _read_case(case, now)


def _check_case(case, reading):
    assert reading.state == case["state"]
    # `60` and `60.0` are one value, as rules compare them.
    assert reading.claims == case.get("token")


def test_has_cases():
    assert _TICKETS["cases"]


@pytest.mark.parametrize("case", _TICKETS["cases"], ids=lambda case: case["id"])
def test_ticket_vectors(case):
    reading = _read_case(case, _get_time(case["now_in_seconds"]))

    _check_case(case, reading)


def test_reads_no_header_as_absent():
    assert _read(None, now=_get_time(0)) == TicketReading(state="absent", claims=None)


def test_reads_now_floored_to_whole_seconds():
    # Its `exp` is 1785326400.
    valid = "a-ticket-signed-with-a-key-the-reader-holds-for-its-tenant-is-valid"
    # Its `exp` and `nbf` are 0.
    at_zero = "an-exp-of-zero-is-expired-not-malformed"

    assert _read_vector_ticket(valid, _get_time(1785326399.9)).state == "valid"
    assert _read_vector_ticket(valid, _get_time(1785326400)).state == "expired"
    # Floored, not truncated: -0.5 is -1, before `exp`.
    assert _read_vector_ticket(at_zero, _get_time(-0.5)).state == "valid"
    # The same instant, in another zone.
    east = timezone(timedelta(hours=5))
    assert _read_vector_ticket(valid, _get_time(1785326400).astimezone(east)).state == "expired"


def test_raises_on_a_naive_now():
    with pytest.raises(ValueError, match="timezone-aware"):
        _read(None, now=datetime(2026, 1, 1))


# Little-endian `y = 2`, for which no point is on the curve.
@pytest.mark.parametrize(
    "key", [b"short", bytes(33), b"\x02" + bytes(31)], ids=["short", "long", "off-curve"]
)
def test_raises_on_a_key_that_is_not_ed25519(key):
    with pytest.raises(ValueError, match="not an Ed25519 public key"):
        _read(None, now=_get_time(0), keys={"k": key})


@pytest.mark.parametrize(
    "arguments",
    [
        {"now": 0},
        {"now": _get_time(0), "keys": {"k": "a" * 32}},
        {"now": _get_time(0), "keys": {"k": list(range(32))}},
        {"now": _get_time(0), "keys": {"k": bytearray(32)}},
        {"now": _get_time(0), "keys": [("k", bytes(32))]},
        {"now": _get_time(0), "issuer": None},
        {"now": _get_time(0), "audience": None},
    ],
    ids=[
        "now an int",
        "key a str",
        "key a list",
        "key a bytearray",
        "keys a list",
        "issuer none",
        "audience none",
    ],
)
def test_raises_on_the_wrong_type(arguments):
    with pytest.raises(TypeError):
        _read(None, **arguments)
