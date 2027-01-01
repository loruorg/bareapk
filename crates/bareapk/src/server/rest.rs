use std::{convert::Infallible, sync::Arc};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{Path, State},
    http::{StatusCode, header},
    response::{
        IntoResponse, Response,
        sse::{self, Sse},
    },
    routing::{get, post},
};
use bareapk_control::{Failure, FailureKind};
use serde_json::{Value, json};
use tokio_stream::{Stream, StreamExt, wrappers::ReceiverStream};

use super::{
    Shared, blocking,
    sessions::{Running, StartApp},
};
use crate::{actions, methods, setup::SetupEvent};

type App = State<Arc<Shared>>;

struct Problem(Failure);

impl From<Failure> for Problem {
    fn from(failure: Failure) -> Self {
        Self(failure)
    }
}

impl IntoResponse for Problem {
    fn into_response(self) -> Response {
        let status = match self.0.kind {
            FailureKind::InvalidRequest => StatusCode::BAD_REQUEST,
            FailureKind::NotFound => StatusCode::NOT_FOUND,
            FailureKind::MissingAbi | FailureKind::NeedsRestart => StatusCode::CONFLICT,
            FailureKind::Unsupported => StatusCode::NOT_IMPLEMENTED,
            FailureKind::SetupNeeded => StatusCode::SERVICE_UNAVAILABLE,
            FailureKind::Timeout => StatusCode::REQUEST_TIMEOUT,
            FailureKind::Ended => StatusCode::GONE,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
        (status, Json(json!({ "error": self.0 }))).into_response()
    }
}

pub(super) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/v1/actions", get(list_actions))
        .route("/v1/apps", get(list).post(start))
        .route("/v1/apps/{id}", get(info).delete(stop))
        .route("/v1/apps/{id}/events", get(events))
        .route("/v1/apps/{id}/{action}", post(act))
        .route("/v1/{method}", post(run_method))
}

pub(super) async fn health() -> Json<Value> {
    Json(json!({ "ok": true, "version": env!("CARGO_PKG_VERSION") }))
}

async fn list_actions() -> Json<Value> {
    let actions = actions::all().iter();
    Json(actions.map(|action| json!({ "name": action.name, "description": action.description, "arguments": action.schema() })).collect())
}

async fn list(State(shared): App) -> Result<Json<Vec<Running>>, Problem> {
    Ok(Json(blocking(move || Ok(shared.sessions.list())).await?))
}

fn body<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, Failure> {
    serde_json::from_slice(bytes)
        .map_err(|error| Failure::new(FailureKind::InvalidRequest, format!("wrong JSON: {error}")))
}

async fn start(State(shared): App, bytes: Bytes) -> Result<(StatusCode, Json<Running>), Problem> {
    let what: StartApp = body(&bytes)?;
    Ok((StatusCode::CREATED, Json(blocking(move || shared.sessions.start(what)).await?)))
}

async fn info(State(shared): App, Path(id): Path<String>) -> Result<Json<Running>, Problem> {
    Ok(Json(blocking(move || Ok(Running { info: shared.sessions.get(&id)?.info()?, id })).await?))
}

async fn stop(State(shared): App, Path(id): Path<String>) -> Result<StatusCode, Problem> {
    blocking(move || shared.sessions.stop(&id)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn act(
    State(shared): App,
    Path((id, action)): Path<(String, String)>,
    bytes: Bytes,
) -> Result<Response, Problem> {
    let arguments = if bytes.is_empty() { Value::Null } else { body(&bytes)? };
    let output = blocking(move || actions::run(&shared.sessions.get(&id)?, &action, arguments)).await?;
    Ok(match output.png {
        Some(png) => {
            let is_secure = if output.json["is_secure"] == true { "true" } else { "false" };
            ([(header::CONTENT_TYPE.as_str(), "image/png"), ("is-secure", is_secure)], png).into_response()
        }
        None => Json(output.json).into_response(),
    })
}

/// Something without an app. One that takes long answers with its events, and ends when the client goes away.
async fn run_method(State(shared): App, Path(name): Path<String>, bytes: Bytes) -> Result<Response, Problem> {
    let method = methods::find(&name)?;
    let arguments = if bytes.is_empty() { Value::Null } else { body(&bytes)? };
    if !method.has_events {
        let answer = blocking(move || method.run(shared.sessions.runtime(), arguments, &mut |_| true));
        return Ok(Json(answer.await?).into_response());
    }
    let (sender, mut receiver) = tokio::sync::mpsc::channel(64);
    methods::run_later(method, shared.sessions.runtime().clone(), arguments, move |event| {
        sender.blocking_send(event).is_ok()
    });
    // A request that cannot be done has a status, as others have.
    let first = match receiver.recv().await {
        Some(SetupEvent::Failed { error }) => return Err(error.into()),
        first => first,
    };
    let events = tokio_stream::iter(first).chain(ReceiverStream::new(receiver));
    Ok(send_events(events).into_response())
}

fn send_events<T: serde::Serialize + Send + 'static>(
    events: impl Stream<Item = T> + Send + 'static,
) -> Sse<impl Stream<Item = Result<sse::Event, Infallible>>> {
    let events = events.filter_map(|event| sse::Event::default().json_data(event).ok()).map(Ok);
    Sse::new(events).keep_alive(sse::KeepAlive::default())
}

/// Events as server-sent events. The stream ends when the app ends.
async fn events(
    State(shared): App,
    Path(id): Path<String>,
) -> Result<Sse<impl Stream<Item = Result<sse::Event, Infallible>>>, Problem> {
    let app = shared.sessions.get(&id)?;
    let events = app.events();
    drop(app);
    let (sender, receiver) = tokio::sync::mpsc::channel(64);
    std::thread::spawn(move || {
        for event in events {
            if sender.blocking_send(event).is_err() {
                break;
            }
        }
    });
    Ok(send_events(ReceiverStream::new(receiver)))
}
