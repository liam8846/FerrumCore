use super::*;

#[test]
fn reserved_routes_require_exact_method_identity_and_path() {
    for route in [
        SessionRoute::Login,
        SessionRoute::Me,
        SessionRoute::Renew,
        SessionRoute::Logout,
        SessionRoute::LogoutAll,
    ] {
        let (method, id, path) = route.contract();
        assert!(SessionRoute::allows(method, id, path));
        assert!(!SessionRoute::allows(HttpMethod::Delete, id, path));
        assert!(!SessionRoute::allows(method, "auth.other", path));
        for invalid in [
            "/api/auth/other",
            "/api/auth/{id}",
            "/api/auth/login/",
            "/api/auth/../me",
        ] {
            assert!(!SessionRoute::allows(method, id, invalid));
        }
    }
    assert!(!SessionRoute::allows(
        HttpMethod::Post,
        "auth.login",
        "/api/auth/logout"
    ));
}
