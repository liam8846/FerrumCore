use super::{consumed, encode_reply};
use crate::ApiError;
use crate::context::{PathParams, Reply, RequestContext, RequestMeta};
use axum::Extension;
use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, JsonRejection};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Serialize;

fn expired(meta: &RequestMeta) -> bool {
    tokio::time::Instant::now() >= tokio::time::Instant::from_std(meta.lifetime.deadline())
}

fn extract_json<I>(value: Result<Json<I>, JsonRejection>) -> Result<I, Response> {
    match value {
        Ok(Json(input)) => Ok(input),
        Err(rejection @ (JsonRejection::JsonDataError(_) | JsonRejection::JsonSyntaxError(_))) => {
            Err(consumed(rejection.status().into_response()))
        }
        Err(rejection) => Err(rejection.status().into_response()),
    }
}

pub(super) async fn run_json_context<I, O, F, Fut>(
    meta: Option<Extension<RequestMeta>>,
    params: PathParams,
    value: Result<Json<I>, JsonRejection>,
    handler: F,
) -> Response
where
    F: Fn(RequestContext, I) -> Fut,
    Fut: Future<Output = Result<Reply<O>, ApiError>>,
    O: Serialize,
{
    let Some(Extension(meta)) = meta else {
        return consumed(StatusCode::INTERNAL_SERVER_ERROR.into_response());
    };
    let limit = meta.response_limit;
    let input = match extract_json(value) {
        Ok(input) => input,
        Err(response) => return response,
    };
    if expired(&meta) {
        return consumed(StatusCode::GATEWAY_TIMEOUT.into_response());
    }
    let ctx = meta.into_context(params);
    consumed(match handler(ctx, input).await {
        Ok(reply) => encode_reply(reply, limit),
        Err(error) => error.into_response(),
    })
}

pub(super) async fn run_query_context<O, F, Fut>(
    meta: Option<Extension<RequestMeta>>,
    params: PathParams,
    handler: F,
) -> Response
where
    F: Fn(RequestContext) -> Fut,
    Fut: Future<Output = Result<Reply<O>, ApiError>>,
    O: Serialize,
{
    let Some(Extension(meta)) = meta else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let limit = meta.response_limit;
    if expired(&meta) {
        return StatusCode::GATEWAY_TIMEOUT.into_response();
    }
    let ctx = meta.into_context(params);
    match handler(ctx).await {
        Ok(reply) => encode_reply(reply, limit),
        Err(error) => error.into_response(),
    }
}

pub(super) async fn run_empty_post_context<O, F, Fut>(
    meta: Option<Extension<RequestMeta>>,
    params: PathParams,
    body: Result<Bytes, BytesRejection>,
    handler: F,
) -> Response
where
    F: Fn(RequestContext) -> Fut,
    Fut: Future<Output = Result<Reply<O>, ApiError>>,
    O: Serialize,
{
    let Some(Extension(meta)) = meta else {
        return consumed(StatusCode::INTERNAL_SERVER_ERROR.into_response());
    };
    let limit = meta.response_limit;
    match body {
        Ok(bytes) if bytes.is_empty() => {}
        Ok(_) => return consumed(StatusCode::BAD_REQUEST.into_response()),
        Err(rejection) => return rejection.status().into_response(),
    }
    if expired(&meta) {
        return consumed(StatusCode::GATEWAY_TIMEOUT.into_response());
    }
    let ctx = meta.into_context(params);
    consumed(match handler(ctx).await {
        Ok(reply) => encode_reply(reply, limit),
        Err(error) => error.into_response(),
    })
}
