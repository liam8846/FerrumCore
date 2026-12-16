use ferrum_http::{AuthRequirement, SuccessStatus};
use serde_json::{Map, Value, json};
use utoipa::openapi::{
    Components, OpenApi,
    path::Operation,
    security::{HttpAuthScheme, HttpBuilder, SecurityScheme},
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
    for status in [400, 403, 404, 405, 408, 413, 415, 422, 429, 500, 503, 504] {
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

fn problem(status: u16) -> Value {
    let mut required = vec!["type", "title", "status", "code", "trace_id"];
    if status == 422 {
        required.push("errors");
    }
    json!({
        "description":"RFC 9457 問題詳情",
        "content":{"application/problem+json":{"schema":{
            "type":"object","required":required,
            "properties":{
                "type":{"type":"string","format":"uri"},
                "title":{"type":"string"},
                "status":{"type":"integer","enum":[status]},
                "code":{"type":"string"},
                "trace_id":{"type":"string","pattern":"^[0-9a-f]{32}$"},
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
    })
}

pub(super) fn encode(
    mut document: OpenApi,
    expected_paths: usize,
    expected_operations: usize,
    has_auth: bool,
) -> Result<String, ContractError> {
    if has_auth {
        let components = document.components.get_or_insert_with(Components::new);
        components.add_security_scheme(
            "bearerAuth",
            SecurityScheme::Http(HttpBuilder::new().scheme(HttpAuthScheme::Bearer).build()),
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
    let json = document.to_json().map_err(|_| ContractError::Invalid)?;
    if json.len() > 2 * 1024 * 1024 {
        return Err(ContractError::Capacity);
    }
    let value: Value = serde_json::from_str(&json).map_err(|_| ContractError::Invalid)?;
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
