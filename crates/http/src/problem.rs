use axum::{
    Json,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use ferrum_observability::Identifiers;
use ferrum_validation::ValidationErrors;
use serde::Serialize;

use crate::ApiError;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Default, Eq, PartialEq, Debug)]
pub(crate) enum Language {
    #[default]
    TraditionalChinese,
    English,
}

impl Language {
    pub(crate) fn preferred(headers: &HeaderMap) -> Self {
        let Some(languages) = headers
            .get(header::ACCEPT_LANGUAGE)
            .and_then(|v| v.to_str().ok())
            .filter(|v| v.len() <= 256)
        else {
            return Self::default();
        };
        let mut best = Self::default();
        let mut weight = 0.0;
        for entry in languages.split(',').take(16) {
            let (tag, q) = entry
                .trim()
                .split_once(';')
                .unwrap_or((entry.trim(), "q=1"));
            let q_trimmed = q.trim();
            let Some(q_val) = q_trimmed
                .strip_prefix("q=")
                .or_else(|| q_trimmed.strip_prefix("Q="))
                .and_then(|v| v.parse::<f32>().ok())
            else {
                continue;
            };
            if !(q_val > weight && q_val <= 1.0) {
                continue;
            }
            let lower = tag.trim().to_ascii_lowercase();
            let lang = if lower == "en" || lower.starts_with("en-") {
                Self::English
            } else if lower == "zh" || lower.starts_with("zh-") {
                Self::TraditionalChinese
            } else {
                continue;
            };
            best = lang;
            weight = q_val;
        }
        best
    }
}

#[derive(Serialize)]
struct Problem {
    #[serde(rename = "type")]
    kind: String,
    title: &'static str,
    status: u16,
    code: &'static str,
    trace_id: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    errors: Vec<Field>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    truncated: bool,
}

#[derive(Serialize)]
struct Field {
    path: &'static str,
    code: &'static str,
}

fn description(status: StatusCode) -> (&'static str, &'static str, &'static str) {
    match status {
        StatusCode::BAD_REQUEST => ("http.invalid_request", "請求格式無效", "Invalid request"),
        StatusCode::UNAUTHORIZED => ("http.unauthorized", "未經身分驗證", "Unauthorized"),
        StatusCode::FORBIDDEN => ("http.forbidden", "拒絕存取", "Forbidden"),
        StatusCode::NOT_FOUND => ("http.not_found", "找不到資源", "Not found"),
        StatusCode::METHOD_NOT_ALLOWED => (
            "http.method_not_allowed",
            "不支援此方法",
            "Method not allowed",
        ),
        StatusCode::REQUEST_TIMEOUT => ("http.request_timeout", "請求逾時", "Request timed out"),
        StatusCode::CONFLICT => ("http.conflict", "資源狀態衝突", "Conflict"),
        StatusCode::PRECONDITION_FAILED => (
            "http.precondition_failed",
            "未滿足前置條件",
            "Precondition failed",
        ),
        StatusCode::PAYLOAD_TOO_LARGE => {
            ("http.body_too_large", "請求內容過大", "Content too large")
        }
        StatusCode::UNSUPPORTED_MEDIA_TYPE => (
            "http.unsupported_media_type",
            "不支援的媒體類型",
            "Unsupported media type",
        ),
        StatusCode::UNPROCESSABLE_ENTITY => {
            ("validation.failed", "輸入未通過驗證", "Validation failed")
        }
        StatusCode::TOO_MANY_REQUESTS => ("http.rate_limited", "請求過於頻繁", "Too many requests"),
        StatusCode::SERVICE_UNAVAILABLE => (
            "http.unavailable",
            "服務暫時無法使用",
            "Service unavailable",
        ),
        StatusCode::GATEWAY_TIMEOUT => ("http.timeout", "操作逾時", "Operation timed out"),
        _ => ("http.internal", "服務發生錯誤", "Internal error"),
    }
}

fn fields(response: &mut Response) -> (Vec<Field>, bool) {
    if let Some(report) = response.extensions_mut().remove::<ValidationErrors>() {
        let fields = report
            .fields()
            .iter()
            .map(|error| Field {
                path: error.path(),
                code: match error.code().as_str() {
                    public @ ("validation.required"
                    | "validation.invalid_structure"
                    | "validation.invalid") => public,
                    _ => "validation.invalid",
                },
            })
            .collect();
        return (fields, report.truncated());
    }
    if response.status() == StatusCode::UNPROCESSABLE_ENTITY {
        return (
            vec![Field {
                path: "$",
                code: "validation.invalid_structure",
            }],
            false,
        );
    }
    (Vec::new(), false)
}

fn preserved_headers(headers: &HeaderMap) -> Vec<(header::HeaderName, HeaderValue)> {
    let mut kept = Vec::new();
    for name in [
        header::ALLOW,
        header::RETRY_AFTER,
        header::WWW_AUTHENTICATE,
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        header::VARY,
    ] {
        kept.extend(
            headers
                .get_all(&name)
                .iter()
                .map(|value| (name.clone(), value.clone())),
        );
    }
    kept
}

pub(crate) fn finalize(
    mut response: Response,
    ids: Identifiers,
    language: Language,
    namespace: &str,
    https: bool,
) -> Response {
    let cookies = response
        .extensions_mut()
        .remove::<crate::cookie::CookieHeaders>();
    let status = response.status();
    if status.is_client_error() || status.is_server_error() {
        let kept = preserved_headers(response.headers());
        let custom_code = response
            .extensions_mut()
            .remove::<ApiError>()
            .map(|err| err.code().as_str());
        let (default_code, zh, en) = description(status);
        let code = custom_code.unwrap_or(default_code);
        let (errors, truncated) = fields(&mut response);
        let (title, locale) = match language {
            Language::English => (en, "en"),
            Language::TraditionalChinese => (zh, "zh-TW"),
        };
        let problem = Problem {
            kind: format!("{namespace}{code}"),
            title,
            status: status.as_u16(),
            code,
            trace_id: ids.trace_id(),
            errors,
            truncated,
        };
        response = (status, Json(problem)).into_response();
        let headers = response.headers_mut();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/problem+json"),
        );
        headers.insert(header::CONTENT_LANGUAGE, HeaderValue::from_static(locale));
        headers.insert(header::VARY, HeaderValue::from_static("Accept-Language"));
        for (name, value) in kept {
            headers.append(name, value);
        }
    }
    let headers = response.headers_mut();
    headers.remove(header::SET_COOKIE);
    if let Some(cookies) = cookies {
        for value in cookies.0 {
            headers.append(header::SET_COOKIE, value);
        }
    }
    apply_security_headers(headers, ids, https);
    response
}

fn apply_security_headers(headers: &mut HeaderMap, ids: Identifiers, https: bool) {
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if https {
        headers.insert(
            header::STRICT_TRANSPORT_SECURITY,
            HeaderValue::from_static("max-age=63072000; includeSubDomains"),
        );
    }
    if let Ok(id) = HeaderValue::from_str(&ids.request_id()) {
        headers.insert("x-request-id", id);
    }
    if let Ok(trace) = HeaderValue::from_str(&ids.trace_id()) {
        headers.insert("x-trace-id", trace);
    }
}
