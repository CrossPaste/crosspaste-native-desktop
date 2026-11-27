//! Local-only HTTP server for the `crosspaste` CLI (1:1 port of Kotlin `CliServer.kt`).
//!
//! - On Unix (macOS / Linux): serves `/cli/*` over a Unix domain socket under
//!   `$TMPDIR/crosspaste-<user>/cli.sock` (or `cli-development.sock` in debug builds) with
//!   owner-verified `0700` directory and `0600` socket file permissions.
//! - On Windows: binds a loopback TCP listener (`127.0.0.1:0`) and advertises `tcp://127.0.0.1:<port>`
//!   in `cli-endpoint.json`.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use sha2::{Digest, Sha256};
use tokio::sync::{Mutex as AsyncMutex, oneshot};
use tokio::task::JoinHandle;
use tracing::{info, warn};

use super::api::CLI_API_VERSION;
use super::endpoint::{CliEndpoint, CliEndpointFile};
use super::routing::{CliRouterState, cli_router};

/// macOS limits `sun_path` to 104 bytes; keep headroom (matches Kotlin `MAX_SOCKET_PATH_BYTES`).
pub const MAX_SOCKET_PATH_BYTES: usize = 100;

const STOP_TIMEOUT: Duration = Duration::from_secs(2);

struct RunningCliServer {
    endpoint: CliEndpoint,
    socket_file: Option<PathBuf>,
    shutdown_tx: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

struct LifecycleState {
    stop_requested: bool,
    running: Option<RunningCliServer>,
}

pub struct CliServer {
    state: CliRouterState,
    endpoint_file: CliEndpointFile,
    socket_base_dir: PathBuf,
    lifecycle: AsyncMutex<LifecycleState>,
}

impl CliServer {
    pub fn new(
        state: CliRouterState,
        endpoint_file: CliEndpointFile,
        socket_base_dir: Option<PathBuf>,
    ) -> Self {
        Self {
            state,
            endpoint_file,
            socket_base_dir: socket_base_dir.unwrap_or_else(std::env::temp_dir),
            lifecycle: AsyncMutex::new(LifecycleState {
                stop_requested: false,
                running: None,
            }),
        }
    }

    pub fn endpoint_file(&self) -> &CliEndpointFile {
        &self.endpoint_file
    }

    pub fn set_supports_paste_copy(&self, supported: bool) {
        self.state
            .supports_paste_copy
            .store(supported, Ordering::Release);
    }

    pub async fn start(&self) -> io::Result<CliEndpoint> {
        let mut lifecycle = self.lifecycle.lock().await;
        if lifecycle.stop_requested {
            return Err(io::Error::other("CLI server stop already requested"));
        }
        if let Some(running) = &lifecycle.running {
            return Ok(running.endpoint.clone());
        }

        let running = self.spawn_listener().await?;
        if let Err(err) = self.endpoint_file.write(&running.endpoint) {
            stop_running(running, &self.endpoint_file).await;
            return Err(err);
        }
        let endpoint = running.endpoint.clone();
        info!(socket = %endpoint.socket_path, "CLI server started");
        lifecycle.running = Some(running);
        Ok(endpoint)
    }

    pub async fn stop(&self) {
        let mut lifecycle = self.lifecycle.lock().await;
        lifecycle.stop_requested = true;
        if let Some(running) = lifecycle.running.take() {
            stop_running(running, &self.endpoint_file).await;
            info!("CLI server stopped");
        } else {
            self.endpoint_file.delete();
        }
    }

    #[cfg(unix)]
    async fn spawn_listener(&self) -> io::Result<RunningCliServer> {
        use std::os::unix::fs::PermissionsExt;

        let socket_path =
            resolve_posix_socket_path(&self.socket_base_dir, self.endpoint_file.path())?;
        if socket_path.exists() {
            let _ = std::fs::remove_file(&socket_path);
        }
        let listener = tokio::net::UnixListener::bind(&socket_path)?;
        std::fs::set_permissions(&socket_path, std::fs::Permissions::from_mode(0o600))?;

        let endpoint = CliEndpoint {
            pid: i64::from(std::process::id()),
            socket_path: socket_path.to_string_lossy().into_owned(),
            api_version: CLI_API_VERSION,
            app_instance_id: self.state.app_info.app_instance_id.clone(),
        };

        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
        let router = cli_router(self.state.clone());
        let task = tokio::spawn(async move {
            let server = axum::serve(listener, router).with_graceful_shutdown(async move {
                let _ = shutdown_rx.await;
            });
            if let Err(error) = server.await {
                warn!(%error, "CLI Unix socket server exited with error");
            }
        });

        Ok(RunningCliServer {
            endpoint,
            socket_file: Some(socket_path),
            shutdown_tx,
            task,
        })
    }

    #[cfg(not(unix))]
    async fn spawn_listener(&self) -> io::Result<RunningCliServer> {
        use std::net::{Ipv4Addr, SocketAddr};

        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
        let listener = tokio::net::TcpListener::bind(addr).await?;
        let bound_port = listener.local_addr()?.port();
        let endpoint = CliEndpoint {
            pid: i64::from(std::process::id()),
            socket_path: format!("tcp://127.0.0.1:{bound_port}"),
            api_version: CLI_API_VERSION,
            app_instance_id: self.state.app_info.app_instance_id.clone(),
        };

        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
        let router = cli_router(self.state.clone());
        let task = tokio::spawn(async move {
            let server = axum::serve(listener, router).with_graceful_shutdown(async move {
                let _ = shutdown_rx.await;
            });
            if let Err(error) = server.await {
                warn!(%error, "CLI TCP loopback server exited with error");
            }
        });

        Ok(RunningCliServer {
            endpoint,
            socket_file: None,
            shutdown_tx,
            task,
        })
    }
}

async fn stop_running(running: RunningCliServer, endpoint_file: &CliEndpointFile) {
    endpoint_file.delete();
    let _ = running.shutdown_tx.send(());
    let mut task = running.task;
    if tokio::time::timeout(STOP_TIMEOUT, &mut task).await.is_err() {
        task.abort();
        let _ = task.await;
    }
    if let Some(socket_file) = running.socket_file {
        let _ = std::fs::remove_file(socket_file);
    }
}

#[cfg(unix)]
fn resolve_posix_socket_path(base_dir: &Path, endpoint_file_path: &Path) -> io::Result<PathBuf> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let raw_user = std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .unwrap_or_else(|_| unsafe { libc::geteuid().to_string() });
    let sanitized: String = raw_user
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();

    let socket_dir = base_dir.join(format!("crosspaste-{sanitized}"));
    std::fs::create_dir_all(&socket_dir)?;

    let meta = std::fs::symlink_metadata(&socket_dir)?;
    if !meta.file_type().is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "CLI socket directory {} is not a directory; refusing to start",
                socket_dir.display()
            ),
        ));
    }
    let euid = unsafe { libc::geteuid() };
    if meta.uid() != euid {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "CLI socket directory {} is owned by uid {}, not {}; refusing to start",
                socket_dir.display(),
                meta.uid(),
                euid
            ),
        ));
    }
    std::fs::set_permissions(&socket_dir, std::fs::Permissions::from_mode(0o700))?;

    let endpoint_dir = endpoint_file_path.parent().unwrap_or(endpoint_file_path);
    let is_standard_dev = cfg!(debug_assertions)
        && crate::paths::user_data_dir_override().is_none()
        && endpoint_dir == crate::paths::default_dev_data_dir();
    let is_standard_prod = !cfg!(debug_assertions)
        && crate::paths::user_data_dir_override().is_none()
        && crate::paths::installed_default_user_dir()
            .is_ok_and(|installed| installed == endpoint_dir);

    let socket_name = if is_standard_prod {
        "cli.sock".to_owned()
    } else if is_standard_dev {
        "cli-development.sock".to_owned()
    } else {
        let digest = Sha256::digest(endpoint_file_path.to_string_lossy().as_bytes());
        format!(
            "cli-{:02x}{:02x}{:02x}{:02x}.sock",
            digest[0], digest[1], digest[2], digest[3]
        )
    };
    let socket = socket_dir.join(socket_name);
    if socket.to_string_lossy().len() > MAX_SOCKET_PATH_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "CLI socket path too long for sun_path: {}",
                socket.display()
            ),
        ));
    }
    Ok(socket)
}

/// Helper to create a shared [`CliServer`] handle.
pub fn new_cli_server(
    state: CliRouterState,
    endpoint_file: CliEndpointFile,
    socket_base_dir: Option<PathBuf>,
) -> Arc<CliServer> {
    Arc::new(CliServer::new(state, endpoint_file, socket_base_dir))
}
