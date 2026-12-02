const P1_STATIC_REJECTED: &[(&str, &str)] = &[
    ("GET", "/api/fleet/machines/aspen3/drain"),
    ("POST", "/api/fleet/machines/Aspen3/drain"),
    ("POST", "/api/fleet/machines/../drain"),
    ("POST", "/api/fleet/machines/aspen3/drain?x=1"),
    ("GET", "/api/fleet/attempts/not-hex/pane"),
    ("GET", "/api/fleet/claims?"),
    ("GET", "/api/fleet/claims?include="),
    ("GET", "/api/fleet/claims?include=bogus"),
    ("GET", "/api/fleet/claims?include=foreign,foreign"),
    ("GET", "/api/fleet/claims?include=foreign,"),
    ("GET", "/api/fleet/claims?other=1"),
    ("POST", "/api/fleet/dispatch/status"),
    ("GET", "/api/fleet/dispatch/pause"),
    ("GET", "/api/fleet/dispatch/resume"),
    ("POST", "/api/fleet/dispatch/pause?x=1"),
    ("GET", "/api/fleet/dispatch/status?x=1"),
];

const REPOSITORIES_REJECTED: &[(&str, &str)] = &[
    ("POST", "/api/fleet/repositories"),
    ("PUT", "/api/fleet/repositories"),
    ("DELETE", "/api/fleet/repositories"),
    ("GET", "/api/fleet/repositories/"),
    ("GET", "/api/fleet/repositories/extra"),
    ("GET", "/api/fleet/repositories?"),
    ("GET", "/api/fleet/repositories?machine=britton-desktop"),
    ("GET", "/api/fleet/repositories#frag"),
    ("GET", "/api/fleet/repositories/../claims"),
    ("GET", "/api/fleet/../repositories"),
    ("GET", "/api/fleet/repositories%3fx=1"),
    ("GET", "/api/fleet/repositories\r\n"),
    ("GET", "/api/fleet//repositories"),
];

#[test]
// r[verify kiln.fleet.live_pane_and_machine_census]
fn p1_control_plane_routes_are_strictly_allowlisted() {
    let id = super::super::ID;
    super::super::assert_allowed(&[
        (
            "POST",
            "/api/fleet/machines/aspen3/drain",
            "/v1/machines/aspen3/drain",
        ),
        (
            "GET",
            &format!("/api/fleet/attempts/{id}/pane"),
            &format!("/v1/attempts/{id}/pane"),
        ),
        (
            "GET",
            &format!("/api/fleet/attempts/{id}/pane?lines=200"),
            &format!("/v1/attempts/{id}/pane?lines=200"),
        ),
        (
            "GET",
            &format!("/api/fleet/attempts/{id}/pane?lines=1000"),
            &format!("/v1/attempts/{id}/pane?lines=1000"),
        ),
        (
            "POST",
            &format!("/api/fleet/attempts/{id}/prompt"),
            &format!("/v1/attempts/{id}/prompt"),
        ),
        (
            "POST",
            &format!("/api/fleet/attempts/{id}/interrupt"),
            &format!("/v1/attempts/{id}/interrupt"),
        ),
        (
            "GET",
            "/api/fleet/claims?include=foreign",
            "/v1/claims?include=foreign",
        ),
        (
            "GET",
            "/api/fleet/claims?include=expired",
            "/v1/claims?include=expired",
        ),
        (
            "GET",
            "/api/fleet/claims?include=foreign,expired",
            "/v1/claims?include=foreign,expired",
        ),
        ("GET", "/api/fleet/dispatch/status", "/v1/dispatch/status"),
        ("POST", "/api/fleet/dispatch/pause", "/v1/dispatch/pause"),
        ("POST", "/api/fleet/dispatch/resume", "/v1/dispatch/resume"),
    ]);
    super::super::assert_rejected(P1_STATIC_REJECTED);
    super::super::assert_rejected(&[
        ("POST", &format!("/api/fleet/attempts/{id}/pane")),
        ("GET", &format!("/api/fleet/attempts/{id}/pane?")),
        ("GET", &format!("/api/fleet/attempts/{id}/pane?lines=0")),
        ("GET", &format!("/api/fleet/attempts/{id}/pane?lines=1001")),
        ("GET", &format!("/api/fleet/attempts/{id}/pane?lines=abc")),
        (
            "GET",
            &format!("/api/fleet/attempts/{id}/pane?lines=10&extra=1"),
        ),
        ("GET", &format!("/api/fleet/attempts/{id}/pane?foo=1")),
        ("GET", &format!("/api/fleet/attempts/{id}/prompt")),
        ("POST", &format!("/api/fleet/attempts/{id}/prompt?x=1")),
        ("GET", &format!("/api/fleet/attempts/{id}/interrupt")),
        ("POST", &format!("/api/fleet/attempts/{id}/interrupt?x=1")),
    ]);
}

#[test]
// r[verify kiln.fleet.local_copy_census]
fn repositories_route_is_strictly_allowlisted() {
    super::super::assert_allowed(&[("GET", "/api/fleet/repositories", "/v1/repositories")]);
    super::super::assert_rejected(REPOSITORIES_REJECTED);
}

#[test]
fn projects_and_cairn_routes_enforce_strict_query_bounds() {
    super::super::assert_allowed(&[
        ("GET", "/api/fleet/projects", "/v1/projects"),
        ("POST", "/api/fleet/projects/enroll", "/v1/projects/enroll"),
        ("POST", "/api/fleet/projects/remove", "/v1/projects/remove"),
        (
            "GET",
            "/api/fleet/cairn/changes?repository=OnixResearch%2Fkiln&include_archived=true",
            "/v1/cairn/changes?repository=onixresearch/kiln&include_archived=true",
        ),
        (
            "GET",
            "/api/fleet/cairn/detail?repository=onixresearch/kiln&change=add-api&archived=false",
            "/v1/cairn/detail?repository=onixresearch/kiln&change=add-api&archived=false",
        ),
    ]);
    super::super::assert_rejected(&[
        ("GET", "/api/fleet/projects?foo=bar"),
        ("GET", "/api/fleet/cairn/changes?include_archived=maybe"),
        ("GET", "/api/fleet/cairn/changes?repository=../bad"),
        ("GET", "/api/fleet/cairn/changes?unknown=1"),
        (
            "GET",
            "/api/fleet/cairn/detail?repository=onixresearch/kiln&change=../bad",
        ),
        (
            "GET",
            "/api/fleet/cairn/detail?repository=onixresearch/kiln&change=BadUpper",
        ),
        ("GET", "/api/fleet/cairn/detail?archived=1"),
    ]);
}
