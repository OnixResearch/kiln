fn parse_ip(text: &str) -> crate::support::harness::TestResult<std::net::IpAddr> {
    Ok(text.parse()?)
}

fn assert_identity_lookup(
    identity: &kiln_fleet::identity::PeerIdentity,
    now: u64,
) -> crate::support::harness::TestResult {
    let coord = crate::support::harness::COORDINATOR;
    let peer = crate::support::harness::PEER;
    assert_eq!(identity.identify(parse_ip("127.0.0.1")?, now)?, coord);
    assert_eq!(identity.identify(parse_ip("::1")?, now)?, coord);
    assert_eq!(
        identity.identify(parse_ip("::ffff:127.0.0.1")?, now)?,
        coord
    );
    assert_eq!(identity.identify(parse_ip("100.100.1.1")?, now)?, peer);
    assert_eq!(identity.identify(parse_ip("100.100.1.5")?, now)?, "aspen1");
    assert!(
        identity.identify(parse_ip("100.100.1.2")?, now).is_err(),
        "unknown node"
    );
    assert!(
        identity.identify(parse_ip("100.100.1.3")?, now).is_err(),
        "failed whois"
    );
    assert!(
        identity.identify(parse_ip("100.100.1.4")?, now).is_err(),
        "malformed whois"
    );
    assert!(
        identity.identify(parse_ip("192.168.1.10")?, now).is_err(),
        "off-tailnet"
    );
    assert_eq!(
        identity.identify(parse_ip("100.100.1.5")?, now + 1)?,
        "aspen1"
    );
    let ts_path = crate::support::harness::fake_tailscale()?;
    let log = std::fs::read_to_string(format!("{}.log", ts_path.display()))?;
    assert_eq!(log.lines().filter(|line| *line == "100.100.1.5").count(), 1);
    assert!(log.lines().all(|line| line != "192.168.1.10"));
    identity.identify(
        parse_ip("100.100.1.5")?,
        now + kiln_fleet::identity::WHOIS_CACHE_TTL_MS + 1,
    )?;
    let log = std::fs::read_to_string(format!("{}.log", ts_path.display()))?;
    assert_eq!(log.lines().filter(|line| *line == "100.100.1.5").count(), 2);
    Ok(())
}

fn assert_routes_and_metrics(
    fixture: &crate::support::harness::Fixture,
) -> crate::support::harness::TestResult {
    let coord = crate::support::harness::COORDINATOR;
    let peer = crate::support::harness::PEER;
    let refused = fixture.service.handle(
        parse_ip("100.100.1.2")?,
        &crate::support::harness::request("GET", "/v1/health", None),
    );
    assert_eq!(refused.status, 403);
    let health = fixture.service.handle(
        parse_ip("100.100.1.1")?,
        &crate::support::harness::request("GET", "/v1/health", None),
    );
    assert_eq!(health.status, 200);
    assert_eq!(crate::support::harness::text(&health.body, "/peer"), peer);
    assert_eq!(
        crate::support::harness::text(&health.body, "/machine"),
        coord
    );
    let version = fixture.call(coord, "GET", "/v1/version", None);
    assert_eq!(version.status, 200);
    assert!(
        crate::support::harness::text(&version.body, "/version")
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    );
    assert_eq!(
        crate::support::harness::text(&version.body, "/version").len(),
        64
    );
    let metrics = fixture.call(coord, "GET", "/v1/metrics", None);
    assert_eq!(metrics.status, 200);
    let text = metrics.text.as_deref().unwrap_or_default();
    assert!(text.contains("kiln_fleet_claims 0"));
    assert!(text.contains("kiln_fleet_decisions_open 0"));
    let mut bytes = Vec::new();
    kiln_fleet::http::write_response(&mut bytes, &metrics)?;
    assert!(String::from_utf8_lossy(&bytes).starts_with(
        "HTTP/1.1 200 OK\r\nContent-Type: text/plain; version=0.0.4; charset=utf-8\r\n"
    ));
    Ok(())
}

#[test]
// r[verify kiln.fleet.api.scenario.identity]
fn peers_are_loopback_or_configured_tailnet_nodes() -> crate::support::harness::TestResult {
    let fixture = crate::support::harness::fixture()?;
    let identity = kiln_fleet::identity::PeerIdentity::new(&fixture.service.config);
    let now = kiln_fleet::log::now_ms();
    assert_identity_lookup(&identity, now)?;
    assert_routes_and_metrics(&fixture)
}
