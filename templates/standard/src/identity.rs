use ferrum_http::{ApiError, Application, CookieName, CookiePolicy, Endpoint, Reply, ServerError};
use ferrum_kernel::{ModuleDescriptor, Version};

#[derive(serde::Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
struct VerifiedIdentity {
    subject: String,
}

pub(super) fn register(
    mut app: Application,
    #[cfg(feature = "openapi")] catalog: &mut ferrum_openapi::Catalog,
) -> Result<Application, ServerError> {
    for (module, id, path) in [
        ("jwt", "jwt.me", "/api/v1/jwt/me"),
        ("identity", "identity.me", "/api/v1/identity/me"),
    ] {
        let endpoint = Endpoint::get(id, path, |ctx| async move {
            let subject = ctx
                .principal()
                .ok_or_else(ApiError::unauthorized)?
                .subject()
                .to_owned();
            Ok(Reply::ok(VerifiedIdentity { subject }))
        })?;
        let endpoint = if module == "identity" {
            let name = CookieName::new("__Host-session").map_err(|_| {
                ServerError::invalid_route(
                    ferrum_http::RouteDiagnostic::new(ferrum_http::RouteIssue::InvalidCookiePolicy)
                        .with_endpoint(id)
                        .with_path(path)
                        .with_field("cookie_name"),
                )
            })?;
            endpoint
                .require_auth()
                .with_cookie_policy(CookiePolicy::default().authenticate_with(name))?
                .with_jwt_scope("identity.read")?
        } else {
            endpoint.require_scope("identity.read")?.with_jwt()?
        };
        #[cfg(feature = "openapi")]
        catalog
            .describe_get::<VerifiedIdentity>(&endpoint)
            .map_err(|_| {
                ServerError::invalid_route(
                    ferrum_http::RouteDiagnostic::new(ferrum_http::RouteIssue::InvalidContract)
                        .with_endpoint(id)
                        .with_path(path),
                )
            })?;
        app = app.register(
            ModuleDescriptor::new(
                module.parse()?,
                "身分查詢",
                Version::new(1, 0, 0),
                "驗證並查詢目前主體",
            )?,
            [endpoint],
        )?;
    }
    Ok(app)
}
