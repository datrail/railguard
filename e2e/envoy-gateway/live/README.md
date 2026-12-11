# The load balancer live harness

Runs the [envoy-gateway stack](../README.md)'s checks through GCP's global external Application Load Balancer, which
calls rail-envoy's gateway on Cloud Run through a Service Extension (a traffic extension), in full duplex. The stack
runs a real Envoy in the load balancer's place; only the load balancer can show it calls the gateway the same way, and
answer what its docs don't say. What every live session shares, its needs, steps, auth and pitfalls, is in
[the gateway's Live sessions](../../gateway/README.md#live-sessions). For running the gateway, see
[rail-envoy's README](../../../crates/rail-envoy/README.md#behind-gcps-load-balancer).

One Terraform root, this folder: the load balancer in front of the `upstream` stub, the Service Extension, the image
registry, the service accounts, and on Cloud Run the gateway and the `rail-center` and `upstream` stubs.

## Architecture

```mermaid
flowchart LR
  driver[driver.py, on your machine] -->|HTTPS| lb[load balancer]
  lb <-->|ext_proc, full duplex| gateway[gateway: rail-envoy on Cloud Run]
  lb -->|allowed calls| upstream[upstream stub on Cloud Run]
  gateway -->|bundle, keys, denials| center[rail-center stub on Cloud Run]
  driver -.->|journals| upstream
  driver -.->|journals| center
```

The traffic extension has three chains, tried in order, the first whose condition matches running:

| Chain        | Matches                          | Calls                                               | Body mode                 |
| ------------ | -------------------------------- | --------------------------------------------------- | ------------------------- |
| `streamed`   | header `x-e2e-chain: streamed`   | the gateway                                         | `STREAMED`, GCP's default |
| `no-gateway` | header `x-e2e-chain: no-gateway` | a serverless NEG naming a service that never exists | `FULL_DUPLEX_STREAMED`    |
| `judged`     | any other call to `/mcp`         | the gateway                                         | `FULL_DUPLEX_STREAMED`    |

Each has `REQUEST_HEADERS`, `REQUEST_BODY` and `REQUEST_TRAILERS`, `failOpen: false`, and a timeout of `timeout_ms`
(6000 by default, past the gateway's 5 s deadline). A header picks the chain, not a path, so every call reaches the
upstream's `/mcp` unchanged. Only `/mcp` reaches the gateway and the upstream; any other path is redirected to it.
Scanners find the public IP within minutes, and their calls must show in neither the upstream's journal nor the denials.

**The extension is imported with `gcloud`, not made by the google provider:** the provider can't set
`requestBodySendMode`, lists no `REQUEST_TRAILERS`, and says the timeout is at most 1000 ms, where the API takes 10
to 10000. `extension.tf` builds it from the API's own fields, and a `terraform_data` resource imports it on apply and
deletes it on destroy, so Terraform still orders it after the forwarding rule and the backends, and before them on
destroy.

## A session

Needs what [every live session](../../gateway/README.md#live-sessions) does.

```sh
cd e2e/envoy-gateway/live
cp terraform.tfvars.example terraform.tfvars   # your values
./session.sh up     # builds and pushes the images, applies, waits for the load balancer
./session.sh test   # runs the driver against the session, then prints the gateway's warnings
./session.sh down   # destroys everything, then checks no traffic extension is left
```

- **Cost:** the load balancer's forwarding rule and three always-on Cloud Run instances.
- **`up`'s 405** means the extension called the gateway and the gateway let the call through. `up` again redeploys the
  extension too, if it changed.

## What the driver checks

`./session.sh test` runs `../driver.py` in the stack's Python image, as
[every live session](../../gateway/README.md#live-sessions) does:

- the gateway's cases every host passes alike ([`../../gateway/`](../../gateway/README.md)), through the `judged` chain;
- a 3 MiB call reaches `upstream` byte for byte, sent back by the gateway a chunk at a time;
- a 5 MiB call is refused 413 by the gateway (`RAIL_MAX_BODY_MB=4`), and nothing reaches `upstream`;
- a call through `streamed` is answered 503, and nothing reaches `upstream`;
- a call through `no-gateway` is answered with a 5xx, and nothing reaches `upstream`;
- a call without a ticket whose body comes 8 s after its headers, past `timeout_ms`, is denied (403) or refused (5xx),
  and nothing reaches `upstream`: an error before the first body chunk, which Google's docs say fails open.

After the driver, `session.sh` prints the gateway's lines at WARNING or above from the run: the `streamed` refusal names
the mode the load balancer said it sends, or `unknown` if it sent no `protocol_config`, or a mode this version doesn't
know. It's logged once per 10 minutes, so a run soon after another may wait 2 minutes and find none.

## What it proves that the stack cannot

What the gateway's design left to check on GCP:

- **The load balancer fails closed with a gateway it can't reach:** a call through `no-gateway` is answered 500, and
  nothing reaches `upstream`, in spite of Google's docs on errors before the first body chunk. Only an unreachable
  backend is tried; a gateway failing its stream after accepting it isn't.
- **It waits for a body held back past `timeout_ms`:** sent 8 s after its headers, the call is judged by the gateway,
  403, and nothing reaches `upstream`.
- **It sends `protocol_config`:** the `streamed` refusal's log line names `STREAMED`, and full duplex is read from it,
  so no setting naming the mode is needed.
- **The extension takes a 6 s timeout,** as the API says (10 to 10000 ms), not the provider's docs (1000).
- **Cloud Run serves as an extension's backend:** a serverless NEG behind an `HTTP2` backend service, its ingress
  internal and load balancing.
- **A 3 MiB body in full duplex** reaches `upstream` byte for byte, so the load balancer holds at least that while the
  gateway judges; a larger one needs `RAIL_MAX_BODY_MB` raised in `services.tf`.
- **Cloud Logging takes the gateway's `time` as the entry's timestamp,** and its `severity` as the entry's.

## Auth and TLS

The other hops are [every live session's](../../gateway/README.md#live-sessions).

| Hop                     | Auth                                                                        |
| ----------------------- | --------------------------------------------------------------------------- |
| load balancer → gateway | none: Cloud Run's IAM check is off, its ingress internal and load balancing |

- **The gateway has Cloud Run's IAM check off,** since a Service Extension calls it with no credential. Its ingress is
  internal and load balancing only, so nothing else reaches it, as in production.
- **Its logs** are `<prefix>-gateway`'s.

## Easy to get wrong

- **An extension left behind holds the forwarding rule,** so nothing behind it can be deleted. `down` deletes the
  session's extensions with `gcloud` before `terraform destroy`, since Terraform skips a failed import's destroy step,
  and lists any left after.

## Not covered here

- **Trailers:** untried through the load balancer; the stack covers them.
- **ext_proc buffered and ext_authz:** the load balancer's traffic extension calls in full duplex or streamed only; the
  stack covers the others.
- **A production setup:** see [rail-envoy's README](../../../crates/rail-envoy/README.md#behind-gcps-load-balancer).
