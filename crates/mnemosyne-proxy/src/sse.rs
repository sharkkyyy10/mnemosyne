//! Server-sent events (streaming completions).

use std::sync::Arc;
use std::time::Instant;

use axum::body::Body;
use axum::http::StatusCode;
use axum::response::Response;

use crate::request::Prepared;
use crate::server::{streaming_response, AppState, Keyed};

/// Pipe an upstream stream through unchanged.
#[allow(clippy::too_many_arguments)]
pub fn stream_miss(
    _st: Arc<AppState>,
    _tenant: String,
    _prepared: &Prepared,
    _keyed: Option<Keyed>,
    resp: reqwest::Response,
    status: StatusCode,
    content_type: &str,
    _started: Instant,
) -> Response {
    streaming_response(status, content_type, Body::from_stream(resp.bytes_stream()))
}
