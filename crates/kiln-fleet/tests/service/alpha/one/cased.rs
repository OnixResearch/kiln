fn parse_ip(text: &str) -> crate::support::harness::TestResult<std::net::IpAddr> {
    Ok(text.parse()?)
}

fn assert_redirect_response(
    service: &kiln_fleet::api::Service,
    path: &str,
) -> crate::support::harness::TestResult {
    let response = service.handle(
        parse_ip("127.0.0.1")?,
        &crate::support::harness::request("GET", path, None),
    );
    assert_eq!(response.status, 303, "{path}");
    assert_eq!(
        response.location.as_deref(),
        Some("https://britton-desktop.bison-tailor.ts.net:9443/?page=fleet"),
        "{path}"
    );
    let html = response.html.as_deref().unwrap_or_default();
    assert!(html.contains("https://britton-desktop.bison-tailor.ts.net:9443/?page=fleet"));
    assert!(!html.contains("<script"));
    assert!(!html.contains("prompt("));
    assert!(!html.contains("alert("));

    let mut wire = Vec::new();
    kiln_fleet::http::write_response(&mut wire, &response)?;
    let wire_text = String::from_utf8_lossy(&wire);
    assert!(wire_text.starts_with("HTTP/1.1 303 See Other\r\n"));
    assert!(
        wire_text
            .contains("Location: https://britton-desktop.bison-tailor.ts.net:9443/?page=fleet\r\n")
    );
    Ok(())
}

fn assert_invalid_console_urls(
    root: &std::path::Path,
    tailscale: &std::path::Path,
) -> crate::support::harness::TestResult {
    for invalid in [
        "javascript:alert(1)",
        "https://console.example\r\nX-Injected: 1",
        "https://",
        "https://console.example/?x=1",
        "https://console.example/#frag",
    ] {
        let mut bad_doc = crate::support::harness::config(root, tailscale);
        if let Some(object) = bad_doc.as_object_mut() {
            object.insert("console_url".into(), serde_json::json!(invalid));
        }
        assert!(
            kiln_fleet::config::FleetConfig::from_json(&serde_json::to_vec(&bad_doc)?).is_err(),
            "{invalid:?}"
        );
        let base_doc = crate::support::harness::config(root, tailscale);
        let mut bad_cfg =
            kiln_fleet::config::FleetConfig::from_json(&serde_json::to_vec(&base_doc)?)?;
        bad_cfg.console_url = Some(invalid.to_owned());
        assert!(
            kiln_fleet::api::Service::new(bad_cfg).is_err(),
            "{invalid:?}"
        );
    }
    Ok(())
}

#[test]
// r[verify kiln.fleet.api] r[verify kiln.fleet.api.scenario.identity]
// r[verify kiln.fleet.unified_console_surface]
// r[verify kiln.fleet.unified_console_surface.scenario.combined]
fn serves_the_unified_console_pointer_only_to_authenticated_peers()
-> crate::support::harness::TestResult {
    let fixture = crate::support::harness::fixture()?;
    let page = fixture.service.handle(
        parse_ip("127.0.0.1")?,
        &crate::support::harness::request("GET", "/", None),
    );
    assert_eq!(page.status, 200);
    assert!(page.location.is_none());
    let document = page.html.as_deref().unwrap_or_default();
    assert!(document.contains("Factory Control Plane"));
    assert!(document.contains("/?page=fleet"));
    assert!(document.contains("console_url"));
    assert!(!document.contains("<script"));
    assert!(!document.contains("prompt("));
    assert!(!document.contains("alert("));
    assert!(!document.contains("setInterval"));
    let mut bytes = Vec::new();
    kiln_fleet::http::write_response(&mut bytes, &page)?;
    let head = String::from_utf8_lossy(&bytes);
    assert!(head.starts_with("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n"));
    assert!(head.contains("Content-Security-Policy:"));

    let alias = fixture.service.handle(
        parse_ip("127.0.0.1")?,
        &crate::support::harness::request("GET", "/ui", None),
    );
    assert_eq!(alias.status, 200);
    assert_eq!(alias.html, page.html);

    let wrong_method = fixture.service.handle(
        parse_ip("127.0.0.1")?,
        &crate::support::harness::request("POST", "/", None),
    );
    assert_eq!(wrong_method.status, 405);

    let refused = fixture.service.handle(
        parse_ip("100.100.1.2")?,
        &crate::support::harness::request("GET", "/", None),
    );
    assert_eq!(refused.status, 403);
    Ok(())
}

#[test]
// r[verify kiln.fleet.unified_console_surface]
// r[verify kiln.fleet.unified_console_surface.scenario.combined]
fn configured_console_url_redirects_root_and_ui_to_unified_fleet_page()
-> crate::support::harness::TestResult {
    let directory = tempfile::tempdir()?;
    crate::support::harness::write_enrollment(directory.path())?;
    let tailscale = crate::support::harness::fake_tailscale()?;
    let mut document = crate::support::harness::config(directory.path(), tailscale);
    if let Some(object) = document.as_object_mut() {
        object.insert(
            "console_url".into(),
            serde_json::json!("https://britton-desktop.bison-tailor.ts.net:9443/"),
        );
    }
    let parsed = kiln_fleet::config::FleetConfig::from_json(&serde_json::to_vec(&document)?)?;
    let service = kiln_fleet::api::Service::new(parsed)?;

    for path in ["/", "/ui"] {
        assert_redirect_response(&service, path)?;
    }

    let refused = service.handle(
        parse_ip("100.100.1.2")?,
        &crate::support::harness::request("GET", "/ui", None),
    );
    assert_eq!(refused.status, 403);
    assert!(refused.location.is_none());

    assert_invalid_console_urls(directory.path(), tailscale)
}
