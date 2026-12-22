mod deliver;
mod sync;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use agent_source::AppSource;
use clap::{Parser, Subcommand};
use mcp::{Access, AgentHub, AgentPolicy, ServerOptions, TeamsSource};
use session::{App, Scope, Session, SessionConfig, jwt_claim_names};
use store::Store;

pub type Engine = teams_core::SyncEngine<graph::Graph>;

const SIGN_IN_POLL: Duration = Duration::from_secs(5);
/// Logged once after sign-in, to learn whether Teams' tab grants mail (names only, never a token).
const PROBED_SCOPES: [&str; 3] = [
    "https://graph.microsoft.com/Mail.Read",
    "https://graph.microsoft.com/Mail.ReadWrite",
    "https://outlook.office.com/Mail.Read",
];

/// Rusty Teams without a window: an MCP server over a headless Chromium signed in to Teams.
#[derive(Debug, Parser)]
#[command(name = "teams-server", version)]
pub struct Arguments {
    /// Address the MCP server listens on.
    #[arg(long, env = "TEAMS_SERVER_LISTEN", default_value = "127.0.0.1:40615")]
    listen: SocketAddr,
    /// Extra Host header value to accept besides loopback, e.g. a reverse proxy name. Repeatable.
    #[arg(
        long = "allowed-host",
        env = "TEAMS_SERVER_ALLOWED_HOSTS",
        value_delimiter = ',',
        value_parser = lowercase
    )]
    allowed_hosts: Vec<String>,
    /// Folder of the cache database and the MCP token.
    #[arg(long, env = "TEAMS_SERVER_DATA")]
    data_dir: Option<PathBuf>,
    /// Read only: the agent cannot write, react or send.
    #[arg(
        long,
        env = "TEAMS_SERVER_READ_ONLY",
        value_parser = clap::builder::BoolishValueParser::new()
    )]
    read_only: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Print the MCP bearer token and exit.
    Token,
}

// Host headers compare case-sensitively in `mcp`, while DNS names are not.
fn lowercase(value: &str) -> Result<String, String> {
    Ok(value.trim().to_ascii_lowercase())
}

/// Fixed in code and never saved: everything readable, writes go out without review.
pub fn server_policy(read_only: bool) -> AgentPolicy {
    AgentPolicy {
        enabled: true,
        chats: Access::All,
        channels: Access::All,
        write: !read_only,
        review: false,
        calendar: true,
        transcripts: true,
        meetings: false,
        ..AgentPolicy::default()
    }
}

pub fn sign_in_message(error: &session::Error) -> String {
    format!("Teams is not signed in ({error}): sign in at /signin")
}

fn needs_sign_in(error: &session::Error) -> bool {
    matches!(
        error,
        session::Error::NoBrowser { .. }
            | session::Error::NoAppTab
            | session::Error::LoginRequired(_)
    ) || error.refresh_refused()
        || error.teams_session_expired()
}

/// Error text fit for a log line. A service answer can quote message content, so of an HTTP
/// error only its status is kept, and chat service texts are dropped.
pub fn loggable(error: &teams_core::Error) -> String {
    match error {
        teams_core::Error::Graph(graph::Error::Session(inner)) => loggable_session(inner),
        teams_core::Error::Folders(_) => "chat service error".to_owned(),
        other => other.to_string(),
    }
}

pub fn loggable_session(error: &session::Error) -> String {
    match error {
        session::Error::Api { status, .. } => format!("HTTP {status}"),
        error if needs_sign_in(error) => sign_in_message(error),
        other => other.to_string(),
    }
}

/// What the sign-in page (step 2) needs.
pub struct Runtime {
    #[allow(dead_code)] // read by the sign-in routes of step 2
    pub browser: browser::Browser,
    #[allow(dead_code)] // read by the sign-in routes of step 2
    pub token: String,
}

/// Routes served beside `/mcp`, behind the host check only. Empty until the sign-in page.
fn routes(_runtime: Arc<Runtime>) -> axum::Router {
    axum::Router::new()
}

fn data_dir(arguments: &Arguments) -> Result<PathBuf, String> {
    match &arguments.data_dir {
        Some(dir) => Ok(dir.clone()),
        None => directories::ProjectDirs::from("", "", "teams-server")
            .map(|dirs| dirs.data_dir().to_path_buf())
            .ok_or_else(|| "no home folder: pass --data-dir".to_owned()),
    }
}

async fn run(arguments: Arguments) -> Result<(), String> {
    let path = data_dir(&arguments)?.join("teams.db");
    let store = Arc::new(
        Store::open(&path).map_err(|error| format!("cannot open {}: {error}", path.display()))?,
    );
    let token = mcp::load_or_create_token(&store)
        .map_err(|error| format!("cannot read the MCP token: {error}"))?;
    if let Some(Command::Token) = arguments.command {
        println!("{token}");
        return Ok(());
    }

    let config =
        browser::Config::detect_with_profile_names("teams-server-chrome", "teams-server-firefox")
            .map_err(|error| format!("no browser: {error}"))?;
    if config.engine == browser::Engine::Firefox {
        return Err(
            "teams-server needs Chrome or Chromium; Firefox is not supported. Install Chromium or google-chrome.".to_owned(),
        );
    }
    let browser = browser::Browser::new(config);
    browser
        .ensure_running()
        .await
        .map_err(|error| format!("cannot start the headless browser: {error}"))?;
    log::info!("headless browser running");
    // Relaunches Chromium when it dies or hangs; sync goes on over the new pipe.
    let mut watchdog =
        browser::Watchdog::spawn(browser.clone(), browser::WatchdogConfig::default());
    tokio::spawn(async move {
        while let Some(event) = watchdog.events.recv().await {
            log::info!("browser: {event:?}");
        }
    });
    let endpoint = format!("http://127.0.0.1:{}", browser.config().port);
    let transport = browser::session_transport(&browser, &endpoint);
    let session = Session::with_transport(transport, SessionConfig::for_app())
        .await
        .map_err(|error| loggable_session(&error))?;

    let source = Arc::new(AppSource::new(store.clone()));
    let (ui_tx, ui_rx) = tokio::sync::mpsc::unbounded_channel();
    let hub = AgentHub::new(store.clone(), server_policy(arguments.read_only), ui_tx);
    let runtime = Arc::new(Runtime {
        browser: browser.clone(),
        token: token.clone(),
    });
    // Up before sign-in, so the sign-in page is reachable; tools answer NotConnected until then.
    let handle = mcp::start_with(
        hub.clone(),
        source.clone() as Arc<dyn TeamsSource>,
        ServerOptions {
            addr: arguments.listen,
            allowed_hosts: arguments.allowed_hosts,
            routes: routes(runtime),
        },
        token,
    )
    .await
    .map_err(|error| format!("cannot start the MCP server: {error}"))?;
    log::info!(
        "MCP server on http://{}/mcp (read only: {})",
        handle.addr,
        arguments.read_only
    );

    let connect = tokio::spawn(connect(browser.clone(), session, store, source, hub, ui_rx));
    shutdown_signal().await;
    log::info!("stopping");
    connect.abort();
    handle.shutdown().await;
    if let Err(error) = browser.stop().await {
        log::warn!("browser did not stop: {error}");
    }
    Ok(())
}

/// Waits for Teams sign-in, then connects the tools and starts sync and delivery.
async fn connect(
    browser: browser::Browser,
    session: Session,
    store: Arc<Store>,
    source: Arc<AppSource>,
    hub: Arc<AgentHub>,
    ui_rx: tokio::sync::mpsc::UnboundedReceiver<mcp::UiEvent>,
) {
    let mut announced = false;
    while !browser.teams_sign_in_ready().await {
        if !announced {
            log::info!("waiting for Teams sign-in: open /signin");
            announced = true;
        }
        tokio::time::sleep(SIGN_IN_POLL).await;
    }
    log::info!("Teams signed in");
    log_granted_scopes(&session).await;
    let engine = Arc::new(Engine::new(
        graph::Graph::new(session.clone()),
        store.clone(),
    ));
    source.set_engine(engine.clone());
    tokio::spawn(sync::run(engine.clone(), session));
    deliver::run(engine, store, hub, ui_rx).await;
}

async fn log_granted_scopes(session: &Session) {
    for scope in PROBED_SCOPES {
        let Some((resource, name)) = scope.rsplit_once('/') else {
            continue;
        };
        let requested = Scope::new(resource.to_owned(), name.to_owned());
        match session.access_token(App::Teams, &requested, false).await {
            Ok(token) => match jwt_claim_names(&token) {
                Ok((aud, scp)) => log::info!("scope {scope}: aud={aud} scp={scp}"),
                Err(error) => log::info!("scope {scope}: refused: unreadable token: {error}"),
            },
            Err(error) => log::info!("scope {scope}: refused: {}", loggable_session(&error)),
        }
    }
}

#[cfg(not(unix))]
async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}

#[cfg(unix)]
async fn shutdown_signal() {
    let mut terminate =
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(signal) => signal,
            Err(error) => {
                log::warn!("no SIGTERM handler: {error}");
                let _ = tokio::signal::ctrl_c().await;
                return;
            }
        };
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = terminate.recv() => {}
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    match run(Arguments::parse()).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            log::error!("{error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use mcp::Access;

    use super::*;

    #[test]
    fn server_policy_has_review_off() {
        let policy = server_policy(false);
        assert!(!policy.review && policy.write && policy.chats == Access::All && !policy.meetings);
        assert!(policy.enabled && policy.channels == Access::All);
        assert!(policy.calendar && policy.transcripts);
    }

    #[test]
    fn read_only_turns_write_off() {
        assert!(!server_policy(true).write);
        assert!(server_policy(false).write);
    }

    #[test]
    fn connection_error_names_sign_in() {
        let error = session::Error::NoBrowser {
            endpoint: "pipe".to_owned(),
            reason: "closed".to_owned(),
        };
        assert!(sign_in_message(&error).contains("sign in at /signin"));
        assert!(loggable_session(&error).contains("sign in at /signin"));
    }

    #[test]
    fn logged_http_errors_keep_only_the_status() {
        let error = teams_core::Error::Graph(graph::Error::Session(session::Error::api(
            400,
            "https://example.test/x",
            serde_json::json!({ "error": { "message": "echoed message text" } }),
        )));
        assert_eq!(loggable(&error), "HTTP 400");
    }

    #[test]
    fn args_read_env() {
        let arguments = Arguments::try_parse_from([
            "teams-server",
            "--allowed-host",
            "A.Test",
            "--allowed-host",
            "b",
        ])
        .unwrap();
        assert_eq!(arguments.allowed_hosts, ["a.test", "b"]);
        assert!(!arguments.read_only);
        let arguments = Arguments::try_parse_from(["teams-server", "--read-only"]).unwrap();
        assert!(arguments.read_only);
    }
}
