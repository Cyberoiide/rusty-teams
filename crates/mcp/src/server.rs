use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::middleware::from_fn_with_state;
use axum::routing::get;
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::auth::{AuthState, MAX_BODY_BYTES, healthz, require_auth, require_host};
use crate::hub::AgentHub;
use crate::source::TeamsSource;
use crate::tools::TeamsTools;

#[derive(Debug, thiserror::Error)]
pub enum ServerError {
    #[error("port {port} is already in use, choose another port in rusty-teams Settings > MCP")]
    PortInUse { port: u16 },
    #[error("cannot start the MCP server on port {port}: {source}")]
    Bind { port: u16, source: std::io::Error },
}

pub struct ServerHandle {
    pub addr: SocketAddr,
    shutdown: CancellationToken,
    task: JoinHandle<()>,
}

impl ServerHandle {
    pub async fn shutdown(self) {
        self.shutdown.cancel();
        let _ = self.task.await;
    }
}

pub struct ServerOptions {
    pub addr: SocketAddr,
    /// Extra `Host` values accepted besides loopback, e.g. a reverse proxy name.
    pub allowed_hosts: Vec<String>,
    /// Merged behind the host check only; these routes do their own authentication.
    /// The paths `/mcp` and `/healthz` are reserved: a route on either panics at start.
    pub routes: Router,
    /// Only the read-only tools: tools/list, calls, instructions and skills leave out every tool
    /// that changes anything. Those tools also refuse on their own, by the policy.
    pub read_only: bool,
}

pub async fn start(
    hub: Arc<AgentHub>,
    source: Arc<dyn TeamsSource>,
    port: u16,
    token: String,
) -> Result<ServerHandle, ServerError> {
    let options = ServerOptions {
        addr: SocketAddr::from(([127, 0, 0, 1], port)),
        allowed_hosts: Vec::new(),
        routes: Router::new(),
        read_only: false,
    };
    start_with(hub, source, options, token).await
}

pub async fn start_with(
    hub: Arc<AgentHub>,
    source: Arc<dyn TeamsSource>,
    options: ServerOptions,
    token: String,
) -> Result<ServerHandle, ServerError> {
    let port = options.addr.port();
    let loopback = options.addr.ip().is_loopback();
    let listener = TcpListener::bind(options.addr)
        .await
        .map_err(|source| match source.kind() {
            std::io::ErrorKind::AddrInUse if loopback => ServerError::PortInUse { port },
            _ => ServerError::Bind { port, source },
        })?;
    let addr = listener
        .local_addr()
        .map_err(|source| ServerError::Bind { port, source })?;
    let auth = AuthState {
        port: addr.port(),
        token,
        extra_hosts: options.allowed_hosts,
        hub: hub.clone(),
    };
    let shutdown = CancellationToken::new();
    let mut config = StreamableHttpServerConfig::default()
        .with_allowed_hosts(auth.allowed_hosts())
        .with_allowed_origins(auth.allowed_origins());
    config.cancellation_token = shutdown.child_token();
    config.max_request_body_bytes = MAX_BODY_BYTES;
    let read_only = options.read_only;
    let service: StreamableHttpService<TeamsTools, LocalSessionManager> =
        StreamableHttpService::new(
            move || Ok(TeamsTools::new(hub.clone(), source.clone(), read_only)),
            Default::default(),
            config,
        );
    let mcp = Router::new()
        .nest_service("/mcp", service)
        .layer(from_fn_with_state(auth.clone(), require_auth));
    let extra = options.routes.layer(from_fn_with_state(auth, require_host));
    let router = mcp.merge(extra).route("/healthz", get(healthz));
    let graceful = shutdown.clone();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, router)
            .with_graceful_shutdown(async move { graceful.cancelled_owned().await })
            .await;
    });
    Ok(ServerHandle {
        addr,
        shutdown,
        task,
    })
}
