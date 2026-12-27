use ferrum_http::{
    ApiError, Application, CookieName, CookiePolicy, Endpoint, HttpMethod, Reply, ServerError,
};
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
        let endpoint = Endpoint::public_query(HttpMethod::Get, id, path, |ctx| async move {
            let subject = ctx
                .principal()
                .ok_or_else(ApiError::unauthorized)?
                .subject()
                .to_owned();
            Ok(Reply::ok(VerifiedIdentity { subject }))
        })?;
        let endpoint = if module == "identity" {
            let name = CookieName::new("__Host-session").map_err(|_| ServerError::InvalidRoute)?;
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
            .map_err(|_| ServerError::InvalidRoute)?;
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
