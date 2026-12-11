"""Checks rail-envoy's gateway behind Envoy, through each way Envoy calls it: ext_proc full duplex
(as GCP's Application Load Balancer does), ext_proc buffered and ext_authz with the body; then
what only Envoy shows: the body sent back whole, the cap, a body mode refused, a body held back
past the extension's timeout, and a gateway nothing can reach.
With E2E_TARGET=live (live/session.sh test), through GCP's load balancer, in full duplex only, a
traffic extension chain picked by header; the load balancer fails closed without a gateway, as
Envoy does.

The cases every host passes alike are in gateway_cases.py.
"""

import http.client
import json
import os
import socket
import urllib.parse

from gateway_cases import (
    AGENT,
    CALL,
    CALLOUT_FAILED,
    GOOD_TICKET,
    TOO_LARGE,
    UPLOAD_TIMEOUT_SECONDS,
    check_every_request_matched,
    count_denials,
    count_upstream_requests,
    exit_with_result,
    expect,
    read_last_received_body,
    report_fail,
    report_ok,
    reset_journals,
    run_gateway_cases,
    send_raw_post,
    start_block,
    wait_for,
)

_LIVE = os.environ.get("E2E_TARGET", "local") == "live"
# The streamed and no-gateway cases: a URL, and the headers picking its route.
if _LIVE:
    _MCP = os.environ["E2E_MCP_URL"]
    _JUDGING = {"full duplex": _MCP}
    _STREAMED = (_MCP, [("x-e2e-chain", "streamed")])
    _NO_GATEWAY = (_MCP, [("x-e2e-chain", "no-gateway")])
else:
    _ENVOY = "http://envoy"
    _JUDGING = {
        "full duplex": f"{_ENVOY}:10000/mcp",
        "buffered": f"{_ENVOY}:10001/mcp",
        "ext_authz": f"{_ENVOY}:10002/mcp",
    }
    _STREAMED = (f"{_ENVOY}:10003/mcp", [])
    _NO_GATEWAY = (f"{_ENVOY}:10004/mcp", [])


# Past the extension's 6 s timeout for each message (Envoy's message_timeout, timeout_ms live).
_HELD_BACK_SECONDS = 8


# A `tools/call` padded to about `size` bytes.
def _build_padded_call(size):
    payload = {
        **CALL,
        "params": {"name": "track_package", "arguments": {"pad": "x" * size}},
    }
    return json.dumps(payload).encode()


def _send_trailed(url, body, headers):
    """The status and body of a chunked POST of `body` with `headers`, then a trailer; plain HTTP
    only."""
    parts = urllib.parse.urlsplit(url)
    lines = [f"POST {parts.path} HTTP/1.1", f"Host: {parts.netloc}", "Transfer-Encoding: chunked"]
    lines += ["Content-Type: application/json"]
    lines += [f"{name}: {value}" for name, value in headers]
    chunk = b"%x\r\n%s\r\n" % (len(body), body) if body else b""
    with socket.create_connection((parts.hostname, parts.port), timeout=15) as connection:
        connection.sendall("\r\n".join(lines).encode() + b"\r\n\r\n" + chunk)
        connection.sendall(b"0\r\nx-e2e-trailer: yes\r\n\r\n")
        response = http.client.HTTPResponse(connection)
        response.begin()
        return response.status, response.read().decode(errors="replace")


# ext_proc's two modes, which take the trailers (`request_trailer_mode: SEND`).
_TRAILED = ["full duplex", "buffered"]


def _run_trailed_cases():
    good = [("x-rail", GOOD_TICKET), *AGENT.items()]
    call = json.dumps(CALL).encode()
    for name in _TRAILED:
        mcp = _JUDGING[name]

        start_block(f"{name}: a body followed by trailers is judged whole, and forwarded")
        reset_journals()
        code, answer = _send_trailed(mcp, call, good)
        if code == 200 and '"text":"delivered"' in answer:
            report_ok("the call returns the upstream's answer")
        else:
            report_fail(f"the call returns the upstream's answer: got {code} {answer[:300]}")
        expect("the upstream received the body as sent", True, read_last_received_body() == call)

        # Unjudged, it would be forwarded.
        start_block(f"{name}: trailers and no body, without a ticket, are judged")
        reset_journals()
        code, _ = _send_trailed(mcp, b"", list(AGENT.items()))
        expect("the call is refused 403", 403, code)
        expect("nothing reached the upstream", 0, count_upstream_requests())
        expect("the denial is reported", 1, wait_for(count_denials, 1))


def _run_envoy_cases():
    good = [("x-rail", GOOD_TICKET), *AGENT.items()]

    for name, mcp in _JUDGING.items():
        start_block(f"{name}: a 3 MiB call reaches the upstream byte for byte")
        reset_journals()
        body = _build_padded_call(3 * 1024 * 1024)
        code, answer = send_raw_post(mcp, body, good, UPLOAD_TIMEOUT_SECONDS)
        if code == 200 and '"text":"delivered"' in answer:
            report_ok("the call returns the upstream's answer")
        else:
            report_fail(f"the call returns the upstream's answer: got {code} {answer[:300]}")
        expect(
            "the upstream received the body as sent",
            True,
            read_last_received_body() == body,
        )

        start_block(f"{name}: a 5 MiB call is past RAIL_MAX_BODY_MB")
        reset_journals()
        body = _build_padded_call(5 * 1024 * 1024)
        code, answer = send_raw_post(mcp, body, good, UPLOAD_TIMEOUT_SECONDS)
        expect("the call is answered 413", 413, code)
        expect("with the refusal's body", TOO_LARGE, answer)
        expect("nothing reached the upstream", 0, count_upstream_requests())

    call = json.dumps(CALL).encode()

    start_block("streamed: a body Envoy streams is refused")
    reset_journals()
    url, route = _STREAMED
    code, answer = send_raw_post(url, call, [*good, *route])
    expect("the call is answered 503", 503, code)
    expect("with the refusal's body", CALLOUT_FAILED, answer)
    expect("nothing reached the upstream", 0, count_upstream_requests())

    # An error before the first body chunk, which Google's docs say full duplex fails open on.
    start_block("full duplex: a body held back past the extension's timeout isn't forwarded")
    reset_journals()
    # Judged, it would be refused 403, since it has no ticket.
    code, answer = send_raw_post(
        _JUDGING["full duplex"], call, list(AGENT.items()), pause=_HELD_BACK_SECONDS
    )
    if not _LIVE:
        # Envoy waits for the body in full duplex, so the gateway judges it.
        expect("the call is refused 403", 403, code)
    elif code == 403 or (code is not None and code >= 500):
        report_ok(f"the call is refused ({code})")
    else:
        report_fail(f"the call is refused with a 403 or a 5xx: got {code} {answer[:300]}")
    expect("nothing reached the upstream", 0, count_upstream_requests())

    url, route = _NO_GATEWAY
    # Google's docs say full duplex fails open on errors before the first body chunk; seen failing closed.
    start_block(f"no gateway: {'the load balancer' if _LIVE else 'Envoy'} fails closed")
    reset_journals()
    code, answer = send_raw_post(url, call, [*good, *route])
    if code is not None and code >= 500:
        report_ok(f"the call is refused ({code})")
    else:
        report_fail(f"the call is refused with a 5xx: got {code} {answer[:300]}")
    expect("nothing reached the upstream", 0, count_upstream_requests())


def _main():
    for name, mcp in _JUDGING.items():
        print(f"\n# through {name}")
        run_gateway_cases(mcp)
    _run_envoy_cases()
    # Over HTTP/1 to the load balancer, which may not take trailers.
    if not _LIVE:
        _run_trailed_cases()
    check_every_request_matched()
    exit_with_result()


if __name__ == "__main__":
    _main()
