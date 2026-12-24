use crate::HttpMethod;

#[cfg(test)]
mod tests;

/// 保留的工作階段路由命名空間。方法、操作識別碼與路徑必須整組符合。
///
/// ```
/// use ferrum_http::{HttpMethod, SessionRoute};
/// assert_eq!(SessionRoute::Me.contract(), (HttpMethod::Get, "auth.me", "/api/auth/me"));
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SessionRoute {
    /// 建立工作階段。
    Login,
    /// 查詢當前身分。
    Me,
    /// 輪替目前憑證。
    Renew,
    /// 撤銷目前工作階段。
    Logout,
    /// 撤銷帳號的所有工作階段。
    LogoutAll,
}

impl SessionRoute {
    /// 回傳固定路由契約，不接受外部輸入或路徑參數。
    ///
    /// ```
    /// let (_, id, path) = ferrum_http::SessionRoute::LogoutAll.contract();
    /// assert_eq!((id, path), ("auth.logout_all", "/api/auth/logout-all"));
    /// ```
    pub const fn contract(self) -> (HttpMethod, &'static str, &'static str) {
        match self {
            Self::Login => (HttpMethod::Post, "auth.login", "/api/auth/login"),
            Self::Me => (HttpMethod::Get, "auth.me", "/api/auth/me"),
            Self::Renew => (HttpMethod::Post, "auth.renew", "/api/auth/renew"),
            Self::Logout => (HttpMethod::Post, "auth.logout", "/api/auth/logout"),
            Self::LogoutAll => (HttpMethod::Post, "auth.logout_all", "/api/auth/logout-all"),
        }
    }

    pub(crate) fn allows(method: HttpMethod, id: &str, path: &str) -> bool {
        [
            Self::Login,
            Self::Me,
            Self::Renew,
            Self::Logout,
            Self::LogoutAll,
        ]
        .into_iter()
        .any(|route| route.contract() == (method, id, path))
    }
}
