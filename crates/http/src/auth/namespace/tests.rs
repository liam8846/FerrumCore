use super::*;
use proptest::prelude::*;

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

proptest! {
    #[test]
    fn auth_prefix_does_not_reserve_other_operation_or_versioned_path(
        suffix in any::<u32>(),
    ) {
        let other_id = format!("auth.order_{suffix}");
        let other_path = format!("/api/v1/orders/{suffix}");
        for route in [SessionRoute::Login, SessionRoute::Me, SessionRoute::Renew, SessionRoute::Logout, SessionRoute::LogoutAll] {
            let (method, id, path) = route.contract();
            prop_assert!(!SessionRoute::allows(method, &other_id, path));
            prop_assert!(!SessionRoute::allows(method, id, &other_path));
            prop_assert!(!SessionRoute::allows(method, &other_id, &other_path));
        }
    }
}
