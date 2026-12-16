# The gateway's shared cases

What the stacks testing a gateway share: the apigee stack, through the Apigee stand-in, and the envoy-gateway stack,
through each Envoy listener; and what their live sessions share. See [the stacks](../README.md).

- `gateway_cases.py`: the cases every host's gateway passes alike, through an MCP URL (a call without a ticket denied, a
  good one forwarded with only the agent's headers, a ticket sent twice, a claimed status, the query kept out of the
  endpoint key, a body that isn't UTF-8), and what the drivers share: the reporting, the stubs' journals, and MCP calls.
  Each driver mounts it beside itself.
- `stubs.yml`: the Rail Center and MCP server stubs, on the mappings below, which both gateway stacks extend.
- `rail-center-mappings/`: the bundle (to the service token only), naming the good ticket's issuer and audience; the
  signing keys, the vectors' key that signs it; and the denials route.
- `upstream-mappings/`: the MCP server.
- `stub.Dockerfile`: either stub with its mappings baked in, for the live harnesses on Cloud Run.
- `live.sh`: what both live harnesses' `session.sh` share: the image builds, the wait for the upstream, the stubs' admin
  check.

## Live sessions

Both live harnesses, [the Apigee one](../apigee/live/README.md) and
[GCP's Application Load Balancer one](../envoy-gateway/live/README.md), run the stack's driver against real GCP: the
host and both stubs on Cloud Run, behind what fronts the host in production, all of it lasting one session,
`session.sh up` to `session.sh down`. A session costs money while it's up, so it's run by hand, never in CI.

**A test harness, not a deployment template.** It takes shortcuts a production setup shouldn't: open stubs, a
self-signed certificate, fake credentials.

**Needs** a GCP project with billing linked, Owner on it (a narrower set of roles is untested), and `gcloud`,
`terraform`, `docker` and `curl`. Terraform enables the APIs a session uses; Cloud Logging's is on in a new project.
Cloud Run runs linux/amd64, so on an arm machine Docker needs amd64 emulation (QEMU, as Docker Desktop has) to build the
images. Apigee's harness also needs its organisation applied once, as [its README](../apigee/live/README.md) says.

- **`up`** builds and pushes the images, applies, then waits until a `GET` through the front gets the upstream stub's
  405 six times in a row, 5 s apart, for up to 10 minutes: that answer means the call got through the host to
  `upstream`. It then checks each stub's `/__admin` answers 401 without the password. If the wait times out, it prints
  the last answer. `up` again on a running session redeploys what changed (each build's digest changes, so the host and
  both stubs), in about 3 minutes.
- **`test`** runs the stack's `driver.py` with `E2E_TARGET=live`, the session's URLs, its certificate and the stubs'
  password, all as `E2E_*` variables; its exit code is the result.
- **`down`** destroys the session's resources; Apigee's organisation, applied once, stays. Billing runs from `up` until
  `down`, so **always end with `down`**.

| Hop                                | Auth                                                                                              |
| ---------------------------------- | ------------------------------------------------------------------------------------------------- |
| agent (the driver) → load balancer | none; HTTPS with a certificate self-signed for its IP (`terraform output -raw lb_cert`)           |
| host → `rail-center`               | `Bearer rc_svc_e2e…`, which picks the stub's bundle; Cloud Run's IAM check off                    |
| front → `upstream`                 | the agent's `Authorization`, forwarded as sent; Cloud Run's IAM check off                         |
| driver → each stub's `/__admin`    | basic auth, user `e2e`, a password made per session (`terraform output -raw stub_admin_password`) |

- **The stubs have Cloud Run's IAM check off, and open ingress:** the credentials they're called with go in
  `Authorization`, where Cloud Run would want an ID token, and the driver reads their journals from outside.
- **The agent's credential is fake** (`Bearer e2e-agent`), so `upstream`'s journal shows whether it arrived unchanged;
  behind Cloud Run's IAM check it couldn't, since Cloud Run strips a checked token's signature.
- **The project's org policies** (`iam.allowedPolicyMemberDomains`, `run.managed.requireInvokerIam`) must allow
  `invoker_iam_disabled`; the services fail to deploy otherwise.
- **The host's probes** call its gRPC health service, on `rail.Ready` until it holds a bundle, then on liveness: Cloud
  Run can't run `rail probe`.
- **The host logs at `debug`:**
  `gcloud run services logs read <prefix>-<service> --region <region> --project <project>`.
- **Exposed during a session:** the front and the stubs, open to anyone. They serve fake bundles and fake MCP answers,
  and no real credential is used. Nothing of the session is left once `down` has run.
- **Both `gcloud` logins must be current:** `gcloud auth login`, for `session.sh`, and
  `gcloud auth application-default login`, for Terraform.
- **The session's state is local:** `terraform.tfstate` and `terraform.tfvars` are what `down` destroys from, so they're
  kept until it has run.
