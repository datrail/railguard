# The end-to-end stacks

Tests that run each host's real image behind Envoy, or a stand-in for Apigee, with stubbed neighbours, and a driver that
asserts what actually crossed the wire; the result is its exit code. Unit tests show a host does what we meant; these
show Envoy and Apigee take what it answers as we meant, with their configuration as we recommend it. See the
[main README](../README.md) for the system they test.

## What a stack is

A Docker Compose project: one host's image, built from this checkout as it ships; the software it plugs into; WireMock
stubs for Rail Center and for the MCP servers; and a driver, which sends calls through it and reads back from each
stub's request journal what arrived. The stack exits with the driver. WireMock's image is pinned in `stubs.yml`. What
the gateway stacks share, their cases, stubs and live sessions, is in [`gateway/`](gateway/README.md).

| Suite                                                | What it tests                                                                                                                  |
| ---------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------ |
| [`envoy-proxy`](envoy-proxy/README.md)               | rail-envoy's proxy behind Envoy, per ticket state and host, over ext_authz and ext_proc, and their variants                    |
| [`envoy-gateway`](envoy-gateway/README.md)           | rail-envoy's gateway behind Envoy in GCP's Application Load Balancer's place, over each way Envoy calls it                     |
| [`apigee`](apigee/README.md)                         | rail-apigee on its own, then behind a stand-in for Apigee running `apigee/apiproxy`                                            |
| [`apigee/live`](apigee/live/README.md)               | the apigee suite's driver against real Apigee X, with rail-apigee on Cloud Run: paid, by hand, never in CI                     |
| [`envoy-gateway/live`](envoy-gateway/live/README.md) | the envoy-gateway suite's driver through the load balancer, with rail-envoy's gateway on Cloud Run: paid, by hand, never in CI |

## Commands

From the repository root:

```sh
make e2e-<stack>-images  # build the stack's images and pull the others; e2e-<stack> builds them too
make e2e-<stack>         # the stack's suite: envoy-proxy, envoy-gateway or apigee
make e2e-down STACK=<stack>  # remove a stack's containers and volumes; envoy-proxy by default
```

They need Docker with Compose v2. CI runs the envoy-proxy, envoy-gateway and apigee suites on each change, one job per
stack, and prints the stack's logs when one fails.

## What the suites share

- **What arrived, not what was sent:** each driver asserts on the stubs' journals, so a header a host meant to remove,
  but that Envoy or Apigee kept, fails the run.
- **Every image is pinned by digest,** so a run tests what the last one did.
- **The gateway stacks' ticket is signed** with the vectors' key, `vector-key-1`, which their Rail Center stub
  publishes; the proxy never reads its ticket, so its stack's is opaque.
