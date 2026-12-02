//! `grpc.health.v1`: `""`, and each service a host names, is liveness; `rail.Ready` is readiness,
//! SERVING while the role the process runs is ready, read from the role on each check of it, with
//! the role's state in the answer's metadata, `rail-ready-<role>: <state>`. Only a check reads the
//! role, so a watch of `rail.Ready` sees a change once a check has. And the probe, its client.

use std::error::Error;
use std::net::Ipv4Addr;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use rail_model::sanitize::sanitize;
use tokio::sync::Mutex;
use tonic::metadata::{MetadataKey, MetadataValue};
use tonic::transport::Endpoint;
use tonic_health::ServingStatus;
use tonic_health::pb::health_check_response::ServingStatus as WireStatus;
use tonic_health::pb::health_client::HealthClient;
use tonic_health::pb::health_server::Health;
use tonic_health::pb::{HealthCheckRequest, HealthCheckResponse};
use tonic_health::server::{HealthReporter, HealthService};

use crate::{Listener, Role};

/// The service a readiness check names, whatever the role.
pub const READY: &str = "rail.Ready";

/// How a role tells whether it's ready, and the state it's in, in its own words (a metadata
/// value: visible ASCII), on each readiness check.
pub type RoleCheck = Arc<dyn Fn() -> (bool, &'static str) + Send + Sync>;

/// What the health service answers, and the service itself, readiness brought up to date before
/// each check of it, the role's state in the answer's metadata; clones share it.
#[derive(Clone)]
pub struct Statuses {
    reporter: HealthReporter,
    inner: Arc<HealthService>,
    // `""` and the host's own services, SERVING while it serves.
    live: Arc<[&'static str]>,
    role: Role,
    check: RoleCheck,
    // Held across each change, so none can follow the stop.
    state: Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    stopping: bool,
    // What readiness was last set to, so a watcher hears only a change.
    ready: Option<ServingStatus>,
}

impl Statuses {
    /// Liveness SERVING for `""` and each of `services`, and readiness as `role`'s check says.
    pub async fn start(services: &[&'static str], role: Role, check: RoleCheck) -> Self {
        let reporter = HealthReporter::new();
        let live: Vec<&'static str> = std::iter::once("")
            .chain(services.iter().copied())
            .collect();
        let statuses = Self {
            inner: Arc::new(HealthService::from_health_reporter(reporter.clone())),
            reporter,
            live: live.into(),
            role,
            check,
            state: Arc::default(),
        };
        for &service in statuses.live.iter() {
            statuses
                .reporter
                .set_service_status(service, ServingStatus::Serving)
                .await;
        }
        // Before anything can stop it, and before the first check, for a watch opened first.
        statuses
            .set_readiness(&mut *statuses.state.lock().await, (statuses.check)().0)
            .await;
        statuses
    }

    /// Every service NOT_SERVING, for good.
    pub async fn stop(&self) {
        let mut state = self.state.lock().await;
        state.stopping = true;
        for &service in self.live.iter().chain([&READY]) {
            self.reporter
                .set_service_status(service, ServingStatus::NotServing)
                .await;
        }
    }

    // `set_service_status` also tells anyone watching, so only a change is set.
    async fn set_readiness(&self, state: &mut State, ready: bool) {
        let status = if ready {
            ServingStatus::Serving
        } else {
            ServingStatus::NotServing
        };
        if state.ready != Some(status) {
            state.ready = Some(status);
            self.reporter.set_service_status(READY, status).await;
        }
    }
}

const BREAKDOWN_PREFIX: &str = "rail-ready-";

// Once stopping, the role reads so, as the status does.
const STOPPING: &str = "stopping";

#[tonic::async_trait]
impl Health for Statuses {
    async fn check(
        &self,
        request: tonic::Request<HealthCheckRequest>,
    ) -> Result<tonic::Response<HealthCheckResponse>, tonic::Status> {
        if request.get_ref().service != READY {
            return self.inner.check(request).await;
        }
        // Held until the answer is built, so its status and its breakdown come from one read.
        let mut held = self.state.lock().await;
        let (ready, state) = (self.check)();
        let stopping = held.stopping;
        if !stopping {
            self.set_readiness(&mut held, ready).await;
        }
        let mut response = self.inner.check(request).await?;
        let state = if stopping { STOPPING } else { state };
        let name = self.role.as_str();
        let key = MetadataKey::from_bytes(format!("{BREAKDOWN_PREFIX}{name}").as_bytes())
            .expect("a role's name is a header name");
        response
            .metadata_mut()
            .insert(key, MetadataValue::from_static(state));
        Ok(response)
    }

    type WatchStream = <HealthService as Health>::WatchStream;

    async fn watch(
        &self,
        request: tonic::Request<HealthCheckRequest>,
    ) -> Result<tonic::Response<Self::WatchStream>, tonic::Status> {
        self.inner.watch(request).await
    }
}

// Longer than any answer from a live server, and within the e2e health check's timeout.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

// Asks the server on `listener`, over loopback for a port, for its readiness, or with `ready`
// false, its liveness; prints the answer, and exits 0 only on SERVING.
pub(crate) async fn probe(listener: &Listener, ready: bool) -> ExitCode {
    let answer = ask_health(listener, if ready { READY } else { "" }).await;
    let (Ok(line) | Err(line)) = &answer;
    println!("{line}");
    if answer.is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// The line the probe prints: `Ok` only on SERVING, each role's state after the status when the
/// server gives them, e.g. `not serving: NOT_SERVING (proxy: expired)`.
// A connection alone proves nothing: the kernel completes it from the backlog of a hung process.
pub async fn ask_health(listener: &Listener, service: &str) -> Result<String, String> {
    match tokio::time::timeout(PROBE_TIMEOUT, check_health(listener, service)).await {
        Ok(Ok((WireStatus::Serving, roles))) => Ok(format!("serving{}", format_roles(&roles))),
        Ok(Ok((status, roles))) => Err(format!(
            "not serving: {}{}",
            status.as_str_name(),
            format_roles(&roles)
        )),
        Ok(Err(error)) => Err(format!(
            "can't check health on {}: {}",
            sanitize(&listener.to_string()),
            sanitize(&error)
        )),
        Err(_) => Err(format!(
            "no answer on {} within {}s",
            sanitize(&listener.to_string()),
            PROBE_TIMEOUT.as_secs()
        )),
    }
}

// ` (gateway: held, proxy: valid)`, by role name; nothing for a server that gives none.
fn format_roles(roles: &[(String, String)]) -> String {
    if roles.is_empty() {
        return String::new();
    }
    let roles: Vec<String> = roles
        .iter()
        .map(|(role, state)| format!("{}: {}", sanitize(role), sanitize(state)))
        .collect();
    format!(" ({})", roles.join(", "))
}

async fn check_health(
    listener: &Listener,
    service: &str,
) -> Result<(WireStatus, Vec<(String, String)>), String> {
    let uri = match listener {
        Listener::Unix(socket) => format!("unix:{}", socket.display()),
        Listener::Tcp(port) => format!("http://{}:{port}", Ipv4Addr::LOCALHOST),
    };
    let endpoint = Endpoint::from_shared(uri).map_err(|error| error.to_string())?;
    let channel = endpoint
        .connect()
        .await
        // The innermost cause: over TCP, tonic wraps the IO error twice.
        .map_err(|error| {
            match std::iter::successors(error.source(), |&cause| cause.source()).last() {
                Some(cause) => format!("can't connect: {cause}"),
                None => format!("can't connect: {error}"),
            }
        })?;
    let response = HealthClient::new(channel)
        .check(HealthCheckRequest {
            service: service.to_owned(),
        })
        .await
        .map_err(|status| format!("{:?}: {}", status.code(), status.message()))?;
    let (metadata, message, _) = response.into_parts();
    let mut roles: Vec<(String, String)> = metadata
        .into_headers()
        .iter()
        .filter_map(|(name, value)| {
            let role = name.as_str().strip_prefix(BREAKDOWN_PREFIX)?;
            Some((
                role.to_owned(),
                String::from_utf8_lossy(value.as_bytes()).into_owned(),
            ))
        })
        .collect();
    roles.sort();
    let status = message.status;
    // A value this version doesn't know isn't SERVING.
    Ok((
        WireStatus::try_from(status).unwrap_or(WireStatus::Unknown),
        roles,
    ))
}
