//! HTTP API and MCP server on this computer.

mod driver;
mod mcp;
mod rest;
mod sessions;
mod token;

use std::{net::SocketAddr, sync::Arc};

use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use bareapk_control::{Failure, FailureKind};
use tokio::net::TcpListener;

pub(crate) use self::token::same;
pub use self::{
    driver::serve_driver,
    mcp::serve_stdio,
    sessions::{Sessions, StartApp},
    token::token,
};
use crate::{AppBuilder, Result, Runtime};

struct Shared {
    sessions: Sessions,
    token: String,
    address: SocketAddr,
}

/// Serves the HTTP API and MCP until the future `stop` is ready. Every app that it started ends with it.
///
/// `ready` gets the address, which matters when the port is 0. Only programs of this computer can connect, and each
/// request needs the token of [`token`].
pub async fn serve(
    runtime: Runtime,
    port: u16,
    ready: impl FnOnce(SocketAddr),
    stop: impl Future<Output = ()> + Send + 'static,
) -> Result<()> {
    let failed = |error: std::io::Error| {
        Failure::new(FailureKind::Internal, format!("cannot listen on port {port}: {error}"))
    };
    let token = token(runtime.data_folder())?;
    let listener = TcpListener::bind(("127.0.0.1", port)).await.map_err(failed)?;
    let address = listener.local_addr().map_err(failed)?;
    let setups = runtime.clone();
    let stop = async move {
        stop.await;
        // The answer of a setup would keep its connection open until the end of the download.
        setups.cancel_setup();
    };
    let shared = Arc::new(Shared { sessions: Sessions::new(runtime), token, address });
    let app = rest::routes()
        .merge(mcp::routes())
        .layer(middleware::from_fn_with_state(Arc::clone(&shared), guard))
        .merge(Router::new().route("/v1/health", axum::routing::get(rest::health)))
        .with_state(shared);
    ready(address);
    axum::serve(listener, app).with_graceful_shutdown(stop).await.map_err(failed)
}

/// Prepares an app from the JSON options that all clients share. `StartApp` has the fields.
pub fn prepare(runtime: &Runtime, options: serde_json::Value) -> Result<AppBuilder> {
    Ok(crate::actions::arguments::<StartApp>(options)?.prepare(runtime))
}

/// Lets a request through when it has the token and does not come from a web page.
async fn guard(State(shared): State<Arc<Shared>>, request: Request, next: Next) -> Response {
    if !local(request.headers(), shared.address.port()) {
        return refuse(StatusCode::FORBIDDEN, "only programs on this computer can use the API");
    }
    let given = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok()?.strip_prefix("Bearer "));
    if !given.is_some_and(|given| token::same(given, &shared.token)) {
        return refuse(
            StatusCode::UNAUTHORIZED,
            "send the header `Authorization: Bearer <token>`. `bareapk token` prints the token.",
        );
    }
    next.run(request).await
}

/// A web page can send requests to this computer. Its `Origin`, or the `Host` of a name that points here, gives it away.
fn local(headers: &HeaderMap, port: u16) -> bool {
    let ours = |value: &str| {
        value.strip_suffix(&format!(":{port}")).is_some_and(|host| matches!(host, "127.0.0.1" | "localhost"))
    };
    let host = headers.get(header::HOST).and_then(|value| value.to_str().ok()).is_some_and(ours);
    let origin = headers.get(header::ORIGIN).is_none_or(|value| {
        value.to_str().ok().and_then(|value| value.strip_prefix("http://")).is_some_and(ours)
    });
    host && origin
}

fn refuse(status: StatusCode, message: &str) -> Response {
    (status, axum::Json(serde_json::json!({ "error": { "kind": "refused", "message": message } })))
        .into_response()
}

/// Runs blocking work beside the server.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    let stopped = |_| Failure::new(FailureKind::Internal, "the work was cut short");
    tokio::task::spawn_blocking(work).await.map_err(stopped)?
}
