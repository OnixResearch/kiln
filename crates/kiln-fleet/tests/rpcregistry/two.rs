const POSITIVE_QUERY_CASES: &[(&str, &str, Option<&str>, &str)] = &[
    (
        "GET",
        "/v1/watch",
        Some("since=0&format=sse&wait_ms=5000"),
        "fleet.watch",
    ),
    (
        "GET",
        "/v1/version",
        Some("after=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef&wait_ms=1000"),
        "fleet.version",
    ),
    (
        "GET",
        "/v1/claims",
        Some("include=foreign,expired"),
        "fleet.claims.list",
    ),
    (
        "GET",
        "/v1/attempts/0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef/pane",
        Some("lines=250"),
        "fleet.attempts.pane",
    ),
    (
        "POST",
        "/v1/machines/aspen3/windows/w1:p1/capture",
        Some("lines=40&format=ansi&source=visible"),
        "fleet.machines.windows.capture",
    ),
    (
        "GET",
        "/v1/swarms/0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef/board",
        Some("since=2&limit=10&seqs=1,2,3&member=author-1"),
        "fleet.swarms.board.read",
    ),
    (
        "GET",
        "/v1/swarms/0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef/graph",
        Some("up_to_seq=5"),
        "fleet.swarms.graph",
    ),
    (
        "GET",
        "/v1/cairn/changes",
        Some("repository=onixresearch/kiln&include_archived=true"),
        "fleet.cairn.changes",
    ),
    (
        "GET",
        "/v1/cairn/detail",
        Some("repository=onixresearch/kiln&change=add-api&archived=false"),
        "fleet.cairn.detail",
    ),
    (
        "GET",
        "/v1/watch",
        Some("since=0&repo=onixresearch/kiln"),
        "fleet.watch",
    ),
    (
        "GET",
        "/v1/work",
        Some("repo=onixresearch/kiln&owner=alice&tenant=team-alpha&mine=true"),
        "fleet.work.list",
    ),
    (
        "GET",
        "/v1/windows",
        Some("machine=aspen3&connection=alice-local&owner=alice@onix.dev"),
        "fleet.windows.list",
    ),
    (
        "GET",
        "/v1/machines/aspen3/windows",
        Some("connection=alice-local"),
        "fleet.machines.windows.list",
    ),
    (
        "POST",
        "/v1/machines/aspen3/windows/w1:p1/capture",
        Some("lines=40&format=ansi&source=visible&connection=alice-local"),
        "fleet.machines.windows.capture",
    ),
    (
        "POST",
        "/v1/machines/aspen3/windows/w1:p1/send",
        Some("connection=alice-local"),
        "fleet.machines.windows.send",
    ),
    (
        "POST",
        "/v1/machines/aspen3/windows/w1:p1/keys",
        Some("connection=all"),
        "fleet.machines.windows.keys",
    ),
    (
        "POST",
        "/v1/machines/aspen3/windows/w1:p1/interrupt",
        Some("connection=alice-local"),
        "fleet.machines.windows.interrupt",
    ),
    (
        "GET",
        "/v1/machines/aspen3/windows/w1:p1/stream",
        Some("history=500&observe=true&connection=alice-local"),
        "fleet.machines.windows.stream",
    ),
    (
        "GET",
        "/v1/fleet/rollout/status",
        Some("since_seq=5"),
        "fleet.rollout.status",
    ),
];

const NEGATIVE_QUERY_CASES: &[(&str, &str, Option<&str>)] = &[
    ("GET", "/v1/health", Some("unexpected=1")),
    ("GET", "/v1/repositories", Some("machine=aspen3")),
    ("GET", "/v1/watch", Some("wait_ms=99999")),
    ("GET", "/v1/watch", Some("format=xml")),
    ("GET", "/v1/watch", Some("bogus=1")),
    ("GET", "/v1/version", Some("after=not-hex")),
    ("GET", "/v1/version", Some("wait_ms=30001")),
    ("GET", "/v1/claims", Some("")),
    ("GET", "/v1/claims", Some("include=foreign,foreign")),
    ("GET", "/v1/claims", Some("other=1")),
    (
        "GET",
        "/v1/attempts/0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef/pane",
        Some("lines=0"),
    ),
    (
        "GET",
        "/v1/attempts/0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef/pane",
        Some("lines=1001"),
    ),
    (
        "POST",
        "/v1/machines/aspen3/windows/w1:p1/capture",
        Some("format=html"),
    ),
    (
        "GET",
        "/v1/swarms/0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef/graph",
        Some("unknown=1"),
    ),
    ("GET", "/v1/projects", Some("unexpected=1")),
    ("GET", "/v1/cairn/changes", Some("include_archived=maybe")),
    ("GET", "/v1/cairn/changes", Some("repository=../bad")),
    ("GET", "/v1/cairn/detail", Some("change=../bad")),
    ("GET", "/v1/cairn/detail", Some("unknown=1")),
    ("GET", "/v1/watch", Some("repo=../escape")),
    ("GET", "/v1/work", Some("repo=../escape")),
    ("GET", "/v1/work", Some("tenant=BAD_TENANT!")),
    ("GET", "/v1/work", Some("mine=maybe")),
    ("GET", "/v1/work", Some("unknown=1")),
    ("GET", "/v1/windows", Some("machine=Aspen3")),
    ("GET", "/v1/windows", Some("unknown=1")),
    (
        "GET",
        "/v1/machines/aspen3/windows/w1:p1/stream",
        Some("history=5001"),
    ),
    (
        "GET",
        "/v1/machines/aspen3/windows/w1:p1/stream",
        Some("observe=yes"),
    ),
    ("GET", "/v1/whoami", Some("unexpected=1")),
    ("GET", "/v1/presence", Some("unexpected=1")),
    ("GET", "/v1/fairness", Some("unexpected=1")),
    ("POST", "/v1/claims/renew-session", Some("unexpected=1")),
    ("GET", "/v1/slurm/status", Some("unexpected=1")),
    ("POST", "/v1/slurm/submit", Some("unexpected=1")),
    ("POST", "/v1/projects/sync-cairns", Some("unexpected=1")),
    ("POST", "/v1/slurm/cairn-dag/launch", Some("unexpected=1")),
    ("GET", "/v1/hc/connections", Some("unexpected=1")),
    ("POST", "/v1/hc/connections/register", Some("unexpected=1")),
    ("POST", "/v1/hc/connections/remove", Some("unexpected=1")),
    ("GET", "/v1/merge-train/status", Some("unexpected=1")),
    ("POST", "/v1/merge-train/flush", Some("unexpected=1")),
    ("POST", "/v1/merge-train/derivation", Some("unexpected=1")),
    ("POST", "/v1/merge-train/proof", Some("unexpected=1")),
    ("GET", "/v1/windows", Some("connection=../escape")),
    ("GET", "/v1/windows", Some("owner=bad owner!")),
    (
        "GET",
        "/v1/machines/aspen3/windows",
        Some("connection=../escape"),
    ),
    (
        "POST",
        "/v1/machines/aspen3/windows/w1:p1/send",
        Some("connection=../escape"),
    ),
    (
        "GET",
        "/v1/machines/aspen3/windows/w1:p1/stream",
        Some("connection=../escape"),
    ),
    ("GET", "/v1/fleet/rollout/status", Some("since_seq=abc")),
    ("GET", "/v1/fleet/rollout/status", Some("since_seq=-1")),
    ("GET", "/v1/fleet/rollout/status", Some("unknown=1")),
    ("POST", "/v1/fleet/watchdog-probe", Some("unexpected=1")),
];

// r[verify kiln.fleet.rpc_registry.query_bounds]
// r[verify kiln.fleet.rpc_registry.query_bounds.rejected]
#[test]
fn match_rpc_endpoint_enforces_query_bounds_positive_and_negative() -> crate::fixture::TestResult {
    for &(method, path, query, expected_id) in POSITIVE_QUERY_CASES {
        let matched = kiln_fleet::api::match_rpc_endpoint(method, path, query)
            .map_err(|(_, _, msg)| format!("unexpected query rejection for {path}: {msg}"))?;
        assert_eq!(matched.map(|s| s.id), Some(expected_id));
    }

    for &(method, path, query) in NEGATIVE_QUERY_CASES {
        let err = kiln_fleet::api::match_rpc_endpoint(method, path, query);
        assert!(
            matches!(err, Err((400, "fleet_query", _))),
            "expected 400 fleet_query for {method} {path}?{query:?}, got {err:?}"
        );
    }

    assert_eq!(
        kiln_fleet::api::match_rpc_endpoint("GET", "/v1/synthetic/unregistered", None),
        Ok(None)
    );
    assert_eq!(
        kiln_fleet_core::rpc_registry::lookup_rpc(
            kiln_fleet_core::rpc_registry::HttpMethod::Post,
            "/v1/synthetic/unregistered",
        ),
        None
    );
    Ok(())
}
