use axum::{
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
    pub(crate) fn from_header(value: Option<&HeaderValue>) -> Self {
        let Some(languages) = value
            .and_then(|v| v.to_str().ok())
            .filter(|v| v.len() <= 256)
        else {
            return Self::default();
        };
        let mut best = Self::default();
        let mut weight = 0.0;
        for entry in languages.split(',').take(16) {
            let trimmed = entry.trim();
            let (tag, q) = trimmed.split_once(';').unwrap_or((trimmed, "q=1"));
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
            let tag = tag.trim();
            let lang = if is_lang_tag(tag, "en") {
                Self::English
            } else if is_lang_tag(tag, "zh") {
                Self::TraditionalChinese
            } else {
                continue;
            };
            best = lang;
            weight = q_val;
        }
        best
    }

    #[cfg(test)]
    pub(crate) fn preferred(headers: &HeaderMap) -> Self {
        Self::from_header(headers.get(header::ACCEPT_LANGUAGE))
    }
}

fn is_lang_tag(tag: &str, primary: &str) -> bool {
    let bytes = tag.as_bytes();
    let p = primary.as_bytes();
    bytes
        .get(..p.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(p))
        && matches!(bytes.get(p.len()), None | Some(b'-'))
}

#[derive(Serialize)]
struct Problem<'a> {
    #[serde(rename = "type")]
    kind: String,
    title: &'static str,
    status: u16,
    code: &'static str,
    trace_id: &'a str,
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
    accept_language: Option<&HeaderValue>,
    namespace: &str,
    https: bool,
) -> Response {
    let cookies = response
        .extensions_mut()
        .remove::<crate::cookie::CookieHeaders>();
    let mut trace_buf = [0u8; 32];
    let trace_id = ids.encode_trace_id(&mut trace_buf);
    let status = response.status();
    if status.is_client_error() || status.is_server_error() {
        let language = Language::from_header(accept_language);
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
        let mut kind = String::with_capacity(namespace.len() + code.len());
        kind.push_str(namespace);
        kind.push_str(code);
        let problem = Problem {
            kind,
            title,
            status: status.as_u16(),
            code,
            trace_id,
            errors,
            truncated,
        };
        let mut body = Vec::with_capacity(256);
        response = if serde_json::to_writer(&mut body, &problem).is_ok() {
            (status, body).into_response()
        } else {
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        };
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
    apply_security_headers(headers, ids, trace_id, https);
    response
}

fn apply_security_headers(headers: &mut HeaderMap, ids: Identifiers, trace_id: &str, https: bool) {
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
    let mut request_buf = [0u8; 36];
    let request_id = ids.encode_request_id(&mut request_buf);
    if let Ok(id) = HeaderValue::from_str(request_id) {
        headers.insert("x-request-id", id);
    }
    if let Ok(trace) = HeaderValue::from_str(trace_id) {
        headers.insert("x-trace-id", trace);
    }
}
