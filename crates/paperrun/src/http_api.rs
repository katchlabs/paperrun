use crate::{
    example,
    protocol::{self, Action, DOCX, DOCX_LIMIT, Failure, Format, JSON_LIMIT},
    worker::Pool,
};
use axum::{
    Json, Router,
    body::Body,
    extract::{DefaultBodyLimit, Multipart, Query, Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::json;
use std::{io, net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};
use subtle::ConstantTimeEq;

const LIMIT: usize = 10 * 1024 * 1024;

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        let status = match self.code.as_str() {
            "limit_exceeded" => StatusCode::PAYLOAD_TOO_LARGE,
            "busy" => StatusCode::SERVICE_UNAVAILABLE,
            "timeout" => StatusCode::GATEWAY_TIMEOUT,
            "engine_failed" => StatusCode::INTERNAL_SERVER_ERROR,
            "stale_source" => StatusCode::CONFLICT,
            _ => StatusCode::UNPROCESSABLE_ENTITY,
        };
        let mut res = (status, Json(self)).into_response();
        if status == StatusCode::SERVICE_UNAVAILABLE {
            res.headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
        }
        res
    }
}

struct Policy {
    token: Option<String>,
    loopback_only: bool,
    admission: tokio::sync::Semaphore,
}

async fn guard(State(policy): State<Arc<Policy>>, req: Request, next: Next) -> Response {
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    if policy.loopback_only
        && !matches!(host.split(':').next(), Some("localhost" | "127.0.0.1"))
        && !host.starts_with("[::1]:")
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    if let Some(origin) = req.headers().get(header::ORIGIN) {
        let value = origin.to_str().unwrap_or_default();
        if value != format!("http://{host}") && value != format!("https://{host}") {
            return StatusCode::FORBIDDEN.into_response();
        }
    }
    if req.uri().path().starts_with("/v1/") {
        if let Some(key) = &policy.token {
            let bearer = req
                .headers()
                .get(header::AUTHORIZATION)
                .and_then(|s| s.to_str().ok())
                .and_then(|s| s.strip_prefix("Bearer "))
                .unwrap_or_default();
            if !bool::from(bearer.as_bytes().ct_eq(key.as_bytes())) {
                return (
                    StatusCode::UNAUTHORIZED,
                    [(header::WWW_AUTHENTICATE, "Bearer")],
                )
                    .into_response();
            }
        }
        let Ok(_permit) = policy.admission.try_acquire() else {
            return Failure::new("busy", "Retry shortly.").into_response();
        };
        return match tokio::time::timeout(Duration::from_secs(330), next.run(req)).await {
            Ok(response) => response,
            Err(_) => Failure::new("timeout", "Request deadline exceeded.").into_response(),
        };
    }
    next.run(req).await
}

async fn headers(req: Request, next: Next) -> Response {
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(concat!(
            "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; ",
            "style-src 'self' 'unsafe-inline'; img-src 'self' blob: data:; ",
            "object-src 'none'; frame-ancestors 'none'; form-action 'self'; base-uri 'none'"
        )),
    );
    res
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct OutputQuery {
    format: Format,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct PreviewQuery {
    page: Option<usize>,
}

fn content(bytes: Vec<u8>, mime: &'static str) -> Response {
    ([(header::CONTENT_TYPE, mime)], Body::from(bytes)).into_response()
}

async fn process(pool: Pool, action: Action, mut input: Multipart) -> Result<Response, Failure> {
    let (mut source, mut data, mut mapping) = (None, None, None);
    while let Some(field) = input
        .next_field()
        .await
        .map_err(|e| multipart_error(e.status()))?
    {
        let name = field.name().unwrap_or_default().to_owned();
        let bytes = field
            .bytes()
            .await
            .map_err(|e| multipart_error(e.status()))?;
        if bytes.len()
            > if name == "template" {
                DOCX_LIMIT
            } else {
                JSON_LIMIT
            }
        {
            return Err(Failure::limit());
        }
        match name.as_str() {
            "template" if source.is_none() => source = Some(bytes),
            "data"
                if data.is_none()
                    && matches!(action, Action::Render(_) | Action::Preview { .. }) =>
            {
                data = Some(protocol::json(&bytes)?)
            }
            "mapping" if mapping.is_none() && !matches!(action, Action::Inspect) => {
                mapping = Some(protocol::json(&bytes)?)
            }
            _ => return Err(Failure::invalid("Unsupported or repeated multipart field.")),
        }
    }
    let source = source.ok_or_else(|| Failure::invalid("The template part is required."))?;
    if matches!(action, Action::Render(_) | Action::Preview { .. }) && data.is_none() {
        return Err(Failure::invalid("The data part is required."));
    }
    let mime = match &action {
        Action::Render(Format::Docx) | Action::Prepare => DOCX,
        Action::Render(Format::Pdf) => "application/pdf",
        Action::Render(Format::Bundle) => "application/zip",
        _ => "application/json",
    };
    let request = protocol::Request {
        action,
        data: data.unwrap_or_default(),
        mapping,
    };
    let bytes = pool.process(&source, request).await?;
    Ok(content(bytes, mime))
}

fn multipart_error(status: StatusCode) -> Failure {
    if status == StatusCode::PAYLOAD_TOO_LARGE {
        Failure::limit()
    } else {
        Failure::invalid("Malformed multipart request.")
    }
}

fn web(router: Router<Pool>, root: PathBuf) -> io::Result<Router<Pool>> {
    let mut router = router;
    for (uri, name, mime) in [
        ("/", "index.html", "text/html; charset=utf-8"),
        ("/style.css", "style.css", "text/css; charset=utf-8"),
        ("/start.js", "start.js", "text/javascript"),
        (
            "/paperrun_playground.js",
            "paperrun_playground.js",
            "text/javascript",
        ),
        (
            "/paperrun_playground_bg.wasm",
            "paperrun_playground_bg.wasm",
            "application/wasm",
        ),
    ] {
        let file = root.join(name);
        let bytes = axum::body::Bytes::from(std::fs::read(&file).map_err(|e| {
            io::Error::new(
                e.kind(),
                format!("{}: {e}. Build the UI with cargo web.", file.display()),
            )
        })?);
        router = router.route(
            uri,
            get(move || async move { ([(header::CONTENT_TYPE, mime)], bytes) }),
        );
    }
    Ok(router)
}

pub async fn serve(
    bind: SocketAddr,
    pool: Pool,
    token: Option<String>,
    root: Option<PathBuf>,
) -> io::Result<()> {
    let policy = Arc::new(Policy {
        loopback_only: bind.ip().is_loopback() || token.is_none(),
        token,
        admission: tokio::sync::Semaphore::new(pool.size()),
    });
    let router = Router::new()
        .route(
            "/health",
            get(|| async { Json(json!({"ready":true,"version":env!("CARGO_PKG_VERSION")})) }),
        )
        .route(
            "/examples/template.docx",
            get(|| async {
                example::document(true)
                    .map(|b| content(b, DOCX))
                    .map_err(|_| Failure::internal())
            }),
        )
        .route(
            "/examples/untagged.docx",
            get(|| async {
                example::document(false)
                    .map(|b| content(b, DOCX))
                    .map_err(|_| Failure::internal())
            }),
        )
        .route(
            "/examples/data.json",
            get(|| async { ([(header::CONTENT_TYPE, "application/json")], example::DATA) }),
        )
        .route(
            "/examples/terms.json",
            get(|| async { ([(header::CONTENT_TYPE, "application/json")], example::TERMS) }),
        )
        .route(
            "/v1/inspect",
            post(|State(pool), input: Multipart| process(pool, Action::Inspect, input)),
        )
        .route(
            "/v1/prepare",
            post(|State(pool), input: Multipart| process(pool, Action::Prepare, input)),
        )
        .route(
            "/v1/preview",
            post(
                |State(pool), Query(q): Query<PreviewQuery>, input: Multipart| {
                    process(
                        pool,
                        Action::Preview {
                            page: q.page.unwrap_or(1),
                        },
                        input,
                    )
                },
            ),
        )
        .route(
            "/v1/render",
            post(
                |State(pool), Query(q): Query<OutputQuery>, input: Multipart| {
                    process(pool, Action::Render(q.format), input)
                },
            ),
        );
    let router = if let Some(root) = root {
        web(router, root)?
    } else {
        router
    };
    let app = router
        .with_state(pool)
        .layer(DefaultBodyLimit::max(LIMIT))
        .layer(middleware::from_fn_with_state(policy, guard))
        .layer(middleware::from_fn(headers));
    let socket = tokio::net::TcpListener::bind(bind).await?;
    eprintln!("PaperRun listening on http://{}", socket.local_addr()?);
    axum::serve(socket, app)
        .with_graceful_shutdown(shutdown())
        .await
}

async fn shutdown() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = terminate.recv() => {},
                _ = tokio::signal::ctrl_c() => {},
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}
