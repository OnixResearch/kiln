const MULTI_USER_ALLOWED: &[(&str, &str, &str)] = &[
    ("GET", "/api/fleet/whoami", "/v1/whoami"),
    ("GET", "/api/fleet/windows", "/v1/windows"),
    (
        "GET",
        "/api/fleet/windows?machine=aspen3",
        "/v1/windows?machine=aspen3",
    ),
    (
        "GET",
        "/api/fleet/windows?machine=britton-desktop",
        "/v1/windows?machine=britton-desktop",
    ),
    (
        "GET",
        "/api/fleet/machines/aspen3/windows/w1:p1/control",
        "/v1/machines/aspen3/windows/w1:p1/control",
    ),
    (
        "POST",
        "/api/fleet/machines/aspen3/windows/w1:p1/control/acquire",
        "/v1/machines/aspen3/windows/w1:p1/control/acquire",
    ),
    (
        "POST",
        "/api/fleet/machines/aspen3/windows/t2p/control/release",
        "/v1/machines/aspen3/windows/t2p/control/release",
    ),
    (
        "GET",
        "/api/fleet/machines/aspen3/windows/w1:p1/stream",
        "/v1/machines/aspen3/windows/w1:p1/stream",
    ),
    (
        "GET",
        "/api/fleet/machines/aspen3/windows/w1:p1/stream?history=0&observe=true",
        "/v1/machines/aspen3/windows/w1:p1/stream?history=0&observe=true",
    ),
    (
        "GET",
        "/api/fleet/machines/aspen3/windows/w1:p1/stream?observe=false&history=05000",
        "/v1/machines/aspen3/windows/w1:p1/stream?history=5000&observe=false",
    ),
    (
        "GET",
        "/api/fleet/machines/aspen3/windows/w1:p1/stream?observe=true",
        "/v1/machines/aspen3/windows/w1:p1/stream?observe=true",
    ),
    ("GET", "/api/fleet/presence", "/v1/presence"),
    ("POST", "/api/fleet/presence", "/v1/presence"),
    ("GET", "/api/fleet/fairness", "/v1/fairness"),
];

const MULTI_USER_REJECTED: &[(&str, &str)] = &[
    ("POST", "/api/fleet/whoami"),
    ("GET", "/api/fleet/whoami?x=1"),
    ("POST", "/api/fleet/windows"),
    ("GET", "/api/fleet/windows?"),
    ("GET", "/api/fleet/windows?machine="),
    ("GET", "/api/fleet/windows?machine=ASPEN3"),
    ("GET", "/api/fleet/windows?machine=-bad"),
    ("GET", "/api/fleet/windows?machine=../etc"),
    ("GET", "/api/fleet/windows?machine=aspen3&extra=1"),
    ("GET", "/api/fleet/windows?machine=aspen3&machine=aspen3"),
    ("GET", "/api/fleet/windows?host=aspen3"),
    ("POST", "/api/fleet/machines/aspen3/windows/w1:p1/control"),
    (
        "GET",
        "/api/fleet/machines/aspen3/windows/w1:p1/control?x=1",
    ),
    ("GET", "/api/fleet/machines/ASPEN3/windows/w1:p1/control"),
    ("GET", "/api/fleet/machines/aspen3/windows/--help/control"),
    (
        "GET",
        "/api/fleet/machines/aspen3/windows/w1:p1/control/acquire",
    ),
    (
        "POST",
        "/api/fleet/machines/aspen3/windows/w1:p1/control/acquire?x=1",
    ),
    (
        "POST",
        "/api/fleet/machines/ASPEN3/windows/w1:p1/control/acquire",
    ),
    (
        "GET",
        "/api/fleet/machines/aspen3/windows/w1:p1/control/release",
    ),
    (
        "POST",
        "/api/fleet/machines/aspen3/windows/w1:p1/control/release?x=1",
    ),
    (
        "POST",
        "/api/fleet/machines/aspen3/windows/--bad/control/release",
    ),
    ("POST", "/api/fleet/machines/aspen3/windows/w1:p1/stream"),
    ("GET", "/api/fleet/machines/ASPEN3/windows/w1:p1/stream"),
    ("GET", "/api/fleet/machines/aspen3/windows/--bad/stream"),
    ("GET", "/api/fleet/machines/aspen3/windows/w1:p1/stream?"),
    (
        "GET",
        "/api/fleet/machines/aspen3/windows/w1:p1/stream?history=5001",
    ),
    (
        "GET",
        "/api/fleet/machines/aspen3/windows/w1:p1/stream?history=-1",
    ),
    (
        "GET",
        "/api/fleet/machines/aspen3/windows/w1:p1/stream?history=+10",
    ),
    (
        "GET",
        "/api/fleet/machines/aspen3/windows/w1:p1/stream?history=abc",
    ),
    (
        "GET",
        "/api/fleet/machines/aspen3/windows/w1:p1/stream?history=",
    ),
    (
        "GET",
        "/api/fleet/machines/aspen3/windows/w1:p1/stream?history=1&history=2",
    ),
    (
        "GET",
        "/api/fleet/machines/aspen3/windows/w1:p1/stream?observe=1",
    ),
    (
        "GET",
        "/api/fleet/machines/aspen3/windows/w1:p1/stream?observe=yes",
    ),
    (
        "GET",
        "/api/fleet/machines/aspen3/windows/w1:p1/stream?observe=true&observe=false",
    ),
    (
        "GET",
        "/api/fleet/machines/aspen3/windows/w1:p1/stream?extra=1",
    ),
    ("DELETE", "/api/fleet/presence"),
    ("GET", "/api/fleet/presence?x=1"),
    ("POST", "/api/fleet/presence?x=1"),
    ("POST", "/api/fleet/fairness"),
    ("GET", "/api/fleet/fairness?x=1"),
];

#[test]
fn multi_user_routes_are_strictly_allowlisted_and_validate_params() {
    super::super::assert_allowed(MULTI_USER_ALLOWED);
    super::super::assert_rejected(MULTI_USER_REJECTED);
}
