//! The parts of a gRPC host process both binaries share: the command line, the settings every
//! host reads, the listener, the health service, the gateway role, waiting for SIGTERM, draining
//! the server until a deadline, and the probe, a health check on the server's own listener.

mod command;
mod gateway;
mod health;
mod listener;
mod server;

use std::error::Error;
use std::net::Ipv4Addr;
use std::pin::pin;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use rail_model::sanitize::sanitize;
use rail_runtime::{Refused, RoleStop, Settings, Startup, Variables};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::sync::oneshot;
use tokio_stream::Stream;
use tokio_stream::wrappers::{TcpListenerStream, UnixListenerStream};
use tonic::transport::Endpoint;
use tonic::transport::server::{Connected, Router};
use tonic_health::pb::HealthCheckRequest;
use tonic_health::pb::health_check_response::ServingStatus as WireStatus;
use tonic_health::pb::health_client::HealthClient;
use tonic_health::pb::health_server::HealthServer;

pub use crate::command::Role;
use crate::command::{Command, parse_command};
pub use crate::gateway::{GatewayConfig, serve_gateway};
use crate::health::DISABLED;
pub use crate::health::{READY, Readiness, RoleCheck, Statuses};
pub use crate::listener::Listener;
use crate::listener::{Bound, bind};
pub use crate::server::{
    BodyBound, CALLOUT_PORT, MAX_MESSAGE_MB, Server, read_callout_port, read_server,
};

// Envoy keeps its connections open, and an ext_proc stream lasts as long as its request.
const SHUTDOWN_DEADLINE: Duration = Duration::from_secs(5);

// Longer than any answer from a live server, and within the e2e health check's timeout.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// The binary: serves as the role named, among `roles`, `serve` reading the role's settings and
/// giving its exit code, as `Err` where it stopped short; or with `probe [--ready]`, asks the
/// server on the listener `read_listener` reads.
pub async fn run(
    roles: &[Role],
    read_listener: impl FnOnce(&mut Settings) -> Result<Listener, Refused>,
    serve: impl for<'a> AsyncFnOnce(Role, Settings<'a>) -> Result<ExitCode, ExitCode>,
) -> ExitCode {
    rail_runtime::logging::init();
    let command_line: Vec<String> = std::env::args().collect();
    let command = match parse_command(roles, &command_line) {
        Ok(command) => command,
        Err(usage) => {
            rail_runtime::logging::log_usage(&usage);
            // A usage error shares the exit status of a refused configuration.
            return ExitCode::from(rail_runtime::EXIT_CODE);
        }
    };
    let variables = Variables::from_process();
    let settings = Settings::new(&variables);
    match command {
        Command::Serve(role) => {
            // Before the settings, so a refused configuration names the build.
            rail_runtime::logging::log_build(role.as_str());
            serve(role, settings).await.unwrap_or_else(|code| code)
        }
        // Only the listener: the rest is the server's to judge, and the probe names no role.
        Command::Probe { ready } => {
            let (listener, _) = settings.finish_or_exit("RAIL_", read_listener);
            probe(&listener, ready).await
        }
    }
}

/// How a host serves its role: the role, the line it logs once listening, and its own services,
/// live while it serves.
#[derive(Clone, Copy)]
pub struct Serving {
    pub role: Role,
    pub line: &'static str,
    pub names: &'static [&'static str],
}

/// Serves `serving`'s role on `server`'s listener once `startup` is logged: the role started by
/// `start` on its Rail Center settings, `None` with Rail Center disabled, ready as `read` says,
/// and `add` adding the host's services on it. Serves until SIGTERM or Ctrl-C, then reports
/// NOT_SERVING, drains for at most 5 s and stops the role off the async workers. Exits 0 once
/// stopped, 1 if the server failed; on a failure to start, logged, `Err` with the exit code.
pub async fn serve_role<S, T>(
    server: &Server,
    startup: &Startup,
    serving: Serving,
    rail_center: Option<S>,
    start: impl FnOnce(S) -> Result<(T, RoleStop), String>,
    read: impl Fn(&T) -> (bool, &'static str) + Send + Sync + 'static,
    add: impl FnOnce(Router, Option<T>) -> Router,
) -> Result<ExitCode, ExitCode>
where
    T: Clone + Send + Sync + 'static,
{
    let (terminate, bound) = prepare(server, startup).await?;
    let started = rail_center.map(start).transpose().map_err(|error| {
        tracing::error!(error = %error, "can't start fetching from Rail Center");
        ExitCode::FAILURE
    })?;
    let (held, stop) = started.unzip();
    // Liveness never reads the role, so nothing restarts us for it; readiness does.
    let check: RoleCheck = match held.clone() {
        None => Arc::new(|| DISABLED),
        Some(held) => Arc::new(move || read(&held)),
    };
    let (statuses, readiness) = Statuses::start(serving.names, (serving.role, check)).await;
    tracing::info!(listener = %server.listener, "{}", serving.line);
    let router = tonic::transport::Server::builder().add_service(HealthServer::new(readiness));
    let router = add(router, held);
    Ok(match bound {
        Bound::Unix(listener) => {
            let incoming = UnixListenerStream::new(listener);
            serve_until_stopped(router, incoming, statuses, terminate, stop).await
        }
        Bound::Tcp(listener) => {
            let incoming = TcpListenerStream::new(listener);
            serve_until_stopped(router, incoming, statuses, terminate, stop).await
        }
    })
}

// Sets `server`'s log level, logs `startup`, handles SIGTERM and binds `server`'s listener,
// before anything starts; on a failure, logged, the exit code.
async fn prepare(server: &Server, startup: &Startup) -> Result<(Signal, Bound), ExitCode> {
    rail_runtime::logging::set_level(server.log_level);
    rail_runtime::logging::log_settings(startup);
    // SIGTERM is how a container is stopped; as PID 1 nothing handles it unless we do.
    let terminate = signal(SignalKind::terminate()).map_err(|error| {
        tracing::error!(error = %error, "can't handle SIGTERM");
        ExitCode::FAILURE
    })?;
    let bound = bind(&server.listener).await.map_err(|error| {
        tracing::error!(error = %error, "can't listen");
        // Where it listens is configuration, so it fails as a refused configuration does.
        ExitCode::from(rail_runtime::EXIT_CODE)
    })?;
    Ok((terminate, bound))
}

async fn serve_until_stopped<I, IO, IE>(
    router: Router,
    incoming: I,
    statuses: Statuses,
    terminate: Signal,
    stop: Option<RoleStop>,
) -> ExitCode
where
    I: Stream<Item = Result<IO, IE>>,
    IO: AsyncRead + AsyncWrite + Connected + Unpin + Send + 'static,
    IO::ConnectInfo: Clone + Send + Sync + 'static,
    IE: Into<Box<dyn Error + Send + Sync>>,
{
    let (draining, drain_started) = oneshot::channel();
    let stopping = async {
        terminated(terminate).await;
        statuses.stop().await;
        let _ = draining.send(());
    };
    let server = router.serve_with_incoming_shutdown(incoming, stopping);
    let served = drain_until_deadline(server, drain_started).await;
    // It may block on a join, so it's kept off the async workers.
    if let Some(stop) = stop {
        let _ = tokio::task::spawn_blocking(|| stop.stop()).await;
    }
    match served {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(error = %error, "the gRPC server failed");
            ExitCode::FAILURE
        }
    }
}

// At the deadline the server is dropped; tonic's connection tasks end with the runtime, on exit.
async fn drain_until_deadline(
    server: impl Future<Output = Result<(), tonic::transport::Error>>,
    mut drain_started: oneshot::Receiver<()>,
) -> Result<(), tonic::transport::Error> {
    let mut server = pin!(server);
    let served = tokio::select! {
        served = &mut server => served,
        Ok(()) = &mut drain_started => {
            match tokio::time::timeout(SHUTDOWN_DEADLINE, &mut server).await {
                Ok(served) => served,
                Err(_) => {
                    tracing::warn!(deadline_seconds = SHUTDOWN_DEADLINE.as_secs(), "shut down at the deadline: the connections still open are cut");
                    return Ok(());
                }
            }
        }
    };
    // It ends without an error only once drained, which may be in the poll that starts the drain.
    if served.is_ok() {
        tracing::info!("shut down: every connection drained");
    }
    served
}

async fn terminated(mut terminate: Signal) {
    tokio::select! {
        _ = terminate.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
}

// Asks the server on `listener`, over loopback for a port, for its readiness, or with `ready`
// false, its liveness; prints the answer, and exits 0 only on SERVING.
async fn probe(listener: &Listener, ready: bool) -> ExitCode {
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
            let role = name.as_str().strip_prefix(health::BREAKDOWN_PREFIX)?;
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
