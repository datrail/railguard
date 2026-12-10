# The Apigee live harness

Runs the [apigee stack](../README.md)'s checks against real Apigee, with rail-apigee deployed on Cloud Run. The stack
itself runs on a stand-in written from Apigee's docs and from what these sessions showed; only real Apigee can show the
stand-in is right, and answer what its docs don't say. What every live session shares, its needs, steps, auth and
pitfalls, is in [the gateway's Live sessions](../../gateway/README.md#live-sessions); here the Apigee proxies are open
too. For running rail-apigee, see [its README](../../../crates/rail-apigee/README.md).

Two Terraform roots:

| Root             | Holds                                                                                                                                                                                                                                                                           | Lifetime                                          | Cost                                                                           |
| ---------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------- | ------------------------------------------------------------------------------ |
| `apigee-org`     | the Apigee organisation, its instance, their KMS keys                                                                                                                                                                                                                           | applied once per project, never destroyed         | nothing without an environment, apart from the keys (about $0.06 a month each) |
| `apigee-session` | the environment and its group, the TargetServers, the two Apigee proxies from `../apiproxy/`, GCP's Application Load Balancer in front of Apigee and its VPC, the image registry, the service accounts, and on Cloud Run rail-apigee and the `rail-center` and `upstream` stubs | one session: `session.sh up` to `session.sh down` | a Base environment, about $0.50 an hour, and the load balancer                 |

## Architecture

```mermaid
flowchart LR
  driver[driver.py, on your machine] -->|HTTPS| lb[load balancer]
  lb --> apigee[Apigee X: mcp and no-callout]
  apigee <-->|ExternalCallout, with an ID token| callout[callout: rail-apigee on Cloud Run]
  apigee -->|allowed calls| upstream[upstream stub on Cloud Run]
  callout -->|bundle, keys, denials| center[rail-center stub on Cloud Run]
  driver -.->|journals| upstream
  driver -.->|journals| center
```

## The Apigee proxy

`../apiproxy/` is the Apigee proxy both the stand-in and this harness run: `apigee-session` imports it twice, and the
[stand-in](../apigee_standin.py) reads its policies. `apigee-session/proxy.tf` replaces each `__NAME__` per proxy:

| Placeholder            | File                   | Value                                                                                                                                                                                                    |
| ---------------------- | ---------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `__PROXY_NAME__`       | `rail-mcp.xml`         | the name the Apigee proxy is imported under                                                                                                                                                              |
| `__BASE_PATH__`        | `proxies/default.xml`  | the path agents call, such as `/mcp`; part of every endpoint key the callout judges                                                                                                                      |
| `__TARGET_URL__`       | `targets/default.xml`  | the `upstream` stub's URL                                                                                                                                                                                |
| `__TIMEOUT_MS__`       | `policies/EC-Rail.xml` | how long to wait for the callout, in milliseconds (`timeout_ms`, 6000 by default); past it, `RF-CalloutFailed` answers 503. Past rail-apigee's 5 s deadline, so rail-apigee's own answer is the one sent |
| `__CALLOUT_SERVER__`   | `policies/EC-Rail.xml` | the TargetServer's name                                                                                                                                                                                  |
| `__CALLOUT_AUDIENCE__` | `policies/EC-Rail.xml` | the callout's Cloud Run URL: the audience of the ID token Apigee sends it                                                                                                                                |

## One-time setup: the Apigee organisation

```sh
cd e2e/apigee/live/apigee-org
cp terraform.tfvars.example terraform.tfvars   # your values
gcloud auth application-default login
terraform init
terraform apply
```

The state is local (`terraform.tfstate`, not committed), and applying again with it changes nothing. Without it (lost,
another machine, or an organisation created some other way), adopt what exists instead of creating it:

```sh
cp imports.tf.example imports.tf   # edit the IDs if yours are named differently
terraform apply                    # imports; creates nothing
rm imports.tf
```

**An organisation applied from elsewhere,** such as by another harness in the same project: don't apply it here;
`apigee-session` finds the instance by name, so sessions run without it. Adopted here too, it would be in two states,
whose roots could fight over drift. Give each harness's session its own `prefix`, so their resources can't clash; `down`
fails while any environment exists in the organisation.

**Keep the organisation and instance: deleting them costs days.** Deleting a paid organisation is a soft delete lasting
many days, and no new one can be created in the project until it ends. Creating the instance again then takes about 24
minutes more. Kept, they cost nothing: Apigee bills environments, which `apigee-session` creates and destroys. So the
root never deletes them: `deletion_policy = "ABANDON"` makes `terraform destroy` only drop them from the state, and the
KMS keys they depend on have `prevent_destroy`.

## A session

Needs what [every live session](../../gateway/README.md#live-sessions) does, plus `jq`, and `apigee-org` applied. Owner
on the project covers both roots.

```sh
cd e2e/apigee/live/apigee-session
cp terraform.tfvars.example terraform.tfvars   # your values
cd ..
./session.sh up     # builds and pushes the images, applies, waits for the Apigee proxy
./session.sh test   # runs the driver against the session
./session.sh down   # destroys everything, then checks no environment is left
```

- **Cost:** mostly the Base environment, about $0.50 an hour; the load balancer and three always-on Cloud Run instances
  add a few cents. `down` fails if any environment is left in the organisation.
- **Time:** a first `up` takes roughly 8 to 25 minutes, most of it the environment attaching to the instance, plus
  rail-apigee's release build for linux/amd64 (8 with the build cached). `up` again redeploys the Apigee proxy too, if
  it changed, so a fix can be tried in the same session.
- **`up` waits** through `mcp`; just after its first 405, the load balancer still answers some 502s. If the wait times
  out, an Apigee fault in the last answer names what is wrong.

## What the driver checks

`./session.sh test` runs `../driver.py` in the stand-in's Python image, as
[every live session](../../gateway/README.md#live-sessions) does. It runs the stack's cases through Apigee, not its
cases of rail-apigee on its own (Cloud Run wants an ID token for those):

- the gateway's cases every host passes alike ([`../../gateway/`](../../gateway/README.md)); a body that isn't UTF-8
  never reaches `upstream`, since Apigee replaces its bytes with U+FFFD, so it isn't JSON;
- Apigee's own:
  - a ticket split on a comma is `undecodable`;
  - a claimed status with a comma is dropped;
  - a 3.5 MiB call is forwarded, a 5 MiB one refused by rail-apigee, whose answer Apigee couldn't take, and an 11 MiB
    one answered 413 by Apigee itself (rail-apigee's README,
    ["Caveats"](../../../crates/rail-apigee/README.md#caveats));
- `no-callout` answers 503 with `RF-CalloutFailed`'s body, and nothing reaches `upstream`;
- an operator's policy faulting before `EC-Rail` keeps its own error, on both Apigee proxies. The policy,
  `../RF-E2E-OperatorFault.xml`, is test only: the session adds it in front of `EC-Rail`, on header
  `x-e2e-operator-fault`.

Then it prints, as `seen` lines that pass or fail nothing, what only real Apigee can say. rail-apigee echoes the content
it's sent, so what `upstream` receives is what Apigee sent it. What they showed:

- **content that isn't UTF-8:** Apigee replaces the byte with U+FFFD. A call whose argument holds `ff` reaches
  `upstream` with `ef bf bd` in its place, judged and forwarded as such;
- **a compressed body:** Apigee decompresses it before the callout. A gzipped call naming `forbidden_tool` is denied by
  P2;
- **a call just under rail-apigee's cap:** forwarded, so Apigee takes an answer up to about 4 MiB, as the cap assumes.

**Adding or changing an Apigee case:** run it here first, then on the stand-in. These cases are the stand-in's
specification, so a change to one needs a live run.

## Auth and TLS

The other hops are [every live session's](../../gateway/README.md#live-sessions).

| Hop              | Auth                                                                                                   |
| ---------------- | ------------------------------------------------------------------------------------------------------ |
| Apigee → callout | an ID token from `EC-Rail`, checked by Cloud Run; invokers: the Apigee proxy's service account and you |

- **The callout keeps Cloud Run's IAM check:** Apigee calls it with an ID token of the Apigee proxy's service account,
  as in production. You are an invoker too, to call it by hand.
- **The stubs' credentials stay in `Authorization`:** sending an ID token in `X-Serverless-Authorization` instead would
  take product code for a test; and with `RAIL_AUTH_MODE=none` Cloud Run would still refuse the callout's calls, and the
  stub could no longer pick a bundle by credential.
- **Its logs** are `<prefix>-callout`'s.
- **The load balancer's certificate is self-signed** for its IP: a Google-managed one needs a DNS name.

## What it proves that the stand-in cannot

- **The stand-in is right:** the apigee stack's Apigee cases pass against real Apigee X, so the stand-in's rules hold.
- **What Apigee's docs don't say:** the `seen` lines, such as how Apigee hands the callout content that isn't UTF-8 or
  is compressed.
- **rail-apigee on Cloud Run,** behind Cloud Run's IAM check, called with Apigee's ID token, its readiness read by Cloud
  Run's probes.

## Easy to get wrong

- **The session's state** is in `apigee-session/`.
- **A changed Apigee case runs here first,** then on the stand-in (above).

## Not covered here

- **rail-apigee on its own:** the apigee stack's callout cases aren't run, since Cloud Run wants an ID token for them.
- **A production setup:** see [rail-apigee's README](../../../crates/rail-apigee/README.md).
