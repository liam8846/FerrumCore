use super::{DEFAULT_RESPONSE_LIMIT, consumed, encode_reply, encode_value};
use crate::ApiError;
use crate::context::{PathParams, Reply, RequestContext, RequestMeta, SuccessStatus};
use axum::extract::rejection::JsonRejection;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use serde::Serialize;

pub(super) async fn legacy_json<I, O, F, Fut>(
    meta: Option<Extension<RequestMeta>>,
    value: Result<Json<I>, JsonRejection>,
    handler: F,
) -> Response
where
    F: Fn(I) -> Fut,
    Fut: Future<Output = Result<O, ApiError>>,
    O: Serialize,
{
    let (limit, default_status) = meta_limits(meta.as_ref());
    let input = match extract_json(value) {
        Ok(input) => input,
        Err(response) => return response,
    };
    if meta.is_some_and(|Extension(meta)| expired(&meta)) {
        return consumed(StatusCode::GATEWAY_TIMEOUT.into_response());
    }
    consumed(match handler(input).await {
        Ok(output) => encode_value(output, default_status, limit),
        Err(error) => error.into_response(),
    })
}

pub(super) async fn legacy_query<O, F, Fut>(
    meta: Option<Extension<RequestMeta>>,
    params: PathParams,
    handler: F,
) -> Response
where
    F: Fn(PathParams) -> Fut,
    Fut: Future<Output = Result<O, ApiError>>,
    O: Serialize,
{
    let (limit, default_status) = meta_limits(meta.as_ref());
    if meta.is_some_and(|Extension(meta)| expired(&meta)) {
        return StatusCode::GATEWAY_TIMEOUT.into_response();
    }
    match handler(params).await {
        Ok(output) => encode_value(output, default_status, limit),
        Err(error) => error.into_response(),
    }
}

fn expired(meta: &RequestMeta) -> bool {
    tokio::time::Instant::now() >= tokio::time::Instant::from_std(meta.lifetime.deadline())
}

fn meta_limits(meta: Option<&Extension<RequestMeta>>) -> (usize, SuccessStatus) {
    match meta {
        Some(Extension(meta)) => (meta.response_limit, meta.default_status),
        None => (DEFAULT_RESPONSE_LIMIT, SuccessStatus::Ok),
    }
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
