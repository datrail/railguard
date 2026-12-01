//! The parts of a gRPC host process both binaries share: the command line, the settings every
//! host reads, the listener, the health service, the gateway role, waiting for SIGTERM, draining
//! the server until a deadline, and the probe, a health check on the server's own listener.

mod command;
mod gateway;
mod health;
mod listener;
mod server;

use std::pin::{Pin, pin};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use rail_runtime::{Refused, RoleStop, Settings, Startup, Variables};
use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::sync::oneshot;
use tokio_stream::wrappers::{TcpListenerStream, UnixListenerStream};
use tonic::transport::server::Router;
use tonic_health::pb::health_server::HealthServer;

pub use crate::command::Role;
use crate::command::{Command, parse_command};
pub use crate::gateway::{GatewayConfig, serve_gateway};
use crate::health::probe;
pub use crate::health::{READY, RoleCheck, Statuses, ask_health};
pub use crate::listener::Listener;
use crate::listener::{Bound, bind};
pub use crate::server::{BodyBound, CALLOUT_PORT, Server, read_callout_port, read_server};

// Envoy keeps its connections open, and an ext_proc stream lasts as long as its request.
const SHUTDOWN_DEADLINE: Duration = Duration::from_secs(5);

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

/// How a host serves: the line it logs once listening, and its own services, live while it serves.
#[derive(Clone, Copy)]
pub struct Serving {
    pub line: &'static str,
    pub names: &'static [&'static str],
}

/// Serves `role` on `server`'s listener once `startup` is logged and the listener bound: the role
/// started by `start` on its Rail Center settings, `None` with Rail Center disabled, ready as
/// `read` says, and `add` adding the host's services on it, given the largest message. Serves until SIGTERM or Ctrl-C, then
/// reports NOT_SERVING, drains for at most 5 s and stops the role off the async workers. Exits 0
/// once stopped, 1 if the server failed; on a failure to start, logged, `Err` with the exit code.
pub async fn serve_role<S, T>(
    server: &Server,
    startup: &Startup,
    (role, serving): (Role, Serving),
    rail_center: Option<S>,
    start: impl FnOnce(S) -> Result<(T, RoleStop), String>,
    read: impl Fn(&T) -> (bool, &'static str) + Send + Sync + 'static,
    add: impl FnOnce(Router, Option<T>, usize) -> Router,
) -> Result<ExitCode, ExitCode>
where
    T: Clone + Send + Sync + 'static,
{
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
    let started = rail_center.map(start).transpose().map_err(|error| {
        tracing::error!(error = %error, "can't start fetching from Rail Center");
        ExitCode::FAILURE
    })?;
    let (held, stop) = started.unzip();
    // Liveness never reads the role, so nothing restarts us for it; readiness does.
    let check: RoleCheck = match held.clone() {
        // With Rail Center disabled, a role has nothing to wait for.
        None => Arc::new(|| (true, "disabled")),
        Some(held) => Arc::new(move || read(&held)),
    };
    let statuses = Statuses::start(serving.names, role, check).await;
    tracing::info!(listener = %server.listener, "{}", serving.line);
    let router =
        tonic::transport::Server::builder().add_service(HealthServer::new(statuses.clone()));
    let router = add(router, held, server.max_message_bytes);
    let (draining, drain_started) = oneshot::channel();
    let stopping = async {
        terminated(terminate).await;
        statuses.stop().await;
        let _ = draining.send(());
    };
    // One future whichever the listener, so it's drained and stopped once.
    let served: Pin<Box<dyn Future<Output = Result<(), tonic::transport::Error>>>> = match bound {
        Bound::Unix(listener) => Box::pin(
            router.serve_with_incoming_shutdown(UnixListenerStream::new(listener), stopping),
        ),
        Bound::Tcp(listener) => Box::pin(
            router.serve_with_incoming_shutdown(TcpListenerStream::new(listener), stopping),
        ),
    };
    let served = drain_until_deadline(served, drain_started).await;
    // It may block on a join, so it's kept off the async workers.
    if let Some(stop) = stop {
        let _ = tokio::task::spawn_blocking(|| stop.stop()).await;
    }
    Ok(match served {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(error = %error, "the gRPC server failed");
            ExitCode::FAILURE
        }
    })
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
