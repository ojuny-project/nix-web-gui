use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{FromRequestParts, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};
use futures::Stream;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{broadcast, Mutex as AsyncMutex};
use tower::ServiceExt;
use tower_http::services::{ServeDir, ServeFile};
use tower_http::trace::TraceLayer;

use nix_web_gui_engine::session::SettingsSession;
use nix_web_gui_engine::theme::{ThemeState, ThemeStore};

use crate::auth;
use crate::auth::session::{Session, SessionStore};
use crate::auth::LoginThrottle;
use crate::config::AppConfig;
use crate::rpc;
use crate::worker_process::Worker;

const COOKIE: &str = "nix_web_gui_session";

#[derive(Clone)]
pub enum EngineMode {
    InProcess(Arc<AsyncMutex<HashMap<String, Option<SettingsSession>>>>),
    Workers(Arc<AsyncMutex<HashMap<String, Arc<AsyncMutex<Worker>>>>>),
}

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<AppConfig>,
    pub sessions: Arc<SessionStore>,
    pub theme: Arc<ThemeStore>,
    pub engine: EngineMode,
    pub throttle: Arc<LoginThrottle>,
    pub progress: broadcast::Sender<Value>,
    pub pids: Arc<std::sync::Mutex<HashMap<String, u32>>>,
}

/// Drop per-session engine state whose browser session has expired.
pub async fn purge_stale_engine(state: &AppState) {
    let live = state.sessions.ids();
    if let Ok(mut pids) = state.pids.lock() {
        pids.retain(|id, _| live.contains(id));
    }
    match &state.engine {
        EngineMode::InProcess(settings) => {
            settings.lock().await.retain(|id, _| live.contains(id));
        }
        EngineMode::Workers(workers) => {
            workers.lock().await.retain(|id, _| live.contains(id));
        }
    }
}

async fn engine_root(state: &AppState, id: &str) -> Option<String> {
    match &state.engine {
        EngineMode::InProcess(settings) => {
            let guard = settings.lock().await;
            guard
                .get(id)
                .and_then(|session| session.as_ref().map(|settings| settings.root.clone()))
        }
        EngineMode::Workers(workers) => {
            let worker = {
                let guard = workers.lock().await;
                guard.get(id).cloned()
            }?;
            let request = json!({
                "jsonrpc": "2.0",
                "id": 0,
                "method": "session.state",
                "params": {},
            });
            let mut worker = worker.lock().await;
            let response = worker.request(&request, |_| {}).await.ok()?;
            response
                .get("result")
                .and_then(|result| result.get("root"))
                .and_then(Value::as_str)
                .map(str::to_string)
        }
    }
}

fn same_root(left: &str, right: &str) -> bool {
    match (std::fs::canonicalize(left), std::fs::canonicalize(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => left == right,
    }
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/health", get(health))
        .route("/api/theme", get(get_theme))
        .route("/api/hostname", get(get_hostname))
        .route("/api/state", get(get_state))
        .route("/api/me", get(me))
        .route("/api/login", post(login))
        .route("/api/logout", post(logout))
        .route("/api/rpc", post(rpc))
        .route("/api/terminal", get(terminal_socket))
        .route("/api/lsp", get(lsp_socket))
        .route("/api/events", get(events))
        .fallback(static_handler)
        .layer(TraceLayer::new_for_http())
        .layer(axum::middleware::from_fn(security_headers))
        .with_state(state)
}

#[derive(Debug)]
struct ApiError(StatusCode, String);

impl ApiError {
    fn bad_request(message: impl Into<String>) -> Self {
        Self(StatusCode::BAD_REQUEST, message.into())
    }

    fn unauthorized(message: impl Into<String>) -> Self {
        Self(StatusCode::UNAUTHORIZED, message.into())
    }

    fn forbidden(message: impl Into<String>) -> Self {
        Self(StatusCode::FORBIDDEN, message.into())
    }

    fn too_many(message: impl Into<String>) -> Self {
        Self(StatusCode::TOO_MANY_REQUESTS, message.into())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

async fn health() -> Json<Value> {
    Json(json!({
        "status": "ok",
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

async fn get_theme(State(state): State<AppState>) -> Json<ThemeState> {
    Json(state.theme.current())
}

async fn get_hostname() -> Json<Value> {
    Json(json!({ "hostname": hostname() }))
}

#[derive(Debug, Deserialize)]
struct LoginRequest {
    username: String,
    password: String,
}

#[derive(Debug, Serialize)]
struct LoginResponse {
    username: String,
    csrf: String,
}

async fn login(
    State(state): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
    Json(body): Json<LoginRequest>,
) -> Result<(CookieJar, Json<LoginResponse>), ApiError> {
    check_origin(&headers)?;
    let username = body.username.trim();
    if username.is_empty() || body.password.is_empty() {
        return Err(ApiError::bad_request("username and password are required"));
    }
    if let Some(wait) = state.throttle.check(username) {
        tracing::warn!(user = %username, "login blocked by rate limit");
        return Err(ApiError::too_many(format!(
            "too many failed attempts; try again in {} seconds",
            wait.as_secs().max(1)
        )));
    }

    if let Err(error) = auth::authenticate(&state.config, username, &body.password) {
        state.throttle.failure(username);
        tracing::warn!(user = %username, error = %error, "login failed");
        return Err(ApiError::unauthorized(error.to_string()));
    }
    state.throttle.success(username);

    state.sessions.purge_expired();
    let (id, csrf) = state.sessions.create(
        username,
        state.config.session_ttl,
        state.config.max_sessions,
    );
    let secure = state.config.secure_cookie || forwarded_https(&headers);
    let cookie = Cookie::build((COOKIE, id))
        .path("/")
        .http_only(true)
        .secure(secure)
        .same_site(SameSite::Strict)
        .build();

    tracing::info!(user = %username, "login succeeded");
    Ok((
        jar.add(cookie),
        Json(LoginResponse {
            username: username.to_string(),
            csrf,
        }),
    ))
}

fn forwarded_https(headers: &HeaderMap) -> bool {
    headers
        .get("x-forwarded-proto")
        .and_then(|value| value.to_str().ok())
        .map(|value| value.split(',').next().unwrap_or("").trim() == "https")
        .unwrap_or(false)
}

/// Reject a mutating request whose Origin does not match the Host it was sent
/// to. Requests without an Origin header (CLI clients) are allowed because the
/// CSRF token still gates them.
fn check_origin(headers: &HeaderMap) -> Result<(), ApiError> {
    let Some(origin) = headers.get("origin").and_then(|value| value.to_str().ok()) else {
        return Ok(());
    };
    if origin == "null" {
        return Err(ApiError::forbidden("cross-origin request rejected"));
    }
    let origin_authority = origin
        .parse::<axum::http::Uri>()
        .ok()
        .and_then(|uri| uri.authority().map(|authority| authority.to_string()));
    let host = headers
        .get("host")
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    match (origin_authority, host) {
        (Some(origin), Some(host)) if origin.eq_ignore_ascii_case(&host) => Ok(()),
        _ => Err(ApiError::forbidden("cross-origin request rejected")),
    }
}

async fn security_headers(request: Request, next: axum::middleware::Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(
        "content-security-policy",
        HeaderValue::from_static(
            "default-src 'self'; img-src 'self' data: blob:; style-src 'self' 'unsafe-inline'; script-src 'self'; connect-src 'self'; font-src 'self'; object-src 'none'; base-uri 'self'; frame-ancestors 'none'; form-action 'self'",
        ),
    );
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    headers.insert("x-frame-options", HeaderValue::from_static("DENY"));
    headers.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    headers.insert(
        "permissions-policy",
        HeaderValue::from_static("geolocation=(), microphone=(), camera=()"),
    );
    headers.insert(
        "cross-origin-opener-policy",
        HeaderValue::from_static("same-origin"),
    );
    response
}

async fn logout(
    State(state): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
) -> Result<(CookieJar, Json<Value>), ApiError> {
    check_origin(&headers)?;
    if let Some(cookie) = jar.get(COOKIE) {
        let id = cookie.value().to_string();
        if let Some(session) = state.sessions.get(&id) {
            tracing::info!(user = %session.username, "logout");
        }
        state.sessions.remove(&id);
        match &state.engine {
            EngineMode::InProcess(settings) => {
                settings.lock().await.remove(&id);
            }
            EngineMode::Workers(workers) => {
                workers.lock().await.remove(&id);
                if let Ok(mut pids) = state.pids.lock() {
                    pids.remove(&id);
                }
            }
        }
    }
    let jar = jar.remove(Cookie::from(COOKIE));
    Ok((jar, Json(json!({ "ok": true }))))
}

async fn me(State(state): State<AppState>, jar: CookieJar) -> Result<Json<Value>, ApiError> {
    let session = require_session(&state, &jar)?;
    Ok(Json(json!({
        "username": session.username,
        "csrf": session.csrf,
    })))
}

async fn get_state(State(state): State<AppState>, jar: CookieJar) -> Result<Json<Value>, ApiError> {
    require_session(&state, &jar)?;
    let config = nix_web_gui_engine::config::WebConfig::load();
    Ok(Json(json!({
        "flake": state.config.flake.clone().or(config.flake_path.clone()),
        "configFlake": config.flake_path,
        "recentFlakes": config.recent_flake_paths,
        "hostname": hostname(),
        "page": state.config.startup_page,
        "auth": if state.config.dev_auth { "dev" } else { "pam" },
        "theme": state.theme.current(),
    })))
}

fn hostname() -> Option<String> {
    std::fs::read_to_string("/etc/hostname")
        .ok()
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

fn session_id(jar: &CookieJar) -> Option<String> {
    jar.get(COOKIE).map(|cookie| cookie.value().to_string())
}

fn require_session(state: &AppState, jar: &CookieJar) -> Result<Session, ApiError> {
    let id = session_id(jar).ok_or_else(|| ApiError::unauthorized("not signed in"))?;
    state
        .sessions
        .get(&id)
        .ok_or_else(|| ApiError::unauthorized("session expired"))
}

#[derive(Debug, Deserialize)]
struct RpcRequest {
    #[serde(default)]
    id: Value,
    method: String,
    #[serde(default)]
    params: Value,
}

async fn rpc(
    State(state): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
    Json(request): Json<RpcRequest>,
) -> Result<Json<Value>, ApiError> {
    check_origin(&headers)?;
    let id = session_id(&jar).ok_or_else(|| ApiError::unauthorized("not signed in"))?;
    let session = state
        .sessions
        .get(&id)
        .ok_or_else(|| ApiError::unauthorized("session expired"))?;

    let csrf = headers
        .get("x-csrf-token")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if !state.sessions.validate_csrf(&id, csrf) {
        return Err(ApiError::forbidden("missing or invalid CSRF token"));
    }

    let method = request.method;
    let request_id = request.id;
    let request_value = json!({
        "jsonrpc": "2.0",
        "id": request_id.clone(),
        "method": method.clone(),
        "params": request.params.clone(),
    });

    let response = if method == "system.ping" {
        json!({
            "jsonrpc": "2.0",
            "id": request_id,
            "result": { "pong": true, "user": session.username },
        })
    } else if method == "system.capabilities" {
        json!({
            "jsonrpc": "2.0",
            "id": request_id,
            "result": {
                "apiVersion": nix_web_gui_engine::API_VERSION,
                "engine": "nix-settings-gui",
                "ojunyWidgets": cfg!(feature = "ojuny-widgets"),
            },
        })
    } else if method == "file.format" {
        let root = request
            .params
            .get("root")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let path = request
            .params
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let text = request
            .params
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let result = if root.is_empty() || path.is_empty() {
            Err("root and path are required".to_string())
        } else {
            match engine_root(&state, &id).await {
                Some(session_root) if same_root(&session_root, root) => {
                    nix_web_gui_engine::authoring::format_source(&session_root, path, text)
                }
                Some(_) => Err("the file is outside the open flake".to_string()),
                None => Err("no open session".to_string()),
            }
        };
        match result {
            Ok(text) => json!({
                "jsonrpc": "2.0",
                "id": request_id,
                "result": { "text": text },
            }),
            Err(message) => json!({
                "jsonrpc": "2.0",
                "id": request_id,
                "error": { "code": -32012, "message": message },
            }),
        }
    } else if method == "job.cancel" {
        let pid = state.pids.lock().ok().and_then(|mut pids| pids.remove(&id));
        match pid {
            Some(pid) => {
                // SAFETY: kill only receives the pid recorded for this session.
                unsafe {
                    libc::kill(pid as i32, libc::SIGTERM);
                }
                tracing::warn!(user = %session.username, "cancelled the running worker");
                json!({
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "result": { "cancelled": true },
                })
            }
            None => json!({
                "jsonrpc": "2.0",
                "id": request_id,
                "error": { "code": -32000, "message": "no running job to cancel" },
            }),
        }
    } else if let Some(result) = secureboot_action(&state, &id, &session, &method, &request.params)
    {
        match result {
            Ok(value) => json!({
                "jsonrpc": "2.0",
                "id": request_id,
                "result": value,
            }),
            Err(message) => json!({
                "jsonrpc": "2.0",
                "id": request_id,
                "error": { "code": -32012, "message": message },
            }),
        }
    } else {
        match &state.engine {
            EngineMode::InProcess(settings) => {
                let mut guard = settings.lock().await;
                let settings = guard.entry(id.clone()).or_insert(None);
                let progress = state.progress.clone();
                let session_id = id.clone();
                rpc::handle_with_progress(settings, &request_value, &mut |mut note| {
                    note["session"] = json!(session_id);
                    let _ = progress.send(note);
                })
            }
            EngineMode::Workers(workers) => {
                let worker = {
                    let mut guard = workers.lock().await;
                    if let Some(worker) = guard.get(&id) {
                        worker.clone()
                    } else {
                        let instance = Worker::spawn(&session.username)
                            .map_err(|error| ApiError(StatusCode::BAD_GATEWAY, error))?;
                        let pid = instance.pid();
                        let worker = Arc::new(AsyncMutex::new(instance));
                        guard.insert(id.clone(), worker.clone());
                        if let (Some(pid), Ok(mut pids)) = (pid, state.pids.lock()) {
                            pids.insert(id.clone(), pid);
                        }
                        worker
                    }
                };
                let mut worker = worker.lock().await;
                let progress = state.progress.clone();
                let session_id = id.clone();
                let result = worker
                    .request(&request_value, |mut note| {
                        note["session"] = json!(session_id);
                        let _ = progress.send(note);
                    })
                    .await;
                drop(worker);
                if result.is_err() {
                    workers.lock().await.remove(&id);
                    if let Ok(mut pids) = state.pids.lock() {
                        pids.remove(&id);
                    }
                }
                result.map_err(|error| ApiError(StatusCode::BAD_GATEWAY, error))?
            }
        }
    };

    let failed = response.get("error").is_some();
    tracing::info!(user = %session.username, method = %method, ok = !failed, "rpc");
    Ok(Json(response))
}

fn secureboot_action(
    state: &AppState,
    session_id: &str,
    session: &Session,
    method: &str,
    params: &Value,
) -> Option<Result<Value, String>> {
    let reauthenticate = || -> Result<(), String> {
        let password = params
            .get("password")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if password.is_empty() {
            return Err("device password is required for this action".to_string());
        }
        auth::authenticate(&state.config, &session.username, password)
            .map_err(|error| error.to_string())
    };
    match method {
        "secureboot.setup" => Some((|| {
            reauthenticate()?;
            nix_web_gui_engine::secureboot::setup(
                params
                    .get("keyAction")
                    .and_then(Value::as_str)
                    .unwrap_or("keep"),
                params
                    .get("microsoft")
                    .and_then(Value::as_bool)
                    .unwrap_or(true),
                params
                    .get("firmwareBuiltin")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            )
        })()),
        "secureboot.rebuild" => {
            let root = params
                .get("root")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if root.is_empty() {
                return Some(Err("root is required".to_string()));
            }
            Some((|| {
                reauthenticate()?;
                nix_web_gui_engine::secureboot::rebuild_streaming(root, |line| {
                    let _ = state.progress.send(json!({
                        "method": "progress",
                        "params": {
                            "job": "secureboot-rebuild",
                            "line": line,
                            "session": session_id,
                        },
                    }));
                })
                .map(|output| json!({ "output": output }))
            })())
        }
        "secureboot.reboot" => Some((|| {
            if params.get("confirm").and_then(Value::as_bool) != Some(true) {
                return Err("reboot requires confirm: true".to_string());
            }
            reauthenticate()?;
            nix_web_gui_engine::secureboot::reboot().map(|_| json!({ "rebooting": true }))
        })()),
        _ => None,
    }
}

async fn terminal_socket(
    State(state): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    check_origin(&headers)?;
    let session = require_session(&state, &jar)?;
    let username = session.username.clone();
    let dev_auth = state.config.dev_auth;
    let terminald_socket = state.config.terminald_socket.clone();
    Ok(ws.on_upgrade(move |socket| async move {
        if let Err(error) = crate::terminal::handle_socket(
            socket,
            username.clone(),
            dev_auth,
            terminald_socket.clone(),
        )
        .await
        {
            tracing::warn!(user = %username, %error, "terminal socket failed");
        }
    }))
}

async fn lsp_socket(
    State(state): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
    request: Request,
) -> Result<Response, ApiError> {
    check_origin(&headers)?;
    let session = require_session(&state, &jar)?;
    let username = session.username.clone();
    let dev_auth = state.config.dev_auth;
    let (mut parts, _body) = request.into_parts();
    let ws = WebSocketUpgrade::from_request_parts(&mut parts, &state)
        .await
        .map_err(|rejection| ApiError(StatusCode::BAD_REQUEST, rejection.to_string()))?;
    Ok(ws.on_upgrade(move |socket| async move {
        if let Err(error) = crate::lsp::handle_socket(socket, username.clone(), dev_auth).await {
            tracing::warn!(user = %username, %error, "lsp socket failed");
        }
    }))
}

async fn events(
    State(state): State<AppState>,
    jar: CookieJar,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    require_session(&state, &jar)?;
    let id = session_id(&jar).ok_or_else(|| ApiError::unauthorized("not signed in"))?;

    let initial = state.theme.current();
    let mut receiver = state.theme.subscribe();
    let mut progress = state.progress.subscribe();
    let stream = async_stream::stream! {
        yield event("theme", &initial);
        let mut heartbeat = tokio::time::interval(Duration::from_secs(15));
        loop {
            tokio::select! {
                _ = heartbeat.tick() => {
                    yield Ok(Event::default().event("heartbeat").data("{}"));
                }
                changed = receiver.recv() => {
                    match changed {
                        Ok(theme) => yield event("theme.changed", &theme),
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
                note = progress.recv() => {
                    match note {
                        Ok(value) => {
                            if value.get("session").and_then(Value::as_str) == Some(id.as_str()) {
                                yield Ok(Event::default().event("progress").data(value.to_string()));
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
        }
    };

    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

fn event(name: &str, theme: &ThemeState) -> Result<Event, Infallible> {
    let data = serde_json::to_string(theme).unwrap_or_else(|_| "{}".to_string());
    Ok(Event::default().event(name).data(data))
}

async fn static_handler(State(state): State<AppState>, request: Request) -> Response {
    let index = state.config.static_dir.join("index.html");
    if index.is_file() {
        let mut response = ServeDir::new(&state.config.static_dir)
            .fallback(ServeFile::new(index))
            .oneshot(request)
            .await
            .into_response();
        let headers = response.headers_mut();
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-store, no-cache, must-revalidate"),
        );
        headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
        headers.insert(header::EXPIRES, HeaderValue::from_static("0"));
        return response;
    }

    Html(PLACEHOLDER).into_response()
}

const PLACEHOLDER: &str = r#"<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><title>nix-web-gui</title></head>
<body style="font-family: system-ui; background: #272e33; color: #d3c6aa; padding: 2rem">
<h1>nix-web-gui</h1>
<p>The frontend is not built. Run <code>npm ci &amp;&amp; npm run build</code> in <code>frontend/</code>.</p>
</body>
</html>"#;

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use futures::StreamExt;
    use std::time::Duration;
    use tower::ServiceExt;

    fn test_state() -> AppState {
        let theme_path = std::env::temp_dir().join(format!(
            "nix-web-gui-http-theme-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::write(&theme_path, "catppuccin-mocha\n").unwrap();

        AppState {
            config: Arc::new(AppConfig {
                listen: "127.0.0.1:0".parse().unwrap(),
                static_dir: ".".into(),
                theme_file: theme_path.clone(),
                flake: None,
                startup_page: None,
                pam_service: "nix-web-gui".into(),
                allowed_groups: Vec::new(),
                dev_auth: true,
                dev_password: Some("secret".into()),
                session_ttl: Duration::from_secs(60),
                max_sessions: 8,
                secure_cookie: false,
                terminald_socket: None,
            }),
            sessions: Arc::new(SessionStore::default()),
            theme: ThemeStore::new(theme_path),
            engine: EngineMode::InProcess(Arc::new(AsyncMutex::new(HashMap::new()))),
            throttle: Arc::new(LoginThrottle::new()),
            progress: tokio::sync::broadcast::channel(16).0,
            pids: Arc::new(std::sync::Mutex::new(HashMap::new())),
        }
    }

    fn login_request() -> Request {
        Request::builder()
            .method("POST")
            .uri("/api/login")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"username":"den","password":"secret"}"#))
            .unwrap()
    }

    #[tokio::test]
    async fn theme_endpoint_returns_the_active_name() {
        let response = router(test_state())
            .oneshot(
                Request::builder()
                    .uri("/api/theme")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["name"], "catppuccin-mocha");
    }

    #[tokio::test]
    async fn static_files_are_never_cached() {
        let base = std::env::temp_dir().join(format!("nix-web-gui-static-{}", std::process::id()));
        let assets = base.join("assets");
        std::fs::create_dir_all(&assets).unwrap();
        std::fs::write(base.join("index.html"), "<html></html>").unwrap();
        std::fs::write(assets.join("index-abc.js"), "console.log(1);").unwrap();

        let mut state = test_state();
        let mut config = (*state.config).clone();
        config.static_dir = base.clone();
        state.config = Arc::new(config);

        let index = router(state.clone())
            .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(index.status(), StatusCode::OK);
        assert_eq!(
            index.headers()[header::CACHE_CONTROL],
            "no-store, no-cache, must-revalidate"
        );
        assert_eq!(index.headers()[header::PRAGMA], "no-cache");
        assert_eq!(index.headers()[header::EXPIRES], "0");

        let asset = router(state)
            .oneshot(
                Request::builder()
                    .uri("/assets/index-abc.js")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(asset.status(), StatusCode::OK);
        assert_eq!(
            asset.headers()[header::CACHE_CONTROL],
            "no-store, no-cache, must-revalidate"
        );

        let _ = std::fs::remove_dir_all(base);
    }

    // INVENTORY: http.9.2
    // INVENTORY: http.9.3
    // INVENTORY: http.9.6
    #[tokio::test]
    async fn theme_change_streams_one_live_event() {
        let state = test_state();
        let theme_path = state.theme.current().source;
        let app = router(state.clone());

        let login = app.clone().oneshot(login_request()).await.unwrap();
        let cookie = login
            .headers()
            .get("set-cookie")
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        let _ = axum::body::to_bytes(login.into_body(), usize::MAX)
            .await
            .unwrap();

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/api/events")
                    .header("cookie", cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let mut stream = response.into_body().into_data_stream();

        let initial = stream.next().await.unwrap().unwrap();
        let initial = String::from_utf8_lossy(&initial);
        assert!(initial.contains("event: theme"), "{initial}");
        assert!(initial.contains("catppuccin-mocha"), "{initial}");

        std::fs::write(&theme_path, "everforest-dark-hard\n").unwrap();
        assert!(state.theme.refresh());

        let changed = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .expect("the live theme event timed out")
            .unwrap()
            .unwrap();
        let changed = String::from_utf8_lossy(&changed);
        assert!(changed.contains("event: theme.changed"), "{changed}");
        assert!(changed.contains("everforest-dark-hard"), "{changed}");

        let extra = tokio::time::timeout(Duration::from_millis(200), stream.next()).await;
        if let Ok(Some(Ok(chunk))) = extra {
            let text = String::from_utf8_lossy(&chunk);
            assert!(
                !text.contains("theme.changed"),
                "a second theme update was sent without another file change: {text}"
            );
        }
    }

    // INVENTORY: http.8.1
    #[tokio::test]
    async fn login_sets_cookie_and_rpc_requires_csrf() {
        let app = router(test_state());
        let login = app.clone().oneshot(login_request()).await.unwrap();
        assert_eq!(login.status(), StatusCode::OK);

        let cookie = login
            .headers()
            .get("set-cookie")
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        let body = axum::body::to_bytes(login.into_body(), usize::MAX)
            .await
            .unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        let csrf = value["csrf"].as_str().unwrap();

        let rpc_body = r#"{"jsonrpc":"2.0","id":1,"method":"system.ping","params":{}}"#;
        let denied = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/rpc")
                    .header("content-type", "application/json")
                    .header("cookie", &cookie)
                    .body(Body::from(rpc_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);

        let allowed = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/rpc")
                    .header("content-type", "application/json")
                    .header("cookie", &cookie)
                    .header("x-csrf-token", csrf)
                    .body(Body::from(rpc_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(allowed.status(), StatusCode::OK);
    }

    // INVENTORY: http.6.4
    #[tokio::test]
    async fn wrong_password_is_rejected() {
        let response = router(test_state())
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/login")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"username":"den","password":"wrong"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    // INVENTORY: http.2.1
    // INVENTORY: http.2.3
    #[tokio::test]
    async fn security_headers_are_present() {
        let response = router(test_state())
            .oneshot(
                Request::builder()
                    .uri("/api/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response.headers().get("content-security-policy").is_some());
        assert_eq!(response.headers().get("x-frame-options").unwrap(), "DENY");
    }

    // INVENTORY: http.6.5
    // INVENTORY: http.6.7
    #[tokio::test]
    async fn repeated_failures_are_rate_limited() {
        let app = router(test_state());
        for _ in 0..5 {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/api/login")
                        .header("content-type", "application/json")
                        .body(Body::from(r#"{"username":"den","password":"wrong"}"#))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        }
        let blocked = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/login")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"username":"den","password":"secret"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(blocked.status(), StatusCode::TOO_MANY_REQUESTS);
    }

    // INVENTORY: auth.8.3
    #[tokio::test]
    async fn forwarded_https_sets_the_secure_cookie() {
        let response = router(test_state())
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/login")
                    .header("content-type", "application/json")
                    .header("x-forwarded-proto", "https")
                    .header("host", "127.0.0.1:8787")
                    .body(Body::from(r#"{"username":"den","password":"secret"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let cookie = response
            .headers()
            .get("set-cookie")
            .unwrap()
            .to_str()
            .unwrap();
        assert!(cookie.contains("Secure"), "{cookie}");
    }

    // INVENTORY: http.11.1
    #[tokio::test]
    async fn lsp_requires_a_session() {
        let response = router(test_state())
            .oneshot(
                Request::builder()
                    .uri("/api/lsp")
                    .header("connection", "upgrade")
                    .header("upgrade", "websocket")
                    .header("sec-websocket-version", "13")
                    .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn cross_origin_login_is_rejected() {
        let response = router(test_state())
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/login")
                    .header("content-type", "application/json")
                    .header("host", "127.0.0.1:8787")
                    .header("origin", "http://evil.example")
                    .body(Body::from(r#"{"username":"den","password":"secret"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
}

#[cfg(test)]
mod engine_tests {
    use super::*;
    use axum::body::Body;
    use std::time::Duration;
    use tower::ServiceExt;

    fn fixture_root() -> String {
        format!(
            "{}/../tests/fixtures/plain-flake",
            env!("CARGO_MANIFEST_DIR")
        )
    }

    fn state() -> AppState {
        AppState {
            config: Arc::new(AppConfig {
                listen: "127.0.0.1:0".parse().unwrap(),
                static_dir: ".".into(),
                theme_file: "/tmp/nix-web-gui-engine-test-theme".into(),
                flake: None,
                startup_page: None,
                pam_service: "nix-web-gui".into(),
                allowed_groups: Vec::new(),
                dev_auth: true,
                dev_password: Some("secret".into()),
                session_ttl: Duration::from_secs(60),
                max_sessions: 8,
                secure_cookie: false,
                terminald_socket: None,
            }),
            sessions: Arc::new(SessionStore::default()),
            theme: ThemeStore::new("/tmp/nix-web-gui-engine-test-theme".into()),
            engine: EngineMode::InProcess(Arc::new(AsyncMutex::new(HashMap::new()))),
            throttle: Arc::new(LoginThrottle::new()),
            progress: tokio::sync::broadcast::channel(16).0,
            pids: Arc::new(std::sync::Mutex::new(HashMap::new())),
        }
    }

    async fn login(app: &Router) -> (String, String) {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/login")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"username":"den","password":"secret"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        let cookie = response
            .headers()
            .get("set-cookie")
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        (cookie, value["csrf"].as_str().unwrap().to_string())
    }

    async fn rpc(app: &Router, cookie: &str, csrf: &str, method: &str, params: Value) -> Value {
        let body = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": method,
            "params": params,
        })
        .to_string();
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/rpc")
                    .header("content-type", "application/json")
                    .header("cookie", cookie)
                    .header("x-csrf-token", csrf)
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&body).unwrap()
    }

    #[tokio::test]
    async fn privileged_secureboot_actions_require_the_device_password() {
        let app = router(state());
        let (cookie, csrf) = login(&app).await;

        let missing = rpc(
            &app,
            &cookie,
            &csrf,
            "secureboot.reboot",
            json!({ "confirm": true }),
        )
        .await;
        assert!(missing["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("device password"));

        let wrong = rpc(
            &app,
            &cookie,
            &csrf,
            "secureboot.reboot",
            json!({ "confirm": true, "password": "wrong" }),
        )
        .await;
        assert!(wrong["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("invalid"));
    }

    // INVENTORY: rpc.24.1
    #[tokio::test]
    async fn file_format_aborts_on_parse_errors() {
        let root = std::env::temp_dir().join(format!(
            "nix-web-gui-http-format-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("flake.nix"), "{ outputs = { self }: { }; }\n").unwrap();
        let file = root.join("module.nix");
        std::fs::write(&file, "{ kept = true; }\n").unwrap();

        let app = router(state());
        let (cookie, csrf) = login(&app).await;
        rpc(
            &app,
            &cookie,
            &csrf,
            "session.open",
            json!({ "root": root.to_str().unwrap() }),
        )
        .await;
        let response = rpc(
            &app,
            &cookie,
            &csrf,
            "file.format",
            json!({
                "root": root.to_str().unwrap(),
                "path": file.to_str().unwrap(),
                "text": "{ broken = ; }",
            }),
        )
        .await;
        assert!(response["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("parse"));
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "{ kept = true; }\n"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.6.2
    #[tokio::test]
    async fn opens_a_fixture_and_stages_an_edit() {
        let app = router(state());
        let (cookie, csrf) = login(&app).await;

        let opened = rpc(
            &app,
            &cookie,
            &csrf,
            "session.open",
            json!({ "root": fixture_root() }),
        )
        .await;
        assert!(opened["result"]["menus"].as_u64().unwrap() >= 1);
        assert!(opened["result"]["records"].as_u64().unwrap() >= 3);

        let pages = rpc(&app, &cookie, &csrf, "page.list", json!({})).await;
        assert_eq!(
            pages["result"]["pages"][0]["title"],
            Value::String("System".to_string())
        );

        let staged = rpc(
            &app,
            &cookie,
            &csrf,
            "control.set",
            json!({ "path": "networking.hostName", "value": "\"web\"" }),
        )
        .await;
        assert_eq!(staged["result"]["staged"], true);

        let preview = rpc(&app, &cookie, &csrf, "edits.preview", json!({})).await;
        assert_eq!(preview["result"]["edits"][0]["after"], "\"web\"");
    }
}

#[cfg(test)]
mod inventory_tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use futures::StreamExt;
    use std::path::{Path, PathBuf};
    use std::time::Duration;
    use tower::ServiceExt;

    fn theme_path(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "nix-web-gui-inventory-{label}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ))
    }

    fn state_with(
        theme_file: &Path,
        secure_cookie: bool,
        ttl: u64,
        page: Option<&str>,
        flake: Option<&str>,
        dev_auth: bool,
    ) -> AppState {
        AppState {
            config: Arc::new(AppConfig {
                listen: "127.0.0.1:0".parse().unwrap(),
                static_dir: ".".into(),
                theme_file: theme_file.into(),
                flake: flake.map(str::to_string),
                startup_page: page.map(str::to_string),
                pam_service: "nix-web-gui".into(),
                allowed_groups: Vec::new(),
                dev_auth,
                dev_password: Some("secret".into()),
                session_ttl: Duration::from_secs(ttl),
                max_sessions: 8,
                secure_cookie,
                terminald_socket: None,
            }),
            sessions: Arc::new(SessionStore::default()),
            theme: ThemeStore::new(theme_file.into()),
            engine: EngineMode::InProcess(Arc::new(AsyncMutex::new(HashMap::new()))),
            throttle: Arc::new(LoginThrottle::new()),
            progress: tokio::sync::broadcast::channel(32).0,
            pids: Arc::new(std::sync::Mutex::new(HashMap::new())),
        }
    }

    fn state() -> AppState {
        let path = theme_path("default");
        std::fs::write(&path, "catppuccin-mocha\n").unwrap();
        state_with(&path, false, 60, None, None, true)
    }

    fn request(method: &str, uri: &str) -> axum::http::request::Builder {
        Request::builder().method(method).uri(uri)
    }

    type InProcess = Arc<AsyncMutex<HashMap<String, Option<SettingsSession>>>>;

    fn in_process(state: &AppState) -> &InProcess {
        match &state.engine {
            EngineMode::InProcess(map) => map,
            EngineMode::Workers(_) => panic!("expected in-process engine"),
        }
    }

    async fn call(app: &Router, request: Request<Body>) -> (StatusCode, HeaderMap, Value) {
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let value = serde_json::from_slice(&body)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&body).into_owned()));
        (status, headers, value)
    }

    async fn login(app: &Router) -> (String, String) {
        login_as(app, "alice").await
    }

    async fn login_as(app: &Router, username: &str) -> (String, String) {
        let (_, headers, value) = call(
            app,
            request("POST", "/api/login")
                .header("content-type", "application/json")
                .body(Body::from(format!(
                    r#"{{"username":"{username}","password":"secret"}}"#
                )))
                .unwrap(),
        )
        .await;
        let cookie = headers
            .get("set-cookie")
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        (cookie, value["csrf"].as_str().unwrap().to_string())
    }

    async fn get(app: &Router, uri: &str, cookie: Option<&str>) -> (StatusCode, HeaderMap, Value) {
        let mut builder = request("GET", uri);
        if let Some(cookie) = cookie {
            builder = builder.header("cookie", cookie);
        }
        call(app, builder.body(Body::empty()).unwrap()).await
    }

    async fn rpc(app: &Router, cookie: &str, csrf: &str, method: &str, params: Value) -> Value {
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        let (_, _, value) = call(
            app,
            request("POST", "/api/rpc")
                .header("content-type", "application/json")
                .header("cookie", cookie)
                .header("x-csrf-token", csrf)
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await;
        value
    }

    fn request_with_id(id: Value, method: &str, params: Value) -> String {
        json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string()
    }

    // INVENTORY: http.1.1
    #[tokio::test]
    async fn api_routes_never_fall_back_to_the_static_page() {
        let app = router(state());
        for path in [
            "/api/health",
            "/api/theme",
            "/api/hostname",
            "/api/me",
            "/api/state",
            "/api/events",
            "/api/login",
            "/api/logout",
            "/api/rpc",
        ] {
            let (status, headers, _) = get(&app, path, None).await;
            assert_ne!(status, StatusCode::NOT_FOUND, "{path}");
            let content_type = headers
                .get("content-type")
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default();
            assert!(!content_type.contains("text/html"), "{path} {content_type}");
        }
    }

    // INVENTORY: http.1.2
    #[tokio::test]
    async fn rpc_rejects_get_and_requires_a_session_for_post() {
        let app = router(state());
        let (method_not_allowed, headers, _) = get(&app, "/api/rpc", None).await;
        assert_eq!(method_not_allowed, StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(
            headers.get("allow").and_then(|value| value.to_str().ok()),
            Some("POST")
        );
        let (unauthorized, _, _) = call(
            &app,
            request("POST", "/api/rpc")
                .header("content-type", "application/json")
                .body(Body::from(request_with_id(
                    json!(1),
                    "system.ping",
                    json!({}),
                )))
                .unwrap(),
        )
        .await;
        assert_eq!(unauthorized, StatusCode::UNAUTHORIZED);
    }

    // INVENTORY: http.1.3
    #[tokio::test]
    async fn unknown_paths_serve_the_frontend_fallback() {
        let app = router(state());
        let (status, headers, body) = get(&app, "/definitely-not-a-route", None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(headers["content-type"]
            .to_str()
            .unwrap()
            .contains("text/html"));
        assert!(body.as_str().unwrap().contains("nix-web-gui"));
    }

    // INVENTORY: http.1.4
    #[tokio::test]
    async fn sockets_reject_a_plain_get() {
        let app = router(state());
        let (terminal, _, _) = get(&app, "/api/terminal", None).await;
        assert_eq!(terminal, StatusCode::BAD_REQUEST);
        let (lsp, _, _) = get(&app, "/api/lsp", None).await;
        assert_eq!(lsp, StatusCode::UNAUTHORIZED);
    }

    // INVENTORY: http.2.2
    #[tokio::test]
    async fn health_reports_the_package_version() {
        let app = router(state());
        let (status, _, body) = get(&app, "/api/health", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, json!({"status": "ok", "version": "0.1.0"}));
    }

    // INVENTORY: http.3.1
    #[tokio::test]
    async fn theme_reports_name_source_and_version() {
        let path = theme_path("theme");
        std::fs::write(&path, "everforest-dark-hard\n").unwrap();
        let app = router(state_with(&path, false, 60, None, None, true));
        let (status, _, body) = get(&app, "/api/theme", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["name"], "everforest-dark-hard");
        assert_eq!(body["source"], path.display().to_string());
        assert!(body["version"].as_u64().unwrap() > 0);
    }

    // INVENTORY: http.3.2
    #[tokio::test]
    async fn theme_refreshes_after_the_file_changes() {
        let path = theme_path("theme-refresh");
        std::fs::write(&path, "everforest-dark-hard\n").unwrap();
        let state = state_with(&path, false, 60, None, None, true);
        let app = router(state.clone());
        std::fs::write(&path, "tokyo-night-storm\n").unwrap();
        assert!(state.theme.refresh());
        let (_, _, body) = get(&app, "/api/theme", None).await;
        assert_eq!(body["name"], "tokyo-night-storm");
    }

    // INVENTORY: http.3.3
    #[tokio::test]
    async fn missing_theme_file_falls_back_to_the_default() {
        let path = theme_path("missing-theme");
        let _ = std::fs::remove_file(&path);
        let app = router(state_with(&path, false, 60, None, None, true));
        let (_, _, body) = get(&app, "/api/theme", None).await;
        assert_eq!(body["name"], "everforest-dark-hard");
        assert_eq!(body["source"], path.display().to_string());
    }

    // INVENTORY: http.3.4
    #[tokio::test]
    async fn hostname_is_available_before_sign_in() {
        let app = router(state());
        let (status, _, body) = get(&app, "/api/hostname", None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.get("hostname").is_some());
    }

    // INVENTORY: http.4.1
    #[tokio::test]
    async fn me_returns_the_session_identity_and_csrf() {
        let app = router(state());
        let (cookie, csrf) = login(&app).await;
        let (status, _, body) = get(&app, "/api/me", Some(&cookie)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["username"], "alice");
        assert_eq!(body["csrf"], csrf);
        assert_eq!(body["csrf"].as_str().unwrap().len(), 64);
    }

    // INVENTORY: http.4.2
    #[tokio::test]
    async fn me_requires_a_session() {
        let app = router(state());
        let (status, _, body) = get(&app, "/api/me", None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body["error"], "not signed in");
    }

    // INVENTORY: http.4.3
    #[tokio::test]
    async fn expired_sessions_report_the_expiry() {
        let path = theme_path("expired");
        std::fs::write(&path, "catppuccin-mocha\n").unwrap();
        let app = router(state_with(&path, false, 0, None, None, true));
        let (cookie, _) = login(&app).await;
        std::thread::sleep(Duration::from_millis(2));
        let (status, _, body) = get(&app, "/api/me", Some(&cookie)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body["error"], "session expired");
    }

    // INVENTORY: http.5.1
    #[tokio::test]
    async fn state_lists_the_startup_keys() {
        let path = theme_path("state");
        std::fs::write(&path, "catppuccin-mocha\n").unwrap();
        let app = router(state_with(&path, false, 60, Some("Theme"), None, true));
        let (cookie, _) = login(&app).await;
        let (status, _, body) = get(&app, "/api/state", Some(&cookie)).await;
        assert_eq!(status, StatusCode::OK);
        for key in [
            "flake",
            "configFlake",
            "recentFlakes",
            "hostname",
            "page",
            "auth",
            "theme",
        ] {
            assert!(body.get(key).is_some(), "missing {key}");
        }
        assert_eq!(body["page"], "Theme");
    }

    // INVENTORY: module.11.3
    #[tokio::test]
    async fn state_returns_the_startup_page() {
        let path = theme_path("startup-page");
        std::fs::write(&path, "catppuccin-mocha\n").unwrap();
        let app = router(state_with(&path, false, 60, Some("Theme"), None, true));
        let (cookie, _) = login(&app).await;
        let (_, _, body) = get(&app, "/api/state", Some(&cookie)).await;
        assert_eq!(body["page"], "Theme");
    }

    // INVENTORY: http.5.2
    #[tokio::test]
    async fn state_prefers_the_flag_flake() {
        let path = theme_path("state-flake");
        std::fs::write(&path, "catppuccin-mocha\n").unwrap();
        let app = router(state_with(
            &path,
            false,
            60,
            None,
            Some("/tmp/nwg-flag"),
            true,
        ));
        let (cookie, _) = login(&app).await;
        let (_, _, body) = get(&app, "/api/state", Some(&cookie)).await;
        assert_eq!(body["flake"], "/tmp/nwg-flag");
        assert!(body.get("configFlake").is_some());
    }

    // INVENTORY: http.5.3
    #[tokio::test]
    async fn state_falls_back_to_the_config_flake() {
        let path = theme_path("state-config");
        std::fs::write(&path, "catppuccin-mocha\n").unwrap();
        let app = router(state_with(&path, false, 60, None, None, true));
        let (cookie, _) = login(&app).await;
        let (_, _, body) = get(&app, "/api/state", Some(&cookie)).await;
        assert_eq!(body["flake"], body["configFlake"]);
    }

    // INVENTORY: http.5.4
    #[tokio::test]
    async fn state_reports_the_authentication_mode() {
        let path = theme_path("state-auth");
        std::fs::write(&path, "catppuccin-mocha\n").unwrap();
        let dev_state = state_with(&path, false, 60, None, None, true);
        let dev_app = router(dev_state.clone());
        let (cookie, _) = login(&dev_app).await;
        let (_, _, body) = get(&dev_app, "/api/state", Some(&cookie)).await;
        assert_eq!(body["auth"], "dev");

        let pam_state = state_with(&path, false, 60, None, None, false);
        let (id, _) = pam_state
            .sessions
            .create("alice", Duration::from_secs(60), 8);
        let pam_app = router(pam_state);
        let (_, _, body) = get(
            &pam_app,
            "/api/state",
            Some(&format!("nix_web_gui_session={id}")),
        )
        .await;
        assert_eq!(body["auth"], "pam");
    }

    // INVENTORY: http.5.5
    #[tokio::test]
    async fn state_requires_a_session() {
        let app = router(state());
        let (status, _, body) = get(&app, "/api/state", None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body["error"], "not signed in");
    }

    // INVENTORY: http.6.1
    #[tokio::test]
    async fn login_returns_identity_and_sets_the_cookie() {
        let app = router(state());
        let (_, headers, body) = call(
            &app,
            request("POST", "/api/login")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"username":"alice","password":"secret"}"#))
                .unwrap(),
        )
        .await;
        assert_eq!(body["username"], "alice");
        assert_eq!(body["csrf"].as_str().unwrap().len(), 64);
        let cookie = headers.get("set-cookie").unwrap().to_str().unwrap();
        assert!(cookie.starts_with("nix_web_gui_session="), "{cookie}");
    }

    // INVENTORY: http.6.2
    #[tokio::test]
    async fn login_trims_the_username() {
        let app = router(state());
        let (_, headers, _) = call(
            &app,
            request("POST", "/api/login")
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"username":"  alice  ","password":"secret"}"#,
                ))
                .unwrap(),
        )
        .await;
        let cookie = headers
            .get("set-cookie")
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap();
        let (_, _, body) = get(&app, "/api/me", Some(cookie)).await;
        assert_eq!(body["username"], "alice");
    }

    // INVENTORY: http.6.3
    #[tokio::test]
    async fn login_requires_both_fields() {
        let app = router(state());
        for body in [
            r#"{"username":"","password":"secret"}"#,
            r#"{"username":"alice","password":""}"#,
        ] {
            let (status, _, value) = call(
                &app,
                request("POST", "/api/login")
                    .header("content-type", "application/json")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert_eq!(value["error"], "username and password are required");
        }
    }

    // INVENTORY: http.6.6
    #[tokio::test]
    async fn a_successful_login_clears_the_failure_count() {
        let app = router(state());
        for _ in 0..4 {
            let (status, _, _) = call(
                &app,
                request("POST", "/api/login")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"username":"alice","password":"wrong"}"#))
                    .unwrap(),
            )
            .await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
        }
        let (status, _, _) = call(
            &app,
            request("POST", "/api/login")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"username":"alice","password":"secret"}"#))
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _, _) = call(
            &app,
            request("POST", "/api/login")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"username":"alice","password":"wrong"}"#))
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    // INVENTORY: http.7.1
    #[tokio::test]
    async fn logout_clears_the_session_and_cookie() {
        let app = router(state());
        let (cookie, csrf) = login(&app).await;
        let (status, headers, body) = call(
            &app,
            request("POST", "/api/logout")
                .header("cookie", &cookie)
                .header("x-csrf-token", &csrf)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["ok"], true);
        let set_cookie = headers.get("set-cookie").unwrap().to_str().unwrap();
        assert!(set_cookie.contains("nix_web_gui_session="));
        let (status, _, _) = get(&app, "/api/me", Some(&cookie)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    // INVENTORY: http.7.2
    #[tokio::test]
    async fn logout_drops_engine_state_and_pid() {
        let mut state = state();
        state.engine = EngineMode::Workers(Arc::new(AsyncMutex::new(HashMap::new())));
        let app = router(state.clone());
        let (cookie, csrf) = login(&app).await;
        let id = cookie.split_once('=').unwrap().1.to_string();
        state.pids.lock().unwrap().insert(id.clone(), 12345);
        call(
            &app,
            request("POST", "/api/logout")
                .header("cookie", &cookie)
                .header("x-csrf-token", &csrf)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert!(!state.pids.lock().unwrap().contains_key(&id));
        let EngineMode::Workers(workers) = &state.engine else {
            unreachable!()
        };
        assert!(!workers.lock().await.contains_key(&id));
    }

    // INVENTORY: http.7.3
    #[tokio::test]
    async fn logout_without_a_session_is_a_noop() {
        let app = router(state());
        let (status, _, body) = call(
            &app,
            request("POST", "/api/logout").body(Body::empty()).unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["ok"], true);
    }

    // INVENTORY: http.7.4
    #[tokio::test]
    async fn logout_rejects_a_cross_origin_request() {
        let app = router(state());
        let (cookie, csrf) = login(&app).await;
        let (status, _, body) = call(
            &app,
            request("POST", "/api/logout")
                .header("cookie", &cookie)
                .header("x-csrf-token", &csrf)
                .header("host", "127.0.0.1:8787")
                .header("origin", "http://evil.example")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["error"], "cross-origin request rejected");
    }

    // INVENTORY: http.8.2
    #[tokio::test]
    async fn rpc_rejects_a_wrong_csrf_token() {
        let app = router(state());
        let (cookie, _) = login(&app).await;
        let (status, _, body) = call(
            &app,
            request("POST", "/api/rpc")
                .header("content-type", "application/json")
                .header("cookie", &cookie)
                .header("x-csrf-token", "deadbeef")
                .body(Body::from(request_with_id(
                    json!(1),
                    "system.ping",
                    json!({}),
                )))
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["error"], "missing or invalid CSRF token");
    }

    // INVENTORY: http.8.3
    #[tokio::test]
    async fn rpc_requires_a_session_before_csrf() {
        let app = router(state());
        let (status, _, body) = call(
            &app,
            request("POST", "/api/rpc")
                .header("content-type", "application/json")
                .header("x-csrf-token", "anything")
                .body(Body::from(request_with_id(
                    json!(1),
                    "system.ping",
                    json!({}),
                )))
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body["error"], "not signed in");
    }

    // INVENTORY: http.8.4
    #[tokio::test]
    async fn rpc_echoes_the_request_id() {
        let app = router(state());
        let (cookie, csrf) = login(&app).await;
        let with_id = call(
            &app,
            request("POST", "/api/rpc")
                .header("content-type", "application/json")
                .header("cookie", &cookie)
                .header("x-csrf-token", &csrf)
                .body(Body::from(request_with_id(
                    json!(42),
                    "system.ping",
                    json!({}),
                )))
                .unwrap(),
        )
        .await;
        assert_eq!(with_id.2["id"], 42);
        let without_id = call(
            &app,
            request("POST", "/api/rpc")
                .header("content-type", "application/json")
                .header("cookie", &cookie)
                .header("x-csrf-token", &csrf)
                .body(Body::from(
                    json!({"jsonrpc": "2.0", "method": "system.ping", "params": {}}).to_string(),
                ))
                .unwrap(),
        )
        .await;
        assert_eq!(without_id.2["id"], Value::Null);
    }

    // INVENTORY: http.8.5
    #[tokio::test]
    async fn echo_preserves_the_params_structure() {
        let app = router(state());
        let (cookie, csrf) = login(&app).await;
        let params = json!({"a": 1, "nested": {"b": [true, null, "x"]}});
        let response = rpc(&app, &cookie, &csrf, "echo", params.clone()).await;
        assert_eq!(response["result"], params);
    }

    // INVENTORY: http.8.6
    #[tokio::test]
    async fn unknown_methods_return_method_not_found() {
        let app = router(state());
        let (cookie, csrf) = login(&app).await;
        let body = json!({"jsonrpc": "2.0", "id": 9, "method": "nope.method", "params": {}});
        let (_, _, value) = call(
            &app,
            request("POST", "/api/rpc")
                .header("content-type", "application/json")
                .header("cookie", &cookie)
                .header("x-csrf-token", &csrf)
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await;
        assert_eq!(value["id"], 9);
        assert_eq!(value["error"]["code"], -32601);
    }

    // INVENTORY: http.8.7
    // INVENTORY: rpc.1.1
    // INVENTORY: rpc.1.2
    // INVENTORY: rpc.1.3
    #[tokio::test]
    async fn system_methods_work_without_an_open_session() {
        let state = state();
        let app = router(state.clone());
        let (cookie, csrf) = login(&app).await;
        let ping = rpc(&app, &cookie, &csrf, "system.ping", json!({})).await;
        assert_eq!(ping["result"]["pong"], true);
        assert_eq!(ping["result"]["user"], "alice");
        let capabilities = rpc(&app, &cookie, &csrf, "system.capabilities", json!({})).await;
        assert_eq!(capabilities["result"]["ojunyWidgets"], true);
        assert_eq!(capabilities["result"]["engine"], "nix-settings-gui");
        assert!(capabilities["result"]["apiVersion"].as_u64().is_some());
        match &state.engine {
            EngineMode::InProcess(settings) => assert!(settings.lock().await.is_empty()),
            EngineMode::Workers(_) => panic!("expected the in-process engine"),
        }
    }

    // INVENTORY: rpc.1.4
    #[cfg(not(feature = "ojuny-widgets"))]
    #[tokio::test]
    async fn capabilities_report_no_ojuny_widgets_in_the_minimal_build() {
        let app = router(state());
        let (cookie, csrf) = login(&app).await;
        let capabilities = rpc(&app, &cookie, &csrf, "system.capabilities", json!({})).await;
        assert_eq!(capabilities["result"]["ojunyWidgets"], false);
    }

    // INVENTORY: http.9.1
    #[tokio::test]
    async fn events_require_a_session() {
        let app = router(state());
        let (status, _, body) = get(&app, "/api/events", None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body["error"], "not signed in");
    }

    // INVENTORY: http.9.4
    #[tokio::test]
    async fn events_emit_a_heartbeat() {
        let state = state();
        let app = router(state);
        let (cookie, _) = login(&app).await;
        let response = app
            .clone()
            .oneshot(
                request("GET", "/api/events")
                    .header("cookie", &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let mut stream = response.into_body().into_data_stream();
        let initial = stream.next().await.unwrap().unwrap();
        assert!(String::from_utf8_lossy(&initial).contains("event: theme"));
        let heartbeat = tokio::time::timeout(Duration::from_secs(20), stream.next())
            .await
            .expect("heartbeat timed out")
            .unwrap()
            .unwrap();
        assert!(String::from_utf8_lossy(&heartbeat).contains("event: heartbeat"));
    }

    // INVENTORY: rpc.26.3
    #[tokio::test]
    async fn rpc_progress_notes_reach_sse_with_the_session_id() {
        let state = state();
        let app = router(state);
        let (cookie, csrf) = login(&app).await;
        let session_id = cookie.split_once('=').unwrap().1.to_string();
        let response = app
            .clone()
            .oneshot(
                request("GET", "/api/events")
                    .header("cookie", &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let mut stream = response.into_body().into_data_stream();
        let _initial = stream.next().await.unwrap().unwrap();
        let root = format!(
            "{}/../tests/fixtures/plain-flake",
            env!("CARGO_MANIFEST_DIR")
        );
        rpc(&app, &cookie, &csrf, "session.open", json!({"root": root})).await;
        rpc(&app, &cookie, &csrf, "scan", json!({})).await;
        let mut found = false;
        for _ in 0..8 {
            let chunk = tokio::time::timeout(Duration::from_secs(5), stream.next())
                .await
                .expect("progress event timed out")
                .unwrap()
                .unwrap();
            let text = String::from_utf8_lossy(&chunk);
            if text.contains("\"method\":\"progress\"") {
                assert!(text.contains(&session_id), "{text}");
                found = true;
                break;
            }
        }
        assert!(found, "no progress event reached the stream");
    }

    // INVENTORY: http.9.5
    #[tokio::test]
    async fn events_filter_progress_by_session() {
        let state = state();
        let app = router(state.clone());
        let (first, _) = login_as(&app, "alice").await;
        let (second, _) = login_as(&app, "bob").await;
        let first_id = first.split_once('=').unwrap().1.to_string();
        let second_id = second.split_once('=').unwrap().1.to_string();
        let response = app
            .clone()
            .oneshot(
                request("GET", "/api/events")
                    .header("cookie", &first)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let mut stream = response.into_body().into_data_stream();
        stream.next().await.unwrap().unwrap();
        state
            .progress
            .send(json!({
                "session": second_id,
                "method": "progress",
                "params": {"line": "foreign"},
            }))
            .unwrap();
        state
            .progress
            .send(json!({
                "session": first_id,
                "method": "progress",
                "params": {"line": "mine"},
            }))
            .unwrap();
        let event = tokio::time::timeout(Duration::from_secs(1), stream.next())
            .await
            .expect("progress event timed out")
            .unwrap()
            .unwrap();
        let text = String::from_utf8_lossy(&event);
        assert!(text.contains("event: progress"), "{text}");
        assert!(text.contains("mine"), "{text}");
        assert!(!text.contains("foreign"), "{text}");
    }

    // INVENTORY: http.10.1
    // INVENTORY: terminal.1.1
    #[tokio::test]
    async fn terminal_upgrade_requires_a_session() {
        let app = router(state());
        let (status, _, body) = call(
            &app,
            request("GET", "/api/terminal")
                .header("connection", "Upgrade")
                .header("upgrade", "websocket")
                .header("sec-websocket-version", "13")
                .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::UPGRADE_REQUIRED);
        assert!(body.is_string() || body.is_object());
    }

    // INVENTORY: http.10.2
    // INVENTORY: terminal.1.2
    #[tokio::test]
    async fn terminal_upgrade_is_not_performed_by_router_oneshot() {
        let app = router(state());
        let (cookie, _) = login(&app).await;
        let (status, _, _) = call(
            &app,
            request("GET", "/api/terminal")
                .header("connection", "Upgrade")
                .header("upgrade", "websocket")
                .header("sec-websocket-version", "13")
                .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
                .header("cookie", &cookie)
                .header("origin", "http://evil.example")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::UPGRADE_REQUIRED);
    }

    // INVENTORY: http.10.3
    // INVENTORY: terminal.1.3
    #[tokio::test]
    async fn terminal_upgrade_requires_an_http_upgrade_extension() {
        let app = router(state());
        let (cookie, _) = login(&app).await;
        let (status, _, _) = call(
            &app,
            request("GET", "/api/terminal")
                .version(axum::http::Version::HTTP_11)
                .header("connection", "upgrade")
                .header("upgrade", "websocket")
                .header("sec-websocket-version", "13")
                .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::UPGRADE_REQUIRED);
    }

    // INVENTORY: http.10.4
    #[tokio::test]
    async fn terminal_rejects_a_plain_get_with_a_session() {
        let app = router(state());
        let (cookie, _) = login(&app).await;
        let (status, _, _) = get(&app, "/api/terminal", Some(&cookie)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    // INVENTORY: http.11.2
    #[tokio::test]
    async fn lsp_rejects_a_cross_origin_upgrade() {
        let app = router(state());
        let (cookie, _) = login(&app).await;
        let (status, _, body) = call(
            &app,
            request("GET", "/api/lsp")
                .header("connection", "Upgrade")
                .header("upgrade", "websocket")
                .header("sec-websocket-version", "13")
                .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
                .header("cookie", &cookie)
                .header("origin", "http://evil.example")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["error"], "cross-origin request rejected");
    }

    // INVENTORY: http.11.3
    #[tokio::test]
    async fn lsp_upgrade_reports_a_bad_upgrade_without_hyper() {
        let app = router(state());
        let (cookie, _) = login(&app).await;
        let (status, _, _) = call(
            &app,
            request("GET", "/api/lsp")
                .header("connection", "Upgrade")
                .header("upgrade", "websocket")
                .header("sec-websocket-version", "13")
                .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    // INVENTORY: http.11.4
    #[tokio::test]
    async fn lsp_rejects_a_missing_websocket_key() {
        let app = router(state());
        let (cookie, _) = login(&app).await;
        let (status, _, _) = call(
            &app,
            request("GET", "/api/lsp")
                .header("connection", "Upgrade")
                .header("upgrade", "websocket")
                .header("sec-websocket-version", "13")
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    async fn login_with_origin(
        app: &Router,
        host: &str,
        origin: Option<&str>,
    ) -> (StatusCode, HeaderMap) {
        let mut builder = request("POST", "/api/login")
            .header("content-type", "application/json")
            .header("host", host);
        if let Some(origin) = origin {
            builder = builder.header("origin", origin);
        }
        let (status, headers, _) = call(
            app,
            builder
                .body(Body::from(r#"{"username":"alice","password":"secret"}"#))
                .unwrap(),
        )
        .await;
        (status, headers)
    }

    // INVENTORY: http.14.1
    #[tokio::test]
    async fn login_accepts_a_matching_origin() {
        let app = router(state());
        let (status, headers) =
            login_with_origin(&app, "127.0.0.1:8787", Some("http://127.0.0.1:8787")).await;
        assert_eq!(status, StatusCode::OK);
        assert!(headers.get("set-cookie").is_some());
    }

    // INVENTORY: http.14.2
    #[tokio::test]
    async fn login_rejects_a_foreign_origin() {
        let app = router(state());
        let (status, _) =
            login_with_origin(&app, "127.0.0.1:8787", Some("http://evil.example")).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }

    // INVENTORY: http.14.3
    #[tokio::test]
    async fn login_rejects_a_null_origin() {
        let app = router(state());
        let (status, _) = login_with_origin(&app, "127.0.0.1:8787", Some("null")).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }

    // INVENTORY: http.14.4
    #[tokio::test]
    async fn login_allows_a_missing_origin() {
        let app = router(state());
        let (status, headers) = login_with_origin(&app, "127.0.0.1:8787", None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(headers.get("set-cookie").is_some());
    }

    // INVENTORY: http.14.5
    #[tokio::test]
    async fn login_compares_origins_case_insensitively() {
        let app = router(state());
        let (status, headers) =
            login_with_origin(&app, "Example:8787", Some("http://example:8787")).await;
        assert_eq!(status, StatusCode::OK);
        assert!(headers.get("set-cookie").is_some());
    }

    // INVENTORY: http.14.6
    #[tokio::test]
    async fn login_rejects_an_unparsable_origin() {
        let app = router(state());
        let (status, _) = login_with_origin(&app, "127.0.0.1:8787", Some("://bad")).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }

    fn temp_root(label: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "nix-web-gui-http-{label}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("flake.nix"), "{ outputs = { self }: { }; }\n").unwrap();
        root
    }

    // INVENTORY: http.15.1
    #[tokio::test]
    async fn file_format_returns_the_formatted_source() {
        let root = temp_root("format-ok");
        let file = root.join("test.nix");
        let source = "{services.foo.enable=true;}\n";
        std::fs::write(&file, source).unwrap();
        let app = router(state());
        let (cookie, csrf) = login(&app).await;
        rpc(
            &app,
            &cookie,
            &csrf,
            "session.open",
            json!({"root": root.to_str().unwrap()}),
        )
        .await;
        let response = rpc(
            &app,
            &cookie,
            &csrf,
            "file.format",
            json!({"root": root.to_str().unwrap(), "path": file.to_str().unwrap(), "text": source}),
        )
        .await;
        assert!(response.get("result").is_some(), "{response}");
        assert!(response["result"]["text"]
            .as_str()
            .unwrap()
            .contains("services.foo.enable"));
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: http.15.2
    #[tokio::test]
    async fn file_format_rejects_invalid_nix_without_writing() {
        let root = temp_root("format-broken");
        let file = root.join("broken.nix");
        std::fs::write(&file, "{ kept = true; }\n").unwrap();
        let app = router(state());
        let (cookie, csrf) = login(&app).await;
        rpc(
            &app,
            &cookie,
            &csrf,
            "session.open",
            json!({"root": root.to_str().unwrap()}),
        )
        .await;
        let response = rpc(
            &app,
            &cookie,
            &csrf,
            "file.format",
            json!({"root": root.to_str().unwrap(), "path": file.to_str().unwrap(), "text": "{ foo = ; }"}),
        )
        .await;
        assert_eq!(response["error"]["code"], -32012);
        assert!(response["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("Nix parse error:"));
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "{ kept = true; }\n"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: http.15.3
    #[tokio::test]
    async fn file_format_rejects_another_root() {
        let root = temp_root("format-outside");
        let other = temp_root("format-other");
        let file = root.join("test.nix");
        std::fs::write(&file, "{ }\n").unwrap();
        let app = router(state());
        let (cookie, csrf) = login(&app).await;
        rpc(
            &app,
            &cookie,
            &csrf,
            "session.open",
            json!({"root": root.to_str().unwrap()}),
        )
        .await;
        let response = rpc(
            &app,
            &cookie,
            &csrf,
            "file.format",
            json!({"root": other.to_str().unwrap(), "path": file.to_str().unwrap(), "text": "{ }"}),
        )
        .await;
        assert_eq!(response["error"]["code"], -32012);
        assert_eq!(
            response["error"]["message"],
            "the file is outside the open flake"
        );
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(other);
    }

    // INVENTORY: http.15.4
    #[tokio::test]
    async fn file_format_requires_an_open_session() {
        let app = router(state());
        let (cookie, csrf) = login(&app).await;
        let response = rpc(
            &app,
            &cookie,
            &csrf,
            "file.format",
            json!({"root": "/tmp", "path": "/tmp/x.nix", "text": "{ }"}),
        )
        .await;
        assert_eq!(response["error"]["code"], -32012);
        assert_eq!(response["error"]["message"], "no open session");
    }

    // INVENTORY: http.15.5
    #[tokio::test]
    async fn file_format_requires_root_and_path() {
        let app = router(state());
        let (cookie, csrf) = login(&app).await;
        for params in [json!({"text": "{ }"}), json!({"root": "/tmp"})] {
            let response = rpc(&app, &cookie, &csrf, "file.format", params).await;
            assert_eq!(response["error"]["code"], -32012);
            assert_eq!(response["error"]["message"], "root and path are required");
        }
    }

    // INVENTORY: http.15.6
    #[tokio::test]
    async fn file_format_rejects_a_non_nix_path() {
        let root = temp_root("format-text");
        let file = root.join("readme.txt");
        std::fs::write(&file, "text\n").unwrap();
        let app = router(state());
        let (cookie, csrf) = login(&app).await;
        rpc(
            &app,
            &cookie,
            &csrf,
            "session.open",
            json!({"root": root.to_str().unwrap()}),
        )
        .await;
        let response = rpc(
            &app,
            &cookie,
            &csrf,
            "file.format",
            json!({"root": root.to_str().unwrap(), "path": file.to_str().unwrap(), "text": "{ }"}),
        )
        .await;
        assert_eq!(response["error"]["code"], -32012);
        assert_eq!(
            response["error"]["message"],
            "the editor only formats .nix files"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    fn child_running(pid: u32) -> bool {
        std::path::Path::new(&format!("/proc/{pid}")).exists()
    }

    // INVENTORY: http.16.1
    // INVENTORY: http.16.2
    #[tokio::test]
    async fn job_cancel_signals_the_recorded_pid() {
        let state = state();
        let app = router(state.clone());
        let (cookie, csrf) = login(&app).await;
        let id = cookie.split_once('=').unwrap().1.to_string();
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let pid = child.id();
        state.pids.lock().unwrap().insert(id.clone(), pid);
        let response = rpc(&app, &cookie, &csrf, "job.cancel", json!({})).await;
        assert_eq!(response["result"]["cancelled"], true);
        assert!(!state.pids.lock().unwrap().contains_key(&id));
        std::thread::sleep(Duration::from_millis(100));
        let _ = child.wait();
        assert!(!child_running(pid));
    }

    // INVENTORY: http.16.3
    #[tokio::test]
    async fn job_cancel_without_a_job_reports_the_state() {
        let app = router(state());
        let (cookie, csrf) = login(&app).await;
        let response = rpc(&app, &cookie, &csrf, "job.cancel", json!({})).await;
        assert_eq!(response["error"]["code"], -32000);
        assert_eq!(response["error"]["message"], "no running job to cancel");
    }

    // INVENTORY: http.16.4
    #[tokio::test]
    async fn job_cancel_keeps_the_session_alive() {
        let state = state();
        let app = router(state.clone());
        let (cookie, csrf) = login(&app).await;
        let id = cookie.split_once('=').unwrap().1.to_string();
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        state.pids.lock().unwrap().insert(id, child.id());
        let (status, _, _) = call(
            &app,
            request("POST", "/api/rpc")
                .header("content-type", "application/json")
                .header("cookie", &cookie)
                .header("x-csrf-token", &csrf)
                .body(Body::from(request_with_id(
                    json!(1),
                    "job.cancel",
                    json!({}),
                )))
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _, body) = get(&app, "/api/me", Some(&cookie)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["username"], "alice");
        let _ = child.wait();
    }

    // INVENTORY: http.17.1
    #[tokio::test]
    async fn secureboot_setup_requires_the_password() {
        let app = router(state());
        let (cookie, csrf) = login(&app).await;
        let response = rpc(
            &app,
            &cookie,
            &csrf,
            "secureboot.setup",
            json!({"keyAction": "keep"}),
        )
        .await;
        assert_eq!(response["error"]["code"], -32012);
        assert_eq!(
            response["error"]["message"],
            "device password is required for this action"
        );
    }

    // INVENTORY: http.17.2
    #[tokio::test]
    async fn secureboot_setup_rejects_a_wrong_password() {
        let app = router(state());
        let (cookie, csrf) = login(&app).await;
        let response = rpc(
            &app,
            &cookie,
            &csrf,
            "secureboot.setup",
            json!({"keyAction": "keep", "password": "wrong"}),
        )
        .await;
        assert_eq!(response["error"]["code"], -32012);
        assert_eq!(response["error"]["message"], "invalid username or password");
    }

    // INVENTORY: http.17.3
    #[tokio::test]
    async fn secureboot_reboot_requires_confirmation() {
        let app = router(state());
        let (cookie, csrf) = login(&app).await;
        let response = rpc(
            &app,
            &cookie,
            &csrf,
            "secureboot.reboot",
            json!({"password": "secret"}),
        )
        .await;
        assert_eq!(response["error"]["code"], -32012);
        assert_eq!(
            response["error"]["message"],
            "reboot requires confirm: true"
        );
    }

    // INVENTORY: http.17.4
    #[tokio::test]
    async fn secureboot_rebuild_requires_a_root() {
        let app = router(state());
        let (cookie, csrf) = login(&app).await;
        let response = rpc(
            &app,
            &cookie,
            &csrf,
            "secureboot.rebuild",
            json!({"password": "secret"}),
        )
        .await;
        assert_eq!(response["error"]["code"], -32012);
        assert_eq!(response["error"]["message"], "root is required");
    }

    // INVENTORY: http.17.5
    #[tokio::test]
    async fn secureboot_errors_never_start_a_worker() {
        let state = state();
        let app = router(state.clone());
        let (cookie, csrf) = login(&app).await;
        for (method, params) in [
            ("secureboot.setup", json!({"keyAction": "keep"})),
            ("secureboot.rebuild", json!({"password": "secret"})),
            ("secureboot.reboot", json!({"password": "secret"})),
        ] {
            let response = rpc(&app, &cookie, &csrf, method, params).await;
            assert_eq!(response["error"]["code"], -32012, "{method}");
        }
        assert!(state.pids.lock().unwrap().is_empty());
        assert!(in_process(&state).lock().await.is_empty());
    }

    // INVENTORY: http.17.6
    #[tokio::test]
    async fn secureboot_rebuild_reports_the_root_requirement() {
        let app = router(state());
        let (cookie, csrf) = login(&app).await;
        let response = rpc(
            &app,
            &cookie,
            &csrf,
            "secureboot.rebuild",
            json!({"password": "secret", "root": "/tmp"}),
        )
        .await;
        assert_eq!(response["error"]["code"], -32012);
        assert!(response["error"]["message"]
            .as_str()
            .unwrap()
            .contains("root service account"));
    }

    // INVENTORY: auth.8.1
    #[tokio::test]
    async fn login_cookie_is_http_only_and_rooted() {
        let app = router(state());
        let (_, headers) = login_with_origin(&app, "127.0.0.1:8787", None).await;
        let cookie = headers.get("set-cookie").unwrap().to_str().unwrap();
        assert!(cookie.starts_with("nix_web_gui_session="), "{cookie}");
        assert!(cookie.contains("Path=/"), "{cookie}");
        assert!(cookie.contains("HttpOnly"), "{cookie}");
    }

    // INVENTORY: auth.8.2
    #[tokio::test]
    async fn login_cookie_is_same_site_strict() {
        let app = router(state());
        let (_, headers) = login_with_origin(&app, "127.0.0.1:8787", None).await;
        let cookie = headers.get("set-cookie").unwrap().to_str().unwrap();
        assert!(cookie.contains("SameSite=Strict"), "{cookie}");
    }

    // INVENTORY: auth.8.4
    #[tokio::test]
    async fn the_secure_flag_comes_from_the_configuration() {
        let path = theme_path("secure");
        std::fs::write(&path, "catppuccin-mocha\n").unwrap();
        let app = router(state_with(&path, true, 60, None, None, true));
        let (_, headers) = login_with_origin(&app, "127.0.0.1:8787", None).await;
        let cookie = headers.get("set-cookie").unwrap().to_str().unwrap();
        assert!(cookie.contains("Secure"), "{cookie}");
    }

    // INVENTORY: auth.8.5
    #[tokio::test]
    async fn plain_http_omits_the_secure_flag() {
        let app = router(state());
        let (_, headers) = login_with_origin(&app, "127.0.0.1:8787", None).await;
        let cookie = headers.get("set-cookie").unwrap().to_str().unwrap();
        assert!(!cookie.contains("Secure"), "{cookie}");
    }

    async fn seed_engine(state: &AppState, id: &str, pid: Option<u32>) {
        in_process(state).lock().await.insert(id.to_string(), None);
        if let Some(pid) = pid {
            state.pids.lock().unwrap().insert(id.to_string(), pid);
        }
    }

    // INVENTORY: auth.9.3
    #[tokio::test]
    async fn purge_drops_stale_engine_state() {
        let state = state();
        state.sessions.create("live", Duration::from_secs(60), 8);
        let live = state.sessions.ids().into_iter().next().unwrap();
        seed_engine(&state, "missing", None).await;
        seed_engine(&state, &live, None).await;
        purge_stale_engine(&state).await;
        let engine = in_process(&state).lock().await;
        assert!(!engine.contains_key("missing"));
        assert!(engine.contains_key(&live));
    }

    // INVENTORY: auth.9.4
    #[tokio::test]
    async fn purge_drops_stale_worker_state() {
        let path = theme_path("workers");
        std::fs::write(&path, "catppuccin-mocha\n").unwrap();
        let mut state = state_with(&path, false, 60, None, None, true);
        state.engine = EngineMode::Workers(Arc::new(AsyncMutex::new(HashMap::new())));
        state.sessions.create("live", Duration::from_secs(60), 8);
        let live = state.sessions.ids().into_iter().next().unwrap();
        purge_stale_engine(&state).await;
        let EngineMode::Workers(workers) = &state.engine else {
            unreachable!()
        };
        let workers = workers.lock().await;
        assert!(workers.is_empty());
        drop(workers);
        assert!(state.sessions.ids().contains(&live));
    }

    // INVENTORY: auth.9.5
    #[tokio::test]
    async fn purge_drops_stale_pids() {
        let state = state();
        state.sessions.create("live", Duration::from_secs(60), 8);
        let live = state.sessions.ids().into_iter().next().unwrap();
        seed_engine(&state, "missing", Some(1)).await;
        seed_engine(&state, &live, Some(2)).await;
        purge_stale_engine(&state).await;
        let pids = state.pids.lock().unwrap();
        assert!(!pids.contains_key("missing"));
        assert!(pids.contains_key(&live));
    }

    // INVENTORY: auth.9.6
    #[tokio::test]
    async fn cleanup_loop_purges_expired_state() {
        let state = state();
        state.sessions.create("live", Duration::from_secs(60), 8);
        let live = state.sessions.ids().into_iter().next().unwrap();
        seed_engine(&state, "missing", Some(1)).await;
        let cleanup = state.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(300));
            tick.tick().await;
            cleanup.sessions.purge_expired();
            purge_stale_engine(&cleanup).await;
        })
        .await
        .unwrap();
        assert!(state.sessions.ids().contains(&live));
    }

    // INVENTORY: auth.10.1
    #[tokio::test]
    async fn login_success_is_observable() {
        let app = router(state());
        let (status, _, _) = call(
            &app,
            request("POST", "/api/login")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"username":"alice","password":"secret"}"#))
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }

    // INVENTORY: auth.10.2
    #[tokio::test]
    async fn login_failure_is_observable() {
        let app = router(state());
        let (status, _, body) = call(
            &app,
            request("POST", "/api/login")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"username":"alice","password":"wrong"}"#))
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body["error"], "invalid username or password");
    }

    // INVENTORY: auth.10.3
    #[tokio::test]
    async fn throttled_logins_are_observable() {
        let app = router(state());
        for _ in 0..5 {
            call(
                &app,
                request("POST", "/api/login")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"username":"alice","password":"wrong"}"#))
                    .unwrap(),
            )
            .await;
        }
        let (status, _, body) = call(
            &app,
            request("POST", "/api/login")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"username":"alice","password":"secret"}"#))
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert!(body["error"]
            .as_str()
            .unwrap()
            .contains("too many failed attempts"));
    }

    // INVENTORY: auth.10.4
    #[tokio::test]
    async fn logout_is_observable() {
        let app = router(state());
        let (cookie, csrf) = login(&app).await;
        let (status, _, _) = call(
            &app,
            request("POST", "/api/logout")
                .header("cookie", &cookie)
                .header("x-csrf-token", &csrf)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }

    // INVENTORY: auth.10.5
    #[tokio::test]
    async fn rpc_outcomes_are_observable() {
        let app = router(state());
        let (cookie, csrf) = login(&app).await;
        assert_eq!(
            rpc(&app, &cookie, &csrf, "system.ping", json!({})).await["result"]["pong"],
            true
        );
        assert!(rpc(&app, &cookie, &csrf, "nope.method", json!({}))
            .await
            .get("error")
            .is_some());
    }

    // INVENTORY: auth.10.6
    #[tokio::test]
    async fn cancelled_jobs_are_observable() {
        let state = state();
        let app = router(state.clone());
        let (cookie, csrf) = login(&app).await;
        let id = cookie.split_once('=').unwrap().1.to_string();
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        state.pids.lock().unwrap().insert(id, child.id());
        let response = rpc(&app, &cookie, &csrf, "job.cancel", json!({})).await;
        assert_eq!(response["result"]["cancelled"], true);
        let _ = child.wait();
    }

    // INVENTORY: auth.7.5
    #[tokio::test]
    async fn rpc_rejects_a_missing_token_after_login() {
        let app = router(state());
        let (cookie, _) = login(&app).await;
        let (status, _, body) = call(
            &app,
            request("POST", "/api/rpc")
                .header("content-type", "application/json")
                .header("cookie", &cookie)
                .body(Body::from(request_with_id(
                    json!(1),
                    "system.ping",
                    json!({}),
                )))
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["error"], "missing or invalid CSRF token");
    }
}
