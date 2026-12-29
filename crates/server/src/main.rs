// A handler's error is the `Response` it answers with, as axum handlers return it.
#![allow(clippy::result_large_err)]

mod deliver;
mod demo;
mod signin;
mod sync;
mod web;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use agent_source::AppSource;
use clap::{Parser, Subcommand};
use mcp::{Access, AgentHub, AgentPolicy, ServerOptions, TeamsSource};
use session::{Session, SessionConfig};
use store::Store;

pub type Engine = teams_core::SyncEngine<graph::Graph>;

const SIGN_IN_POLL: Duration = Duration::from_secs(5);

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
    /// Folder of the cache database and the two tokens.
    #[arg(long, env = "TEAMS_SERVER_DATA")]
    data_dir: Option<PathBuf>,
    /// Read only: the agent cannot write, react, send, edit or delete messages, or remove reactions.
    #[arg(
        long,
        env = "TEAMS_SERVER_READ_ONLY",
        value_parser = clap::builder::BoolishValueParser::new()
    )]
    read_only: bool,
    /// Serve invented chats and start no browser and no sync, for screenshots and tests. The
    /// MCP token and the web token are both `demo`, so it only listens on a loopback address.
    #[arg(
        long,
        env = "TEAMS_SERVER_DEMO",
        value_parser = clap::builder::BoolishValueParser::new()
    )]
    demo: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Print the MCP bearer token and exit.
    Token {
        /// Print the token of the web app and the sign-in page instead.
        #[arg(long)]
        web: bool,
    },
    /// Copy the emoji pack of teams-lite into the web app, leaving the emoji already there. The
    /// teams-lite file is only read.
    ImportEmoji {
        /// teams-lite's database, e.g. ~/.local/share/teams-lite/teams-lite.sqlite
        file: PathBuf,
    },
    /// Store the notification sounds of a folder in the web app: for each of message, urgent,
    /// mention, reaction, call and alert, the first of `<kind>.mp3`, `.wav`, `.ogg` and `.m4a`
    /// replaces the sound of that kind. Pages that are open get the new sounds after a reload.
    ImportSounds {
        /// The folder of the sound files.
        folder: PathBuf,
    },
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
        mail: true,
        ..AgentPolicy::default()
    }
}

pub fn sign_in_message(error: &session::Error) -> String {
    format!("Teams is not signed in ({error}): sign in at /signin")
}

pub fn needs_sign_in(error: &session::Error) -> bool {
    matches!(
        error,
        session::Error::NoBrowser { .. }
            | session::Error::NoAppTab
            | session::Error::LoginRequired(_)
    ) || error.refresh_refused()
        || error.teams_session_expired()
}

/// True only when Teams cannot have a write: refused with a 4xx, or stopped before the request for
/// lack of a token or a conversation. Anything else, a broken connection or an error after the
/// write included, may have reached Teams.
pub fn never_left(error: &teams_core::Error) -> bool {
    use teams_core::Error;
    match error {
        Error::UnknownConversation(_) | Error::Graph(graph::Error::NotAMember) => true,
        Error::Graph(graph::Error::Session(inner)) => match inner {
            session::Error::Api { status, .. } => (400..500).contains(status) && *status != 408,
            session::Error::Cdp(_) | session::Error::WriteInterrupted(_) => false,
            session::Error::NoBrowser { .. }
            | session::Error::NoAppTab
            | session::Error::LoginRequired(_)
            | session::Error::NoFreshToken { .. } => true,
        },
        _ => false,
    }
}

/// Error text fit for a log line. A service answer, a parser error or a page exception can quote
/// message content, so those become fixed text. An HTTP error keeps only its status and Graph's
/// error code. The matches are exhaustive so a new variant has to be classified here.
pub fn loggable(error: &teams_core::Error) -> String {
    use teams_core::Error;
    match error {
        Error::Graph(inner) => loggable_graph(inner),
        Error::Folders(_) => "chat service error".to_owned(),
        Error::Store(_) => "cache database error".to_owned(),
        Error::Io(_)
        | Error::UnknownConversation(_)
        | Error::GifsDisabled
        | Error::Unsupported(_)
        | Error::BannerImage(_)
        | Error::ChatPicture(_)
        | Error::PostedWithoutBanner
        | Error::StaleOlderLink => error.to_string(),
    }
}

fn loggable_graph(error: &graph::Error) -> String {
    use graph::Error;
    match error {
        Error::Session(inner) => loggable_session(inner),
        Error::Parse(_) => "unexpected Graph answer".to_owned(),
        Error::Decode(_) => "cannot decode a binary answer".to_owned(),
        Error::Upload(_) => "upload failed".to_owned(),
        Error::SharingDenied(_) => "sharing denied".to_owned(),
        Error::Download(_) => "download failed".to_owned(),
        Error::ForeignNextLink | Error::NotAMember | Error::EmptyUpload => error.to_string(),
    }
}

/// Graph's error code, such as `ErrorInvalidRequest`. Never its message: that can name people.
fn error_code(body: &serde_json::Value) -> Option<&str> {
    body.pointer("/error/code")
        .and_then(serde_json::Value::as_str)
        .filter(|code| {
            (1..=64).contains(&code.len())
                && code.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
}

pub fn loggable_session(error: &session::Error) -> String {
    use session::Error;
    match error {
        Error::Api { status, body, .. } => match error_code(body) {
            Some(code) => format!("HTTP {status} {code}"),
            None => format!("HTTP {status}"),
        },
        error if needs_sign_in(error) => sign_in_message(error),
        Error::Cdp(_) => "browser protocol error".to_owned(),
        Error::WriteInterrupted(_) => {
            "tab connection lost during a write; it may have been sent".to_owned()
        }
        Error::NoBrowser { .. }
        | Error::NoAppTab
        | Error::LoginRequired(_)
        | Error::NoFreshToken { .. } => error.to_string(),
    }
}

/// The server shares its host: it may only drive the browser it started, over the pipe. A port
/// (Firefox, or `TEAMS_DEBUG_PORT`) lets any local program drive it, and a relaunch kills
/// whatever listens on that port.
fn require_pipe(config: &browser::Config) -> Result<(), String> {
    if config.engine == browser::Engine::Firefox {
        return Err(
            "teams-server needs Chrome or Chromium; Firefox is not supported. Install Chromium or google-chrome.".to_owned(),
        );
    }
    if !config.uses_pipe() {
        return Err(format!(
            "teams-server talks to Chromium over its debugging pipe only: unset {} and start again",
            browser::DEBUG_PORT_ENV
        ));
    }
    Ok(())
}

/// What the sign-in page needs.
pub struct Runtime {
    pub browser: browser::Browser,
    /// Not the MCP token: the agent has no business on this page.
    pub web_token: String,
    /// For the sign-in inside the web app, which has the session cookie instead of the token.
    #[allow(dead_code)]
    pub web: Arc<web::WebState>,
}

/// Routes served beside `/mcp`, behind the host check only: both pages check the web token
/// themselves.
fn routes(runtime: Arc<Runtime>, web: Arc<web::WebState>) -> axum::Router {
    signin::routes(runtime).merge(web::routes(web))
}

/// Both tokens of `--demo`, which serves fake data on a loopback address only.
const DEMO_TOKEN: &str = "demo";

async fn run_demo(arguments: Arguments) -> Result<(), String> {
    if !arguments.listen.ip().is_loopback() {
        return Err(
            "--demo only listens on a loopback address: pass --listen 127.0.0.1:<port>".to_owned(),
        );
    }
    let dir = tempfile::tempdir().map_err(|error| format!("cannot make a temp folder: {error}"))?;
    let path = dir.path().join("teams.db");
    let store = Arc::new(
        Store::open(&path).map_err(|error| format!("cannot open {}: {error}", path.display()))?,
    );
    demo::fill(&store).map_err(|error| format!("cannot fill the demo data: {error}"))?;
    let source = Arc::new(AppSource::new(store.clone()));
    // Read only: nothing delivers what an agent would write.
    let (ui_tx, _ui_rx) = tokio::sync::mpsc::unbounded_channel();
    let policy = server_policy(true);
    let hub = AgentHub::new(store.clone(), policy.clone(), ui_tx);
    let mut state = web::WebState::new(
        store,
        source.clone(),
        DEMO_TOKEN.to_owned(),
        Arc::new(|| Box::pin(async { false })),
    );
    state.demo = true;
    let state = Arc::new(state);
    web::features::settings_more::set_agent_policy(&state, policy);
    web::features::demo(&state).map_err(|error| format!("cannot fill the demo data: {error}"))?;
    let handle = mcp::start_with(
        hub,
        source as Arc<dyn TeamsSource>,
        ServerOptions {
            addr: arguments.listen,
            allowed_hosts: arguments.allowed_hosts,
            routes: web::routes(state),
            read_only: true,
        },
        DEMO_TOKEN.to_owned(),
    )
    .await
    .map_err(|error| format!("cannot start the server: {error}"))?;
    log::info!("demo mode: fake data");
    log::info!("web app on http://{}/", handle.addr);
    shutdown_signal().await;
    log::info!("stopping");
    handle.shutdown().await;
    Ok(())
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
    if arguments.demo {
        return run_demo(arguments).await;
    }
    let data_dir = data_dir(&arguments)?;
    if let Some(Command::ImportEmoji { file }) = &arguments.command {
        return import_emoji(&data_dir, file);
    }
    if let Some(Command::ImportSounds { folder }) = &arguments.command {
        return import_sounds(&data_dir, folder);
    }
    let path = data_dir.join("teams.db");
    let store = Arc::new(
        Store::open(&path).map_err(|error| format!("cannot open {}: {error}", path.display()))?,
    );
    let token = mcp::load_or_create_token(&store)
        .map_err(|error| format!("cannot read the MCP token: {error}"))?;
    let web_token = web::load_or_create_token(&store)
        .map_err(|error| format!("cannot read the web token: {error}"))?;
    if let Some(Command::Token { web }) = arguments.command {
        println!("{}", if web { web_token } else { token });
        return Ok(());
    }

    let config =
        browser::Config::detect_with_profile_names("teams-server-chrome", "teams-server-firefox")
            .map_err(|error| format!("no browser: {error}"))?;
    require_pipe(&config)?;
    let browser = browser::Browser::new(config);
    browser.set_login_hint({
        let store = store.clone();
        move || web::features::signin_embed::stored_email(&store)
    });
    browser
        .ensure_running()
        .await
        .map_err(|error| format!("cannot start the headless browser: {error}"))?;
    log::info!("headless browser running");
    // The identity broker's PRT cookie is what lets conditional access see a registered device
    // (ADR 0028). The broker is found on DBUS_SESSION_BUS_ADDRESS; renewals name the account
    // only by MSAL's opaque hint, so they need the signed-in user id the sync stored.
    #[cfg(target_os = "linux")]
    tokio::spawn(browser::broker_sso(browser.clone(), {
        let store = store.clone();
        move || {
            store
                .meta("me_user_id")
                .ok()
                .flatten()
                .filter(|id| !id.is_empty())
        }
    }));
    // Relaunches Chromium when it dies or hangs; sync goes on over the new pipe.
    // Every launch here is headless and writes that to the profile's mode file, which is the
    // mode `restart_hung` reads back: a relaunch stays headless.
    let mut watchdog =
        browser::Watchdog::spawn(browser.clone(), browser::WatchdogConfig::default());
    // The handle stays here to be stopped at shutdown; only its events move to the logger.
    let mut events = std::mem::replace(&mut watchdog.events, tokio::sync::mpsc::channel(1).1);
    tokio::spawn(async move {
        while let Some(event) = events.recv().await {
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
    let policy = server_policy(arguments.read_only);
    let hub = AgentHub::new(store.clone(), policy.clone(), ui_tx);
    let web_db = web::open_db(&data_dir).map_err(|error| format!("cannot open web.db: {error}"))?;
    let web = web::WebState::new(store.clone(), source.clone(), web_token.clone(), {
        let browser = browser.clone();
        Arc::new(move || {
            let browser = browser.clone();
            Box::pin(async move { browser.teams_sign_in_ready().await })
        })
    });
    let web = Arc::new(web.with_db(web_db));
    web::features::settings_more::set_agent_policy(&web, policy);
    let runtime = Arc::new(Runtime {
        browser: browser.clone(),
        web_token,
        web: web.clone(),
    });
    web::features::signin_embed::boot(&runtime, session.clone());
    // Up before sign-in, so the sign-in page is reachable. Until then reads answer what the cache
    // has, and what only Teams knows (images, the calendar, transcripts) answers NotConnected.
    // Writes and reactions are taken; those still waiting at sign-in are answered stale, unsent.
    let handle = mcp::start_with(
        hub.clone(),
        source.clone() as Arc<dyn TeamsSource>,
        ServerOptions {
            addr: arguments.listen,
            allowed_hosts: arguments.allowed_hosts,
            routes: routes(runtime, web.clone()),
            read_only: arguments.read_only,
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

    let connect = tokio::spawn(connect(
        browser.clone(),
        session,
        store,
        source,
        hub,
        ui_rx,
        web,
    ));
    shutdown_signal().await;
    log::info!("stopping");
    // A send cut off or still queued here was already answered sent; writes not yet taken stay
    // pending in the store. None is sent on the next start.
    connect.abort();
    handle.shutdown().await;
    // Before the browser stops, or the watchdog would start it again.
    watchdog.stop();
    if let Err(error) = browser.stop().await {
        log::warn!("browser did not stop: {error}");
    }
    Ok(())
}

fn import_emoji(data_dir: &std::path::Path, file: &std::path::Path) -> Result<(), String> {
    let db = web::open_db(data_dir).map_err(|error| format!("cannot open web.db: {error}"))?;
    let done = web::features::custom_emoji::import(&db, file)
        .map_err(|error| format!("cannot import {}: {error}", file.display()))?;
    println!(
        "imported {}, skipped {} (already there), refused {}",
        done.imported,
        done.skipped,
        done.refused.len()
    );
    for (name, reason) in &done.refused {
        println!("  {name:?}: {reason}");
    }
    Ok(())
}

fn import_sounds(data_dir: &std::path::Path, folder: &std::path::Path) -> Result<(), String> {
    if !folder.is_dir() {
        return Err(format!("no folder at {}", folder.display()));
    }
    let db = web::open_db(data_dir).map_err(|error| format!("cannot open web.db: {error}"))?;
    let done = web::features::notify_sounds::import(&db, folder)
        .map_err(|error| format!("cannot import {}: {error}", folder.display()))?;
    println!(
        "imported {} ({}), refused {}",
        done.imported.len(),
        done.imported.join(", "),
        done.refused.len()
    );
    for (file, reason) in &done.refused {
        println!("  {file:?}: {reason}");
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
    web: Arc<web::WebState>,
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
    let engine = Arc::new(
        Engine::new(graph::Graph::new(session.clone()), store.clone())
            .with_folder_source(Arc::new(teams_core::ChatsvcFolderSource::new(&session))),
    );
    // Whole milliseconds, as the hub stamps `created_at`: a write made just after is not stale.
    let ready_at = chrono::DateTime::from_timestamp_millis(chrono::Utc::now().timestamp_millis())
        .unwrap_or_default();
    source.set_engine(engine.clone());
    // From here the web app can write; before, its writes answer 503.
    let _ = web.session.set(session.clone());
    let _ = web.engine.set(engine.clone());
    web::features::start(&web);
    tokio::spawn(sync::run(engine.clone(), session, web, hub.clone()));
    deliver::run(engine, store, hub, ui_rx, ready_at).await;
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
        assert!(policy.mail && server_policy(true).mail);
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
    fn logged_http_errors_name_the_code_and_nothing_else() {
        let logged = |code: &str| {
            loggable_session(&session::Error::api(
                400,
                "https://example.test/x",
                serde_json::json!({ "error": { "code": code, "message": "echoed message text" } }),
            ))
        };
        assert_eq!(
            logged("ErrorInvalidRequest"),
            "HTTP 400 ErrorInvalidRequest"
        );
        assert_eq!(logged("Request_BadRequest"), "HTTP 400 Request_BadRequest");
        // Anything that could be an id, an address or text stays out.
        for code in [
            "AAMk1234==",
            "ada@example.test",
            "two words",
            "",
            &"a".repeat(65),
        ] {
            assert_eq!(logged(code), "HTTP 400", "{code}");
        }
    }

    #[test]
    fn logged_parse_errors_are_fixed_text() {
        let parse = serde_json::from_str::<u32>("\"secret message text\"").unwrap_err();
        let error = teams_core::Error::Graph(graph::Error::Parse(parse));
        assert_eq!(loggable(&error), "unexpected Graph answer");
        let upload = teams_core::Error::Graph(graph::Error::Upload("secret".to_owned()));
        assert_eq!(loggable(&upload), "upload failed");
        let cdp = teams_core::Error::Graph(graph::Error::Session(session::Error::Cdp(
            "secret".to_owned(),
        )));
        assert_eq!(loggable(&cdp), "browser protocol error");
    }

    #[test]
    fn only_a_refusal_counts_as_not_sent() {
        use teams_core::Error;
        let session = |error| Error::Graph(graph::Error::Session(error));
        let api = |status| session(session::Error::api(status, "u", serde_json::Value::Null));
        for status in [400, 401, 403, 404, 413, 429] {
            assert!(never_left(&api(status)), "{status}");
        }
        for status in [0, 408, 500, 502, 503, 504] {
            assert!(!never_left(&api(status)), "{status}");
        }
        assert!(never_left(&session(session::Error::NoAppTab)));
        for uncertain in [
            session(session::Error::WriteInterrupted("closed".to_owned())),
            session(session::Error::Cdp("timed out".to_owned())),
            // The post worked and its answer could not be read.
            Error::Folders("message post has no OriginalArrivalTime".to_owned()),
            Error::Unsupported("a send answer without a creation time"),
        ] {
            assert!(!never_left(&uncertain), "{uncertain}");
        }
    }

    #[test]
    fn only_a_piped_chromium_is_accepted() {
        let to_local = |path: &str| path.to_owned();
        let inputs = browser::ConfigInputs {
            windows_variables: Default::default(),
            linux_data_dir: Some("/data".into()),
            home_dir: Some("/home/test".into()),
            to_local: &to_local,
        };
        let config =
            browser::Config::resolve(browser::Platform::Linux, browser::DEFAULT_PORT, &inputs)
                .unwrap();
        assert_eq!(require_pipe(&config), Ok(()));
        let ported = require_pipe(&config.clone().with_debug_port(9222)).unwrap_err();
        assert!(ported.contains(browser::DEBUG_PORT_ENV));
        let mut firefox = config;
        firefox.engine = browser::Engine::Firefox;
        assert!(require_pipe(&firefox).unwrap_err().contains("Firefox"));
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
        let web = |line: &[&str]| match Arguments::try_parse_from(line).unwrap().command {
            Some(Command::Token { web }) => web,
            _ => panic!("not the token command"),
        };
        assert!(!web(&["teams-server", "token"]));
        assert!(web(&["teams-server", "token", "--web"]));
        let import = Arguments::try_parse_from(["teams-server", "import-emoji", "lite.sqlite"]);
        assert!(matches!(
            import.unwrap().command,
            Some(Command::ImportEmoji { file }) if file == std::path::Path::new("lite.sqlite")
        ));
        let import = Arguments::try_parse_from(["teams-server", "import-sounds", "sounds"]);
        assert!(matches!(
            import.unwrap().command,
            Some(Command::ImportSounds { folder }) if folder == PathBuf::from("sounds")
        ));
    }

    async fn request(addr: SocketAddr, head: &str, body: &str) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let request = format!(
            "{head}\r\nHost: {addr}\r\nConnection: close\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut answer = Vec::new();
        stream.read_to_end(&mut answer).await.unwrap();
        String::from_utf8_lossy(&answer).into_owned()
    }

    /// The agent's token must not send as the user, and a person's token is not the agent's.
    #[tokio::test]
    async fn each_token_opens_only_its_own_door() {
        let store = Arc::new(Store::open_in_memory().unwrap());
        let source = Arc::new(AppSource::new(store.clone()));
        let (ui_tx, _ui_rx) = tokio::sync::mpsc::unbounded_channel();
        let hub = AgentHub::new(store.clone(), server_policy(true), ui_tx);
        let web = Arc::new(web::WebState::new(
            store,
            source.clone(),
            "web".to_owned(),
            Arc::new(|| Box::pin(async { false })),
        ));
        let runtime = Arc::new(Runtime {
            browser: signin::test_browser(),
            web_token: "web".to_owned(),
            web: web.clone(),
        });
        let handle = mcp::start_with(
            hub,
            source as Arc<dyn TeamsSource>,
            ServerOptions {
                addr: "127.0.0.1:0".parse().unwrap(),
                allowed_hosts: Vec::new(),
                routes: routes(runtime, web),
                read_only: true,
            },
            "agent".to_owned(),
        )
        .await
        .unwrap();
        let addr = handle.addr;

        let session = |token: &str| format!(r#"{{"token":"{token}"}}"#);
        let post = "POST /api/session HTTP/1.1";
        let agent = request(addr, post, &session("agent")).await;
        assert!(agent.starts_with("HTTP/1.1 401"), "{agent}");
        let person = request(addr, post, &session("web")).await;
        assert!(person.starts_with("HTTP/1.1 204"), "{person}");

        let hello = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#;
        let mcp = |token: &str| format!("POST /mcp HTTP/1.1\r\nAuthorization: Bearer {token}");
        let person = request(addr, &mcp("web"), hello).await;
        assert!(person.starts_with("HTTP/1.1 401"), "{person}");
        let agent = request(addr, &mcp("agent"), hello).await;
        assert!(agent.starts_with("HTTP/1.1 200"), "{agent}");

        assert_eq!(signin::first_answer(addr, "agent").await, None);
        assert!(signin::first_answer(addr, "web").await.is_some());
    }
}
