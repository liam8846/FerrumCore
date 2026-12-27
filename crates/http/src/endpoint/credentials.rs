use super::Endpoint;
#[cfg(feature = "jwt")]
use super::{AuthRequirement, HttpMethod, ServerError};
impl Endpoint {
    /// 明確接受 JWT。已指定認證 Cookie 的唯讀端點可擇一，混合憑證一律拒絕。
    /// 未指定驗證需求、公開或保留的工作階段路由不得使用。
    ///
    /// ```
    /// # fn main()->Result<(),ferrum_http::ServerError> {
    /// use ferrum_http::{Endpoint, Reply};
    /// let route=Endpoint::get("demo.read","/api/v1/demo",|_|async{Ok(Reply::ok(1u8))})?
    ///     .require_auth().with_jwt()?;
    /// assert!(route.accepts_jwt());
    /// # Ok(()) }
    /// ```
    #[cfg(feature = "jwt")]
    pub fn with_jwt(mut self) -> Result<Self, ServerError> {
        if self.accepts_jwt()
            || self.auth == AuthRequirement::Public
            || self.path.starts_with("/api/auth/")
            || self.cookies.as_ref().is_some_and(|p| {
                self.method != HttpMethod::Get || p.credential().is_none() || p.can_write()
            })
        {
            return Err(super::route_error(
                crate::RouteIssue::InvalidJwtPolicy,
                self.id,
                self.path,
            ));
        }
        self.jwt = Some(AuthRequirement::Authenticated);
        Ok(self)
    }

    /// 接受 JWT，並為使用 JWT 的請求加上必要範圍。既有共用需求仍須滿足。
    /// 範圍無效或端點不適用時拒絕登錄。使用工作階段時只適用共用需求。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_http::ServerError> {
    /// use ferrum_http::{AuthRequirement, Endpoint, Reply};
    /// let route=Endpoint::get("demo.read","/api/v1/demo",|_|async{Ok(Reply::ok(1u8))})?
    ///     .require_auth().with_jwt_scope("identity.read")?;
    /// assert_eq!(route.jwt_requirement(),Some(AuthRequirement::Scope("identity.read")));
    /// assert_eq!(route.auth(),AuthRequirement::Authenticated);
    /// # Ok(()) }
    /// ```
    #[cfg(feature = "jwt")]
    pub fn with_jwt_scope(self, scope: &'static str) -> Result<Self, ServerError> {
        if !super::valid_scope(scope) {
            return Err(super::route_error(
                crate::RouteIssue::InvalidScope,
                self.id,
                self.path,
            ));
        }
        let mut endpoint = self.with_jwt()?;
        endpoint.jwt = Some(AuthRequirement::Scope(scope));
        Ok(endpoint)
    }

    /// 取得使用 JWT 時的額外驗證需求。未啟用此認證方式回傳 `None`。
    pub fn jwt_requirement(&self) -> Option<crate::AuthRequirement> {
        self.jwt
    }

    /// 端點是否明確接受 JWT。未編入時固定為否。
    pub fn accepts_jwt(&self) -> bool {
        self.jwt.is_some()
    }
}
