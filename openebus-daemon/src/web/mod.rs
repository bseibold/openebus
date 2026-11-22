//! HTTP API (`/api/v1`), live event stream and the embedded web UI.

pub mod auth;
pub mod state;

use std::convert::Infallible;
use std::sync::Arc;

use axum::extract::{Query, Request, State as Extract};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::{Stream, StreamExt};
use serde::{Deserialize, Serialize};
use tokio_stream::wrappers::BroadcastStream;
use utoipa::{IntoParams, OpenApi, ToSchema};

use crate::bus::{SendError, Sender};
use crate::config::Permission;
use auth::{Auth, Denied, Identity};
use state::{ApiEvent, DeviceValues, State, Status, TelegramInfo};

/// Everything the handlers need.
pub struct App {
    pub state: Arc<State>,
    /// Display categories, in display order.
    pub categories: Vec<state::CategoryInfo>,
    pub auth: Auth,
    pub sender: Sender,
    pub plugins: Arc<crate::plugin::Registry>,
}

type Shared = Arc<App>;

/// An error response: `{"error": "..."}`.
#[derive(Debug, Serialize, ToSchema)]
pub struct ErrorBody {
    pub error: String,
}

pub struct ApiError(StatusCode, String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut response = (self.0, Json(ErrorBody { error: self.1 })).into_response();
        if self.0 == StatusCode::UNAUTHORIZED {
            response.headers_mut().insert(
                header::WWW_AUTHENTICATE,
                HeaderValue::from_static(auth::REALM),
            );
        }
        response
    }
}

impl From<Denied> for ApiError {
    fn from(d: Denied) -> Self {
        let message = match d {
            Denied::Unauthenticated => "login required",
            Denied::Forbidden => "not allowed",
        };
        Self(d.status(), message.into())
    }
}

pub fn router(app: Shared) -> Router {
    let api = Router::new()
        .route("/health", get(health))
        .route("/values", get(values))
        .route("/plugins", get(plugins))
        .route("/categories", get(categories))
        .route("/telegrams", get(telegrams))
        .route("/events", get(events))
        .route("/me", get(me))
        .route("/send", post(send))
        .route("/openapi.json", get(openapi));
    Router::new()
        .nest("/api/v1", api)
        .fallback(ui::serve)
        .layer(middleware::from_fn_with_state(app.clone(), require_read))
        .layer(tower_http::trace::TraceLayer::new_for_http())
        .with_state(app)
}

/// Everything needs at least read permission.
async fn require_read(
    Extract(app): Extract<Shared>,
    mut request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let identity = app
        .auth
        .require(request.headers(), Permission::Read)
        .await?;
    request.extensions_mut().insert(identity);
    Ok(next.run(request).await)
}

#[utoipa::path(get, path = "/api/v1/health", responses((status = 200, body = Status)))]
async fn health(Extract(app): Extract<Shared>) -> Json<Status> {
    Json(app.state.status())
}

#[utoipa::path(
    get,
    path = "/api/v1/plugins",
    responses((status = 200, body = Vec<crate::plugin::PluginInfo>))
)]
async fn plugins(Extract(app): Extract<Shared>) -> Json<Vec<crate::plugin::PluginInfo>> {
    Json(app.plugins.list())
}

#[utoipa::path(get, path = "/api/v1/values", responses((status = 200, body = Vec<DeviceValues>)))]
async fn values(Extract(app): Extract<Shared>) -> Json<Vec<DeviceValues>> {
    Json(app.state.values())
}

#[utoipa::path(
    get,
    path = "/api/v1/categories",
    responses((status = 200, body = Vec<state::CategoryInfo>, description = "in display order"))
)]
async fn categories(Extract(app): Extract<Shared>) -> Json<Vec<state::CategoryInfo>> {
    Json(app.categories.clone())
}

#[derive(Debug, Deserialize, IntoParams)]
struct TelegramQuery {
    /// Number of telegrams (newest), default 200.
    limit: Option<usize>,
}

#[utoipa::path(
    get,
    path = "/api/v1/telegrams",
    params(TelegramQuery),
    responses((status = 200, body = Vec<TelegramInfo>, description = "oldest first"))
)]
async fn telegrams(
    Extract(app): Extract<Shared>,
    Query(q): Query<TelegramQuery>,
) -> Json<Vec<TelegramInfo>> {
    Json(app.state.telegrams(q.limit.unwrap_or(200)))
}

#[utoipa::path(
    get,
    path = "/api/v1/events",
    responses((status = 200, body = ApiEvent, content_type = "text/event-stream",
        description = "Server-sent events `telegram` and `status` (data: ApiEvent as JSON); \
                       `resync` when events were missed"))
)]
async fn events(
    Extract(app): Extract<Shared>,
) -> Sse<impl Stream<Item = Result<SseEvent, Infallible>>> {
    let stream = BroadcastStream::new(app.state.subscribe()).map(|item| {
        Ok(match item {
            Ok(event) => {
                let kind = match &event {
                    ApiEvent::Telegram(_) => "telegram",
                    ApiEvent::Status(_) => "status",
                };
                SseEvent::default()
                    .event(kind)
                    .data(serde_json::to_string(&event).unwrap_or_default())
            }
            Err(_) => SseEvent::default().event("resync").data(""),
        })
    });
    Sse::new(stream).keep_alive(KeepAlive::default())
}

#[utoipa::path(get, path = "/api/v1/me", responses((status = 200, body = Identity)))]
async fn me(axum::Extension(identity): axum::Extension<Identity>) -> Json<Identity> {
    Json(identity)
}

/// A telegram to send from the daemon's own master address.
#[derive(Debug, Deserialize, ToSchema)]
pub struct SendRequest {
    /// Destination address, hex (e.g. "08").
    pub dst: String,
    /// Primary and secondary command, hex.
    pub pb: String,
    pub sb: String,
    /// Data bytes, hex (e.g. "cc0c00").
    #[serde(default)]
    pub data: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SendResponse {
    /// Response data of a master-slave telegram (hex); null for others.
    pub response: Option<String>,
}

fn hex_byte(name: &str, s: &str) -> Result<u8, ApiError> {
    u8::from_str_radix(s.trim(), 16)
        .map_err(|_| ApiError(StatusCode::BAD_REQUEST, format!("{name}: not a hex byte")))
}

#[utoipa::path(
    post,
    path = "/api/v1/send",
    request_body = SendRequest,
    responses(
        (status = 200, body = SendResponse),
        (status = 400, body = ErrorBody, description = "invalid request"),
        (status = 401, body = ErrorBody, description = "login required"),
        (status = 403, body = ErrorBody, description = "no send permission"),
        (status = 501, body = ErrorBody, description = "the adapter cannot send"),
        (status = 502, body = ErrorBody, description = "sending failed on the bus"),
        (status = 503, body = ErrorBody, description = "adapter not connected"),
        (status = 504, body = ErrorBody, description = "timeout"),
    )
)]
async fn send(
    Extract(app): Extract<Shared>,
    headers: HeaderMap,
    Json(body): Json<SendRequest>,
) -> Result<Json<SendResponse>, ApiError> {
    let identity = app.auth.require(&headers, Permission::Send).await?;
    let data = crate::util::hex_bytes(body.data.trim())
        .ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "data: not hex bytes".into()))?;
    let request = openebus::Request::new(
        hex_byte("dst", &body.dst)?,
        hex_byte("pb", &body.pb)?,
        hex_byte("sb", &body.sb)?,
        &data,
    )
    .map_err(|e| ApiError(StatusCode::BAD_REQUEST, e.to_string()))?;
    log::info!(
        "send requested by {}",
        identity.user.as_deref().unwrap_or("anonymous")
    );
    match app.sender.send(request).await {
        Ok(response) => Ok(Json(SendResponse {
            response: response.map(|r| r.iter().map(|b| format!("{b:02x}")).collect()),
        })),
        Err(e) => {
            let status = match e {
                SendError::NotConnected => StatusCode::SERVICE_UNAVAILABLE,
                SendError::Unsupported => StatusCode::NOT_IMPLEMENTED,
                SendError::Timeout => StatusCode::GATEWAY_TIMEOUT,
                SendError::Failed(_) => StatusCode::BAD_GATEWAY,
            };
            Err(ApiError(status, e.to_string()))
        }
    }
}

#[derive(OpenApi)]
#[openapi(
    info(
        title = "openebus-daemon",
        description = "Decoded eBUS data, plugins and sending"
    ),
    paths(health, values, plugins, categories, telegrams, events, me, send)
)]
pub struct ApiDoc;

async fn openapi() -> Json<utoipa::openapi::OpenApi> {
    Json(ApiDoc::openapi())
}

/// The built web UI (`frontend/dist`), embedded in the binary.
mod ui {
    use super::*;

    #[derive(rust_embed::Embed)]
    #[folder = "frontend/dist"]
    #[allow_missing = true]
    struct Assets;

    fn file(path: &str) -> Option<Response> {
        let asset = Assets::get(path)?;
        let mime = mime_guess::from_path(path).first_or_octet_stream();
        let cache = if path.starts_with("assets/") {
            "public, max-age=31536000, immutable" // hashed file names
        } else {
            "no-cache"
        };
        Some(
            (
                [
                    (header::CONTENT_TYPE, mime.as_ref().to_string()),
                    (header::CACHE_CONTROL, cache.to_string()),
                ],
                asset.data,
            )
                .into_response(),
        )
    }

    /// Static files; other paths get `index.html` (client-side routing).
    pub async fn serve(uri: Uri) -> Response {
        let path = uri.path().trim_start_matches('/');
        if path.starts_with("api/") {
            return ApiError(StatusCode::NOT_FOUND, "not found".into()).into_response();
        }
        file(path)
            .or_else(|| file("index.html"))
            .unwrap_or_else(|| {
                (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
                    "openebus-daemon: the web UI is not built into this binary \
                     (cd frontend && npm ci && npm run build, then cargo build). \
                     The API is at /api/v1/.\n",
                )
                    .into_response()
            })
    }
}

/// Serves until `shutdown` resolves.
pub async fn serve(
    app: Shared,
    address: std::net::SocketAddr,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> anyhow::Result<()> {
    let listener = tokio::net::TcpListener::bind(address)
        .await
        .map_err(|e| anyhow::anyhow!("listening on {address}: {e}"))?;
    log::info!("API and web UI on http://{address}/");
    axum::serve(listener, router(app))
        .with_graceful_shutdown(shutdown)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::SendCommand;
    use axum::body::Body;
    use tower::ServiceExt;

    /// An app whose bus answers every send with `01 02`.
    fn app(config: crate::config::ApiConfig) -> Router {
        let (sender, mut commands) = Sender::channel();
        tokio::spawn(async move {
            while let Some(SendCommand { reply, .. }) = commands.recv().await {
                let _ = reply.send(Ok(Some(vec![0x01, 0x02])));
            }
        });
        router(Arc::new(App {
            state: Arc::new(State::new(10)),
            categories: Vec::new(),
            auth: Auth::new(&config).unwrap(),
            sender,
            plugins: Arc::default(),
        }))
    }

    async fn call(
        app: &Router,
        request: axum::http::Request<Body>,
    ) -> (StatusCode, HeaderMap, String) {
        let response = app.clone().oneshot(request).await.unwrap();
        let (parts, body) = response.into_parts();
        let bytes = axum::body::to_bytes(body, 1 << 20).await.unwrap();
        (
            parts.status,
            parts.headers,
            String::from_utf8_lossy(&bytes).into_owned(),
        )
    }

    fn get(path: &str) -> axum::http::Request<Body> {
        axum::http::Request::get(path).body(Body::empty()).unwrap()
    }

    fn post_send(auth: Option<HeaderMap>, body: &str) -> axum::http::Request<Body> {
        let mut r = axum::http::Request::post("/api/v1/send")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        if let Some(h) = auth {
            r.headers_mut().extend(h);
        }
        r
    }

    const SEND: &str = r#"{"dst":"08","pb":"07","sb":"04"}"#;

    #[tokio::test]
    async fn read_without_login() {
        let app = app(auth::tests::test_config());
        let (status, _, body) = call(&app, get("/api/v1/health")).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("\"connected\":false"), "{body}");
        let (status, _, body) = call(&app, get("/api/v1/me")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, r#"{"user":null,"permissions":["read"]}"#);
        let (status, _, _) = call(&app, get("/api/v1/values")).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _, body) = call(&app, get("/api/v1/categories")).await;
        assert_eq!((status, body.as_str()), (StatusCode::OK, "[]"));
        let (status, _, _) = call(&app, get("/api/v1/telegrams?limit=5")).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _, body) = call(&app, get("/api/v1/openapi.json")).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("/api/v1/send"));
        let (status, _, _) = call(&app, get("/api/v1/nothing")).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _, _) = call(&app, get("/")).await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn send_needs_permission() {
        let app = app(auth::tests::test_config());
        let (status, headers, _) = call(&app, post_send(None, SEND)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert!(headers.contains_key(header::WWW_AUTHENTICATE));
        let viewer = auth::tests::basic("viewer", "view");
        let (status, _, _) = call(&app, post_send(Some(viewer), SEND)).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let wrong = auth::tests::basic("admin", "wrong");
        let (status, _, _) = call(&app, post_send(Some(wrong), SEND)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let admin = || Some(auth::tests::basic("admin", "secret"));
        let (status, _, body) = call(&app, post_send(admin(), SEND)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, r#"{"response":"0102"}"#);
        let (status, _, _) = call(
            &app,
            post_send(admin(), r#"{"dst":"zz","pb":"07","sb":"04"}"#),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _, _) = call(
            &app,
            post_send(admin(), r#"{"dst":"08","pb":"07","sb":"04","data":"1"}"#),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn no_anonymous_access() {
        let mut config = auth::tests::test_config();
        config.anonymous.clear();
        let app = app(config);
        let (status, headers, _) = call(&app, get("/api/v1/health")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert!(headers.contains_key(header::WWW_AUTHENTICATE));
        let (status, _, _) = call(&app, get("/")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let mut request = get("/api/v1/health");
        request
            .headers_mut()
            .extend(auth::tests::basic("viewer", "view"));
        let (status, _, _) = call(&app, request).await;
        assert_eq!(status, StatusCode::OK);
    }
}
