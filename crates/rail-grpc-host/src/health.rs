//! `grpc.health.v1`: `""`, and each service a host names, is liveness; `rail.Ready` is readiness,
//! SERVING while the role the process runs is ready, read from the role on each check of it, with
//! the role's state in the answer's metadata, `rail-ready-<role>: <state>`. Only a check reads the
//! role, so a watch of `rail.Ready` sees a change once a check has.

use std::sync::Arc;

use tokio::sync::Mutex;
use tonic::metadata::{MetadataKey, MetadataValue};
use tonic_health::ServingStatus;
use tonic_health::pb::health_server::Health;
use tonic_health::pb::{HealthCheckRequest, HealthCheckResponse};
use tonic_health::server::{HealthReporter, HealthService};

use crate::Role;

/// The service a readiness check names, whatever the role.
pub const READY: &str = "rail.Ready";

/// Whether a role is ready, and the state it's in, in the role's own words: what a breakdown per
/// role would report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoleState {
    pub ready: bool,
    /// A metadata value: visible ASCII.
    pub state: &'static str,
}

impl RoleState {
    /// With Rail Center disabled, a role has nothing to wait for.
    pub const DISABLED: Self = Self {
        ready: true,
        state: "disabled",
    };
}

/// How a role tells its state, on each readiness check.
pub type RoleCheck = Arc<dyn Fn() -> RoleState + Send + Sync>;

/// A role's check on what `held` holds, `read` giving whether it's ready and its state; with
/// nothing held, Rail Center is disabled, and the role has nothing to wait for.
pub fn check_held<T: Send + Sync + 'static>(
    held: Option<Arc<T>>,
    read: impl Fn(&T) -> (bool, &'static str) + Send + Sync + 'static,
) -> RoleCheck {
    match held {
        None => Arc::new(|| RoleState::DISABLED),
        Some(held) => Arc::new(move || {
            let (ready, state) = read(&held);
            RoleState { ready, state }
        }),
    }
}

/// Sets what the health service answers; clones share it.
#[derive(Clone)]
pub struct Statuses {
    reporter: HealthReporter,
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
    pub async fn start(
        services: &[&'static str],
        (role, check): (Role, RoleCheck),
    ) -> (Self, Readiness) {
        let reporter = HealthReporter::new();
        let live: Vec<&'static str> = std::iter::once("")
            .chain(services.iter().copied())
            .collect();
        let statuses = Self {
            reporter: reporter.clone(),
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
            .set_readiness(&mut *statuses.state.lock().await, (statuses.check)())
            .await;
        let service = Readiness {
            inner: HealthService::from_health_reporter(reporter),
            statuses: statuses.clone(),
        };
        (statuses, service)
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
    async fn set_readiness(&self, state: &mut State, role: RoleState) {
        let status = if role.ready {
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

pub(crate) const BREAKDOWN_PREFIX: &str = "rail-ready-";

// Once stopping, the role reads so, as the status does.
const STOPPING: &str = "stopping";

/// tonic-health's service, with readiness brought up to date before each check of it, and the
/// role's state in the answer's metadata.
pub struct Readiness {
    inner: HealthService,
    statuses: Statuses,
}

#[tonic::async_trait]
impl Health for Readiness {
    async fn check(
        &self,
        request: tonic::Request<HealthCheckRequest>,
    ) -> Result<tonic::Response<HealthCheckResponse>, tonic::Status> {
        if request.get_ref().service != READY {
            return self.inner.check(request).await;
        }
        // Held until the answer is built, so its status and its breakdown come from one read.
        let mut held = self.statuses.state.lock().await;
        let role = (self.statuses.check)();
        let stopping = held.stopping;
        if !stopping {
            self.statuses.set_readiness(&mut held, role).await;
        }
        let mut response = self.inner.check(request).await?;
        let state = if stopping { STOPPING } else { role.state };
        let name = self.statuses.role;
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
