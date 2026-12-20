//! The web GUI: a thin shell over `pidoors_core::engine` served from
//! `127.0.0.1`, or from every interface behind a password with `--lan`
//! (see [`auth`]).
//!
//! - one static page (`assets/`) with the agent list on the left and the
//!   selected agent's chat on the right;
//! - a JSON API for commands (`/api/command` takes a line from the input box);
//! - one server-sent-events stream of [`Push`]es from the engine.

mod auth;
mod export;

use std::{
    net::{Ipv4Addr, SocketAddr},
    path::PathBuf,
    sync::Arc,
};

use axum::{
    Json, Router,
    extract::{Path, State},
    http::HeaderValue,
    response::{
        IntoResponse, Response,
        sse::{Event as SseEvent, KeepAlive, Sse},
    },
    routing::{get, post},
};
use futures_lite::{Stream, StreamExt};
use pidoors_core::{
    AgentEvent,
    engine::{Engine, Push},
};
use serde_json::{Value, json};
use tokio::sync::{broadcast, mpsc};
use tokio_stream::wrappers::BroadcastStream;

pub struct Options {
    pub port: u16,
    pub open: bool,
    /// Listen on every network interface, behind a password, so a phone on
    /// the same network can open the GUI.
    pub lan: bool,
}

struct Shared {
    engine: Arc<tokio::sync::Mutex<Engine>>,
    tx: broadcast::Sender<Push>,
    /// Set with `--lan`: other machines must log in.
    auth: Option<auth::Auth>,
}

struct ApiError(String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            axum::http::StatusCode::BAD_REQUEST,
            Json(json!({ "error": self.0 })),
        )
            .into_response()
    }
}

impl<E: std::fmt::Display> From<E> for ApiError {
    fn from(e: E) -> Self {
        ApiError(e.to_string())
    }
}

type ApiResult = Result<Json<Value>, ApiError>;

/// Serve until the process is stopped.
pub async fn run(cwd: PathBuf, opts: Options) -> anyhow::Result<()> {
    let mut engine = Engine::load(&cwd).await?;
    let rx = engine.reg.events();
    let delegate_rx = engine.reg.delegate_requests();
    let (tx, _) = broadcast::channel::<Push>(4096);
    let auth = if opts.lan {
        Some(auth::Auth::new()?)
    } else {
        None
    };
    let state = Arc::new(Shared {
        engine: Arc::new(tokio::sync::Mutex::new(engine)),
        tx: tx.clone(),
        auth,
    });
    tokio::spawn(event_loop(state.clone(), rx, delegate_rx));

    let host = if opts.lan {
        Ipv4Addr::UNSPECIFIED
    } else {
        Ipv4Addr::LOCALHOST
    };
    let listener = tokio::net::TcpListener::bind(SocketAddr::from((host, opts.port))).await?;
    let url = format!("http://127.0.0.1:{}", opts.port);
    eprintln!("pidoors web GUI at {url}   (Ctrl+C to stop)");
    if let Some(a) = &state.auth {
        let ip =
            auth::lan_ip().map_or("<this computer's address>".to_string(), |ip| ip.to_string());
        eprintln!("on your network: http://{ip}:{}", opts.port);
        eprintln!("password:        {}", a.password());
        eprintln!("The connection is not encrypted: use it only on a network you trust.");
    }
    if opts.open {
        let _ = open::that_detached(&url);
    }
    let app = router(state.clone());
    tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });
    // Exit on Ctrl+C or when `/quit` shut the engine down.
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = shutdown_signal(state.clone()) => {}
    }
    state.engine.lock().await.shutdown().await;
    Ok(())
}

async fn shutdown_signal(st: Arc<Shared>) {
    loop {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        // `/quit` calls `Engine::command` which shuts the registry down; detect it
        // through the socket being gone.
        let closed = { st.engine.lock().await.reg.socket_path().is_none() };
        if closed {
            let _ = st.tx.send(Push::Toast { text: "bye".into() });
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            std::process::exit(0);
        }
    }
}

async fn event_loop(
    st: Arc<Shared>,
    mut rx: broadcast::Receiver<AgentEvent>,
    mut delegate_rx: Option<mpsc::UnboundedReceiver<pidoors_core::delegate_socket::Incoming>>,
) {
    let mut ticker = tokio::time::interval(std::time::Duration::from_secs(1));
    loop {
        tokio::select! {
            _ = ticker.tick() => {
                let mut e = st.engine.lock().await;
                e.tick().await;
                for p in e.drain() {
                    let _ = st.tx.send(p);
                }
            },
            ev = rx.recv() => match ev {
                Ok(ev) => {
                    let mut e = st.engine.lock().await;
                    e.handle_event(ev).await;
                    for p in e.drain() {
                        let _ = st.tx.send(p);
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    let mut e = st.engine.lock().await;
                    e.resync().await;
                    for p in e.drain() {
                        let _ = st.tx.send(p);
                    }
                }
                Err(broadcast::error::RecvError::Closed) => break,
            },
            req = async { match delegate_rx.as_mut() { Some(r) => r.recv().await, None => std::future::pending().await } } => {
                let Some(incoming) = req else { continue };
                let mut e = st.engine.lock().await;
                e.handle_delegate(incoming).await;
                for p in e.drain() {
                    let _ = st.tx.send(p);
                }
            },
        }
    }
}

/// Forward everything the engine produced to the page.
fn forward(st: &Arc<Shared>, e: &mut Engine) {
    for p in e.drain() {
        let _ = st.tx.send(p);
    }
}

// ------------------------------------------------------------------ routing

fn router(state: Arc<Shared>) -> Router {
    Router::new()
        .route(
            "/",
            get(|| async { static_file("index.html", "text/html; charset=utf-8") }),
        )
        .route(
            "/app.js",
            get(|| async { static_file("app.js", "application/javascript") }),
        )
        .route(
            "/app.css",
            get(|| async { static_file("app.css", "text/css") }),
        )
        .route(
            "/logo.svg",
            get(|| async { static_file("logo.svg", "image/svg+xml") }),
        )
        .route(
            "/mark.svg",
            get(|| async { static_file("mark.svg", "image/svg+xml") }),
        )
        .route(
            "/marked.min.js",
            get(|| async { static_file("marked.min.js", "application/javascript") }),
        )
        .route("/api/state", get(api_state))
        .route("/api/transcript/{agent}", get(api_transcript))
        .route("/api/teams", get(api_teams))
        .route("/api/chats", get(api_chats))
        .route("/api/chats/new", post(api_chats_new))
        .route("/api/chats/switch", post(api_chats_switch))
        .route("/api/chats/delete", post(api_chats_delete))
        .route("/api/wizard/start", post(api_wizard_start))
        .route("/api/wizard/confirm", post(api_wizard_confirm))
        .route("/api/wizard/retry", post(api_wizard_retry))
        .route("/api/wizard/cancel", post(api_wizard_cancel))
        .route("/api/wizard/load", post(api_wizard_load))
        .route("/api/avatars/find", post(api_avatars_find))
        .route("/api/avatar/{agent}", get(api_avatar))
        .route("/api/export", post(api_export))
        .route("/api/export/{agent}/{index}", get(api_export_preview))
        .route("/api/command", post(api_command))
        .route("/api/abort/{agent}", post(api_abort))
        .route("/api/select/{agent}", post(api_select))
        .route("/api/events", get(api_events))
        .route("/login", get(auth::login_page).post(auth::login))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            auth::guard,
        ))
        .with_state(state)
}

fn static_file(name: &'static str, ctype: &'static str) -> Response {
    let body = match name {
        "index.html" => include_str!("../assets/index.html"),
        "app.js" => include_str!("../assets/app.js"),
        "app.css" => include_str!("../assets/app.css"),
        "marked.min.js" => include_str!("../assets/marked.min.js"),
        "logo.svg" => include_str!("../assets/logo.svg"),
        "mark.svg" => include_str!("../assets/mark.svg"),
        _ => unreachable!(),
    };
    (
        [(
            axum::http::header::CONTENT_TYPE,
            HeaderValue::from_static(ctype),
        )],
        body,
    )
        .into_response()
}

// ---------------------------------------------------------------------- API

async fn api_state(State(st): State<Arc<Shared>>) -> Json<Value> {
    let e = st.engine.lock().await;
    let team = e.team_card();
    Json(json!({
        "agents": e.rows(),
        "commands": pidoors_core::command::COMMANDS.iter().map(|(c, d)| json!({"command": c, "help": d})).collect::<Vec<_>>(),
        "keys": pidoors_core::command::KEYS,
        "help": pidoors_core::command::help_text(),
        "pi_version": e.pi_version(),
        "max_handoff_depth": pidoors_core::config::MAX_HANDOFF_DEPTH,
        "team": team,
        "chat": e.current_chat(),
        "wizard": e.wizard(),
        "avatars": e.avatars(),
        "photos": e.agents_with_photo(),
    }))
}

async fn api_transcript(State(st): State<Arc<Shared>>, Path(agent): Path<String>) -> ApiResult {
    let mut e = st.engine.lock().await;
    e.ensure_transcript(&agent).await;
    let blocks = e.transcript(&agent);
    forward(&st, &mut e);
    Ok(Json(json!({ "blocks": blocks })))
}

async fn api_teams(State(st): State<Arc<Shared>>) -> ApiResult {
    let cards = st.engine.lock().await.teams()?;
    Ok(Json(json!({ "teams": cards })))
}

async fn api_chats(State(st): State<Arc<Shared>>) -> Json<Value> {
    let e = st.engine.lock().await;
    Json(json!({ "chats": e.chats(), "current": e.current_chat() }))
}

async fn api_chats_new(State(st): State<Arc<Shared>>) -> ApiResult {
    let mut e = st.engine.lock().await;
    let chat = e.new_chat().await;
    forward(&st, &mut e);
    Ok(Json(json!({ "ok": true, "chat": chat })))
}

async fn api_chats_switch(State(st): State<Arc<Shared>>, Json(body): Json<Value>) -> ApiResult {
    let id = body
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let mut e = st.engine.lock().await;
    let chat = match e.switch_chat(&id).await {
        Ok(c) => c,
        Err(err) => {
            forward(&st, &mut e);
            return Err(ApiError(err.to_string()));
        }
    };
    forward(&st, &mut e);
    Ok(Json(json!({ "ok": true, "chat": chat })))
}

async fn api_chats_delete(State(st): State<Arc<Shared>>, Json(body): Json<Value>) -> ApiResult {
    let id = body
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let mut e = st.engine.lock().await;
    let r = e.delete_chat(&id);
    let chats = e.chats();
    forward(&st, &mut e);
    r?;
    Ok(Json(json!({ "ok": true, "chats": chats })))
}

fn body_str(body: &Value, key: &str) -> String {
    body.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string()
}

async fn api_wizard_start(State(st): State<Arc<Shared>>, Json(body): Json<Value>) -> ApiResult {
    let mut e = st.engine.lock().await;
    let r = e
        .wizard_start(&body_str(&body, "name"), &body_str(&body, "hint"))
        .await;
    forward(&st, &mut e);
    r?;
    Ok(Json(json!({ "ok": true })))
}

async fn api_wizard_confirm(State(st): State<Arc<Shared>>) -> ApiResult {
    let mut e = st.engine.lock().await;
    let r = e.wizard_confirm().await;
    forward(&st, &mut e);
    r?;
    Ok(Json(json!({ "ok": true })))
}

async fn api_wizard_retry(State(st): State<Arc<Shared>>, Json(body): Json<Value>) -> ApiResult {
    let mut e = st.engine.lock().await;
    let r = e.wizard_retry(&body_str(&body, "hint")).await;
    forward(&st, &mut e);
    r?;
    Ok(Json(json!({ "ok": true })))
}

async fn api_wizard_cancel(State(st): State<Arc<Shared>>) -> Json<Value> {
    let mut e = st.engine.lock().await;
    e.wizard_cancel().await;
    forward(&st, &mut e);
    Json(json!({ "ok": true }))
}

async fn api_wizard_load(State(st): State<Arc<Shared>>) -> ApiResult {
    let mut e = st.engine.lock().await;
    let r = e.wizard_load().await;
    forward(&st, &mut e);
    match r {
        Ok(msg) => Ok(Json(json!({ "ok": true, "message": msg }))),
        Err(err) => Err(ApiError(err.to_string())),
    }
}

async fn api_avatars_find(State(st): State<Arc<Shared>>, Json(body): Json<Value>) -> ApiResult {
    let team = body.get("team").and_then(Value::as_str).map(String::from);
    let mut e = st.engine.lock().await;
    let r = e.avatars_start(team).await;
    forward(&st, &mut e);
    r?;
    Ok(Json(json!({ "ok": true })))
}

/// The standalone page for the request at block `index` of `agent`'s chat:
/// its title and HTML.
async fn export_page(
    st: &Shared,
    agent: &str,
    index: usize,
    steps: bool,
) -> Result<(String, String), ApiError> {
    let mut e = st.engine.lock().await;
    e.ensure_transcript(agent).await;
    let blocks = e.transcript(agent);
    let team = e.team_title();
    let turn = export::turn(&blocks, index)
        .ok_or_else(|| ApiError("that message is not one of your requests".into()))?;
    let meta = export::Meta {
        agent,
        team: team.as_deref(),
        steps,
    };
    Ok((export::title(turn), export::render(turn, &meta)))
}

#[derive(serde::Deserialize)]
struct ExportQuery {
    #[serde(default)]
    steps: bool,
}

/// Preview of the page that `/api/export` would publish.
async fn api_export_preview(
    State(st): State<Arc<Shared>>,
    Path((agent, index)): Path<(String, usize)>,
    axum::extract::Query(q): axum::extract::Query<ExportQuery>,
) -> Result<axum::response::Html<String>, ApiError> {
    let (_, page) = export_page(&st, &agent, index, q.steps).await?;
    Ok(axum::response::Html(page))
}

/// Publish one request and its answer as a public web page.
async fn api_export(State(st): State<Arc<Shared>>, Json(body): Json<Value>) -> ApiResult {
    let agent = body_str(&body, "agent");
    let index = body
        .get("index")
        .and_then(Value::as_u64)
        .unwrap_or(u64::MAX) as usize;
    let steps = body.get("steps").and_then(Value::as_bool).unwrap_or(false);
    let (title, page) = export_page(&st, &agent, index, steps).await?;
    let url = export::publish(&page, &title, &agent)
        .await
        .map_err(ApiError)?;
    Ok(Json(json!({ "ok": true, "url": url })))
}

/// The stored 128×128 photo for an agent, if any.
async fn api_avatar(State(_st): State<Arc<Shared>>, Path(agent): Path<String>) -> Response {
    match pidoors_core::avatars::load(&agent) {
        Some(png) => (
            [
                (
                    axum::http::header::CONTENT_TYPE,
                    HeaderValue::from_static("image/png"),
                ),
                (
                    axum::http::header::CACHE_CONTROL,
                    HeaderValue::from_static("no-cache"),
                ),
            ],
            png,
        )
            .into_response(),
        None => axum::http::StatusCode::NOT_FOUND.into_response(),
    }
}

/// A line from the input box.
async fn api_command(State(st): State<Arc<Shared>>, Json(body): Json<Value>) -> ApiResult {
    let agent = body
        .get("agent")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let text = body
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let steer = body.get("steer").and_then(Value::as_bool).unwrap_or(false);
    if text.is_empty() {
        return Err(ApiError("empty message".into()));
    }
    let mut e = st.engine.lock().await;
    let message = match e.command(&agent, &text, steer).await {
        Ok(m) => m,
        Err(err) => {
            forward(&st, &mut e);
            return Err(ApiError(err.to_string()));
        }
    };
    forward(&st, &mut e);
    Ok(Json(json!({ "ok": true, "message": message })))
}

async fn api_abort(State(st): State<Arc<Shared>>, Path(agent): Path<String>) -> ApiResult {
    let mut e = st.engine.lock().await;
    let r = e.abort(&agent).await;
    forward(&st, &mut e);
    r?;
    Ok(Json(json!({ "ok": true })))
}

async fn api_select(State(st): State<Arc<Shared>>, Path(agent): Path<String>) -> Json<Value> {
    let mut e = st.engine.lock().await;
    e.select(&agent);
    forward(&st, &mut e);
    Json(json!({ "ok": true }))
}

async fn api_events(State(st): State<Arc<Shared>>) -> Response {
    let rx = st.tx.subscribe();
    let stream = BroadcastStream::new(rx).filter_map(|r| r.ok()).map(|p| {
        let kind = match &p {
            Push::Status { .. } => "status",
            Push::Agent { .. } => "agent",
            Push::Toast { .. } => "toast",
            Push::Reset => "reset",
            Push::Select { .. } => "select",
            Push::Chat { .. } => "chat",
            Push::Wizard { .. } => "wizard",
            Push::Avatars { .. } => "avatars",
        };
        Ok::<_, std::convert::Infallible>(
            SseEvent::default()
                .event(kind)
                .data(serde_json::to_string(&p).unwrap_or_else(|_| "{}".into())),
        )
    });
    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}

fn _assert_stream<S: Stream>(_: &S) {}
