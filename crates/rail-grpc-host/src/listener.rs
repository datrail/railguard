//! Where a host listens, and binding it.

use std::fmt;
use std::fs;
use std::net::Ipv4Addr;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::{Path, PathBuf};

use tokio::net::{TcpListener, UnixListener};

/// Where the server listens: the socket Envoy shares, or a port, for a host reaching it over the
/// network.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Listener {
    Unix(PathBuf),
    Tcp(u16),
}

impl fmt::Display for Listener {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unix(socket) => write!(f, "{}", socket.display()),
            Self::Tcp(port) => write!(f, "port {port}"),
        }
    }
}

pub(crate) enum Bound {
    Unix(UnixListener),
    Tcp(TcpListener),
}

// On every interface for a port, as a callout reached over the network; the probe asks loopback.
pub(crate) async fn bind(listener: &Listener) -> Result<Bound, String> {
    match listener {
        Listener::Unix(socket) => bind_socket(socket).map(Bound::Unix),
        Listener::Tcp(port) => TcpListener::bind((Ipv4Addr::UNSPECIFIED, *port))
            .await
            .map(Bound::Tcp)
            .map_err(|error| format!("can't listen on port {port}: {error}")),
    }
}

// A socket left by an earlier run is replaced; anything else at the path is refused.
fn bind_socket(socket: &Path) -> Result<UnixListener, String> {
    match fs::symlink_metadata(socket) {
        Ok(metadata) if metadata.file_type().is_socket() => {
            fs::remove_file(socket).map_err(|error| {
                format!(
                    "can't remove the stale socket {}: {error}",
                    socket.display()
                )
            })?;
        }
        Ok(_) => {
            return Err(format!("{} exists and isn't a socket", socket.display()));
        }
        Err(_) => {}
    }
    let listener = UnixListener::bind(socket)
        .map_err(|error| format!("can't create the socket {}: {error}", socket.display()))?;
    // Envoy runs in this socket's group, as another user.
    fs::set_permissions(socket, fs::Permissions::from_mode(0o660)).map_err(|error| {
        format!(
            "can't make the socket {} group-writable: {error}",
            socket.display()
        )
    })?;
    Ok(listener)
}
