use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Instant;

mod source;
#[cfg(test)]
mod tests;

fn isolated(command: &mut Command) {
    for (key, _) in std::env::vars_os() {
        let name = key.to_string_lossy().to_ascii_uppercase();
        if name.starts_with("FERRUM_") && name != "FERRUM_BENCHMARK_TREE" {
            command.env_remove(key);
        }
    }
}

fn binary(name: &str) -> OsString {
    let mut file = OsString::from(name);
    file.push(std::env::consts::EXE_SUFFIX);
    file
}

fn build(root: &Path, folder: &str, flags: &[&str]) -> io::Result<bool> {
    let mut command = Command::new("cargo");
    command
        .current_dir(root)
        .args([
            "build",
            "--locked",
            "-p",
            "ferrumcore-server",
            "--target-dir",
            folder,
        ])
        .args(flags)
        .stdout(Stdio::inherit());
    isolated(&mut command);
    Ok(command.status()?.success())
}

pub(super) fn fingerprint(root: &Path) -> io::Result<String> {
    source::fingerprint(root)
}

pub(super) fn build_inputs(root: &Path) -> io::Result<String> {
    source::overrides(root)
}

pub(super) fn benchmark(root: &Path, mode: &str) -> io::Result<bool> {
    let source = fingerprint(root)?;
    let start = Instant::now();
    if !build(
        root,
        "target/measurement",
        &[
            "--release",
            "--features",
            "example,openapi,metrics",
            "--example",
            "measurement",
        ],
    )? {
        return Ok(false);
    }
    let dir = root.join("target/measurement/release/examples");
    let executable = dir.join(binary("measurement"));
    let identity = source::executable(root, &executable)?;
    let overrides = build_inputs(root)?;
    let mut command = Command::new(&executable);
    if mode != "benchmark" {
        command.arg(format!("--{mode}"));
    }
    isolated(&mut command);
    let output = command
        .current_dir(root)
        .env("FERRUM_MEASUREMENT_SOURCE", &source)
        .env("FERRUM_MEASUREMENT_BINARY", &identity)
        .env("FERRUM_MEASUREMENT_OVERRIDES", &overrides)
        .env(
            "FERRUM_MEASUREMENT_BUILD_MS",
            start.elapsed().as_millis().to_string(),
        )
        .output()?;
    io::stderr().write_all(&output.stdout)?;
    io::stderr().write_all(&output.stderr)?;
    Ok(output.status.success()
        && fingerprint(root)? == source
        && source::executable(root, &executable)? == identity
        && build_inputs(root)? == overrides)
}

pub(super) fn contracts(root: &Path) -> io::Result<bool> {
    if !verify_cookie_contracts(root)?
        || !build(root, "target", &["--features", "example,auth,openapi"])?
    {
        return Ok(false);
    }
    let folder = root.join("target/contracts");
    fs::create_dir_all(&folder)?;
    for (label, enabled) in [("default", false), ("example", true)] {
        let mut command = Command::new(root.join("target/debug").join(binary("ferrumcore-server")));
        isolated(&mut command);
        let output = command
            .current_dir(root)
            .arg("--openapi")
            .env("FERRUM__MODULES__EXAMPLE__ENABLED", enabled.to_string())
            .output()?;
        if !output.status.success() {
            io::stderr().write_all(&output.stderr)?;
            return Ok(false);
        }
        let json = std::str::from_utf8(&output.stdout).map_err(io::Error::other)?;
        if !matches_contract(json, enabled) {
            return Err(io::Error::other("FC-DOC-001 靜態契約與啟用組合不符"));
        }
        let path = folder.join(format!("{}-{label}.json", env!("CARGO_PKG_VERSION")));
        fs::write(path, &output.stdout)?;
    }
    auth_contract(root, &folder)
}

fn auth_contract(root: &Path, folder: &Path) -> io::Result<bool> {
    let work = folder.join("auth");
    fs::create_dir_all(work.join("config"))?;
    let settings = format!(
        "version=1\n[http]\ncookies_enabled=true\ntrusted_proxies=['127.0.0.1/32']\n[modules.auth]\nenabled=true\nconcurrency=2\nblocked_sha256=['{}']\n[modules.example]\nenabled=true\n",
        "0".repeat(64)
    );
    fs::write(work.join("config/default.toml"), settings)?;
    let mut command = Command::new(root.join("target/debug").join(binary("ferrumcore-server")));
    isolated(&mut command);
    let output = command.current_dir(work).arg("--openapi").output()?;
    if !output.status.success() {
        io::stderr().write_all(&output.stderr)?;
        return Ok(false);
    }
    let doc: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    let paths = doc
        .get("paths")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| io::Error::other("缺少操作"))?;
    if paths.len() != 6
        || !paths.contains_key("/api/v1/greet")
        || doc.pointer("/components/securitySchemes/cookieAuth___Host-session")
            != Some(&serde_json::json!({"type":"apiKey","in":"cookie","name":"__Host-session"}))
    {
        return Ok(false);
    }
    for action in ["login", "renew", "me", "logout", "logout-all"] {
        let method = if action == "me" { "get" } else { "post" };
        let operation = paths
            .get(&format!("/api/auth/{action}"))
            .and_then(|path| path.get(method))
            .ok_or_else(|| io::Error::other("缺少認證端點"))?;
        if !auth_operation(operation, action) {
            return Ok(false);
        }
    }
    fs::write(
        folder.join(format!("{}-auth.json", env!("CARGO_PKG_VERSION"))),
        output.stdout,
    )?;
    Ok(true)
}

fn verify_cookie_contracts(root: &Path) -> io::Result<bool> {
    let mut command = Command::new("cargo");
    isolated(&mut command);
    let output = command
        .current_dir(root)
        .args([
            "test",
            "--locked",
            "-p",
            "ferrumcore-openapi",
            "--lib",
            "catalog::tests::cookie_session_contract_matches_active_operation_policies",
            "--",
            "--exact",
            "--color=never",
        ])
        .stderr(Stdio::inherit())
        .output()?;
    io::stderr().write_all(&output.stdout)?;
    let report = std::str::from_utf8(&output.stdout).map_err(io::Error::other)?;
    Ok(output.status.success()
        && report
            .lines()
            .any(|line| line.starts_with("test result: ok. 1 passed; 0 failed; 0 ignored;")))
}

fn matches_contract(doc: &str, enabled: bool) -> bool {
    use serde_json::Value;
    let Ok(root) = serde_json::from_str::<Value>(doc) else {
        return false;
    };
    let Some(paths) = root.get("paths").and_then(Value::as_object) else {
        return false;
    };
    if root.get("openapi").and_then(Value::as_str) != Some("3.1.0")
        || root.to_string().contains("/health/")
    {
        return false;
    }
    if !enabled {
        return paths.is_empty()
            && root.get("components").is_none()
            && !root.to_string().contains("example.greet");
    }
    let Some(route) = paths.get("/api/v1/greet").and_then(Value::as_object) else {
        return false;
    };
    let Some(post) = route.get("post") else {
        return false;
    };
    paths.len() == 1
        && route.len() == 1
        && post.get("operationId").and_then(Value::as_str) == Some("example.greet")
        && post
            .pointer("/requestBody/required")
            .and_then(Value::as_bool)
            == Some(true)
        && post
            .pointer("/requestBody/content/application~1json/schema/$ref")
            .and_then(Value::as_str)
            == Some("#/components/schemas/Input")
        && post
            .pointer("/responses/200/content/application~1json/schema/$ref")
            .and_then(Value::as_str)
            == Some("#/components/schemas/Greeting")
        && ["Input", "Greeting"].iter().all(|name| {
            root.pointer(&format!("/components/schemas/{name}"))
                .is_some_and(Value::is_object)
        })
        && post.get("responses").is_some_and(problem_responses)
}

const TRACE_PATTERN: &str =
    "^([0-9a-f]{32}|[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})$";

fn auth_operation(op: &serde_json::Value, action: &str) -> bool {
    use serde_json::{Value, json};
    let Some(responses) = op.get("responses") else {
        return false;
    };
    let protected = matches!(action, "me" | "renew" | "logout-all");
    let security = if protected {
        json!([{"cookieAuth___Host-session":[]}])
    } else {
        json!([])
    };
    if op.get("security") != Some(&security)
        || !problem_responses(responses)
        || responses.pointer("/200/headers/Cache-Control/schema/enum") != Some(&json!(["no-store"]))
        || (if action == "logout" {
            responses.get("401").is_some()
        } else {
            !problem_schema(responses, 401)
        })
    {
        return false;
    }
    if action == "me" {
        return responses.pointer("/200/headers/Set-Cookie").is_none();
    }
    responses.pointer("/200/headers/Set-Cookie/schema/type") == Some(&json!("string"))
        && op
            .get("parameters")
            .and_then(Value::as_array)
            .is_some_and(|headers| {
                headers.iter().any(|h| {
                    h.get("name") == Some(&json!("X-CSRF-Protection"))
                        && h.get("in") == Some(&json!("header"))
                        && h.get("required") == Some(&Value::Bool(true))
                        && h.pointer("/schema/type") == Some(&json!("string"))
                        && h.pointer("/schema/enum") == Some(&json!(["1"]))
                })
            })
}

fn problem_responses(responses: &serde_json::Value) -> bool {
    [
        400, 403, 404, 405, 408, 413, 415, 422, 429, 500, 502, 503, 504,
    ]
    .into_iter()
    .all(|status| problem_schema(responses, status))
}

fn problem_schema(responses: &serde_json::Value, status: u16) -> bool {
    use serde_json::{Value, json};
    let Some(schema) = responses.pointer(&format!(
        "/{status}/content/application~1problem+json/schema"
    )) else {
        return false;
    };
    let Some(required) = schema.get("required").and_then(Value::as_array) else {
        return false;
    };
    if status == 429
        && (responses.pointer("/429/headers/Retry-After/required") != Some(&Value::Bool(true))
            || responses.pointer("/429/headers/Retry-After/schema")
                != Some(&json!({"type":"integer","minimum":0})))
    {
        return false;
    }
    schema.get("type") == Some(&json!("object"))
        && schema.pointer("/properties/status/enum") == Some(&json!([status]))
        && schema.pointer("/properties/trace_id/pattern") == Some(&json!(TRACE_PATTERN))
        && schema.pointer("/properties/type/format") == Some(&json!("uri"))
        && ["type", "title", "status", "code", "trace_id"]
            .iter()
            .all(|name| {
                let kind = if *name == "status" {
                    "integer"
                } else {
                    "string"
                };
                required.contains(&json!(name))
                    && schema.pointer(&format!("/properties/{name}/type")) == Some(&json!(kind))
            })
        && (status != 422 || (required.contains(&json!("errors")) && validation_items(schema)))
}

fn validation_items(schema: &serde_json::Value) -> bool {
    use serde_json::json;
    let Some(errors) = schema.pointer("/properties/errors") else {
        return false;
    };
    errors.get("type") == Some(&json!("array"))
        && errors.get("minItems") == Some(&json!(1))
        && errors.get("maxItems") == Some(&json!(16))
        && errors.pointer("/items/type") == Some(&json!("object"))
        && errors.pointer("/items/required") == Some(&json!(["path", "code"]))
        && errors.pointer("/items/properties/path")
            == Some(&json!({"type":"string","maxLength":128}))
        && errors.pointer("/items/properties/code")
            == Some(
                &json!({"type":"string","enum":["validation.required","validation.invalid_structure","validation.invalid"]}),
            )
}
