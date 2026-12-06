#[test]
fn removed_ui_routes_return_not_found_while_healthz_succeeds()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let launched = super::spawn::launch_service(root.path(), "headless", None, false)?;

    let health = super::client::http_raw(&super::client::HttpSpec {
        addr: launched.addr,
        method: "GET",
        target: "/healthz",
        token: None,
        extra_headers: &[],
        body: &[],
    })?;
    assert_eq!(health.status, 200);
    assert_eq!(
        health.headers.get("cache-control").map(String::as_str),
        Some("no-store")
    );
    assert_eq!(health.body, br#"{"status":"ok"}"#);

    for target in ["/", "/web.js", "/web.css", "/cockpit", "/fleet/swarms"] {
        let res = super::client::http_raw(&super::client::HttpSpec {
            addr: launched.addr,
            method: "GET",
            target,
            token: None,
            extra_headers: &[],
            body: &[],
        })?;
        assert_eq!(
            res.status, 404,
            "expected 404 for removed UI route {target}"
        );
    }
    Ok(())
}
