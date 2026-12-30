use crate::{Database, model::*, net::*};
use axum::{
    Json, Router,
    body::Body,
    extract::{Request, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use rmcp::{
    ServerHandler, ServiceExt,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, Content},
    schemars, tool, tool_handler, tool_router,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use serde_json::{Value as V, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tower::ServiceExt as _;

#[derive(Clone)]
struct Tools {
    session: Handle,
    orbit: crate::orbit::Recorder,
    tool_router: ToolRouter<Self>,
}
#[derive(serde::Deserialize, schemars::JsonSchema)]
struct Target {
    table: String,
}
#[derive(serde::Deserialize, schemars::JsonSchema)]
struct Lookup {
    table: String,
    id: V,
}
#[derive(serde::Deserialize, schemars::JsonSchema)]
struct Plan {
    plan: String,
}
#[derive(serde::Deserialize, schemars::JsonSchema)]
struct Sql {
    sql: String,
    params: Option<V>,
}
impl Tools {
    fn new(session: Handle) -> Self {
        let orbit = session.lock().map(|s| s.mcp_recorder()).unwrap_or_default();
        Self {
            session,
            orbit,
            tool_router: Self::tool_router(),
        }
    }
    async fn call(&self, q: V) -> CallToolResult {
        self.observed_call(q, None).await
    }
    async fn observed_call(&self, q: V, sql: Option<Arc<str>>) -> CallToolResult {
        let activity = self.orbit.begin(&q, sql);
        let reply = response(dispatch(self.session.clone(), q).await);
        let text = reply.to_string();
        activity.finish(reply.get("ok").filter(|_| text.len() <= 65536));
        if text.len() > 65536 {
            CallToolResult::error(vec![Content::text(
                json!({"error":"result limit, narrow the projection"}).to_string(),
            )])
        } else if reply.get("error").is_some() {
            CallToolResult::error(vec![Content::text(text)])
        } else {
            CallToolResult::success(vec![Content::text(text)])
        }
    }
}
#[tool_router]
impl Tools {
    #[tool(description = "Discover authorized tables and collections as database.table names")]
    async fn list_tables(&self) -> CallToolResult {
        self.call(json!({"op":"list"})).await
    }
    #[tool(description = "Get a table's keys, fields and visible foreign keys")]
    async fn describe_table(&self, Parameters(p): Parameters<Target>) -> CallToolResult {
        self.call(json!({"op":"describe","table":p.table})).await
    }
    #[tool(description = "Fetch one authorized record by primary key")]
    async fn get_record(&self, Parameters(p): Parameters<Lookup>) -> CallToolResult {
        self.call(json!({"op":"get","table":p.table,"id":p.id}))
            .await
    }
    #[tool(
        description = "List dependent keys reachable through cascade relationships, up to 100 rows"
    )]
    async fn get_record_tree(&self, Parameters(p): Parameters<Lookup>) -> CallToolResult {
        self.call(json!({"op":"tree","table":p.table,"id":p.id}))
            .await
    }
    #[tool(description = "Read only SELECT using qualified table names and @parameter values")]
    async fn execute_readonly_sql(&self, Parameters(p): Parameters<Sql>) -> CallToolResult {
        match crate::sql::observed_mcp(&p.sql, &p.params.unwrap_or_default()) {
            Ok((q, sql)) if q["op"] == "select" || q["op"] == "explain" => {
                self.observed_call(q, sql).await
            }
            _ => {
                self.orbit.begin(&V::Null, None).finish(None);
                CallToolResult::error(vec![Content::text(
                    json!({"error":"SELECT only"}).to_string(),
                )])
            }
        }
    }
    #[tool(description = "Preview an authorized cascade without changing data")]
    async fn preview_delete(&self, Parameters(p): Parameters<Lookup>) -> CallToolResult {
        self.call(json!({"op":"preview","table":p.table,"id":p.id}))
            .await
    }
    #[tool(description = "Request independent review of an exact cascade, no deletion")]
    async fn submit_delete(&self, Parameters(p): Parameters<Lookup>) -> CallToolResult {
        self.call(json!({"op":"submit","table":p.table,"id":p.id}))
            .await
    }
    #[tool(description = "Delete records atomically using an approved single-use plan")]
    async fn execute_approved_delete(&self, Parameters(p): Parameters<Plan>) -> CallToolResult {
        self.call(json!({"op":"execute","plan":p.plan})).await
    }
}
#[tool_handler(router=self.tool_router)]
impl ServerHandler for Tools {}
pub async fn stdio(db: Database, user: &str, pw: &str) -> crate::Result<()> {
    let h = Arc::new(Mutex::new(db.login(user, pw)?.as_agent()));
    h.lock()
        .map_err(|_| crate::Error::Unknown)?
        .set_source("MCP stdio");
    Tools::new(h)
        .serve(rmcp::transport::stdio())
        .await
        .map_err(|_| invalid("MCP connection"))?
        .waiting()
        .await
        .map_err(|_| invalid("MCP shutdown"))?;
    Ok(())
}

#[derive(Clone)]
struct Login {
    until: u64,
    session: Handle,
    // A long HTTP query must not block cancellation or activity snapshots.
    control: Handle,
    stop: tokio::sync::watch::Receiver<bool>,
}
#[derive(Clone)]
struct Web {
    db: Database,
    tokens: Arc<Mutex<HashMap<String, Login>>>,
}
impl Web {
    fn auth(&self, headers: &HeaderMap) -> Option<Login> {
        let key = headers
            .get("authorization")?
            .to_str()
            .ok()?
            .strip_prefix("Bearer ")?;
        self.tokens
            .lock()
            .ok()?
            .get(key)
            .filter(|login| login.until > now() && !*login.stop.borrow())
            .cloned()
    }
}
async fn signin(State(web): State<Web>, Json(v): Json<V>) -> Response {
    let h = match login(web.db, v).await {
        Ok(h) => h,
        Err(crate::Error::LoginBusy) => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({"error":"LOGIN_BUSY"})),
            )
                .into_response();
        }
        Err(_) => return StatusCode::UNAUTHORIZED.into_response(),
    };
    let key = token();
    let Ok(mut map) = web.tokens.lock() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    map.retain(|_, login| login.until > now() && !*login.stop.borrow());
    if map.len() >= 256 {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    }
    let Ok(control) = h.lock().map(|s| {
        s.set_source("HTTP");
        Arc::new(Mutex::new(s.fork_session()))
    }) else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let stop = control.lock().unwrap().disconnect_signal();
    let mut signal = stop.clone();
    let tokens = Arc::downgrade(&web.tokens);
    let name = key.clone();
    tokio::spawn(async move {
        if signal.wait_for(|x| *x).await.is_ok()
            && let Some(map) = tokens.upgrade()
            && let Ok(mut map) = map.lock()
        {
            map.remove(&name);
        }
    });
    map.insert(
        key.clone(),
        Login {
            until: now() + 3600,
            stop,
            session: h,
            control,
        },
    );
    Json(json!({"token":key})).into_response()
}
async fn api(State(web): State<Web>, headers: HeaderMap, Json(q): Json<V>) -> Response {
    let Some(h) = web.auth(&headers) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    if q["op"] == "logout" {
        if let Some(key) = headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            && let Ok(mut map) = web.tokens.lock()
        {
            map.remove(key);
        }
        return Json(json!({"ok":true})).into_response();
    }
    let session = if matches!(
        q["op"].as_str(),
        Some("cancel" | "sessions" | "kill_query" | "disconnect_session")
    ) {
        h.control
    } else {
        h.session
    };
    Json(response(dispatch(session, q).await)).into_response()
}
// A slow or disconnected download must not hold the caller's session lock,
// an unbounded queue of pages, or a permanent reference to a snapshot.
async fn export(State(web): State<Web>, headers: HeaderMap, Json(q): Json<V>) -> Response {
    static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
    let Some(login) = web.auth(&headers) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let Ok(slot) = SLOTS.try_acquire() else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    let Ok(session) = login
        .session
        .try_lock()
        .map(|s| Arc::new(Mutex::new(s.fork_session())))
    else {
        return StatusCode::CONFLICT.into_response();
    };
    if let Err(e) = dispatch(session.clone(), json!({"op":"begin"})).await {
        return (StatusCode::FORBIDDEN, Json(response(Err(e)))).into_response();
    }
    let mut cmd = json!({"op":"select","table":q["table"],"limit":10000,"page":{"size":256},"result_bytes":q.get("result_bytes").cloned().unwrap_or(json!(4194304)),"statement_timeout_ms":30000});
    let mut page = match dispatch(session.clone(), cmd.clone()).await {
        Ok(v) => v,
        Err(e) => return (StatusCode::BAD_REQUEST, Json(response(Err(e)))).into_response(),
    };
    let (send, recv) = tokio::sync::mpsc::channel::<Vec<u8>>(1);
    tokio::spawn(async move {
        let _slot = slot;
        loop {
            let Some(rows) = page["rows"].as_array() else {
                return;
            };
            let mut chunk = Vec::new();
            for row in rows {
                if serde_json::to_writer(&mut chunk, row).is_err() {
                    return;
                }
                chunk.push(b'\n');
            }
            if !matches!(
                tokio::time::timeout(std::time::Duration::from_secs(30), send.send(chunk)).await,
                Ok(Ok(()))
            ) {
                return;
            }
            if page["next"].is_null() {
                let _ =
                    tokio::time::timeout(std::time::Duration::from_secs(30), send.send(Vec::new()))
                        .await;
                return;
            }
            if send.is_closed() || web.auth(&headers).is_none() {
                return;
            }
            cmd["page"]["cursor"] = page["next"].take();
            // The SQL result limit applies to an individual read, not the file.
            cmd["page"]["cursor"]["read"] = json!(0);
            page = match dispatch(session.clone(), cmd.clone()).await {
                Ok(v) => v,
                Err(_) => return,
            };
        }
    });
    let stream = futures_util::stream::unfold(Some(recv), |state| async move {
        let mut recv = state?;
        match recv.recv().await {
            Some(bytes) if bytes.is_empty() => None,
            Some(bytes) => Some((Ok(bytes), Some(recv))),
            None => Some((Err(std::io::Error::other("Incomplete export")), None)),
        }
    });
    (
        [
            ("content-type", "application/x-ndjson"),
            ("content-disposition", "attachment; filename=table.ndjson"),
        ],
        Body::from_stream(stream),
    )
        .into_response()
}
async fn mcp(State(web): State<Web>, req: Request) -> Response {
    let Some(h) = web.auth(req.headers()) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let Ok(s) = h.session.try_lock().map(|s| s.fork_agent()) else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let session = Arc::new(Mutex::new(s));
    let service: StreamableHttpService<Tools, LocalSessionManager> = StreamableHttpService::new(
        move || Ok(Tools::new(session.clone())),
        Default::default(),
        StreamableHttpServerConfig::default()
            .with_stateful_mode(false)
            .with_json_response(true),
    );
    match service.oneshot(req).await {
        Ok(res) => res.map(Body::new),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}
async fn local(req: Request, next: axum::middleware::Next) -> Response {
    let host = req
        .headers()
        .get("host")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    let local = matches!(host.split(':').next(), Some("localhost" | "127.0.0.1"));
    let expected = format!("{}://{host}", if local { "http" } else { "https" });
    // An opt-in TLS reverse proxy must preserve the configured authority.
    if (!local
        && (host.is_empty()
            || std::env::var("PULSE_STUDIO_ORIGIN").as_deref() != Ok(expected.as_str())
            || !matches!(req.uri().path(), "/api" | "/login" | "/health" | "/export")))
        || req
            .headers()
            .get("origin")
            .is_some_and(|o| o != expected.as_str())
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut r = next.run(req).await;
    r.headers_mut().insert(
        "cache-control",
        axum::http::HeaderValue::from_static("no-store"),
    );
    r.headers_mut().entry("content-security-policy").or_insert(
        axum::http::HeaderValue::from_static(
            "default-src 'self'; frame-ancestors 'none'; base-uri 'none'",
        ),
    );
    r
}
#[cfg(feature = "ui")]
async fn studio() -> impl IntoResponse {
    // CodeMirror mounts its own styles. Authorize only this document's style elements.
    let nonce = token();
    let policy = format!(
        "default-src 'self'; style-src 'self' 'nonce-{nonce}'; frame-ancestors 'none'; base-uri 'none'"
    );
    let html = include_str!("../ui/management/index.html")
        .replace("{{version}}", env!("CARGO_PKG_VERSION"))
        .replace("{{nonce}}", &nonce);
    (
        [("content-security-policy", policy)],
        axum::response::Html(html),
    )
}
pub fn router(db: Database) -> Router {
    let app = Router::new()
        .route(
            "/login",
            post(signin).layer(axum::extract::DefaultBodyLimit::max(4096)),
        )
        .route("/api", post(api))
        .route("/export", post(export))
        .route("/mcp", post(mcp))
        .route("/health", get(|| async { "ready" }));
    #[cfg(feature = "ui")]
    let app = app
        .route("/", get(studio))
        .route(
            "/flash.svg",
            get(|| async {
                (
                    [("content-type", "image/svg+xml")],
                    include_str!("../ui/management/flash.svg"),
                )
            }),
        )
        .route(
            "/app.js",
            get(|| async {
                (
                    [("content-type", "text/javascript")],
                    include_str!("../ui/management/dist/app.js"),
                )
            }),
        )
        .route(
            "/style.css",
            get(|| async {
                (
                    [("content-type", "text/css")],
                    include_str!("../ui/management/style.css"),
                )
            }),
        );
    app.layer(axum::middleware::from_fn(local)).with_state(Web {
        db,
        tokens: Default::default(),
    })
}
