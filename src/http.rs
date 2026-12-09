use crate::config::Config;
use crate::mcp::GmodMcp;
use axum::extract::{Request, State};
use axum::http::{header::AUTHORIZATION, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use rmcp::transport::streamable_http_server::{
    session::local::LocalSessionManager, StreamableHttpServerConfig, StreamableHttpService,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

static RUNNING: AtomicBool = AtomicBool::new(false);
static SHUTDOWN_TX: OnceLock<Mutex<Option<tokio::sync::oneshot::Sender<()>>>> = OnceLock::new();
static THREAD: OnceLock<Mutex<Option<std::thread::JoinHandle<()>>>> = OnceLock::new();

/// Binds synchronously so configuration errors surface in the server console,
/// then runs the MCP server on a dedicated thread. The engine may unload the
/// module DLL as soon as `gmod13_close` returns, so `stop()` must be called
/// there: it signals the server and joins the thread before returning.
/// `gmod13_open` on the next Lua state starts it again.
pub fn start(config: &Config) -> Result<(), String> {
    if RUNNING.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    let fail = |error: String| {
        RUNNING.store(false, Ordering::SeqCst);
        Err(error)
    };

    let listener = match std::net::TcpListener::bind((config.bind.as_str(), config.port)) {
        Ok(listener) => listener,
        Err(e) => return fail(format!("no se pudo abrir {}:{}: {e}", config.bind, config.port)),
    };
    if let Err(e) = listener.set_nonblocking(true) {
        return fail(format!("no se pudo configurar el socket: {e}"));
    }

    let token = Arc::new(config.token.clone());
    let config_for_router = config.clone();
    let endpoint = format!("http://{}:{}/mcp", config.bind, config.port);

    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    *SHUTDOWN_TX
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(shutdown_tx);

    let handle = std::thread::Builder::new()
        .name("gmod-mcp".into())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    eprintln!("[gmod-mcp] no se pudo crear el runtime: {error}");
                    RUNNING.store(false, Ordering::SeqCst);
                    return;
                }
            };

            runtime.block_on(async move {
                let listener = match tokio::net::TcpListener::from_std(listener) {
                    Ok(listener) => listener,
                    Err(error) => {
                        eprintln!("[gmod-mcp] socket inválido: {error}");
                        return;
                    }
                };

                let app = router(&config_for_router, token);

                eprintln!("[gmod-mcp] escuchando en {endpoint}");
                use std::future::IntoFuture;
                let mut serve = Box::pin(axum::serve(listener, app).into_future());
                tokio::select! {
                    result = &mut serve => {
                        if let Err(error) = result {
                            eprintln!("[gmod-mcp] servidor detenido: {error}");
                        }
                    }
                    _ = shutdown_rx => {}
                }
            });
            // Force-exit any lingering connection tasks so the thread (and
            // therefore the module unload in `gmod13_close`) cannot hang.
            runtime.shutdown_timeout(Duration::from_secs(1));
            RUNNING.store(false, Ordering::SeqCst);
        })
        .map_err(|e| format!("no se pudo crear el hilo del servidor: {e}"))
        .map_err(|e| {
            RUNNING.store(false, Ordering::SeqCst);
            e
        })?;

    *THREAD
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(handle);
    Ok(())
}

/// Signals the server to stop and joins its thread. Bounded: the thread
/// force-exits lingering tasks after at most ~1s. Safe to call when not
/// running. Must run before the engine unloads this DLL.
pub fn stop() {
    if let Some(tx) = SHUTDOWN_TX.get() {
        if let Some(tx) = tx.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = tx.send(());
        }
    }
    if let Some(thread) = THREAD.get() {
        if let Some(handle) = thread.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = handle.join();
        }
    }
    RUNNING.store(false, Ordering::SeqCst);
}

fn router(config: &Config, token: Arc<String>) -> Router {
    let service = StreamableHttpService::new(
        || Ok(GmodMcp::new()),
        Arc::new(LocalSessionManager::default()),
        StreamableHttpServerConfig::default()
            .with_allowed_hosts(config.allowed_hosts.clone())
            .with_allowed_origins(allowed_origins(config))
            .enforce_origin_validation()
            .with_max_request_body_bytes(8 * 1024 * 1024),
    );

    Router::new()
        .route_service("/mcp", service)
        .route("/health", get(|| async { "ok" }))
        .layer(middleware::from_fn_with_state(token, auth))
}

async fn auth(
    State(token): State<Arc<String>>,
    request: Request,
    next: Next,
) -> Response {
    let authorized = request
        .headers()
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .map(|value| constant_time_eq(value.as_bytes(), token.as_bytes()))
        .unwrap_or(false);

    if !authorized {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    next.run(request).await
}

fn allowed_origins(config: &Config) -> Vec<String> {
    let mut origins = Vec::new();
    let hosts: Vec<&str> = if config.bind == "0.0.0.0" || config.bind == "::" || config.bind == "[::]" {
        vec!["127.0.0.1", "localhost"]
    } else {
        vec![config.bind.as_str()]
    };
    for host in hosts {
        if host.contains(':') {
            origins.push(format!("http://[{host}]:{}", config.port));
        } else {
            origins.push(format!("http://{host}:{}", config.port));
        }
    }
    origins
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut difference = 0u8;
    for (left, right) in a.iter().zip(b) {
        difference |= left ^ right;
    }
    difference == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    fn config() -> Config {
        Config {
            enabled: true,
            bind: "127.0.0.1".into(),
            port: 8765,
            token: "secret".into(),
            allowed_hosts: vec!["127.0.0.1".into(), "localhost".into()],
        }
    }

    fn post(body: serde_json::Value, token: Option<&str>, session: Option<&str>) -> Request<Body> {
        let mut builder = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("Host", "127.0.0.1:8765")
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream");
        if let Some(token) = token {
            builder = builder.header("Authorization", format!("Bearer {token}"));
        }
        if let Some(session) = session {
            builder = builder
                .header("mcp-session-id", session)
                .header("mcp-protocol-version", "2025-06-18");
        }
        builder.body(Body::from(body.to_string())).unwrap()
    }

    fn initialize() -> serde_json::Value {
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "test", "version": "1.0.0" }
            }
        })
    }

    #[tokio::test]
    async fn rejects_missing_token() {
        let app = super::router(&config(), Arc::new("secret".into()));
        let response = app.oneshot(post(initialize(), None, None)).await.unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn initializes_and_lists_tools() {
        let app = super::router(&config(), Arc::new("secret".into()));

        let response = app
            .clone()
            .oneshot(post(initialize(), Some("secret"), None))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let session = response
            .headers()
            .get("mcp-session-id")
            .expect("session id")
            .to_str()
            .unwrap()
            .to_string();
        drop(response);

        let initialized = serde_json::json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        });
        let response = app
            .clone()
            .oneshot(post(initialized, Some("secret"), Some(&session)))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::ACCEPTED);

        let list = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/list",
            "params": {}
        });
        let response = app
            .clone()
            .oneshot(post(list, Some("secret"), Some(&session)))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let text = String::from_utf8_lossy(&body);
        assert!(text.contains("lua_eval"), "{text}");
        assert!(text.contains("lua_inspect"), "{text}");
        #[cfg(feature = "client")]
        for tool in ["screenshot", "ui_tree", "ui_click", "ui_type", "ui_key", "os_mouse_move", "os_mouse_click", "os_mouse_drag", "os_key", "os_key_down", "os_key_up", "os_type", "os_input_status", "player_input", "movement_start", "movement_stop", "look", "client_state"] {
            assert!(text.contains(tool), "missing {tool}: {text}");
        }

        // Without a GMod Lua pump, tool execution must fail cleanly instead of hanging.
        let call = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": { "name": "lua_eval", "arguments": { "code": "return 1" } }
        });
        let response = app
            .oneshot(post(call, Some("secret"), Some(&session)))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let text = String::from_utf8_lossy(&body);
        assert!(text.contains("hook Think"), "{text}");
    }

    #[test]
    fn start_stop_restart_cycle() {
        // The engine unloads the DLL after every teardown: stop() must join
        // the thread and start() must be able to bind again afterwards.
        let cfg = Config {
            enabled: true,
            bind: "127.0.0.1".into(),
            port: 18765,
            token: "secret".into(),
            allowed_hosts: vec!["127.0.0.1".into()],
        };
        super::start(&cfg).unwrap();
        super::start(&cfg).unwrap(); // already running: no-op, no rebind
        super::stop();
        super::start(&cfg).unwrap();
        super::stop();
        super::stop(); // idempotent
    }

    #[test]
    fn compares_tokens_without_short_circuit() {
        assert!(super::constant_time_eq(b"secret", b"secret"));
        assert!(!super::constant_time_eq(b"secret", b"secreT"));
        assert!(!super::constant_time_eq(b"secret", b"secret "));
    }
}
