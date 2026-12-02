const HC_CONNECTIONS_ALLOWED: &[(&str, &str, &str)] = &[
    ("GET", "/api/fleet/hc/connections", "/v1/hc/connections"),
    (
        "POST",
        "/api/fleet/hc/connections/register",
        "/v1/hc/connections/register",
    ),
    (
        "POST",
        "/api/fleet/hc/connections/remove",
        "/v1/hc/connections/remove",
    ),
];

const HC_CONNECTIONS_REJECTED: &[(&str, &str)] = &[
    ("POST", "/api/fleet/hc/connections"),
    ("PUT", "/api/fleet/hc/connections"),
    ("DELETE", "/api/fleet/hc/connections"),
    ("GET", "/api/fleet/hc/connections/register"),
    ("DELETE", "/api/fleet/hc/connections/register"),
    ("GET", "/api/fleet/hc/connections/remove"),
    ("DELETE", "/api/fleet/hc/connections/remove"),
    ("GET", "/api/fleet/hc/connections?"),
    ("GET", "/api/fleet/hc/connections?connection=all"),
    ("POST", "/api/fleet/hc/connections/register?"),
    ("POST", "/api/fleet/hc/connections/register?x=1"),
    ("POST", "/api/fleet/hc/connections/remove?"),
    ("POST", "/api/fleet/hc/connections/remove?id=alice-local"),
    ("GET", "/api/fleet/hc/connections/"),
    ("GET", "/api/fleet/hc/connections/extra"),
    ("GET", "/api/fleet/hc/connections#frag"),
    ("GET", "/api/fleet/hc/connections\r\n"),
    ("POST", "/api/fleet/hc/connections/register/"),
    ("POST", "/api/fleet/hc/connections/register/extra"),
    ("POST", "/api/fleet/hc/connections/register#frag"),
    ("POST", "/api/fleet/hc/connections/register\r\n"),
    ("POST", "/api/fleet/hc/connections/remove/"),
    ("POST", "/api/fleet/hc/connections/remove/extra"),
    ("POST", "/api/fleet/hc/connections/remove#frag"),
    ("POST", "/api/fleet/hc/connections/remove\r\n"),
    ("GET", "/api/fleet/hc/connections/../claims"),
    ("POST", "/api/fleet/hc/connections/..%2fregister"),
];

const HC_WINDOWS_ALLOWED: &[(&str, &str, &str)] = &[
    (
        "GET",
        "/api/fleet/machines/aspen3/windows?connection=all",
        "/v1/machines/aspen3/windows?connection=all",
    ),
    (
        "GET",
        "/api/fleet/machines/aspen3/windows?connection=Alice-Local",
        "/v1/machines/aspen3/windows?connection=alice-local",
    ),
    (
        "POST",
        "/api/fleet/machines/aspen3/windows/w1:p1/send?connection=all",
        "/v1/machines/aspen3/windows/w1:p1/send?connection=all",
    ),
    (
        "POST",
        "/api/fleet/machines/aspen3/windows/w1:p1/send?connection=alice-local",
        "/v1/machines/aspen3/windows/w1:p1/send?connection=alice-local",
    ),
    (
        "POST",
        "/api/fleet/machines/aspen3/windows/w1:p1/keys?connection=alice.dev_01-local",
        "/v1/machines/aspen3/windows/w1:p1/keys?connection=alice.dev_01-local",
    ),
    (
        "POST",
        "/api/fleet/machines/aspen3/windows/w1:p1/interrupt?connection=ALL",
        "/v1/machines/aspen3/windows/w1:p1/interrupt?connection=all",
    ),
    (
        "GET",
        "/api/fleet/windows?connection=all",
        "/v1/windows?connection=all",
    ),
    (
        "GET",
        "/api/fleet/windows?connection=alice-local",
        "/v1/windows?connection=alice-local",
    ),
    (
        "GET",
        "/api/fleet/windows?owner=Alice%40Example.com",
        "/v1/windows?owner=alice@example.com",
    ),
    (
        "GET",
        "/api/fleet/windows?owner=alice@example.com&connection=Alice-Local&machine=aspen3",
        "/v1/windows?machine=aspen3&connection=alice-local&owner=alice@example.com",
    ),
    (
        "GET",
        "/api/fleet/machines/aspen3/windows/w1:p1/stream?connection=all",
        "/v1/machines/aspen3/windows/w1:p1/stream?connection=all",
    ),
    (
        "GET",
        "/api/fleet/machines/aspen3/windows/w1:p1/stream?connection=Alice-Local&observe=true&history=0200",
        "/v1/machines/aspen3/windows/w1:p1/stream?history=200&observe=true&connection=alice-local",
    ),
    (
        "POST",
        "/api/fleet/machines/aspen3/windows/w1:p1/capture?connection=all",
        "/v1/machines/aspen3/windows/w1:p1/capture?connection=all",
    ),
    (
        "POST",
        "/api/fleet/machines/aspen3/windows/w1:p1/capture?connection=alice-local&format=text",
        "/v1/machines/aspen3/windows/w1:p1/capture?format=text&connection=alice-local",
    ),
    (
        "POST",
        "/api/fleet/machines/aspen3/windows/w1:p1/capture?connection=Alice-Local&source=visible&lines=040&format=ansi",
        "/v1/machines/aspen3/windows/w1:p1/capture?lines=40&format=ansi&source=visible&connection=alice-local",
    ),
];

const HC_WINDOWS_REJECTED: &[(&str, &str)] = &[
    ("GET", "/api/fleet/machines/aspen3/windows?"),
    (
        "GET",
        "/api/fleet/machines/aspen3/windows?connection=all&connection=alice-local",
    ),
    (
        "GET",
        "/api/fleet/machines/aspen3/windows?connection=all&extra=1",
    ),
    ("POST", "/api/fleet/machines/aspen3/windows/w1:p1/send?"),
    (
        "POST",
        "/api/fleet/machines/aspen3/windows/w1:p1/send?connection=all&extra=1",
    ),
    (
        "POST",
        "/api/fleet/machines/aspen3/windows/w1:p1/keys?unknown=1",
    ),
    (
        "POST",
        "/api/fleet/machines/aspen3/windows/w1:p1/interrupt?connection=all&connection=all",
    ),
    (
        "GET",
        "/api/fleet/windows?connection=all&connection=alice-local",
    ),
    ("GET", "/api/fleet/windows?owner="),
    ("GET", "/api/fleet/windows?owner=../bad"),
    ("GET", "/api/fleet/windows?owner=bad/slash"),
    ("GET", "/api/fleet/windows?owner=bad\nid"),
    ("GET", "/api/fleet/windows?owner=bad\x00id"),
    ("GET", "/api/fleet/windows?owner=alice&owner=bob"),
    (
        "GET",
        "/api/fleet/machines/aspen3/windows/w1:p1/stream?connection=all&connection=alice-local",
    ),
    (
        "POST",
        "/api/fleet/machines/aspen3/windows/w1:p1/capture?connection=all&connection=alice-local",
    ),
    (
        "POST",
        "/api/fleet/machines/aspen3/windows/w1:p1/capture?format=ansi&connection=all",
    ),
    (
        "POST",
        "/api/fleet/machines/aspen3/windows/w1:p1/capture?source=visible&connection=all",
    ),
    (
        "POST",
        "/api/fleet/machines/aspen3/windows/w1:p1/capture?format=text&source=visible&connection=all",
    ),
];

#[test]
fn hc_connections_routes_are_strictly_allowlisted() {
    for route in [
        kiln_core::fleet::routes::FleetRpcId::HcConnectionsList,
        kiln_core::fleet::routes::FleetRpcId::HcConnectionsRegister,
        kiln_core::fleet::routes::FleetRpcId::HcConnectionsRemove,
    ] {
        assert_eq!(
            route.id_param_kind(),
            kiln_core::fleet::routes::IdParamKind::None
        );
        assert_eq!(
            route.query_kind(),
            kiln_core::fleet::routes::QueryKind::None
        );
    }
    super::super::assert_allowed(HC_CONNECTIONS_ALLOWED);
    super::super::assert_rejected(HC_CONNECTIONS_REJECTED);
}

#[test]
fn hc_connection_query_validation_covers_windows_routes() {
    let max_conn = "a".repeat(kiln_core::fleet::wire_types::HcConnectionId::MAX_BYTES);
    let max_owner = "u".repeat(kiln_core::fleet::wire_types::TenantId::MAX_BYTES);
    super::super::assert_allowed(HC_WINDOWS_ALLOWED);
    super::super::assert_allowed(&[
        (
            "GET",
            &format!("/api/fleet/machines/aspen3/windows?connection={max_conn}"),
            &format!("/v1/machines/aspen3/windows?connection={max_conn}"),
        ),
        (
            "GET",
            &format!("/api/fleet/windows?owner={max_owner}"),
            &format!("/v1/windows?owner={max_owner}"),
        ),
        (
            "GET",
            &format!(
                "/api/fleet/machines/aspen3/windows/w1:p1/stream?history=5000&observe=false&connection={max_conn}"
            ),
            &format!(
                "/v1/machines/aspen3/windows/w1:p1/stream?history=5000&observe=false&connection={max_conn}"
            ),
        ),
    ]);
    assert_hc_connection_rejections();
}

fn assert_hc_connection_rejections() {
    let oversized_conn = "a".repeat(kiln_core::fleet::wire_types::HcConnectionId::MAX_BYTES + 1);
    let oversized_owner = "u".repeat(kiln_core::fleet::wire_types::TenantId::MAX_BYTES + 1);
    for bad in [
        "",
        "../bad",
        "a..b",
        "a/b",
        "a\\b",
        "-bad",
        ".bad",
        "_bad",
        "bad\nid",
        "bad\r\nid",
        "bad\x00id",
        "bad id",
        "bad%20id",
        oversized_conn.as_str(),
    ] {
        for (method, prefix) in [
            ("GET", "/api/fleet/windows"),
            ("GET", "/api/fleet/machines/aspen3/windows"),
            ("POST", "/api/fleet/machines/aspen3/windows/w1:p1/send"),
            ("POST", "/api/fleet/machines/aspen3/windows/w1:p1/keys"),
            ("POST", "/api/fleet/machines/aspen3/windows/w1:p1/interrupt"),
            ("GET", "/api/fleet/machines/aspen3/windows/w1:p1/stream"),
            ("POST", "/api/fleet/machines/aspen3/windows/w1:p1/capture"),
        ] {
            let target = format!("{prefix}?connection={bad}");
            assert_eq!(super::super::super::upstream_path(method, &target), None);
        }
    }
    super::super::assert_rejected(HC_WINDOWS_REJECTED);
    super::super::assert_rejected(&[(
        "GET",
        &format!("/api/fleet/windows?owner={oversized_owner}"),
    )]);
}
