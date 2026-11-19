//! JSON API, version 1.
//!
//! The `OpenAPI` document is generated from this module with `utoipa` and committed to
//! `api/openapi.json`. Regenerate it with `scripts/gen-openapi.sh` after changing the API.

use axum::{extract::State, http::StatusCode, response::IntoResponse, routing::get, Json, Router};
use serde::Serialize;
use utoipa::{OpenApi, ToSchema};

use crate::AppState;

/// The `OpenAPI` description of the WeMailIt HTTP API.
#[derive(OpenApi)]
#[openapi(
    info(
        title = "WeMailIt API",
        description = "HTTP API of the WeMailIt engine, used by the web client."
    ),
    servers((url = "/api/v1")),
    paths(health),
    components(schemas(HealthResponse, HealthStatus, ApiError)),
    tags((name = "system", description = "Server status"))
)]
pub struct ApiDoc;

/// Overall health of the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum HealthStatus {
    /// The server is up and able to answer requests.
    Ok,
}

/// Response body of `GET /health`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct HealthResponse {
    /// Overall status.
    pub status: HealthStatus,
    /// Product name.
    #[schema(example = "WeMailIt")]
    pub name: String,
    /// Engine (`wemailit-core`) version.
    #[schema(example = "0.1.0")]
    pub version: String,
}

/// Error body returned by the API.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ApiError {
    /// Machine-readable error code.
    #[schema(example = "not_found")]
    pub code: String,
    /// Human-readable message.
    pub message: String,
}

/// Routes mounted under `/api/v1`.
pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/openapi.json", get(openapi_json))
        .fallback(not_found)
        .with_state(state)
}

/// Report server health and engine version.
#[utoipa::path(
    get,
    path = "/health",
    tag = "system",
    responses((status = 200, description = "Server is healthy", body = HealthResponse))
)]
async fn health(State(state): State<AppState>) -> Json<HealthResponse> {
    let info = state.engine.info();
    Json(HealthResponse {
        status: HealthStatus::Ok,
        name: info.name.to_owned(),
        version: info.version.to_owned(),
    })
}

async fn openapi_json() -> Json<utoipa::openapi::OpenApi> {
    Json(ApiDoc::openapi())
}

async fn not_found() -> impl IntoResponse {
    (
        StatusCode::NOT_FOUND,
        Json(ApiError {
            code: "not_found".to_owned(),
            message: "No such API endpoint".to_owned(),
        }),
    )
}

/// The `OpenAPI` document as pretty-printed JSON with a trailing newline,
/// exactly as committed to `api/openapi.json`.
///
/// # Panics
///
/// Panics if the generated document cannot be serialized, which would be a bug in
/// the schema definitions.
pub fn openapi_pretty_json() -> String {
    let mut json = ApiDoc::openapi()
        .to_pretty_json()
        .expect("OpenAPI document serializes");
    json.push('\n');
    json
}
