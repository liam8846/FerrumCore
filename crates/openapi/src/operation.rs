use std::collections::BTreeSet;

use ferrum_http::{AuthRequirement, CookieName, Endpoint, HttpMethod, SuccessStatus};
use serde_json::{Map, Value, json};
use utoipa::openapi::{
    Components, OpenApi,
    path::Operation,
    security::{ApiKey, ApiKeyValue, HttpAuthScheme, HttpBuilder, SecurityScheme},
};

use crate::ContractError;

#[cfg(test)]
mod tests;

pub(super) fn json_body(
    id: &str,
    path: &str,
    input: &str,
    output: &str,
    status: SuccessStatus,
    auth: AuthRequirement,
) -> Result<Operation, ContractError> {
    let mut map = base_operation(id, path, output, status, auth);
    map.insert(
        "requestBody".to_owned(),
        json!({
            "required": true,
            "content": {"application/json": {"schema": reference(input)}}
        }),
    );
    serde_json::from_value(Value::Object(map)).map_err(|_| ContractError::Invalid)
}

pub(super) fn read_only(
    id: &str,
    path: &str,
    output: &str,
    status: SuccessStatus,
    auth: AuthRequirement,
) -> Result<Operation, ContractError> {
    let map = base_operation(id, path, output, status, auth);
    serde_json::from_value(Value::Object(map)).map_err(|_| ContractError::Invalid)
}

fn base_operation(
    id: &str,
    path: &str,
    output: &str,
    status: SuccessStatus,
    auth: AuthRequirement,
) -> Map<String, Value> {
    let mut responses = Map::new();
    let success_value = if status == SuccessStatus::NoContent {
        json!({ "description": "已完成操作（無內容）" })
    } else {
        json!({
            "description": "已完成操作",
            "content": {"application/json": {"schema": reference(output)}}
        })
    };
    responses.insert(status.as_u16().to_string(), success_value);
    if auth != AuthRequirement::Public {
        responses.insert("401".to_owned(), problem(401));
    }
    for status in [
        400, 403, 404, 405, 408, 413, 415, 422, 429, 500, 502, 503, 504,
    ] {
        responses.insert(status.to_string(), problem(status));
    }
    let mut map = Map::new();
    map.insert("operationId".to_owned(), json!(id));
    let security = if auth == AuthRequirement::Public {
        json!([])
    } else {
        json!([{"bearerAuth": []}])
    };
    map.insert("security".to_owned(), security);
    let params = path_parameters(path);
    if !params.is_empty() {
        map.insert("parameters".to_owned(), Value::Array(params));
    }
    map.insert("responses".to_owned(), Value::Object(responses));
    map
}

fn path_parameters(path: &str) -> Vec<Value> {
    path.split('/')
        .filter_map(|segment| segment.strip_prefix('{')?.strip_suffix('}'))
        .map(|name| {
            json!({
                "name": name,
                "in": "path",
                "required": true,
                "schema": {"type": "string"}
            })
        })
        .collect()
}

fn reference(model: &str) -> Value {
    json!({"$ref":format!("#/components/schemas/{model}")})
}

pub(super) fn problem(status: u16) -> Value {
    let mut required = vec!["type", "title", "status", "code", "trace_id"];
    if status == 422 {
        required.push("errors");
    }
    let mut response = json!({
        "description":"RFC 9457 問題詳情",
        "content":{"application/problem+json":{"schema":{
            "type":"object","required":required,
            "properties":{
                "type":{"type":"string","format":"uri"},
                "title":{"type":"string"},
                "status":{"type":"integer","enum":[status]},
                "code":{"type":"string"},
                "trace_id":{"type":"string","pattern":"^([0-9a-f]{32}|[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})$"},
                "errors":{"type":"array","minItems":1,"maxItems":16,"items":{
                    "type":"object","required":["path","code"],
                    "properties":{
                        "path":{"type":"string","maxLength":128},
                        "code":{"type":"string","enum":["validation.required","validation.invalid_structure","validation.invalid"]}
                    }
                }},
                "truncated":{"type":"boolean"}
            }
        }}}
    });
    if status == 429
        && let Some(fields) = response.as_object_mut()
    {
        fields.insert(
            "headers".into(),
            json!({"Retry-After":{
                "description":"重試前至少等待的秒數。","schema":{"type":"integer","minimum":0}
            }}),
        );
    }
    response
}

pub(super) fn for_endpoint(
    operation: &Operation,
    endpoint: &Endpoint,
) -> Result<Operation, ContractError> {
    if endpoint.cookie_policy().is_none() && !endpoint.accepts_jwt() {
        return Ok(operation.clone());
    }
    let mut operation = serde_json::to_value(operation).map_err(|_| ContractError::Invalid)?;
    let operation_fields = operation.as_object_mut().ok_or(ContractError::Invalid)?;
    if let Some(extra) = endpoint.jwt_requirement() {
        let scopes: BTreeSet<_> = [endpoint.auth(), extra]
            .into_iter()
            .filter_map(|requirement| match requirement {
                AuthRequirement::Scope(name) => Some(name),
                _ => None,
            })
            .collect();
        operation_fields.insert("x-jwt-required-scopes".into(), json!(scopes));
    }
    let Some(policy) = endpoint.cookie_policy() else {
        return serde_json::from_value(operation).map_err(|_| ContractError::Invalid);
    };
    if let Some(name) = policy.credential() {
        let mut security = Map::new();
        security.insert(cookie_scheme(name), json!([]));
        operation_fields.insert(
            "security".into(),
            if endpoint.accepts_jwt() {
                json!([security,{"bearerAuth":[]}])
            } else {
                json!([security])
            },
        );
    }
    if endpoint.method() != HttpMethod::Get {
        let parameters = operation_fields
            .entry("parameters")
            .or_insert_with(|| json!([]));
        let parameters = parameters.as_array_mut().ok_or(ContractError::Invalid)?;
        parameters.push(json!({
            "name": "X-CSRF-Protection",
            "in": "header",
            "description": "非安全方法須同時提供核准的 Origin 與此標頭。",
            "required": true,
            "schema": {"type": "string", "enum": ["1"]}
        }));
    }
    if policy.credential().is_some() || policy.can_write() {
        let responses = operation_fields
            .get_mut("responses")
            .and_then(Value::as_object_mut)
            .ok_or(ContractError::Invalid)?;
        for (status, response) in responses {
            let fields = response.as_object_mut().ok_or(ContractError::Invalid)?;
            let headers = fields
                .entry("headers")
                .or_insert_with(|| json!({}))
                .as_object_mut()
                .ok_or(ContractError::Invalid)?;
            headers.extend(cookie_response_headers(status, policy.can_write()));
        }
    }
    serde_json::from_value(operation).map_err(|_| ContractError::Invalid)
}

fn cookie_response_headers(status: &str, writable: bool) -> Map<String, Value> {
    let mut headers = Map::new();
    headers.insert(
        "Cache-Control".into(),
        json!({
            "description": "禁止儲存此回應。",
            "schema": {"type": "string", "enum": ["no-store"]}
        }),
    );
    if writable && (status.starts_with('2') || status.starts_with('4')) {
        let description = if status.starts_with('2') {
            "每個簽發或清除操作各送出一筆欄位，可同時送出多筆。"
        } else {
            "應用的 4xx 回應可清除 Cookie，每個清除操作各送出一筆欄位。"
        };
        headers.insert(
            "Set-Cookie".into(),
            json!({"description": description, "schema": {"type": "string"}}),
        );
    }
    headers
}

fn cookie_scheme(name: &CookieName) -> String {
    format!("cookieAuth_{}", name.as_str())
}

pub(super) fn encode(
    mut document: OpenApi,
    expected_paths: usize,
    expected_operations: usize,
    has_bearer: bool,
    cookies: BTreeSet<&CookieName>,
) -> Result<String, ContractError> {
    if has_bearer {
        let components = document.components.get_or_insert_with(Components::new);
        components.add_security_scheme(
            "bearerAuth",
            SecurityScheme::Http(HttpBuilder::new().scheme(HttpAuthScheme::Bearer).build()),
        );
    }
    for name in cookies {
        document
            .components
            .get_or_insert_with(Components::new)
            .add_security_scheme(
                cookie_scheme(name),
                SecurityScheme::ApiKey(ApiKey::Cookie(ApiKeyValue::new(name.as_str()))),
            );
    }
    let ops: usize = document
        .paths
        .paths
        .values()
        .map(|item| {
            [
                &item.get,
                &item.post,
                &item.put,
                &item.patch,
                &item.delete,
                &item.options,
                &item.head,
                &item.trace,
            ]
            .into_iter()
            .filter(|op| op.is_some())
            .count()
        })
        .sum();
    if document.paths.paths.len() != expected_paths || ops != expected_operations {
        return Err(ContractError::Mismatch);
    }
    let mut value = serde_json::to_value(document).map_err(|_| ContractError::Invalid)?;
    require_retry_header(&mut value)?;
    let json = serde_json::to_string(&value).map_err(|_| ContractError::Invalid)?;
    if json.len() > 2 * 1024 * 1024 {
        return Err(ContractError::Capacity);
    }
    if !value
        .get("openapi")
        .and_then(Value::as_str)
        .is_some_and(|v| v.starts_with("3.1."))
        || !resolves(&value, &value)
    {
        return Err(ContractError::Invalid);
    }
    Ok(json)
}

/// 補上 utoipa 的 Header 型別未保留的必填欄位。
fn require_retry_header(document: &mut Value) -> Result<(), ContractError> {
    let paths = document
        .get_mut("paths")
        .and_then(Value::as_object_mut)
        .ok_or(ContractError::Invalid)?;
    for item in paths.values_mut() {
        let operations = item.as_object_mut().ok_or(ContractError::Invalid)?;
        for operation in operations.values_mut() {
            if let Some(response) = operation.pointer_mut("/responses/429") {
                let header = response
                    .pointer_mut("/headers/Retry-After")
                    .and_then(Value::as_object_mut)
                    .ok_or(ContractError::Invalid)?;
                header.insert("required".into(), Value::Bool(true));
            }
        }
    }
    Ok(())
}

fn resolves(root: &Value, node: &Value) -> bool {
    match node {
        Value::Object(fields) => fields.iter().all(|(name, value)| {
            if name != "$ref" {
                return resolves(root, value);
            }
            value
                .as_str()
                .and_then(|reference| reference.strip_prefix("#/components/schemas/"))
                .is_some_and(|key| {
                    root.pointer("/components/schemas")
                        .and_then(|all| all.get(key))
                        .is_some()
                })
        }),
        Value::Array(values) => values.iter().all(|value| resolves(root, value)),
        _ => true,
    }
}
