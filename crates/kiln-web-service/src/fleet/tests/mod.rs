mod batch;
mod cache;
mod http;
mod httpextra;
mod mergetrain;
mod routes;
mod windows;

pub(super) const ID: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

pub(super) fn profile(address: std::net::SocketAddr) -> super::FleetProfile {
    super::FleetProfile {
        schema: super::FLEET_PROFILE_SCHEMA.into(),
        address: address.to_string(),
        timeout_ms: 1_000,
        max_response_bytes: super::MIN_FLEET_RESPONSE_BYTES,
    }
}

pub(super) fn assert_allowed(cases: &[(&str, &str, &str)]) {
    for &(method, target, expected) in cases {
        assert_eq!(
            super::upstream_path(method, target).as_deref(),
            Some(expected),
            "{method} {target}"
        );
    }
}

pub(super) fn assert_rejected(cases: &[(&str, &str)]) {
    for &(method, target) in cases {
        assert_eq!(
            super::upstream_path(method, target),
            None,
            "expected reject for {method} {target:?}"
        );
    }
}
