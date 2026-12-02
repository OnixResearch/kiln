mod control;

const CAPTURE_REJECTED: &[(&str, &str)] = &[
    ("GET", "/api/fleet/machines/aspen3/windows/w1:p1/capture"),
    ("POST", "/api/fleet/machines/aspen3/windows"),
    ("GET", "/api/fleet/machines/aspen3/windows?source=local"),
    ("POST", "/api/fleet/machines/aspen3/windows/w1%3Ap1/capture"),
    ("POST", "/api/fleet/machines/aspen3/windows/--help/capture"),
    (
        "POST",
        "/api/fleet/machines/aspen3/windows/w1:p1/capture?lines=1&lines=2",
    ),
    (
        "POST",
        "/api/fleet/machines/aspen3/windows/w1:p1/capture?lines=1001",
    ),
    ("GET", "/api/fleet/machines/../windows"),
    (
        "GET",
        "/api/fleet/machines/aspen3/windows/w1:p1/capture?format=ansi&source=visible",
    ),
    (
        "POST",
        "/api/fleet/machines/aspen3/windows/w1:p1/capture?format=ansi",
    ),
    (
        "POST",
        "/api/fleet/machines/aspen3/windows/w1:p1/capture?source=visible",
    ),
    (
        "POST",
        "/api/fleet/machines/aspen3/windows/w1:p1/capture?format=text&source=visible",
    ),
    (
        "POST",
        "/api/fleet/machines/aspen3/windows/w1:p1/capture?format=ansi&source=recent",
    ),
    (
        "POST",
        "/api/fleet/machines/aspen3/windows/w1:p1/capture?format=html&source=visible",
    ),
    (
        "POST",
        "/api/fleet/machines/aspen3/windows/w1:p1/capture?format=ansi&source=visible&raw=1",
    ),
    (
        "POST",
        "/api/fleet/machines/aspen3/windows/w1:p1/capture?format=ansi&format=ansi&source=visible",
    ),
    (
        "POST",
        "/api/fleet/machines/aspen3/windows/w1:p1/capture?format=ansi&source=visible&",
    ),
];

const STATIC_REJECTED: &[(&str, &str)] = &[
    ("POST", "/api/fleet/machines"),
    ("POST", "/api/fleet/health?x=1"),
    ("POST", "/api/fleet/claims/../health"),
    ("POST", "/api/fleet/claims/not-an-identity/renew"),
    ("POST", "/api/fleet/attempts/0123/handoff"),
    ("POST", "/api/fleet/admin"),
    ("POST", "/api/inventory"),
    ("DELETE", "/api/fleet/claims"),
    ("POST", "/api/fleet/health"),
    ("POST", "/api/fleet/metrics"),
    ("PUT", "/api/fleet/metrics"),
    ("DELETE", "/api/fleet/metrics"),
    ("POST", "/api/fleet/version"),
    ("DELETE", "/api/fleet/version"),
    ("GET", "/api/fleet/metrics/"),
    ("GET", "/api/fleet/metrics/extra"),
    ("GET", "/api/fleet/version/extra"),
    ("GET", "/api/fleet/metrics?x=1"),
    ("GET", "/api/fleet/metrics?"),
    ("GET", "/api/fleet/version?x=1"),
    ("GET", "/api/fleet/metrics#frag"),
    ("GET", "/api/fleet/version#frag"),
    ("GET", "/api/fleet/metrics/../claims"),
    ("GET", "/api/fleet/../metrics"),
    ("GET", "/api/fleet/%2e%2e/metrics"),
    ("GET", "/api/fleet/metrics%2f.."),
    ("GET", "/api/fleet/metrics%3fx=1"),
    ("GET", "/api/fleet/metrics\r\n"),
    ("GET", "/api/fleet//metrics"),
    ("POST", "/api/fleet/swarms"),
];

#[test]
fn herdr_window_routes_only_allow_exact_host_and_pane_reads() {
    let list = "/api/fleet/machines/aspen3/windows";
    let capture = "/api/fleet/machines/aspen3/windows/w1:p1/capture";
    super::assert_allowed(&[
        ("GET", list, "/v1/machines/aspen3/windows"),
        (
            "POST",
            &format!("{capture}?lines=0010"),
            "/v1/machines/aspen3/windows/w1:p1/capture?lines=10",
        ),
        (
            "POST",
            &format!("{capture}?source=visible&lines=040&format=ansi"),
            "/v1/machines/aspen3/windows/w1:p1/capture?lines=40&format=ansi&source=visible",
        ),
        (
            "POST",
            &format!("{capture}?format=ansi&source=visible"),
            "/v1/machines/aspen3/windows/w1:p1/capture?format=ansi&source=visible",
        ),
        (
            "POST",
            &format!("{capture}?format=text"),
            "/v1/machines/aspen3/windows/w1:p1/capture?format=text",
        ),
    ]);
    super::assert_rejected(CAPTURE_REJECTED);
}

#[test]
fn routes_are_an_exact_allowlist() {
    let id = super::ID;
    super::assert_allowed(&[
        ("GET", "/api/fleet/claims", "/v1/claims"),
        ("GET", "/api/fleet/machines", "/v1/machines"),
        ("GET", "/api/fleet/decisions", "/v1/decisions"),
        ("POST", "/api/fleet/claims", "/v1/claims"),
        (
            "POST",
            &format!("/api/fleet/claims/{id}/release"),
            &format!("/v1/claims/{id}/release"),
        ),
        (
            "POST",
            &format!("/api/fleet/attempts/{id}/cancel"),
            &format!("/v1/attempts/{id}/cancel"),
        ),
        (
            "POST",
            &format!("/api/fleet/decisions/{id}/answer"),
            &format!("/v1/decisions/{id}/answer"),
        ),
        ("GET", "/api/fleet/metrics", "/v1/metrics"),
        ("GET", "/api/fleet/version", "/v1/version"),
        ("GET", "/api/fleet/swarms", "/v1/swarms"),
        (
            "GET",
            &format!("/api/fleet/swarms/{id}"),
            &format!("/v1/swarms/{id}"),
        ),
        (
            "GET",
            &format!("/api/fleet/swarms/{id}/board?since=2&limit=20"),
            &format!("/v1/swarms/{id}/board?since=2&limit=20"),
        ),
        (
            "GET",
            &format!("/api/fleet/swarms/{id}/graph?up_to_seq=5"),
            &format!("/v1/swarms/{id}/graph?up_to_seq=5"),
        ),
    ]);
    super::assert_rejected(STATIC_REJECTED);
    super::assert_rejected(&[
        ("POST", &format!("/api/fleet/swarms/{id}/members")),
        ("POST", &format!("/api/fleet/swarms/{id}/board")),
        ("POST", &format!("/api/fleet/swarms/{id}/verdicts")),
        ("POST", &format!("/api/fleet/swarms/{id}/failover")),
        (
            "GET",
            &format!("/api/fleet/swarms/{id}/graph?up_to_seq=abc"),
        ),
        (
            "GET",
            &format!("/api/fleet/swarms/{id}/graph?up_to_seq=1&extra=2"),
        ),
        ("GET", &format!("/api/fleet/swarms/{id}/board?bogus=1")),
        ("GET", &format!("/api/fleet/swarms/{id}?x=1")),
    ]);
}
