#![cfg(unix)]
//! Fleet API routing, authentication, MCP and the TCP server against a
//! temporary store and a scripted `tailscale`.

mod common;

use std::io::{Read, Write};
use std::net::{IpAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use common::{COORDINATOR, PEER, TestResult, config, executable, write_enrollment};
use kiln_fleet::api::Service;
use kiln_fleet::client::ApiClient;
use kiln_fleet::config::FleetConfig;
use kiln_fleet::http::{Request, Response};
use kiln_fleet::identity::PeerIdentity;
use kiln_fleet::mcp::McpServer;
use kiln_impl_core::{SourceRef, WorkSourceKind};
use kiln_types::ExternalRef;
use serde_json::{Value, json};

const TAILSCALE: &str = r#"#!/bin/sh
printf '%s\n' "$3" >> "$0.log"
case "$3" in
  100.100.1.1) printf '{"Node":{"Name":"aspen3-1.bison-tailor.ts.net.","ID":1},"UserProfile":{"LoginName":"x"}}\n' ;;
  100.100.1.2) printf '{"Node":{"Name":"stranger.bison-tailor.ts.net."}}\n' ;;
  100.100.1.4) printf 'not json\n' ;;
  100.100.1.5) printf '{"Node":{"Name":"ASPEN1-1.bison-tailor.ts.net"}}\n' ;;
  *) echo "no such peer" >&2; exit 1 ;;
esac
"#;

static FAKE_TAILSCALE: LazyLock<PathBuf> = LazyLock::new(|| executable("tailscale", TAILSCALE));

struct Fixture {
    _directory: tempfile::TempDir,
    service: Arc<Service>,
}

fn fixture() -> TestResult<Fixture> {
    let directory = tempfile::tempdir()?;
    write_enrollment(directory.path())?;
    let document = config(directory.path(), &FAKE_TAILSCALE);
    let config = FleetConfig::from_json(&serde_json::to_vec(&document)?)?;
    let service = Arc::new(Service::new(config)?);
    Ok(Fixture {
        _directory: directory,
        service,
    })
}

fn request(method: &str, target: &str, body: Option<Value>) -> Request {
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_owned(), Some(q.to_owned())),
        None => (target.to_owned(), None),
    };
    Request {
        method: method.to_owned(),
        path,
        query,
        body: body
            .map(|body| body.to_string().into_bytes())
            .unwrap_or_default(),
        authorization: None,
        if_none_match: None,
    }
}

impl Fixture {
    fn call(&self, machine: &str, method: &str, path: &str, body: Option<Value>) -> Response {
        self.service.route(
            machine,
            &request(method, path, body),
            kiln_fleet::log::now_ms(),
        )
    }
}

fn claim_body(scope: &str, session: &str) -> Value {
    json!({ "scope": scope, "tool": "omp", "session": session, "purpose": "edit the fleet crate" })
}

fn text<'a>(value: &'a Value, pointer: &str) -> &'a str {
    value
        .pointer(pointer)
        .and_then(Value::as_str)
        .unwrap_or_default()
}

#[test]
// r[verify kiln.sdlc.herdr_windows.scenario.operator]
fn herdr_windows_refuse_unconfigured_hosts_and_unobserved_panes() -> TestResult {
    let fixture = fixture()?;
    let root = fixture._directory.path();
    let local_windows = format!("/v1/machines/{COORDINATOR}/windows");
    let remote_windows = format!("/v1/machines/{PEER}/windows");
    let capture = format!("{remote_windows}/w1:pA/capture?lines=2");
    assert_eq!(
        fixture
            .call(COORDINATOR, "GET", &local_windows, None)
            .status,
        503
    );
    let fake = executable(
        "window-herdr",
        r##"#!/bin/sh
printf '%s\n' "$*" >> "$HOME/herdr-argv"
case "$*" in
  '--session fixture pane list')
    printf '%s\n' '{"result":{"type":"pane_list","panes":[{"pane_id":"w1:p1","workspace_id":"w1","tab_id":"w1:t1"}]}}' ;;
  '--machine saved-peer pane list')
    if [ -f "$HOME/unavailable" ]; then
      printf '%s\n' '{"error":{"code":"server_not_running","message":"private provider detail"}}' >&2
      exit 1
    fi
    if [ -f "$HOME/closed" ]; then
      printf '%s\n' '{"result":{"type":"pane_list","panes":[]}}'
      exit 0
    fi
    printf '%s\n' '{"result":{"type":"pane_list","panes":[{"pane_id":"w1:pA","workspace_id":"w1","tab_id":"w1:t1","terminal_title":"private title","agent":null}]}}' ;;
  '--machine saved-peer pane read w1:pA --source recent-unwrapped --lines 2 --format text')
    printf 'first\n\033[32msecond\033[0m\n<last>\n' ;;
  '--machine saved-peer pane layout --pane w1:pA')
    printf '%s\n' '{"result":{"type":"pane_layout","layout":{"panes":[{"pane_id":"w1:pA","rect":{"width":120,"height":40,"x":0,"y":0}}]}}}' ;;
  '--machine saved-peer pane read w1:pA --source visible --lines 2 --format ansi')
    printf '\033[31mred\033[0m\r\n\033]52;c;aGk=\007<script>x</script>\r\n\033[1mlast\033[0m\r\n' ;;
  '--machine saved-peer pane read w1:pA --source visible --lines 1000 --format ansi')
    printf '%070000d\r\n' 0 ;;
  *) exit 2 ;;
esac
"##,
    );
    let inventory = json!({
        "schema": "kiln.fleet-inventory.v1",
        "executable": fake,
        "session": "fixture",
        "environment": { "home": root, "path": "/bin:/usr/bin" },
        "machines": [
            { "label": COORDINATOR, "worktree_root": root },
            { "label": PEER, "herdr_machine": "saved-peer", "worktree_root": root },
            { "label": "aspen1", "worktree_root": root },
        ],
    });
    fixture
        .service
        .set_herdr(kiln_adapter_herdr::HerdrClient::new(
            kiln_adapter_herdr::HerdrInventory::from_json(&inventory.to_string())?,
        )?);
    let argv = root.join("herdr-argv");
    let denied = fixture.call(PEER, "POST", &capture, Some(json!({})));
    assert_eq!(denied.status, 403);
    let unknown = fixture.call(COORDINATOR, "GET", "/v1/machines/unknown/windows", None);
    assert_eq!(unknown.status, 404);
    let no_route = fixture.call(COORDINATOR, "GET", "/v1/machines/aspen1/windows", None);
    assert_eq!(
        no_route.status, 503,
        "a remote label never falls back to Local"
    );
    let oversized = fixture.call(
        COORDINATOR,
        "POST",
        &format!("{remote_windows}/w1:pA/capture?lines=1001"),
        Some(json!({})),
    );
    assert_eq!(oversized.status, 400);
    let ansi = format!("{remote_windows}/w1:pA/capture?lines=2&format=ansi&source=visible");
    let viewer_denied = fixture.call(PEER, "POST", &ansi, Some(json!({})));
    assert_eq!(viewer_denied.status, 403, "viewing stays operator-only");
    for query in [
        "format=ansi",
        "source=visible",
        "format=ansi&source=recent-unwrapped",
        "format=html&source=visible",
        "format=ansi&source=visible&format=ansi",
        "lines=1001&format=ansi&source=visible",
    ] {
        let refused = fixture.call(
            COORDINATOR,
            "POST",
            &format!("{remote_windows}/w1:pA/capture?{query}"),
            Some(json!({})),
        );
        assert_eq!(refused.status, 400, "{query}");
    }
    assert!(!argv.exists(), "refusals must not launch Herdr");

    let windows = fixture.call(PEER, "GET", &remote_windows, None);
    assert_eq!(windows.status, 200);
    assert_eq!(
        windows.body,
        json!({ "machine": PEER, "windows": [
        { "pane_id": "w1:pA", "workspace_id": "w1", "tab_id": "w1:t1" },
    ] })
    );
    let wrong_host = fixture.call(
        COORDINATOR,
        "POST",
        &format!("{local_windows}/w1:pA/capture"),
        Some(json!({})),
    );
    assert_eq!(wrong_host.status, 404);
    let captured = fixture.call(COORDINATOR, "POST", &capture, Some(json!({})));
    assert_eq!(captured.status, 200);
    assert_eq!(text(&captured.body, "/machine"), PEER);
    assert_eq!(text(&captured.body, "/window/pane_id"), "w1:pA");
    assert_eq!(text(&captured.body, "/text"), "second\n<last>");
    assert_eq!(captured.body["line_count"], 2);
    assert_eq!(captured.body["truncated"], true);

    let viewed = fixture.call(COORDINATOR, "POST", &ansi, Some(json!({})));
    assert_eq!(viewed.status, 200);
    assert_eq!(text(&viewed.body, "/window/pane_id"), "w1:pA");
    assert_eq!(text(&viewed.body, "/format"), "ansi");
    assert_eq!(text(&viewed.body, "/source"), "visible");
    assert_eq!(viewed.body["columns"], 120);
    assert_eq!(viewed.body["rows"], 40);
    assert_eq!(
        text(&viewed.body, "/ansi"),
        "\u{1b}]52;c;aGk=\u{7}<script>x</script>\r\n\u{1b}[1mlast\u{1b}[0m",
        "escapes and markup pass through as bounded terminal bytes"
    );
    assert_eq!(viewed.body["line_count"], 2);
    assert_eq!(viewed.body["truncated"], true);
    assert!(viewed.body.get("text").is_none());
    let bounded = fixture.call(
        COORDINATOR,
        "POST",
        &format!("{remote_windows}/w1:pA/capture?lines=1000&format=ansi&source=visible"),
        Some(json!({})),
    );
    assert_eq!(bounded.status, 200);
    assert_eq!(text(&bounded.body, "/ansi").len(), 64 * 1_024);
    assert_eq!(bounded.body["truncated"], true);

    std::fs::write(root.join("closed"), "")?;
    let stale = fixture.call(COORDINATOR, "POST", &capture, Some(json!({})));
    assert_eq!(stale.status, 404);
    assert_eq!(text(&stale.body, "/code"), "fleet_herdr_window_unknown");
    let stale_view = fixture.call(COORDINATOR, "POST", &ansi, Some(json!({})));
    assert_eq!(stale_view.status, 404);
    assert_eq!(
        text(&stale_view.body, "/code"),
        "fleet_herdr_window_unknown"
    );
    let calls = std::fs::read_to_string(&argv)?;
    assert_eq!(
        calls
            .lines()
            .filter(|line| line.contains("pane read"))
            .count(),
        3,
        "a stale pane is never read"
    );
    assert_eq!(
        calls
            .lines()
            .filter(|line| line.contains("pane layout"))
            .count(),
        2
    );
    std::fs::write(root.join("unavailable"), "")?;
    fixture.service.pane_cache().invalidate(PEER);
    let unavailable = fixture.call(COORDINATOR, "GET", &remote_windows, None);
    assert_eq!(unavailable.status, 503);
    assert!(
        !unavailable
            .body
            .to_string()
            .contains("private provider detail")
    );
    Ok(())
}

#[test]
fn hc_windows_list_and_capture_support_alphanumeric_terminal_addresses() -> TestResult {
    let fixture = fixture()?;
    let root = fixture._directory.path();
    let local_windows = format!("/v1/machines/{COORDINATOR}/windows");
    let remote_windows = format!("/v1/machines/{PEER}/windows");
    let fake = executable(
        "kiln-fleet-hc",
        r##"#!/bin/sh
printf '%s\n' "$*" >> "$HOME/hc-argv"
case "$*" in
  'ls --json')
    printf '%s\n' '{"hidden_finished":0,"machines":[{"name":"saved-peer","state":"connected"}],"terminals":[{"address":"t2p","agent":"omp","cwd":"/repo","state":"live","status":"working","turn":0,"where":"kiln / fleet"},{"address":"saved-peer/t5x","agent":"claude","cwd":"/srv/kiln","state":"live","status":"idle","turn":1,"where":"kiln / peer"}]}' ;;
  'get saved-peer/t5x --json')
    printf '%s\n' '{"address":"saved-peer/t5x","cols":100,"rows":36,"cwd":"/srv/kiln","foreground":{"name":"claude","cwd":"/srv/kiln/crates","pid":7},"labels":{"herdr.seen":"0","where":"kiln / peer"},"name":null,"state":"live","status":{"app":"claude","state":"working"},"title":"Peer terminal"}' ;;
  'read saved-peer/t5x --lines 2 --json')
    printf '%s\n' '{"complete":true,"how":"history","text":"first\n\u001b[32msecond\u001b[0m\nthird\n"}' ;;
  *) exit 2 ;;
esac
"##,
    );
    let inventory = json!({
        "schema": "kiln.fleet-inventory.v1",
        "executable": fake,
        "environment": { "home": root, "path": "/bin:/usr/bin" },
        "machines": [
            { "label": COORDINATOR, "worktree_root": root },
            { "label": PEER, "herdr_machine": "saved-peer", "worktree_root": root },
        ],
    });
    fixture
        .service
        .set_herdr(kiln_adapter_herdr::HerdrClient::new(
            kiln_adapter_herdr::HerdrInventory::from_json(&inventory.to_string())?,
        )?);

    // Invalid pane handle still fails before spawning hc.
    let bad = fixture.call(
        COORDINATOR,
        "POST",
        &format!("{remote_windows}/bad-id/capture?lines=2"),
        Some(json!({})),
    );
    assert_eq!(bad.status, 400);
    assert_eq!(text(&bad.body, "/code"), "fleet_herdr_window_invalid");
    assert!(!root.join("hc-argv").exists());

    // Local and remote listing via hc ls --json.
    let local = fixture.call(COORDINATOR, "GET", &local_windows, None);
    assert_eq!(local.status, 200);
    assert_eq!(text(&local.body, "/windows/0/pane_id"), "t2p");
    assert_eq!(text(&local.body, "/windows/0/terminal_id"), "t2p");

    let remote = fixture.call(COORDINATOR, "GET", &remote_windows, None);
    assert_eq!(remote.status, 200);
    assert_eq!(text(&remote.body, "/windows/0/pane_id"), "t5x");
    assert_eq!(
        text(&remote.body, "/windows/0/terminal_id"),
        "saved-peer/t5x"
    );

    // Plain-text capture of hc terminal address t5x.
    let text_cap = fixture.call(
        COORDINATOR,
        "POST",
        &format!("{remote_windows}/t5x/capture?lines=2"),
        Some(json!({})),
    );
    assert_eq!(text_cap.status, 200);
    assert_eq!(text(&text_cap.body, "/window/pane_id"), "t5x");
    assert_eq!(text_cap.body.pointer("/window/seen"), Some(&json!(false)));
    assert_eq!(text(&text_cap.body, "/text"), "second\nthird");

    // ANSI capture returns cols/rows from hc get and raw ANSI bytes from hc read.
    let ansi_cap = fixture.call(
        COORDINATOR,
        "POST",
        &format!("{remote_windows}/t5x/capture?lines=2&format=ansi&source=visible"),
        Some(json!({})),
    );
    assert_eq!(ansi_cap.status, 200);
    assert_eq!(ansi_cap.body.pointer("/columns"), Some(&json!(100)));
    assert_eq!(ansi_cap.body.pointer("/rows"), Some(&json!(36)));
    assert_eq!(
        text(&ansi_cap.body, "/ansi"),
        "\u{1b}[32msecond\u{1b}[0m\r\nthird"
    );

    let argv = std::fs::read_to_string(root.join("hc-argv"))?;
    assert!(!argv.contains("--session") && !argv.contains("--machine"));
    Ok(())
}

#[test]
// r[verify kiln.fleet.api.scenario.identity]
fn peers_are_loopback_or_configured_tailnet_nodes() -> TestResult {
    let fixture = fixture()?;
    let identity = PeerIdentity::new(&fixture.service.config);
    let now = kiln_fleet::log::now_ms();
    let ip = |text: &str| text.parse::<IpAddr>().unwrap_or_else(|_| unreachable!());
    assert_eq!(identity.identify(ip("127.0.0.1"), now)?, COORDINATOR);
    assert_eq!(identity.identify(ip("::1"), now)?, COORDINATOR);
    assert_eq!(identity.identify(ip("::ffff:127.0.0.1"), now)?, COORDINATOR);
    assert_eq!(identity.identify(ip("100.100.1.1"), now)?, PEER);
    // Node names compare without case and without the trailing dot.
    assert_eq!(identity.identify(ip("100.100.1.5"), now)?, "aspen1");
    assert!(
        identity.identify(ip("100.100.1.2"), now).is_err(),
        "unknown node"
    );
    assert!(
        identity.identify(ip("100.100.1.3"), now).is_err(),
        "failed whois"
    );
    assert!(
        identity.identify(ip("100.100.1.4"), now).is_err(),
        "malformed whois"
    );
    assert!(
        identity.identify(ip("192.168.1.10"), now).is_err(),
        "off-tailnet"
    );
    // One lookup per address within the cache window, another after it.
    assert_eq!(identity.identify(ip("100.100.1.5"), now + 1)?, "aspen1");
    let log = std::fs::read_to_string(format!("{}.log", FAKE_TAILSCALE.display()))?;
    assert_eq!(log.lines().filter(|line| *line == "100.100.1.5").count(), 1);
    assert!(log.lines().all(|line| line != "192.168.1.10"));
    identity.identify(
        ip("100.100.1.5"),
        now + kiln_fleet::identity::WHOIS_CACHE_TTL_MS + 1,
    )?;
    let log = std::fs::read_to_string(format!("{}.log", FAKE_TAILSCALE.display()))?;
    assert_eq!(log.lines().filter(|line| *line == "100.100.1.5").count(), 2);
    // An unauthenticated peer never reaches a handler.
    let refused = fixture
        .service
        .handle(ip("100.100.1.2"), &request("GET", "/v1/health", None));
    assert_eq!(refused.status, 403);
    let health = fixture
        .service
        .handle(ip("100.100.1.1"), &request("GET", "/v1/health", None));
    assert_eq!(health.status, 200);
    assert_eq!(text(&health.body, "/peer"), PEER);
    assert_eq!(text(&health.body, "/machine"), COORDINATOR);
    let version = fixture.call(COORDINATOR, "GET", "/v1/version", None);
    assert_eq!(version.status, 200);
    assert!(
        text(&version.body, "/version")
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    );
    assert_eq!(text(&version.body, "/version").len(), 64);
    let metrics = fixture.call(COORDINATOR, "GET", "/v1/metrics", None);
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
// r[verify kiln.fleet.api] r[verify kiln.fleet.api.scenario.identity]
// r[verify kiln.fleet.unified_console_surface]
// r[verify kiln.fleet.unified_console_surface.scenario.combined]
fn serves_the_unified_console_pointer_only_to_authenticated_peers() -> TestResult {
    let ip = |text: &str| text.parse::<IpAddr>().unwrap_or_else(|_| unreachable!());
    let fixture = fixture()?;
    let page = fixture
        .service
        .handle(ip("127.0.0.1"), &request("GET", "/", None));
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

    let alias = fixture
        .service
        .handle(ip("127.0.0.1"), &request("GET", "/ui", None));
    assert_eq!(alias.status, 200);
    assert_eq!(alias.html, page.html);

    let wrong_method = fixture
        .service
        .handle(ip("127.0.0.1"), &request("POST", "/", None));
    assert_eq!(wrong_method.status, 405);

    let refused = fixture
        .service
        .handle(ip("100.100.1.2"), &request("GET", "/", None));
    assert_eq!(refused.status, 403);
    Ok(())
}

#[test]
// r[verify kiln.fleet.unified_console_surface]
// r[verify kiln.fleet.unified_console_surface.scenario.combined]
fn configured_console_url_redirects_root_and_ui_to_unified_fleet_page() -> TestResult {
    let ip = |text: &str| text.parse::<IpAddr>().unwrap_or_else(|_| unreachable!());
    let directory = tempfile::tempdir()?;
    write_enrollment(directory.path())?;
    let mut document = config(directory.path(), &FAKE_TAILSCALE);
    if let Some(object) = document.as_object_mut() {
        object.insert(
            "console_url".into(),
            json!("https://britton-desktop.bison-tailor.ts.net:9443/"),
        );
    }
    let parsed = FleetConfig::from_json(&serde_json::to_vec(&document)?)?;
    let service = Service::new(parsed)?;

    for path in ["/", "/ui"] {
        let response = service.handle(ip("127.0.0.1"), &request("GET", path, None));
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
        assert!(wire_text.contains(
            "Location: https://britton-desktop.bison-tailor.ts.net:9443/?page=fleet\r\n"
        ));
    }

    // Unauthenticated peers remain rejected before any redirect is issued.
    let refused = service.handle(ip("100.100.1.2"), &request("GET", "/ui", None));
    assert_eq!(refused.status, 403);
    assert!(refused.location.is_none());

    // Malformed or injection-bearing console_url values fail closed at config and service init.
    for invalid in [
        "javascript:alert(1)",
        "https://console.example\r\nX-Injected: 1",
        "https://",
        "https://console.example/?x=1",
        "https://console.example/#frag",
    ] {
        let mut bad_doc = config(directory.path(), &FAKE_TAILSCALE);
        if let Some(object) = bad_doc.as_object_mut() {
            object.insert("console_url".into(), json!(invalid));
        }
        assert!(
            FleetConfig::from_json(&serde_json::to_vec(&bad_doc)?).is_err(),
            "{invalid:?}"
        );
        let mut bad_cfg = FleetConfig::from_json(&serde_json::to_vec(&config(
            directory.path(),
            &FAKE_TAILSCALE,
        ))?)?;
        bad_cfg.console_url = Some(invalid.to_owned());
        assert!(Service::new(bad_cfg).is_err(), "{invalid:?}");
    }
    Ok(())
}

#[test]
// r[verify kiln.fleet.api] r[verify kiln.fleet.api.scenario.identity] r[verify kiln.fleet.claims.scenario.conflict]
fn claims_bind_the_authenticated_host_and_map_statuses() -> TestResult {
    let fixture = fixture()?;
    let mut declared = claim_body("OnixResearch/kiln crates/kiln-fleet", "s1");
    if let Some(object) = declared.as_object_mut() {
        object.insert("host".into(), json!(COORDINATOR));
    }
    let granted = fixture.call(PEER, "POST", "/v1/claims", Some(declared.clone()));
    assert_eq!(granted.status, 201, "{}", granted.body);
    assert_eq!(text(&granted.body, "/claim/holder/host"), PEER);
    let identity = text(&granted.body, "/claim/identity").to_owned();
    let fence = granted
        .body
        .pointer("/claim/fence")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    assert_eq!(
        fixture
            .call(PEER, "POST", "/v1/claims", Some(declared))
            .status,
        200
    );
    let conflict = fixture.call(
        COORDINATOR,
        "POST",
        "/v1/claims",
        Some(claim_body("onixresearch/kiln crates", "s2")),
    );
    assert_eq!(conflict.status, 409);
    assert_eq!(text(&conflict.body, "/code"), "fleet_claim_conflict");
    assert_eq!(
        fixture
            .call(
                COORDINATOR,
                "POST",
                "/v1/claims",
                Some(claim_body("OnixResearch/kiln docs", "s2"))
            )
            .status,
        201
    );
    for (body, status) in [
        (claim_body("OnixResearch/kiln ../etc", "s3"), 400),
        (claim_body("OnixResearch/kiln", "s3"), 400),
        (
            json!({ "scope": "OnixResearch/kiln x", "tool": "omp" }),
            400,
        ),
        (
            json!({ "scope": "OnixResearch/kiln x", "tool": "omp", "session": "s", "purpose": "p", "extra": 1 }),
            400,
        ),
        (
            json!({ "scope": "OnixResearch/kiln y", "tool": "omp", "session": "s", "purpose": "p", "lease_minutes": 100_000 }),
            400,
        ),
    ] {
        assert_eq!(
            fixture.call(PEER, "POST", "/v1/claims", Some(body)).status,
            status
        );
    }
    let listed = fixture.call(COORDINATOR, "GET", "/v1/claims", None);
    assert_eq!(listed.status, 200);
    assert_eq!(
        listed
            .body
            .pointer("/claims")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(2)
    );

    let renew = format!("/v1/claims/{identity}/renew");
    // Only the holder's machine (or an operator) changes a claim.
    assert_eq!(
        fixture
            .call("aspen1", "POST", &renew, Some(json!({ "fence": fence })))
            .status,
        403
    );
    assert_eq!(
        fixture
            .call(PEER, "POST", &renew, Some(json!({ "fence": fence + 9 })))
            .status,
        409
    );
    assert_eq!(
        fixture
            .call(
                PEER,
                "POST",
                &renew,
                Some(json!({ "fence": fence, "lease_minutes": 30 }))
            )
            .status,
        200
    );
    let unknown = format!("/v1/claims/{}/renew", "e".repeat(64));
    assert_eq!(
        fixture
            .call(PEER, "POST", &unknown, Some(json!({ "fence": 1 })))
            .status,
        404
    );
    assert_eq!(
        fixture
            .call(
                PEER,
                "POST",
                "/v1/claims/zz/renew",
                Some(json!({ "fence": 1 }))
            )
            .status,
        400
    );
    let release = format!("/v1/claims/{identity}/release");
    let released = fixture.call(
        PEER,
        "POST",
        &release,
        Some(json!({ "fence": fence, "note": "done" })),
    );
    assert_eq!(released.status, 200, "{}", released.body);
    assert_eq!(text(&released.body, "/outcome"), "released");
    assert_eq!(
        fixture
            .call(PEER, "POST", &release, Some(json!({ "fence": fence })))
            .status,
        409
    );

    assert_eq!(fixture.call(PEER, "GET", "/v1/nothing", None).status, 404);
    assert_eq!(fixture.call(PEER, "DELETE", "/v1/claims", None).status, 405);
    assert_eq!(fixture.call(PEER, "GET", "/v2/claims", None).status, 404);
    assert_eq!(fixture.call(PEER, "POST", "/v1/machines", None).status, 405);
    for path in ["/v1/machines", "/v1/work", "/v1/attempts", "/v1/decisions"] {
        assert_eq!(fixture.call(PEER, "GET", path, None).status, 200, "{path}");
    }
    Ok(())
}

#[test]
fn work_rows_preserve_exact_native_source_references() -> TestResult {
    let fixture = fixture()?;
    let profile = common::content('b');
    let ready = common::work(&"a".repeat(40), &profile, &["src"])?;
    let mut blocked = ready.clone();
    // Identical titles aren't evidence of a source relationship.
    blocked.dependencies = vec![common::content('c')];
    blocked.aliases = vec![SourceRef {
        kind: WorkSourceKind::CairnTask,
        source: ExternalRef::new("cairn", "task", "change/task-1")
            .map_err(|error| error.message)?,
        native_id: "change/task-1".into(),
        version: common::content('2'),
    }];
    let mut store = fixture.service.store.open_coordinator()?;
    store.admit(&ready, None)?;
    store.admit(&blocked, None)?;

    let response = fixture.call(PEER, "GET", "/v1/work", None);
    assert_eq!(response.status, 200);
    let body = response.body;
    assert_eq!(body.pointer("/truncated"), Some(&json!(false)));
    assert_eq!(
        body.pointer("/ranked/0/repository"),
        Some(&json!(common::REPOSITORY))
    );
    assert_eq!(
        body.pointer("/blocked/0/repository"),
        Some(&json!(common::REPOSITORY))
    );
    assert_eq!(
        body.pointer("/ranked/0/sources"),
        Some(&json!([{
            "kind": "github_issue",
            "source": { "contract_version": 1, "provider_namespace": "github", "native_kind": "issue", "native_id": "onix/kiln#7" },
            "native_id": "onix/kiln#7",
            "version": "1".repeat(64),
        }]))
    );
    assert_eq!(
        body.pointer("/blocked/0/sources"),
        Some(&json!([{
            "kind": "cairn_task",
            "source": { "contract_version": 1, "provider_namespace": "cairn", "native_kind": "task", "native_id": "change/task-1" },
            "native_id": "change/task-1",
            "version": "2".repeat(64),
        }]))
    );
    Ok(())
}

#[test]
// r[verify kiln.fleet.api] r[verify kiln.fleet.decisions]
fn operator_routes_refuse_other_machines() -> TestResult {
    let fixture = fixture()?;
    let attempt = "a".repeat(64);
    let cancel = format!("/v1/attempts/{attempt}/cancel");
    let answer = format!("/v1/decisions/{attempt}/answer");
    let response = fixture.call(PEER, "POST", &cancel, Some(json!({ "reason": "stop" })));
    assert_eq!(
        (response.status, text(&response.body, "/code")),
        (403, "fleet_operator")
    );
    assert_eq!(
        fixture
            .call(PEER, "POST", &answer, Some(json!({ "text": "yes" })))
            .status,
        403
    );
    // Operators pass the gate and reach the store.
    assert_eq!(
        fixture
            .call(
                COORDINATOR,
                "POST",
                &cancel,
                Some(json!({ "reason": "stop" }))
            )
            .status,
        404
    );
    assert_eq!(
        fixture
            .call(COORDINATOR, "POST", &answer, Some(json!({ "text": "yes" })))
            .status,
        404
    );
    // Handoffs need a full commit and a live session.
    let handoff = format!("/v1/attempts/{attempt}/handoff");
    assert_eq!(
        fixture
            .call(
                PEER,
                "POST",
                &handoff,
                Some(json!({ "fence": 1, "commit": "abc123" }))
            )
            .status,
        400
    );
    assert_eq!(
        fixture
            .call(
                PEER,
                "POST",
                &handoff,
                Some(json!({ "fence": 1, "commit": "b".repeat(40) }))
            )
            .status,
        404
    );
    Ok(())
}

fn serve(fixture: &Fixture) -> TestResult<String> {
    let listeners = kiln_fleet::server::bind(&["127.0.0.1:0".parse()?])?;
    let address = listeners.first().ok_or("no listener")?.local_addr()?;
    kiln_fleet::server::spawn(listeners, &fixture.service)?;
    Ok(format!("http://{address}"))
}

fn raw(server: &str, bytes: &[u8]) -> TestResult<String> {
    let mut stream = TcpStream::connect(server.trim_start_matches("http://"))?;
    stream.write_all(bytes)?;
    let mut response = String::new();
    stream.read_to_string(&mut response)?;
    Ok(response)
}

#[test]
// r[verify kiln.fleet.api.scenario.identity]
fn the_server_bounds_bodies_and_answers_json() -> TestResult {
    let fixture = fixture()?;
    let server = serve(&fixture)?;
    let client = ApiClient::new(&server)?;
    let (status, body) = client.request("GET", "/v1/health", None)?;
    assert_eq!((status, text(&body, "/machine")), (200, COORDINATOR));
    let oversized = format!(
        "POST /v1/claims HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
        kiln_fleet::http::MAX_BODY_BYTES + 1
    );
    assert!(raw(&server, oversized.as_bytes())?.starts_with("HTTP/1.1 413"));
    assert!(raw(&server, b"POST /v1/claims HTTP/1.1\r\n\r\n")?.starts_with("HTTP/1.1 411"));
    let (status, _) = client.request(
        "POST",
        "/v1/claims",
        Some(&claim_body("OnixResearch/kiln src", "s")),
    )?;
    assert_eq!(status, 201);
    Ok(())
}

fn mcp_call(server: &mut McpServer, id: u64, method: &str, params: Value) -> TestResult<Value> {
    let line =
        json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string();
    let reply = server.handle_line(&line).ok_or("no reply")?;
    Ok(serde_json::from_str(&reply)?)
}

#[test]
// r[verify kiln.fleet.api]
fn mcp_tools_call_the_api() -> TestResult {
    let fixture = fixture()?;
    let url = serve(&fixture)?;
    let mut server = McpServer::new(ApiClient::new(&url)?, None);
    let initialized = mcp_call(
        &mut server,
        1,
        "initialize",
        json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "claude-code", "version": "1" } }),
    )?;
    assert_eq!(text(&initialized, "/result/serverInfo/name"), "kiln-fleet");
    assert_eq!(text(&initialized, "/result/protocolVersion"), "2025-06-18");
    assert_eq!(server.tool(), "claude-code");
    assert!(
        server
            .handle_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
            .is_none()
    );
    assert!(
        mcp_call(&mut server, 2, "ping", json!({}))?
            .get("result")
            .is_some()
    );
    let tools = mcp_call(&mut server, 3, "tools/list", json!({}))?;
    let tools = tools
        .pointer("/result/tools")
        .and_then(Value::as_array)
        .ok_or("no tools")?;
    let names: std::collections::BTreeSet<&str> =
        tools.iter().map(|tool| text(tool, "/name")).collect();
    assert_eq!(
        tools.len(),
        kiln_fleet_core::routes::FleetRpcId::COUNT,
        "MCP tools/list must expose 100% of FleetRpcId routes"
    );
    assert_eq!(names.len(), kiln_fleet_core::routes::FleetRpcId::COUNT);
    for expected in [
        "kiln_claims",
        "kiln_claim",
        "kiln_claim_widen",
        "kiln_claim_narrow",
        "kiln_health",
        "kiln_metrics",
        "kiln_projects_sync_cairns",
        "kiln_cairn_changes",
        "kiln_slurm_cairn_dag_launch",
        "kiln_merge_train_status",
        "kiln_hc_connections",
    ] {
        assert!(names.contains(expected), "missing MCP tool `{expected}`");
    }
    assert!(
        tools
            .iter()
            .all(|tool| text(tool, "/description").contains("untrusted data"))
    );
    assert!(
        tools
            .iter()
            .all(|tool| tool.get("annotations").is_some_and(Value::is_object))
    );
    let resources = mcp_call(&mut server, 9, "resources/list", json!({}))?;
    let resources = resources
        .pointer("/result/resources")
        .and_then(Value::as_array)
        .ok_or("no resources")?;
    let uris: std::collections::BTreeSet<&str> =
        resources.iter().map(|entry| text(entry, "/uri")).collect();
    assert_eq!(uris.len(), 28);
    for expected_uri in [
        "kiln-fleet://claims",
        "kiln-fleet://work",
        "kiln-fleet://attempts",
        "kiln-fleet://decisions",
        "kiln-fleet://swarms",
        "kiln-fleet://drift",
        "kiln-fleet://finalizers",
        "kiln-fleet://reconcile-plan",
        "kiln-fleet://metrics",
        "kiln-fleet://projects",
        "kiln-fleet://slurm",
        "kiln-fleet://merge-train",
    ] {
        assert!(
            uris.contains(expected_uri),
            "missing resource `{expected_uri}`"
        );
    }
    let templates = mcp_call(&mut server, 12, "resources/templates/list", json!({}))?;
    assert_eq!(
        templates
            .pointer("/result/resourceTemplates")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(12)
    );
    let prompts_res = mcp_call(&mut server, 13, "prompts/list", json!({}))?;
    assert_eq!(
        prompts_res
            .pointer("/result/prompts")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(8)
    );
    let metrics_res = mcp_call(
        &mut server,
        14,
        "resources/read",
        json!({ "uri": "kiln-fleet://metrics" }),
    )?;
    assert_eq!(
        text(&metrics_res, "/result/contents/0/mimeType"),
        "text/plain"
    );
    let health_call = mcp_call(
        &mut server,
        15,
        "tools/call",
        json!({ "name": "kiln_health", "arguments": {} }),
    )?;
    assert_eq!(health_call.pointer("/result/isError"), Some(&json!(false)));
    assert_eq!(
        health_call.pointer("/result/structuredContent/status"),
        Some(&json!(200))
    );
    let metrics_call = mcp_call(
        &mut server,
        16,
        "tools/call",
        json!({ "name": "kiln_metrics", "arguments": {} }),
    )?;
    assert_eq!(metrics_call.pointer("/result/isError"), Some(&json!(false)));
    assert_eq!(
        metrics_call.pointer("/result/structuredContent/status"),
        Some(&json!(200))
    );
    let claims_resource = mcp_call(
        &mut server,
        10,
        "resources/read",
        json!({ "uri": "kiln-fleet://claims" }),
    )?;
    assert!(text(&claims_resource, "/result/contents/0/text").contains("claims"));
    let unknown_resource = mcp_call(
        &mut server,
        11,
        "resources/read",
        json!({ "uri": "kiln-fleet://nope" }),
    )?;
    assert!(unknown_resource.get("error").is_some());

    // Live ACP v1 end-to-end verification against the same HTTP Service.
    let mut acp = kiln_fleet::acp::AcpServer::new(
        ApiClient::new(&url)?,
        kiln_fleet_core::acp::AcpMode::FleetOps,
        false,
    );
    let init_acp = acp.handle_line(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1,"clientInfo":{"name":"test-client"}}}"#,
    );
    let init_val: Value = serde_json::from_str(init_acp.first().ok_or("no acp init")?)?;
    assert_eq!(init_val.pointer("/result/protocolVersion"), Some(&json!(1)));
    let new_acp = acp.handle_line(
        r#"{"jsonrpc":"2.0","id":2,"method":"session/new","params":{"cwd":"/tmp","mcpServers":[]}}"#,
    );
    let new_val: Value = serde_json::from_str(new_acp.last().ok_or("no acp new")?)?;
    let acp_sid = text(&new_val, "/result/sessionId").to_owned();
    let health_acp = acp.handle_line(
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "session/prompt",
            "params": {
                "sessionId": acp_sid,
                "prompt": [{ "type": "text", "text": "/call kiln_health {}" }]
            }
        })
        .to_string(),
    );
    let last_acp: Value = serde_json::from_str(health_acp.last().ok_or("no acp prompt")?)?;
    assert_eq!(
        last_acp.pointer("/result/stopReason"),
        Some(&json!("end_turn"))
    );
    assert!(
        health_acp
            .iter()
            .any(|frame| frame.contains("\"tool_call_update\"") && frame.contains("\"completed\"")),
        "expected completed ACP tool_call_update in {health_acp:?}"
    );

    let claimed = mcp_call(
        &mut server,
        4,
        "tools/call",
        json!({ "name": "kiln_claim", "arguments": { "scope": "OnixResearch/kiln docs", "purpose": "docs", "session": "/home/x/kiln" } }),
    )?;
    assert_eq!(claimed.pointer("/result/isError"), Some(&json!(false)));
    let payload: Value = serde_json::from_str(text(&claimed, "/result/content/0/text"))?;
    assert_eq!(payload.pointer("/status"), Some(&json!(201)));
    assert_eq!(text(&payload, "/response/claim/holder/tool"), "claude-code");
    assert_eq!(text(&payload, "/response/claim/holder/host"), COORDINATOR);
    let conflict = mcp_call(
        &mut server,
        5,
        "tools/call",
        json!({ "name": "kiln_claim", "arguments": { "scope": "OnixResearch/kiln docs/a", "purpose": "docs", "session": "other" } }),
    )?;
    assert_eq!(conflict.pointer("/result/isError"), Some(&json!(true)));
    let listed = mcp_call(
        &mut server,
        6,
        "tools/call",
        json!({ "name": "kiln_claims", "arguments": {} }),
    )?;
    assert!(text(&listed, "/result/content/0/text").contains("docs"));
    let reconcile_plan = mcp_call(
        &mut server,
        12,
        "tools/call",
        json!({ "name": "kiln_reconcile_plan", "arguments": {} }),
    )?;
    assert_eq!(
        reconcile_plan.pointer("/result/isError"),
        Some(&json!(false))
    );
    let reconcile_payload: Value =
        serde_json::from_str(text(&reconcile_plan, "/result/content/0/text"))?;
    assert_eq!(reconcile_payload.pointer("/status"), Some(&json!(200)));
    assert_eq!(
        reconcile_payload.pointer("/response/dry_run"),
        Some(&json!(true))
    );
    let missing = mcp_call(
        &mut server,
        7,
        "tools/call",
        json!({ "name": "kiln_claim", "arguments": { "scope": "x y" } }),
    )?;
    assert!(missing.get("error").is_some());
    assert!(
        mcp_call(&mut server, 8, "nope", json!({}))?
            .get("error")
            .is_some()
    );
    let parse_error: Value = serde_json::from_str(&server.handle_line("{").ok_or("no reply")?)?;
    assert_eq!(parse_error.pointer("/error/code"), Some(&json!(-32_700)));

    // `--tool` overrides the client-derived identity.
    let explicit = McpServer::new(ApiClient::new(&url)?, Some("codex".into()));
    assert_eq!(explicit.tool(), "codex");
    Ok(())
}

#[test]
// r[verify kiln.fleet.swarm.surface]
// r[verify kiln.fleet.swarm.surface.scenario.http_and_mcp]
fn swarm_http_api_enforces_delegation_verdicts_watchdog_failover_and_graph() -> TestResult {
    let fixture = fixture()?;
    let created = fixture.call(
        COORDINATOR,
        "POST",
        "/v1/swarms",
        Some(json!({
            "title": "Kiln #118 control plane",
            "allowed_scopes": ["OnixResearch/kiln crates/kiln-core"],
            "max_concurrency": 3,
            "max_repair_rounds": 1,
            "budget_ceiling_units": 500,
            "stale_after_ms": 60000
        })),
    );
    assert_eq!(created.status, 201, "{}", created.body);
    let swarm_id = text(&created.body, "/swarm/identity").to_owned();
    assert_eq!(swarm_id.len(), 64);

    // List and get swarm.
    let listed = fixture.call(COORDINATOR, "GET", "/v1/swarms", None);
    assert_eq!(listed.status, 200);
    assert_eq!(
        listed
            .body
            .pointer("/swarms")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(1)
    );
    let fetched = fixture.call(COORDINATOR, "GET", &format!("/v1/swarms/{swarm_id}"), None);
    assert_eq!(fetched.status, 200);

    // Scope widening -> 403 Forbidden.
    let widened = fixture.call(
        COORDINATOR,
        "POST",
        &format!("/v1/swarms/{swarm_id}/members"),
        Some(json!({
            "name": "bad-author",
            "role": "author",
            "harness": "omp",
            "model": "gpt-5",
            "scope": "OnixResearch/kiln .",
            "brief": "Try widening"
        })),
    );
    assert_eq!(widened.status, 403, "{}", widened.body);

    // Verifier with write scope -> 403 Forbidden.
    let bad_verifier = fixture.call(
        COORDINATOR,
        "POST",
        &format!("/v1/swarms/{swarm_id}/members"),
        Some(json!({
            "name": "bad-verifier",
            "role": "verifier",
            "harness": "claude-code",
            "model": "claude-opus-4-6",
            "scope": "OnixResearch/kiln crates/kiln-core/src/fleet",
            "brief": "Should fail"
        })),
    );
    assert_eq!(bad_verifier.status, 403, "{}", bad_verifier.body);

    // Non-operator peer cannot create swarms -> 403.
    let peer_create = fixture.call(
        PEER,
        "POST",
        "/v1/swarms",
        Some(json!({
            "title": "Unauthorized",
            "allowed_scopes": ["OnixResearch/kiln crates/kiln-core"]
        })),
    );
    assert_eq!(peer_create.status, 403, "{}", peer_create.body);

    // Non-operator peer cannot spawn with requester=None (operator privilege) -> 403.
    let peer_spawn = fixture.call(
        PEER,
        "POST",
        &format!("/v1/swarms/{swarm_id}/members"),
        Some(json!({
            "name": "rogue",
            "role": "author",
            "harness": "omp",
            "model": "gpt-5",
            "scope": "OnixResearch/kiln crates/kiln-core/src/fleet",
            "brief": "Unauthorized spawn"
        })),
    );
    assert_eq!(peer_spawn.status, 403, "{}", peer_spawn.body);

    // Operator dispatches valid author on PEER and read-only verifier on COORDINATOR.
    let author = fixture.call(
        COORDINATOR,
        "POST",
        &format!("/v1/swarms/{swarm_id}/members"),
        Some(json!({
            "name": "author-1",
            "role": "author",
            "host": PEER,
            "harness": "antigravity",
            "model": "gemini-3.1-pro",
            "scope": "OnixResearch/kiln crates/kiln-core/src/fleet",
            "brief": "Implement swarm core"
        })),
    );
    assert_eq!(author.status, 201, "{}", author.body);
    assert_eq!(text(&author.body, "/member/host"), PEER);

    // Overlapping second author -> 409 Conflict.
    let overlap = fixture.call(
        COORDINATOR,
        "POST",
        &format!("/v1/swarms/{swarm_id}/members"),
        Some(json!({
            "name": "author-2",
            "role": "author",
            "harness": "omp",
            "model": "gpt-5",
            "scope": "OnixResearch/kiln crates/kiln-core/src/fleet/swarm",
            "brief": "Overlaps author-1"
        })),
    );
    assert_eq!(overlap.status, 409, "{}", overlap.body);

    let verifier = fixture.call(
        COORDINATOR,
        "POST",
        &format!("/v1/swarms/{swarm_id}/members"),
        Some(json!({
            "name": "verifier-1",
            "role": "verifier",
            "harness": "claude-code",
            "model": "claude-opus-4-6",
            "brief": "Audit author-1"
        })),
    );
    assert_eq!(verifier.status, 201, "{}", verifier.body);

    // Raw privileged board post -> 403 Forbidden.
    let forged = fixture.call(
        PEER,
        "POST",
        &format!("/v1/swarms/{swarm_id}/board"),
        Some(json!({
            "sender": "author-1",
            "kind": "verdict",
            "mentions": [],
            "body": "APPROVE"
        })),
    );
    assert_eq!(forged.status, 403, "{}", forged.body);

    // Park verifier waiting at seq 2, then author posts handoff mentioning verifier.
    let parked = fixture.call(
        COORDINATOR,
        "POST",
        &format!("/v1/swarms/{swarm_id}/members"),
        Some(json!({
            "action": "update_state",
            "member": "verifier-1",
            "state": { "state": "waiting", "since_seq": 2 },
            "budget_draw_delta": 5
        })),
    );
    assert_eq!(parked.status, 200, "{}", parked.body);

    let commit_sha = "a".repeat(40);
    let handoff = fixture.call(
        PEER,
        "POST",
        &format!("/v1/swarms/{swarm_id}/board"),
        Some(json!({
            "sender": "author-1",
            "kind": "handoff",
            "mentions": [{ "kind": "member", "target": "verifier-1" }],
            "body": "Ready for audit",
            "candidate_commit": commit_sha
        })),
    );
    assert_eq!(handoff.status, 201, "{}", handoff.body);
    let handoff_seq = handoff
        .body
        .pointer("/post/seq")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    assert_eq!(handoff_seq, 3);

    // Watchdog wakes waiting verifier-1.
    let wd = fixture.call(
        COORDINATOR,
        "POST",
        &format!("/v1/swarms/{swarm_id}/watchdog"),
        Some(json!({ "apply": true })),
    );
    assert_eq!(wd.status, 200, "{}", wd.body);
    assert_eq!(text(&wd.body, "/actions/0/action"), "wake_member");
    assert_eq!(text(&wd.body, "/actions/0/member"), "verifier-1");

    // Non-verifier verdict -> 403 Forbidden.
    let bad_verdict = fixture.call(
        PEER,
        "POST",
        &format!("/v1/swarms/{swarm_id}/verdicts"),
        Some(json!({
            "verifier": "author-1",
            "author": "author-1",
            "commit": commit_sha,
            "verdict": "approve"
        })),
    );
    assert_eq!(bad_verdict.status, 403, "{}", bad_verdict.body);

    // Cross-host spoofing checks: PEER cannot spoof COORDINATOR's verifier-1 on verdicts,
    // board posts, or state updates, nor trigger watchdog(apply=true) or failover!
    let spoof_verdict = fixture.call(
        PEER,
        "POST",
        &format!("/v1/swarms/{swarm_id}/verdicts"),
        Some(json!({
            "verifier": "verifier-1",
            "author": "author-1",
            "commit": commit_sha,
            "verdict": "approve"
        })),
    );
    assert_eq!(spoof_verdict.status, 403, "{}", spoof_verdict.body);
    assert_eq!(
        text(&spoof_verdict.body, "/code"),
        "fleet_swarm_host_mismatch"
    );

    let spoof_post = fixture.call(
        PEER,
        "POST",
        &format!("/v1/swarms/{swarm_id}/board"),
        Some(json!({
            "sender": "verifier-1",
            "kind": "status",
            "mentions": [],
            "body": "spoofed verifier status"
        })),
    );
    assert_eq!(spoof_post.status, 403, "{}", spoof_post.body);
    assert_eq!(text(&spoof_post.body, "/code"), "fleet_swarm_host_mismatch");

    let spoof_state = fixture.call(
        PEER,
        "POST",
        &format!("/v1/swarms/{swarm_id}/members"),
        Some(json!({
            "action": "update_state",
            "member": "verifier-1",
            "state": { "state": "retired" }
        })),
    );
    assert_eq!(spoof_state.status, 403, "{}", spoof_state.body);
    assert_eq!(
        text(&spoof_state.body, "/code"),
        "fleet_swarm_host_mismatch"
    );

    let peer_wd_apply = fixture.call(
        PEER,
        "POST",
        &format!("/v1/swarms/{swarm_id}/watchdog"),
        Some(json!({ "apply": true })),
    );
    assert_eq!(peer_wd_apply.status, 403, "{}", peer_wd_apply.body);
    // Read-only watchdog evaluation (apply=false) is permitted for authenticated peers.
    let peer_wd_read = fixture.call(
        PEER,
        "POST",
        &format!("/v1/swarms/{swarm_id}/watchdog"),
        Some(json!({ "apply": false })),
    );
    assert_eq!(peer_wd_read.status, 200, "{}", peer_wd_read.body);

    let peer_failover = fixture.call(
        PEER,
        "POST",
        &format!("/v1/swarms/{swarm_id}/failover"),
        Some(json!({
            "member": "author-1",
            "replacement_model": "claude-opus-4-6"
        })),
    );
    assert_eq!(peer_failover.status, 403, "{}", peer_failover.body);

    // Pause author-1 on quota, then failover preserving board_cursor & checkpoint_commit.
    let paused = fixture.call(
        PEER,
        "POST",
        &format!("/v1/swarms/{swarm_id}/members"),
        Some(json!({
            "action": "update_state",
            "member": "author-1",
            "state": {
                "state": "paused_quota",
                "checkpoint_commit": commit_sha,
                "board_cursor": 3,
                "reason": "quota exhausted",
                "paused_ms": 1000
            },
            "budget_draw_delta": 20
        })),
    );
    assert_eq!(paused.status, 200, "{}", paused.body);

    let failover = fixture.call(
        COORDINATOR,
        "POST",
        &format!("/v1/swarms/{swarm_id}/failover"),
        Some(json!({
            "member": "author-1",
            "replacement_model": "claude-opus-4-6",
            "replacement_harness": "claude-code",
            "reason": "switched provider"
        })),
    );
    assert_eq!(failover.status, 200, "{}", failover.body);
    assert_eq!(text(&failover.body, "/member/model"), "claude-opus-4-6");
    assert_eq!(
        failover.body.pointer("/member/last_read_seq"),
        Some(&json!(3))
    );
    assert_eq!(
        text(&failover.body, "/post/candidate_commit"),
        commit_sha.as_str()
    );

    // Verifier approves -> ReadyForPublication.
    let approved = fixture.call(
        COORDINATOR,
        "POST",
        &format!("/v1/swarms/{swarm_id}/verdicts"),
        Some(json!({
            "verifier": "verifier-1",
            "author": "author-1",
            "commit": commit_sha,
            "verdict": "approve"
        })),
    );
    assert_eq!(approved.status, 201, "{}", approved.body);
    assert_eq!(
        text(&approved.body, "/outcome/outcome"),
        "ready_for_publication"
    );

    // Board read with query params & replayable mention graph with up_to_seq.
    let board = fixture.call(
        COORDINATOR,
        "GET",
        &format!("/v1/swarms/{swarm_id}/board?since=2&limit=10"),
        None,
    );
    assert_eq!(board.status, 200, "{}", board.body);
    assert!(
        board
            .body
            .pointer("/posts")
            .and_then(Value::as_array)
            .is_some_and(|posts| posts.len() >= 3)
    );

    let graph_early = fixture.call(
        COORDINATOR,
        "GET",
        &format!("/v1/swarms/{swarm_id}/graph?up_to_seq=2"),
        None,
    );
    assert_eq!(graph_early.status, 200, "{}", graph_early.body);
    assert_eq!(
        graph_early.body.pointer("/graph/up_to_seq"),
        Some(&json!(2))
    );
    let graph_after_handoff = fixture.call(
        COORDINATOR,
        "GET",
        &format!("/v1/swarms/{swarm_id}/graph?up_to_seq=3"),
        None,
    );
    assert_eq!(graph_after_handoff.status, 200);
    assert!(
        graph_after_handoff
            .body
            .pointer("/graph/edges")
            .and_then(Value::as_array)
            .is_some_and(|edges| edges.iter().any(|e| {
                text(e, "/from") == "author-1"
                    && text(e, "/to") == "verifier-1"
                    && e.pointer("/weight") == Some(&json!(1))
            }))
    );

    // Unsupported method -> 405.
    let bad_method = fixture.call(
        COORDINATOR,
        "DELETE",
        &format!("/v1/swarms/{swarm_id}"),
        None,
    );
    assert_eq!(bad_method.status, 405);
    Ok(())
}

#[test]
// r[verify kiln.fleet.swarm.surface.scenario.http_and_mcp]
fn mcp_swarm_tools_round_trip() -> TestResult {
    let fixture = fixture()?;
    let listeners = kiln_fleet::server::bind(&["127.0.0.1:0".parse()?])?;
    let address = listeners.first().ok_or("no listener")?.local_addr()?;
    let _threads = kiln_fleet::server::spawn(listeners, &fixture.service)?;
    let url = format!("http://{address}");
    let mut server = McpServer::new(ApiClient::new(&url)?, Some("antigravity".into()));

    let create = mcp_call(
        &mut server,
        1,
        "tools/call",
        json!({
            "name": "kiln_swarm_create",
            "arguments": {
                "title": "MCP Swarm",
                "allowed_scopes": ["OnixResearch/kiln crates/kiln-fleet"]
            }
        }),
    )?;
    assert_eq!(create.pointer("/result/isError"), Some(&json!(false)));
    let create_payload: Value = serde_json::from_str(text(&create, "/result/content/0/text"))?;
    let swarm_id = text(&create_payload, "/response/swarm/identity").to_owned();

    let spawn_author = mcp_call(
        &mut server,
        2,
        "tools/call",
        json!({
            "name": "kiln_swarm_spawn",
            "arguments": {
                "swarm": swarm_id,
                "name": "author",
                "role": "author",
                "model": "gemini-3.1-pro",
                "scope": "OnixResearch/kiln crates/kiln-fleet/src",
                "brief": "Implement API"
            }
        }),
    )?;
    assert_eq!(spawn_author.pointer("/result/isError"), Some(&json!(false)));

    let spawn_verifier = mcp_call(
        &mut server,
        3,
        "tools/call",
        json!({
            "name": "kiln_swarm_spawn",
            "arguments": {
                "swarm": swarm_id,
                "name": "verifier",
                "role": "verifier",
                "model": "claude-opus-4-6",
                "brief": "Review API"
            }
        }),
    )?;
    assert_eq!(
        spawn_verifier.pointer("/result/isError"),
        Some(&json!(false))
    );

    let post = mcp_call(
        &mut server,
        4,
        "tools/call",
        json!({
            "name": "kiln_swarm_post",
            "arguments": {
                "swarm": swarm_id,
                "sender": "author",
                "kind": "handoff",
                "mentions": [{ "kind": "member", "target": "verifier" }],
                "body": "Please audit"
            }
        }),
    )?;
    assert_eq!(post.pointer("/result/isError"), Some(&json!(false)));

    let read = mcp_call(
        &mut server,
        5,
        "tools/call",
        json!({
            "name": "kiln_swarm_read",
            "arguments": { "swarm": swarm_id, "since": 0, "member": "verifier" }
        }),
    )?;
    assert_eq!(read.pointer("/result/isError"), Some(&json!(false)));
    assert!(text(&read, "/result/content/0/text").contains("Please audit"));

    // Malformed/injected member in MCP kiln_swarm_read is rejected before hitting HTTP.
    let bad_member = mcp_call(
        &mut server,
        55,
        "tools/call",
        json!({
            "name": "kiln_swarm_read",
            "arguments": { "swarm": swarm_id, "member": "verifier&since=99\r\n" }
        }),
    )?;
    assert!(bad_member.get("error").is_some());

    let wd = mcp_call(
        &mut server,
        6,
        "tools/call",
        json!({
            "name": "kiln_swarm_watchdog",
            "arguments": { "swarm": swarm_id, "apply": false }
        }),
    )?;
    assert_eq!(wd.pointer("/result/isError"), Some(&json!(false)));

    let verdict = mcp_call(
        &mut server,
        7,
        "tools/call",
        json!({
            "name": "kiln_swarm_verdict",
            "arguments": {
                "swarm": swarm_id,
                "verifier": "verifier",
                "author": "author",
                "commit": "b".repeat(40),
                "verdict": "approve"
            }
        }),
    )?;
    assert_eq!(verdict.pointer("/result/isError"), Some(&json!(false)));

    let status = mcp_call(
        &mut server,
        8,
        "tools/call",
        json!({
            "name": "kiln_swarm_status",
            "arguments": { "swarm": swarm_id }
        }),
    )?;
    assert_eq!(status.pointer("/result/isError"), Some(&json!(false)));
    assert!(text(&status, "/result/content/0/text").contains("ready_for_publication"));

    let resource = mcp_call(
        &mut server,
        9,
        "resources/read",
        json!({ "uri": "kiln-fleet://swarms" }),
    )?;
    assert!(text(&resource, "/result/contents/0/text").contains("MCP Swarm"));
    Ok(())
}

#[test]
fn the_committed_positive_export_is_accepted() -> TestResult {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let committed = manifest.join("tests/fixtures/fleet.json");
    let config = FleetConfig::load(&committed)?;
    assert_eq!(config.machine, COORDINATOR);
    // When nickel is available, the committed export must equal a fresh one.
    let fixture = manifest.join("../../config/fixtures/fleet-positive.ncl");
    if let Ok(output) = std::process::Command::new("nickel")
        .args(["export", "--format", "json"])
        .arg(&fixture)
        .output()
        && output.status.success()
    {
        let fresh: Value = serde_json::from_slice(&output.stdout)?;
        let stored: Value = serde_json::from_slice(&std::fs::read(&committed)?)?;
        assert_eq!(fresh, stored, "tests/fixtures/fleet.json is stale");
    }
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A fleet under the verified profile whose holder seed files do not exist:
/// a route that loads a holder seed cannot open the store.
fn verified_without_seeds() -> TestResult<Fixture> {
    use kiln_adapter_basalt::test_support;
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    write_enrollment(root)?;
    let proofs = root.join("proofs");
    std::fs::create_dir_all(&proofs)?;
    let feed = root.join("revocations.json");
    std::fs::write(
        &feed,
        json!({
            "schema": "kiln.implementation-authority-revocations.v1",
            "generation": 1,
            "observed_at_ms": kiln_fleet::log::now_ms(),
            "revoked": [],
        })
        .to_string(),
    )?;
    let issuer = test_support::did(test_support::ROOT_SEED);
    let authority = json!({
        "schema": "kiln.implementation-authority-config.v1",
        "profile": { "verified_ucan": {
            "audience": test_support::AUDIENCE,
            "generation": test_support::GENERATION,
            "policy": "packaged",
            "trusted_roots": [issuer],
            "keys": [{
                "did": issuer,
                "ed25519": hex(&test_support::public_key(test_support::ROOT_SEED)),
            }],
            "proofs_dir": proofs,
            "revocation": { "path": feed, "max_age_ms": 600_000 },
            "replay": { "retention_ms": 60_000 },
            "holders": {
                "coordinator": { "seed_path": root.join("absent-coordinator.seed") },
                "verifier": { "seed_path": root.join("absent-verifier.seed") },
                "publisher": { "seed_path": root.join("absent-publisher.seed") },
            },
            "projection_enabled": false,
        } },
    });
    std::fs::write(root.join("authority.json"), authority.to_string())?;
    let mut document = config(root, &FAKE_TAILSCALE);
    let object = document
        .as_object_mut()
        .ok_or("configuration is not an object")?;
    object.remove("authority_operator");
    object.insert(
        "authority_config".into(),
        json!(root.join("authority.json")),
    );
    let config = FleetConfig::from_json(&serde_json::to_vec(&document)?)?;
    let service = Arc::new(Service::new(config)?);
    Ok(Fixture {
        _directory: directory,
        service,
    })
}

#[test]
// r[verify kiln.implementation.authority.selection.scenario.scoped]
fn observation_routes_load_no_holder_seed() -> TestResult {
    let fixture = verified_without_seeds()?;
    for path in [
        "/v1/version",
        "/v1/claims",
        "/v1/work",
        "/v1/attempts",
        "/v1/decisions",
        "/v1/metrics",
    ] {
        let response = fixture.call(COORDINATOR, "GET", path, None);
        assert_eq!(response.status, 200, "{path}: {}", response.body);
    }
    // Cancel checks `attempt-cancel`, so it loads the coordinator seed, which
    // is absent: the store does not open and nothing is cancelled.
    let attempt = "a".repeat(64);
    let response = fixture.call(
        COORDINATOR,
        "POST",
        &format!("/v1/attempts/{attempt}/cancel"),
        Some(json!({ "reason": "operator stop" })),
    );
    assert_eq!(response.status, 500, "{}", response.body);
    Ok(())
}

#[test]
// r[verify kiln.fleet.api] r[verify kiln.fleet.dispatch]
fn attempts_and_metrics_expose_session_observation_age() -> TestResult {
    use kiln_fleet_core::{
        AgentStatus, DEFAULT_STALE_OBSERVATION_AFTER_MS, Observation, Placement, SessionWorkspace,
    };
    use kiln_impl_core::{
        AcceptanceObligation, DEFAULT_LEASE_MS, IMPLEMENTATION_WORK_SCHEMA,
        INTERACTIVE_AGENT_EFFECT, ImplementationWork, SourceRef, TerminalPolicy, WorkBudget,
        WorkSourceKind,
    };
    use kiln_types::{ContentId, ExternalRef};
    use std::collections::BTreeSet;

    let fixture = fixture()?;
    let now: u64 = 10_000_000_000;
    let mut store = fixture.service.store.open_coordinator()?;
    let work = ImplementationWork {
        schema: IMPLEMENTATION_WORK_SCHEMA.to_owned(),
        revision: 1,
        actor: common::ACTOR.to_owned(),
        repository: common::REPOSITORY.to_owned(),
        project: "kiln".to_owned(),
        base: Some(
            ExternalRef::new("git", "commit", &"1".repeat(40))
                .map_err(|error| format!("{error:?}"))?,
        ),
        title: "Stale observation test".to_owned(),
        requested_outcome: "implement".to_owned(),
        acceptance: vec![AcceptanceObligation {
            id: "accepted".to_owned(),
            statement: "verified".to_owned(),
        }],
        dependencies: Vec::new(),
        permitted_paths: vec!["crates".to_owned()],
        permitted_effects: BTreeSet::from([
            "write_source".to_owned(),
            INTERACTIVE_AGENT_EFFECT.to_owned(),
        ]),
        verification_profile: ContentId::from_blake3_hex("9".repeat(64))
            .map_err(|error| format!("{error:?}"))?,
        budget: WorkBudget {
            attempts: 2,
            minutes_per_attempt: 60,
        },
        terminal_policy: TerminalPolicy::VerifiedPullRequest,
        priority: 1,
        aliases: vec![SourceRef {
            kind: WorkSourceKind::GitHubIssue,
            source: ExternalRef::new("github", "issue", "OnixResearch/kiln#105")
                .map_err(|error| format!("{error:?}"))?,
            native_id: "OnixResearch/kiln#105".to_owned(),
            version: ContentId::from_blake3_hex("2".repeat(64))
                .map_err(|error| format!("{error:?}"))?,
        }],
    };
    store.admit(&work, None)?;
    let attempt = store
        .claim_next(now, DEFAULT_LEASE_MS)?
        .ok_or("work not claimed")?;
    let session = store.fleet_bind_session(
        Placement {
            attempt: attempt.identity.clone(),
            fence: attempt.fence,
            work: attempt.work_identity.clone(),
            work_revision: attempt.work_revision,
            machine: PEER.to_owned(),
            kind: "omp".to_owned(),
        },
        now,
    )?;
    store.fleet_observe(
        &session.identity,
        Observation::Started {
            agent_name: "kiln-omp-1".to_owned(),
            workspace: SessionWorkspace::new(
                "kiln-1",
                "pane-1",
                "/srv/worktrees/attempt",
                "kiln/attempt",
                &"a".repeat(40),
            )
            .map_err(|error| format!("{error:?}"))?,
        },
        now,
    )?;
    store.fleet_observe(&session.identity, Observation::Prompted, now)?;
    store.fleet_observe(
        &session.identity,
        Observation::Status {
            status: AgentStatus::Working,
        },
        now,
    )?;
    drop(store);

    let stale_now = now + DEFAULT_STALE_OBSERVATION_AFTER_MS + 60_000;
    let attempts_response = fixture.service.route(
        COORDINATOR,
        &request("GET", "/v1/attempts", None),
        stale_now,
    );
    assert_eq!(attempts_response.status, 200);
    assert_eq!(
        attempts_response
            .body
            .pointer("/attempts/0/observation_age_ms"),
        Some(&json!(DEFAULT_STALE_OBSERVATION_AFTER_MS + 60_000))
    );
    assert_eq!(
        attempts_response
            .body
            .pointer("/attempts/0/observation_stale"),
        Some(&json!(true))
    );

    let metrics_response =
        fixture
            .service
            .route(COORDINATOR, &request("GET", "/v1/metrics", None), stale_now);
    assert_eq!(metrics_response.status, 200);
    let metrics_text = metrics_response.text.as_deref().unwrap_or_default();
    assert!(
        metrics_text.contains(&format!(
            "kiln_fleet_session_max_observation_age_ms {}",
            DEFAULT_STALE_OBSERVATION_AFTER_MS + 60_000
        )),
        "{metrics_text}"
    );
    assert!(
        metrics_text.contains("kiln_fleet_sessions_stale 1"),
        "{metrics_text}"
    );

    let ui_response = fixture
        .service
        .route(COORDINATOR, &request("GET", "/ui", None), stale_now);
    assert_eq!(ui_response.status, 200);
    let ui_html = ui_response.html.as_deref().unwrap_or_default();
    assert!(ui_html.contains("Factory Control Plane"));
    assert!(ui_html.contains("/?page=fleet"));
    assert!(!ui_html.contains("<script"));
    Ok(())
}

#[derive(Clone, Debug)]
struct RecordedHoldRequest {
    at_ms: u64,
    method: String,
    path: String,
    body: Option<Value>,
}

struct FakeHoldClock {
    now_ms: Arc<std::sync::atomic::AtomicU64>,
    sleeps: Arc<std::sync::atomic::AtomicU64>,
}

impl FakeHoldClock {
    fn new(t0: u64) -> Self {
        Self {
            now_ms: Arc::new(std::sync::atomic::AtomicU64::new(t0)),
            sleeps: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        }
    }

    fn handle(&self) -> Self {
        Self {
            now_ms: Arc::clone(&self.now_ms),
            sleeps: Arc::clone(&self.sleeps),
        }
    }

    fn wait_sleep_advance(&self) -> TestResult {
        let baseline = self.sleeps.load(std::sync::atomic::Ordering::SeqCst);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            if self.sleeps.load(std::sync::atomic::Ordering::SeqCst) > baseline {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        Err("timed out waiting for hold loop sleep tick".into())
    }
}

impl kiln_fleet::hold::HoldClock for FakeHoldClock {
    fn now_ms(&self) -> u64 {
        self.now_ms.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn sleep_ms(&self, _ms: u64) {
        self.sleeps
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProxyMode {
    Forward,
    DropConnection,
    Return503,
    AdvanceClockOnRenew503(u64),
    AdvanceClockOnRenewDrop(u64),
}

type RecordedRequests = Arc<std::sync::Mutex<Vec<RecordedHoldRequest>>>;

fn spawn_recording_proxy(
    service: Arc<Service>,
    clock_ms: Arc<std::sync::atomic::AtomicU64>,
    mode: Arc<std::sync::Mutex<ProxyMode>>,
) -> TestResult<(String, RecordedRequests, Arc<std::sync::atomic::AtomicBool>)> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let addr = listener.local_addr()?;
    let log = Arc::new(std::sync::Mutex::new(Vec::new()));
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let log_thread = Arc::clone(&log);
    let stop_thread = Arc::clone(&stop);
    std::thread::spawn(move || {
        while !stop_thread.load(std::sync::atomic::Ordering::SeqCst) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
                    let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(2)));
                    let current_mode = mode
                        .lock()
                        .map(|guard| *guard)
                        .unwrap_or(ProxyMode::Forward);
                    if current_mode == ProxyMode::DropConnection {
                        drop(stream);
                        continue;
                    }
                    let Ok(req) = kiln_fleet::http::read_request(&mut stream) else {
                        continue;
                    };
                    let body = if req.body.is_empty() {
                        None
                    } else {
                        serde_json::from_slice::<Value>(&req.body).ok()
                    };
                    let mut now_ms = clock_ms.load(std::sync::atomic::Ordering::SeqCst);
                    if req.path.ends_with("/renew") {
                        match current_mode {
                            ProxyMode::AdvanceClockOnRenew503(advanced_ms)
                            | ProxyMode::AdvanceClockOnRenewDrop(advanced_ms) => {
                                clock_ms.store(advanced_ms, std::sync::atomic::Ordering::SeqCst);
                                now_ms = advanced_ms;
                            }
                            ProxyMode::Forward
                            | ProxyMode::DropConnection
                            | ProxyMode::Return503 => {}
                        }
                    }
                    if let Ok(mut guard) = log_thread.lock() {
                        guard.push(RecordedHoldRequest {
                            at_ms: now_ms,
                            method: req.method.clone(),
                            path: req.path.clone(),
                            body,
                        });
                    }
                    match current_mode {
                        ProxyMode::AdvanceClockOnRenewDrop(_) if req.path.ends_with("/renew") => {
                            drop(stream);
                        }
                        ProxyMode::Return503 | ProxyMode::AdvanceClockOnRenew503(_) => {
                            let response =
                                Response::error(503, "fleet_unavailable", "proxy simulated 503");
                            let _ = kiln_fleet::http::write_response(&mut stream, &response);
                        }
                        ProxyMode::Forward
                        | ProxyMode::DropConnection
                        | ProxyMode::AdvanceClockOnRenewDrop(_) => {
                            let response = service.route(COORDINATOR, &req, now_ms);
                            let _ = kiln_fleet::http::write_response(&mut stream, &response);
                        }
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });
    Ok((format!("http://{addr}"), log, stop))
}

fn wait_for_recorded<F>(
    log: &Arc<std::sync::Mutex<Vec<RecordedHoldRequest>>>,
    predicate: F,
) -> TestResult
where
    F: Fn(&[RecordedHoldRequest]) -> bool,
{
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        if let Ok(guard) = log.lock()
            && predicate(&guard)
        {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    Err("timed out waiting for recorded hold request".into())
}

fn wait_for_path(path: &Path) -> TestResult {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        if path.exists() {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    Err(format!("timed out waiting for {}", path.display()).into())
}

fn wait_for_pid_file(path: &Path) -> TestResult<i32> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        if let Ok(text) = std::fs::read_to_string(path)
            && !text.trim().is_empty()
        {
            return Ok(text.trim().parse::<i32>()?);
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    Err(format!("timed out waiting for pid file {}", path.display()).into())
}

fn assert_pid_dead(raw_pid: i32) -> TestResult {
    let pid = nix::unistd::Pid::from_raw(raw_pid);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while std::time::Instant::now() < deadline {
        if matches!(
            nix::sys::signal::kill(pid, None),
            Err(nix::errno::Errno::ESRCH)
        ) {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    Err(format!("process {raw_pid} is still alive").into())
}

#[test]
fn hold_fake_clock_renews_within_one_third_lease_and_tracks_fence() -> TestResult {
    use kiln_fleet::hold::{HoldSpec, run_with};
    use kiln_fleet_core::{ClaimEffect, ClaimState, MirrorStatus};

    // Part A: real loopback Service + FakeHoldClock with 3-minute lease (renew <= 60_000 ms).
    let fixture = fixture()?;
    let directory = tempfile::tempdir()?;
    let stop_file = directory.path().join("stop-part-a");
    let t0: u64 = 10_000_000_000;
    let fake_clock = FakeHoldClock::new(t0);
    let mode = Arc::new(std::sync::Mutex::new(ProxyMode::Forward));
    let (url, recorded, stop_proxy) = spawn_recording_proxy(
        Arc::clone(&fixture.service),
        Arc::clone(&fake_clock.now_ms),
        mode,
    )?;

    let client = ApiClient::new(&url)?;
    let spec = HoldSpec {
        scope: "OnixResearch/kiln crates/kiln-fleet".to_owned(),
        tool: "codex".to_owned(),
        session: "fake-clock-renew".to_owned(),
        purpose: "verify 1/3 lease renewal".to_owned(),
        lease_minutes: 3,
        command: vec![
            "/bin/sh".to_owned(),
            "-c".to_owned(),
            "while [ ! -f \"$1\" ]; do sleep 0.02; done".to_owned(),
            "_".to_owned(),
            stop_file.to_string_lossy().into_owned(),
        ],
    };
    let clock_thread = fake_clock.handle();
    let hold_handle = std::thread::spawn(move || {
        let signals = kiln_fleet::hold::HoldSignals::new();
        run_with(&client, &spec, &clock_thread, &signals)
    });

    wait_for_recorded(&recorded, |reqs| {
        reqs.iter()
            .any(|req| req.method == "POST" && req.path == "/v1/claims")
    })?;
    fake_clock.wait_sleep_advance()?;

    let state = fixture.service.store.open_coordinator()?.fleet_state()?;
    let claim = state
        .claims
        .claims
        .values()
        .next()
        .ok_or("missing claim")?
        .clone();
    assert_eq!(claim.attempt, None);
    assert_eq!(claim.expires_ms, t0 + 180_000);
    let initial_fence = claim.fence;

    // Advance fake clock to exactly 1/3 of 3 minutes (60_000 ms).
    fake_clock
        .now_ms
        .store(t0 + 60_000, std::sync::atomic::Ordering::SeqCst);
    wait_for_recorded(&recorded, |reqs| {
        reqs.iter()
            .filter(|req| req.path.ends_with("/renew"))
            .count()
            >= 1
    })?;
    fake_clock.wait_sleep_advance()?;

    // Advance another 60_000 ms for a second renewal.
    fake_clock
        .now_ms
        .store(t0 + 120_000, std::sync::atomic::Ordering::SeqCst);
    wait_for_recorded(&recorded, |reqs| {
        reqs.iter()
            .filter(|req| req.path.ends_with("/renew"))
            .count()
            >= 2
    })?;
    fake_clock.wait_sleep_advance()?;

    std::fs::write(&stop_file, b"done")?;
    let exit_code = hold_handle.join().map_err(|_| "hold thread panicked")?;
    assert_eq!(exit_code, 0);
    stop_proxy.store(true, std::sync::atomic::Ordering::SeqCst);

    let reqs = recorded.lock().map_err(|_| "lock poisoned")?.clone();
    let renews: Vec<_> = reqs
        .iter()
        .filter(|req| req.path.ends_with("/renew"))
        .collect();
    assert!(renews.len() >= 2);
    let renew1 = renews.first().ok_or("missing renew 1")?;
    assert!(renew1.at_ms <= t0 + 60_000);
    assert_eq!(
        renew1
            .body
            .as_ref()
            .and_then(|body| body.get("lease_minutes")),
        Some(&json!(3))
    );
    assert_eq!(
        renew1.body.as_ref().and_then(|body| body.get("fence")),
        Some(&json!(initial_fence))
    );
    let releases: Vec<_> = reqs
        .iter()
        .filter(|req| req.path.ends_with("/release"))
        .collect();
    assert_eq!(releases.len(), 1);
    assert_eq!(
        releases
            .first()
            .and_then(|req| req.body.as_ref())
            .and_then(|body| body.get("note")),
        Some(&json!("exit 0"))
    );

    let mut store = fixture.service.store.open_coordinator()?;
    let final_state = store.fleet_state()?;
    let final_claim = final_state
        .claims
        .claims
        .get(&claim.identity)
        .ok_or("missing final claim")?;
    assert!(matches!(
        &final_claim.state,
        ClaimState::Released { note, .. } if note == "exit 0"
    ));
    assert_eq!(final_claim.release_mirror, MirrorStatus::Pending);
    let pending = store.fleet_pending_mirror(COORDINATOR)?;
    assert_eq!(
        pending
            .iter()
            .filter(|effect| matches!(effect, ClaimEffect::PostRelease { identity, .. } if identity == &claim.identity))
            .count(),
        0,
        "release waits for the claim receipt"
    );

    // Part B: scripted fence-bumping coordinator (fence 1 -> 2 -> 3) verifies hold
    // tracks each updated fence returned by grant and renew.
    let stop_file_b = directory.path().join("stop-part-b");
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let scripted_addr = listener.local_addr()?;
    let scripted_stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let scripted_stop_thread = Arc::clone(&scripted_stop);
    let scripted_log = Arc::new(std::sync::Mutex::new(Vec::<(String, Option<u64>)>::new()));
    let scripted_log_thread = Arc::clone(&scripted_log);
    let claim_id = "a".repeat(64);
    let claim_id_thread = claim_id.clone();

    std::thread::spawn(move || {
        let mut renew_count: u64 = 0;
        while !scripted_stop_thread.load(std::sync::atomic::Ordering::SeqCst) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let Ok(req) = kiln_fleet::http::read_request(&mut stream) else {
                        continue;
                    };
                    let body = serde_json::from_slice::<Value>(&req.body).ok();
                    let sent_fence = body
                        .as_ref()
                        .and_then(|v| v.get("fence"))
                        .and_then(Value::as_u64);
                    let response = if req.path == "/v1/claims" {
                        Response::new(
                            201,
                            json!({
                                "outcome": "granted",
                                "claim": {
                                    "identity": claim_id_thread,
                                    "fence": 1,
                                    "granted_ms": t0,
                                    "expires_ms": t0 + 180_000,
                                }
                            }),
                        )
                    } else if req.path.ends_with("/renew") {
                        renew_count += 1;
                        let next_fence = renew_count + 1;
                        Response::new(
                            200,
                            json!({
                                "outcome": "renewed",
                                "claim": {
                                    "identity": claim_id_thread,
                                    "fence": next_fence,
                                    "expires_ms": t0 + (renew_count + 3) * 60_000,
                                }
                            }),
                        )
                    } else {
                        Response::new(200, json!({ "outcome": "released" }))
                    };
                    let _ = kiln_fleet::http::write_response(&mut stream, &response);
                    if let Ok(mut guard) = scripted_log_thread.lock() {
                        guard.push((req.path.clone(), sent_fence));
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let clock_b = FakeHoldClock::new(t0);
    let client_b = ApiClient::new(&format!("http://{scripted_addr}"))?;
    let spec_b = HoldSpec {
        scope: "OnixResearch/kiln docs".to_owned(),
        tool: "codex".to_owned(),
        session: "fence-bump".to_owned(),
        purpose: "track bumped fence".to_owned(),
        lease_minutes: 3,
        command: vec![
            "/bin/sh".to_owned(),
            "-c".to_owned(),
            "while [ ! -f \"$1\" ]; do sleep 0.02; done".to_owned(),
            "_".to_owned(),
            stop_file_b.to_string_lossy().into_owned(),
        ],
    };
    let clock_b_thread = clock_b.handle();
    let handle_b = std::thread::spawn(move || {
        let signals = kiln_fleet::hold::HoldSignals::new();
        run_with(&client_b, &spec_b, &clock_b_thread, &signals)
    });

    let wait_scripted = |count: usize| -> TestResult {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            if let Ok(guard) = scripted_log.lock()
                && guard.len() >= count
            {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        Err("timed out waiting for scripted request".into())
    };
    wait_scripted(1)?;
    clock_b.wait_sleep_advance()?;
    clock_b
        .now_ms
        .store(t0 + 60_000, std::sync::atomic::Ordering::SeqCst);
    wait_scripted(2)?;
    clock_b.wait_sleep_advance()?;
    clock_b
        .now_ms
        .store(t0 + 120_000, std::sync::atomic::Ordering::SeqCst);
    wait_scripted(3)?;
    clock_b.wait_sleep_advance()?;
    std::fs::write(&stop_file_b, b"done")?;
    assert_eq!(handle_b.join().map_err(|_| "panic")?, 0);
    scripted_stop.store(true, std::sync::atomic::Ordering::SeqCst);

    let fences: Vec<_> = scripted_log.lock().map_err(|_| "lock poisoned")?.clone();
    assert_eq!(
        fences,
        vec![
            ("/v1/claims".to_owned(), None),
            (format!("/v1/claims/{claim_id}/renew"), Some(1)),
            (format!("/v1/claims/{claim_id}/renew"), Some(2)),
            (format!("/v1/claims/{claim_id}/release"), Some(3)),
        ]
    );
    Ok(())
}

#[test]
fn hold_stale_fence_or_expired_renew_kills_child_and_exits_one_without_release() -> TestResult {
    use kiln_fleet::hold::{HoldSpec, run_with};
    use kiln_fleet_core::ClaimState;

    // Case A: claim externally released before renew -> 409 stale -> kills child, exits 1, sends NO release.
    {
        let fixture = fixture()?;
        let directory = tempfile::tempdir()?;
        let marker = directory.path().join("ready-a");
        let pid_file = directory.path().join("child-a.pid");
        let t0: u64 = 10_000_000_000;
        let fake_clock = FakeHoldClock::new(t0);
        let mode = Arc::new(std::sync::Mutex::new(ProxyMode::Forward));
        let (url, recorded, stop_proxy) = spawn_recording_proxy(
            Arc::clone(&fixture.service),
            Arc::clone(&fake_clock.now_ms),
            mode,
        )?;

        let client = ApiClient::new(&url)?;
        let spec = HoldSpec {
            scope: "OnixResearch/kiln crates/kiln-fleet".to_owned(),
            tool: "codex".to_owned(),
            session: "stale-fence".to_owned(),
            purpose: "stale fence stop".to_owned(),
            lease_minutes: 3,
            command: vec![
                "/bin/sh".to_owned(),
                "-c".to_owned(),
                "echo $$ > \"$1\"; touch \"$2\"; sleep 60".to_owned(),
                "_".to_owned(),
                pid_file.to_string_lossy().into_owned(),
                marker.to_string_lossy().into_owned(),
            ],
        };
        let clock_thread = fake_clock.handle();
        let handle = std::thread::spawn(move || {
            let signals = kiln_fleet::hold::HoldSignals::new();
            run_with(&client, &spec, &clock_thread, &signals)
        });

        wait_for_path(&marker)?;
        let child_pid = wait_for_pid_file(&pid_file)?;
        fake_clock.wait_sleep_advance()?;
        let state = fixture.service.store.open_coordinator()?.fleet_state()?;
        let claim = state
            .claims
            .claims
            .values()
            .next()
            .ok_or("missing claim")?
            .clone();

        // Operator externally releases the claim, making hold's next renew 409 stale.
        let external_release = fixture.service.route(
            COORDINATOR,
            &request(
                "POST",
                &format!("/v1/claims/{}/release", claim.identity.as_str()),
                Some(json!({ "fence": claim.fence, "note": "operator revoked" })),
            ),
            t0 + 1_000,
        );
        assert_eq!(external_release.status, 200);

        fake_clock
            .now_ms
            .store(t0 + 60_000, std::sync::atomic::Ordering::SeqCst);
        let exit_code = handle.join().map_err(|_| "hold panicked")?;
        stop_proxy.store(true, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(exit_code, 1);
        assert_pid_dead(child_pid)?;

        let reqs = recorded.lock().map_err(|_| "lock poisoned")?.clone();
        assert_eq!(
            reqs.iter().filter(|r| r.path.ends_with("/renew")).count(),
            1
        );
        assert_eq!(
            reqs.iter().filter(|r| r.path.ends_with("/release")).count(),
            0
        );
        let final_state = fixture.service.store.open_coordinator()?.fleet_state()?;
        let final_claim = final_state
            .claims
            .claims
            .get(&claim.identity)
            .ok_or("missing claim")?;
        assert!(matches!(
            &final_claim.state,
            ClaimState::Released { note, .. } if note == "operator revoked"
        ));
    }

    // Case B: claim lease expired on coordinator -> 409 expired on renew -> kills child, exits 1, no release.
    {
        let fixture = fixture()?;
        let directory = tempfile::tempdir()?;
        let marker = directory.path().join("ready-b");
        let pid_file = directory.path().join("child-b.pid");
        let t0: u64 = 10_000_000_000;
        let fake_clock = FakeHoldClock::new(t0);
        let mode = Arc::new(std::sync::Mutex::new(ProxyMode::Forward));
        let (url, recorded, stop_proxy) = spawn_recording_proxy(
            Arc::clone(&fixture.service),
            Arc::clone(&fake_clock.now_ms),
            mode,
        )?;

        let client = ApiClient::new(&url)?;
        let spec = HoldSpec {
            scope: "OnixResearch/kiln docs".to_owned(),
            tool: "codex".to_owned(),
            session: "expired-renew".to_owned(),
            purpose: "expired renew stop".to_owned(),
            lease_minutes: 3,
            command: vec![
                "/bin/sh".to_owned(),
                "-c".to_owned(),
                "echo $$ > \"$1\"; touch \"$2\"; sleep 60".to_owned(),
                "_".to_owned(),
                pid_file.to_string_lossy().into_owned(),
                marker.to_string_lossy().into_owned(),
            ],
        };
        let clock_thread = fake_clock.handle();
        let handle = std::thread::spawn(move || {
            let signals = kiln_fleet::hold::HoldSignals::new();
            run_with(&client, &spec, &clock_thread, &signals)
        });

        wait_for_path(&marker)?;
        let child_pid = wait_for_pid_file(&pid_file)?;
        fake_clock.wait_sleep_advance()?;
        // Jump past the 3-minute lease expiry (180_000 ms).
        fake_clock
            .now_ms
            .store(t0 + 180_001, std::sync::atomic::Ordering::SeqCst);
        let exit_code = handle.join().map_err(|_| "hold panicked")?;
        stop_proxy.store(true, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(exit_code, 1);
        assert_pid_dead(child_pid)?;

        let reqs = recorded.lock().map_err(|_| "lock poisoned")?.clone();
        assert_eq!(
            reqs.iter().filter(|r| r.path.ends_with("/release")).count(),
            0
        );
    }

    Ok(())
}

#[test]
fn hold_and_dispatched_attempt_claims_remain_independent() -> TestResult {
    use kiln_fleet::dispatch::Dispatcher;
    use kiln_fleet::hold::{HoldSpec, run_with};
    use kiln_fleet_core::{
        AgentStatus, ClaimCommand, ClaimState, FleetAgent, Observation, Placement,
        SessionWorkspace, parse_scope_text,
    };
    use kiln_impl_core::{
        AcceptanceObligation, IMPLEMENTATION_WORK_SCHEMA, INTERACTIVE_AGENT_EFFECT,
        ImplementationWork, SourceRef, TerminalPolicy, WorkBudget, WorkSourceKind,
    };
    use kiln_types::{ContentId, ExternalRef};
    use std::collections::BTreeSet;

    let directory = tempfile::tempdir()?;
    let root = directory.path();
    write_enrollment(root)?;
    let state_dir = root.join("herdr-state");
    std::fs::create_dir_all(&state_dir)?;
    let herdr_script = executable(
        "herdr-independence",
        r#"#!/bin/sh
state="$HOME"
shift 2
group="$1"; op="$2"; shift 2
case "$group-$op" in
  agent-list)
    if [ -f "$state/live" ]; then
      printf '{"id":"cli","result":{"type":"agent_list","agents":[{"agent":"omp","agent_status":"working","name":"kiln-omp-1","pane_id":"w1:p1","workspace_id":"w1"}]}}\n'
    else
      printf '{"id":"cli","result":{"type":"agent_list","agents":[]}}\n'
    fi ;;
  agent-get)
    if [ -f "$state/live" ]; then
      printf '{"id":"cli","result":{"type":"agent_info","agent":{"agent":"omp","agent_status":"working","name":"kiln-omp-1","pane_id":"w1:p1","workspace_id":"w1"}}}\n'
    else
      echo '{"id":"cli","error":{"code":"agent_not_found","message":"gone"}}' >&2; exit 1
    fi ;;
  workspace-close) printf '{"id":"cli","result":{"type":"ok"}}\n' ;;
  *) printf '{"id":"cli","result":{"type":"ok"}}\n' ;;
esac
"#,
    );
    let find_program = |name: &str| -> TestResult<PathBuf> {
        let path = std::env::var_os("PATH").ok_or("PATH is unset")?;
        std::env::split_paths(&path)
            .map(|dir| dir.join(name))
            .find(|candidate| candidate.is_file())
            .ok_or_else(|| format!("{name} not found on PATH").into())
    };
    let worktrees = root.join("worktrees");
    let exports = root.join("exports");
    let profiles = root.join("profiles");
    let repo_checkout = root.join("checkout");
    for dir in [&worktrees, &exports, &profiles, &repo_checkout] {
        std::fs::create_dir_all(dir)?;
    }

    let inventory = json!({
        "schema": "kiln.fleet-inventory.v1",
        "executable": herdr_script,
        "session": "kiln-indep",
        "environment": { "home": state_dir, "path": "/bin:/usr/bin" },
        "timeout_ms": 5_000,
        "start_timeout_ms": 1_000,
        "machines": [{
            "label": COORDINATOR,
            "worktree_root": worktrees,
            "repositories": { common::REPOSITORY: repo_checkout },
            "agents": [{ "kind": "omp", "slots": 1 }]
        }]
    });
    std::fs::write(root.join("inventory.json"), serde_json::to_vec(&inventory)?)?;
    std::fs::write(state_dir.join("live"), b"1")?;

    let mut document = config(root, &FAKE_TAILSCALE);
    if let Some(obj) = document.as_object_mut() {
        obj.insert(
            "capture".into(),
            json!({
                "git": find_program("git")?,
                "tar": find_program("tar")?,
                "export_root": exports,
                "verification_profiles": profiles,
                "repositories": {},
            }),
        );
        obj.insert(
            "dispatch".into(),
            json!({ "enabled": true, "kinds": ["omp"] }),
        );
    }
    let service = Arc::new(Service::new(FleetConfig::from_json(&serde_json::to_vec(
        &document,
    )?)?)?);
    let mut dispatcher = Dispatcher::new(Arc::clone(&service))?;

    let t0: u64 = 10_000_000_000;
    let mut store = service.store.open_coordinator()?;
    let work = ImplementationWork {
        schema: IMPLEMENTATION_WORK_SCHEMA.to_owned(),
        revision: 1,
        actor: common::ACTOR.to_owned(),
        repository: common::REPOSITORY.to_owned(),
        project: "kiln".to_owned(),
        base: Some(
            ExternalRef::new("git", "commit", &"1".repeat(40))
                .map_err(|error| format!("{error:?}"))?,
        ),
        title: "Independence test".to_owned(),
        requested_outcome: "implement".to_owned(),
        acceptance: vec![AcceptanceObligation {
            id: "accepted".to_owned(),
            statement: "verified".to_owned(),
        }],
        dependencies: Vec::new(),
        permitted_paths: vec!["src".to_owned()],
        permitted_effects: BTreeSet::from([
            "write_source".to_owned(),
            INTERACTIVE_AGENT_EFFECT.to_owned(),
        ]),
        verification_profile: ContentId::from_blake3_hex("9".repeat(64))
            .map_err(|error| format!("{error:?}"))?,
        budget: WorkBudget {
            attempts: 2,
            minutes_per_attempt: 60,
        },
        terminal_policy: TerminalPolicy::VerifiedPullRequest,
        priority: 1,
        aliases: vec![SourceRef {
            kind: WorkSourceKind::GitHubIssue,
            source: ExternalRef::new("github", "issue", "OnixResearch/kiln#104")
                .map_err(|error| format!("{error:?}"))?,
            native_id: "OnixResearch/kiln#104".to_owned(),
            version: ContentId::from_blake3_hex("2".repeat(64))
                .map_err(|error| format!("{error:?}"))?,
        }],
    };
    store.admit(&work, None)?;
    // Short 2-minute attempt lease so renewal is immediately due at t0 + 30_000.
    let attempt = store.claim_next(t0, 120_000)?.ok_or("work not claimed")?;
    let session = store.fleet_bind_session(
        Placement {
            attempt: attempt.identity.clone(),
            fence: attempt.fence,
            work: attempt.work_identity.clone(),
            work_revision: attempt.work_revision,
            machine: COORDINATOR.to_owned(),
            kind: "omp".to_owned(),
        },
        t0,
    )?;
    store.fleet_observe(
        &session.identity,
        Observation::Started {
            agent_name: "kiln-omp-1".to_owned(),
            workspace: SessionWorkspace::new(
                "w1",
                "w1:p1",
                "/tmp/wt",
                "kiln/attempt",
                &"a".repeat(40),
            )
            .map_err(|error| format!("{error:?}"))?,
        },
        t0,
    )?;
    store.fleet_observe(&session.identity, Observation::Prompted, t0)?;
    store.fleet_observe(
        &session.identity,
        Observation::Status {
            status: AgentStatus::Working,
        },
        t0,
    )?;
    store.fleet_claim(
        ClaimCommand::Acquire {
            scope: parse_scope_text("OnixResearch/kiln src")
                .map_err(|error| format!("{error:?}"))?,
            holder: FleetAgent {
                tool: "kiln".to_owned(),
                host: COORDINATOR.to_owned(),
                session: session.identity.as_str().to_owned(),
            },
            purpose: "dispatched attempt".to_owned(),
            lease_ms: 120_000,
            attempt: Some(attempt.identity.clone()),
        },
        t0,
        COORDINATOR,
        &[],
    )?;
    drop(store);

    // Run `hold` on a disjoint scope (`attempt: None`).
    let stop_file = directory.path().join("stop-indep");
    let fake_clock = FakeHoldClock::new(t0);
    let mode = Arc::new(std::sync::Mutex::new(ProxyMode::Forward));
    let (url, recorded, stop_proxy) =
        spawn_recording_proxy(Arc::clone(&service), Arc::clone(&fake_clock.now_ms), mode)?;
    let client = ApiClient::new(&url)?;
    let spec = HoldSpec {
        scope: "OnixResearch/kiln docs".to_owned(),
        tool: "codex".to_owned(),
        session: "hold-indep".to_owned(),
        purpose: "independent held claim".to_owned(),
        lease_minutes: 3,
        command: vec![
            "/bin/sh".to_owned(),
            "-c".to_owned(),
            "while [ ! -f \"$1\" ]; do sleep 0.02; done".to_owned(),
            "_".to_owned(),
            stop_file.to_string_lossy().into_owned(),
        ],
    };
    let clock_thread = fake_clock.handle();
    let hold_handle = std::thread::spawn(move || {
        let signals = kiln_fleet::hold::HoldSignals::new();
        run_with(&client, &spec, &clock_thread, &signals)
    });

    wait_for_recorded(&recorded, |reqs| {
        reqs.iter().any(|r| r.path == "/v1/claims")
    })?;
    fake_clock.wait_sleep_advance()?;

    let claims_before = service.store.open_coordinator()?.fleet_state()?.claims;
    let attempt_claim_before = claims_before
        .claims
        .values()
        .find(|c| c.attempt.as_ref() == Some(&attempt.identity))
        .ok_or("missing attempt claim")?
        .clone();
    let held_claim_before = claims_before
        .claims
        .values()
        .find(|c| c.attempt.is_none())
        .ok_or("missing held claim")?
        .clone();
    assert_eq!(held_claim_before.expires_ms, t0 + 180_000);

    // Tick dispatcher at t0 + 30_000: renews attempt claim, never touches held claim.
    dispatcher.tick(t0 + 30_000)?;
    let claims_after_tick = service.store.open_coordinator()?.fleet_state()?.claims;
    let attempt_claim_after_tick = claims_after_tick
        .claims
        .get(&attempt_claim_before.identity)
        .ok_or("missing attempt claim after tick")?;
    let held_claim_after_tick = claims_after_tick
        .claims
        .get(&held_claim_before.identity)
        .ok_or("missing held claim after tick")?;
    assert!(attempt_claim_after_tick.expires_ms > attempt_claim_before.expires_ms);
    assert_eq!(
        held_claim_after_tick.expires_ms,
        held_claim_before.expires_ms
    );

    // Advance hold clock so hold renews its own claim; attempt claim expires_ms stays unchanged.
    fake_clock
        .now_ms
        .store(t0 + 60_000, std::sync::atomic::Ordering::SeqCst);
    wait_for_recorded(&recorded, |reqs| {
        reqs.iter().any(|r| r.path.ends_with("/renew"))
    })?;
    fake_clock.wait_sleep_advance()?;
    let claims_after_hold_renew = service.store.open_coordinator()?.fleet_state()?.claims;
    assert_eq!(
        claims_after_hold_renew
            .claims
            .get(&attempt_claim_before.identity)
            .ok_or("missing attempt claim")?
            .expires_ms,
        attempt_claim_after_tick.expires_ms
    );
    assert_eq!(
        claims_after_hold_renew
            .claims
            .get(&held_claim_before.identity)
            .ok_or("missing held claim")?
            .expires_ms,
        t0 + 60_000 + 180_000
    );

    // Remove agent so dispatcher stops the session -> releases ONLY attempt claim, NOT held claim.
    std::fs::remove_file(state_dir.join("live"))?;
    dispatcher.tick(t0 + 65_000)?;
    let claims_after_stop = service.store.open_coordinator()?.fleet_state()?.claims;
    assert!(matches!(
        claims_after_stop
            .claims
            .get(&attempt_claim_before.identity)
            .ok_or("missing attempt claim")?
            .state,
        ClaimState::Released { .. }
    ));
    assert_eq!(
        claims_after_stop
            .claims
            .get(&held_claim_before.identity)
            .ok_or("missing held claim")?
            .state,
        ClaimState::Open
    );

    std::fs::write(&stop_file, b"done")?;
    assert_eq!(hold_handle.join().map_err(|_| "hold panicked")?, 0);
    stop_proxy.store(true, std::sync::atomic::Ordering::SeqCst);

    let final_claims = service.store.open_coordinator()?.fleet_state()?.claims;
    assert!(matches!(
        &final_claims
            .claims
            .get(&held_claim_before.identity)
            .ok_or("missing held claim")?
            .state,
        ClaimState::Released { note, .. } if note == "exit 0"
    ));
    Ok(())
}

#[test]
fn hold_unreachable_coordinator_keeps_running_and_warns_until_lease_expires() -> TestResult {
    use kiln_fleet::hold::{HoldSpec, run_with};
    use kiln_fleet_core::ClaimState;

    // Subcase A: transient outage (DropConnection + 503) keeps child running and recovers before expires_ms.
    {
        let fixture = fixture()?;
        let directory = tempfile::tempdir()?;
        let stop_file = directory.path().join("stop-recover");
        let t0: u64 = 10_000_000_000;
        let fake_clock = FakeHoldClock::new(t0);
        let mode = Arc::new(std::sync::Mutex::new(ProxyMode::Forward));
        let (url, recorded, stop_proxy) = spawn_recording_proxy(
            Arc::clone(&fixture.service),
            Arc::clone(&fake_clock.now_ms),
            Arc::clone(&mode),
        )?;

        let client = ApiClient::new(&url)?;
        let spec = HoldSpec {
            scope: "OnixResearch/kiln crates/kiln-fleet".to_owned(),
            tool: "codex".to_owned(),
            session: "unreachable-recover".to_owned(),
            purpose: "transient partition".to_owned(),
            lease_minutes: 3,
            command: vec![
                "/bin/sh".to_owned(),
                "-c".to_owned(),
                "while [ ! -f \"$1\" ]; do sleep 0.02; done".to_owned(),
                "_".to_owned(),
                stop_file.to_string_lossy().into_owned(),
            ],
        };
        let clock_thread = fake_clock.handle();
        let handle = std::thread::spawn(move || {
            let signals = kiln_fleet::hold::HoldSignals::new();
            run_with(&client, &spec, &clock_thread, &signals)
        });

        wait_for_recorded(&recorded, |reqs| {
            reqs.iter().any(|r| r.path == "/v1/claims")
        })?;
        fake_clock.wait_sleep_advance()?;

        // Simulate 503 from coordinator at 1/3 lease, then transport drop on retry.
        if let Ok(mut guard) = mode.lock() {
            *guard = ProxyMode::Return503;
        }
        fake_clock
            .now_ms
            .store(t0 + 60_000, std::sync::atomic::Ordering::SeqCst);
        wait_for_recorded(&recorded, |reqs| {
            reqs.iter().filter(|r| r.path.ends_with("/renew")).count() >= 1
        })?;
        fake_clock.wait_sleep_advance()?;
        assert!(
            !handle.is_finished(),
            "child must keep running before expires_ms"
        );

        if let Ok(mut guard) = mode.lock() {
            *guard = ProxyMode::DropConnection;
        }
        fake_clock
            .now_ms
            .store(t0 + 65_000, std::sync::atomic::Ordering::SeqCst);
        // Two sleep ticks confirm hold tried DropConnection, warned, updated next_renew_ms, and stayed alive.
        fake_clock.wait_sleep_advance()?;
        fake_clock.wait_sleep_advance()?;
        assert!(
            !handle.is_finished(),
            "child must keep running on transport error before expires_ms"
        );

        // Coordinator recovers before expires_ms (t0 + 180_000).
        if let Ok(mut guard) = mode.lock() {
            *guard = ProxyMode::Forward;
        }
        fake_clock
            .now_ms
            .store(t0 + 70_000, std::sync::atomic::Ordering::SeqCst);
        wait_for_recorded(&recorded, |reqs| {
            reqs.iter().filter(|r| r.path.ends_with("/renew")).count() >= 2
        })?;
        fake_clock.wait_sleep_advance()?;

        std::fs::write(&stop_file, b"done")?;
        let exit_code = handle.join().map_err(|_| "hold panicked")?;
        stop_proxy.store(true, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(exit_code, 0);

        let state = fixture.service.store.open_coordinator()?.fleet_state()?;
        let claim = state
            .claims
            .claims
            .values()
            .next()
            .ok_or("missing recovered claim")?;
        assert!(matches!(
            &claim.state,
            ClaimState::Released { note, .. } if note == "exit 0"
        ));
    }

    // Subcase B: coordinator remains unreachable past expires_ms -> kills child, exits 1, sends NO release.
    {
        let fixture = fixture()?;
        let directory = tempfile::tempdir()?;
        let marker = directory.path().join("ready-unreach");
        let pid_file = directory.path().join("child-unreach.pid");
        let t0: u64 = 10_000_000_000;
        let fake_clock = FakeHoldClock::new(t0);
        let mode = Arc::new(std::sync::Mutex::new(ProxyMode::Forward));
        let (url, recorded, stop_proxy) = spawn_recording_proxy(
            Arc::clone(&fixture.service),
            Arc::clone(&fake_clock.now_ms),
            Arc::clone(&mode),
        )?;

        let client = ApiClient::new(&url)?;
        let spec = HoldSpec {
            scope: "OnixResearch/kiln docs".to_owned(),
            tool: "codex".to_owned(),
            session: "unreachable-expire".to_owned(),
            purpose: "prolonged partition".to_owned(),
            lease_minutes: 3,
            command: vec![
                "/bin/sh".to_owned(),
                "-c".to_owned(),
                "echo $$ > \"$1\"; touch \"$2\"; sleep 60".to_owned(),
                "_".to_owned(),
                pid_file.to_string_lossy().into_owned(),
                marker.to_string_lossy().into_owned(),
            ],
        };
        let clock_thread = fake_clock.handle();
        let handle = std::thread::spawn(move || {
            let signals = kiln_fleet::hold::HoldSignals::new();
            run_with(&client, &spec, &clock_thread, &signals)
        });

        wait_for_path(&marker)?;
        let child_pid = wait_for_pid_file(&pid_file)?;
        wait_for_recorded(&recorded, |reqs| {
            reqs.iter().any(|r| r.path == "/v1/claims")
        })?;
        fake_clock.wait_sleep_advance()?;

        // Shut down proxy listener completely so TCP connect fails with ConnectionRefused.
        stop_proxy.store(true, std::sync::atomic::Ordering::SeqCst);
        std::thread::sleep(std::time::Duration::from_millis(30));

        // Before expires_ms (t0 + 60_000): warns and keeps running.
        fake_clock
            .now_ms
            .store(t0 + 60_000, std::sync::atomic::Ordering::SeqCst);
        fake_clock.wait_sleep_advance()?;
        fake_clock.wait_sleep_advance()?;
        assert!(
            !handle.is_finished(),
            "child must keep running before expires_ms"
        );

        // At expires_ms (t0 + 180_000): stops child, exits 1, sends no release.
        fake_clock
            .now_ms
            .store(t0 + 180_000, std::sync::atomic::Ordering::SeqCst);
        let exit_code = handle.join().map_err(|_| "hold panicked")?;
        assert_eq!(exit_code, 1);
        assert_pid_dead(child_pid)?;

        let state = fixture.service.store.open_coordinator()?.fleet_state()?;
        let claim = state
            .claims
            .claims
            .values()
            .next()
            .ok_or("missing expired-unreachable claim")?;
        assert_eq!(claim.state, ClaimState::Open);
    }

    Ok(())
}

#[test]
fn hold_refuses_existing_same_holder_claim_without_collision_or_release() -> TestResult {
    use kiln_fleet::hold::{HoldSpec, run_with};
    use kiln_fleet_core::ClaimState;

    let fixture = fixture()?;
    let directory = tempfile::tempdir()?;
    let ready = directory.path().join("ready");
    let stop_file = directory.path().join("stop");
    let sentinel = directory.path().join("duplicate-should-not-exist");
    let t0: u64 = 10_000_000_000;
    let fake_clock = FakeHoldClock::new(t0);
    let mode = Arc::new(std::sync::Mutex::new(ProxyMode::Forward));
    let (url, recorded, stop_proxy) = spawn_recording_proxy(
        Arc::clone(&fixture.service),
        Arc::clone(&fake_clock.now_ms),
        mode,
    )?;

    let client_one = ApiClient::new(&url)?;
    let spec_one = HoldSpec {
        scope: "OnixResearch/kiln crates/kiln-fleet".to_owned(),
        tool: "codex".to_owned(),
        session: "same-session".to_owned(),
        purpose: "primary holder".to_owned(),
        lease_minutes: 3,
        command: vec![
            "/bin/sh".to_owned(),
            "-c".to_owned(),
            "touch \"$1\"; while [ ! -f \"$2\" ]; do sleep 0.02; done".to_owned(),
            "_".to_owned(),
            ready.to_string_lossy().into_owned(),
            stop_file.to_string_lossy().into_owned(),
        ],
    };
    let clock_one = fake_clock.handle();
    let handle_one = std::thread::spawn(move || {
        let signals = kiln_fleet::hold::HoldSignals::new();
        run_with(&client_one, &spec_one, &clock_one, &signals)
    });

    wait_for_path(&ready)?;
    wait_for_recorded(&recorded, |reqs| {
        reqs.iter()
            .any(|req| req.method == "POST" && req.path == "/v1/claims")
    })?;
    fake_clock.wait_sleep_advance()?;

    let initial_state = fixture.service.store.open_coordinator()?.fleet_state()?;
    assert_eq!(initial_state.claims.claims.len(), 1);
    let claim_id = initial_state
        .claims
        .claims
        .values()
        .next()
        .ok_or("missing primary claim")?
        .identity
        .clone();

    let client_two = ApiClient::new(&url)?;
    let spec_two = HoldSpec {
        scope: "OnixResearch/kiln crates/kiln-fleet".to_owned(),
        tool: "codex".to_owned(),
        session: "same-session".to_owned(),
        purpose: "duplicate holder".to_owned(),
        lease_minutes: 3,
        command: vec![
            "/bin/sh".to_owned(),
            "-c".to_owned(),
            "touch \"$1\"".to_owned(),
            "_".to_owned(),
            sentinel.to_string_lossy().into_owned(),
        ],
    };
    let signals_two = kiln_fleet::hold::HoldSignals::new();
    let exit_two = run_with(&client_two, &spec_two, &fake_clock, &signals_two);
    assert_eq!(exit_two, 1);
    assert!(
        !sentinel.exists(),
        "second hold with same (scope, tool, session) must not spawn child"
    );

    let reqs_after_two = recorded.lock().map_err(|_| "lock poisoned")?.clone();
    assert_eq!(
        reqs_after_two
            .iter()
            .filter(|req| req.method == "POST" && req.path == "/v1/claims")
            .count(),
        2
    );
    assert_eq!(
        reqs_after_two
            .iter()
            .filter(|req| req.path.ends_with("/release"))
            .count(),
        0
    );
    assert_eq!(
        reqs_after_two
            .iter()
            .filter(|req| req.path.ends_with("/renew"))
            .count(),
        0
    );

    let state_during = fixture.service.store.open_coordinator()?.fleet_state()?;
    assert_eq!(state_during.claims.claims.len(), 1);
    assert_eq!(
        state_during
            .claims
            .claims
            .get(&claim_id)
            .ok_or("missing primary claim after refusal")?
            .state,
        ClaimState::Open
    );

    // First hold continues renewing and releases cleanly on exit.
    fake_clock
        .now_ms
        .store(t0 + 60_000, std::sync::atomic::Ordering::SeqCst);
    wait_for_recorded(&recorded, |reqs| {
        reqs.iter()
            .filter(|req| req.path.ends_with("/renew"))
            .count()
            >= 1
    })?;
    fake_clock.wait_sleep_advance()?;

    std::fs::write(&stop_file, b"done")?;
    let exit_one = handle_one.join().map_err(|_| "hold one panicked")?;
    stop_proxy.store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(exit_one, 0);

    let final_state = fixture.service.store.open_coordinator()?.fleet_state()?;
    let final_claim = final_state
        .claims
        .claims
        .get(&claim_id)
        .ok_or("missing primary claim at end")?;
    assert!(matches!(
        &final_claim.state,
        ClaimState::Released { note, .. } if note == "exit 0"
    ));
    Ok(())
}

#[test]
fn hold_slow_renew_crossing_deadline_stops_child_without_second_renew() -> TestResult {
    use kiln_fleet::hold::{HoldSpec, run_with};
    use kiln_fleet_core::ClaimState;

    for (label, renew_mode) in [
        (
            "delayed-503",
            ProxyMode::AdvanceClockOnRenew503(10_000_065_000),
        ),
        (
            "delayed-drop",
            ProxyMode::AdvanceClockOnRenewDrop(10_000_065_000),
        ),
    ] {
        let fixture = fixture()?;
        let directory = tempfile::tempdir()?;
        let marker = directory.path().join(format!("ready-{label}"));
        let pid_file = directory.path().join(format!("child-{label}.pid"));
        let t0: u64 = 10_000_000_000;
        let fake_clock = FakeHoldClock::new(t0);
        let mode = Arc::new(std::sync::Mutex::new(ProxyMode::Forward));
        let (url, recorded, stop_proxy) = spawn_recording_proxy(
            Arc::clone(&fixture.service),
            Arc::clone(&fake_clock.now_ms),
            Arc::clone(&mode),
        )?;

        let client = ApiClient::new(&url)?;
        let spec = HoldSpec {
            scope: "OnixResearch/kiln crates/kiln-fleet".to_owned(),
            tool: "codex".to_owned(),
            session: format!("slow-renew-{label}"),
            purpose: "verify post-request clock re-sampling".to_owned(),
            lease_minutes: 1,
            command: vec![
                "/bin/sh".to_owned(),
                "-c".to_owned(),
                "echo $$ > \"$1\"; touch \"$2\"; sleep 60".to_owned(),
                "_".to_owned(),
                pid_file.to_string_lossy().into_owned(),
                marker.to_string_lossy().into_owned(),
            ],
        };
        let clock_thread = fake_clock.handle();
        let handle = std::thread::spawn(move || {
            let signals = kiln_fleet::hold::HoldSignals::new();
            run_with(&client, &spec, &clock_thread, &signals)
        });

        wait_for_path(&marker)?;
        let child_pid = wait_for_pid_file(&pid_file)?;
        wait_for_recorded(&recorded, |reqs| {
            reqs.iter()
                .any(|r| r.method == "POST" && r.path == "/v1/claims")
        })?;
        fake_clock.wait_sleep_advance()?;

        // Arm the proxy to advance FakeHoldClock past lease_deadline_ms (t0 + 60_000)
        // during the upcoming renew call, then trigger renew at t0 + 58_000.
        if let Ok(mut guard) = mode.lock() {
            *guard = renew_mode;
        }
        fake_clock
            .now_ms
            .store(t0 + 58_000, std::sync::atomic::Ordering::SeqCst);

        let exit_code = handle.join().map_err(|_| "hold panicked")?;
        stop_proxy.store(true, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(exit_code, 1, "{label}");
        assert_pid_dead(child_pid)?;

        let reqs = recorded.lock().map_err(|_| "lock poisoned")?.clone();
        assert_eq!(
            reqs.iter().filter(|r| r.path.ends_with("/renew")).count(),
            1,
            "{label}: must not issue a second renew after post-request clock passes lease_deadline_ms"
        );
        assert_eq!(
            reqs.iter().filter(|r| r.path.ends_with("/release")).count(),
            0,
            "{label}: must not release after expired unreachable renew"
        );

        let state = fixture.service.store.open_coordinator()?.fleet_state()?;
        let claim = state.claims.claims.values().next().ok_or("missing claim")?;
        assert_eq!(claim.state, ClaimState::Open);
    }

    Ok(())
}

#[test]
// r[verify kiln.fleet.live_pane_and_machine_census]
// r[verify kiln.fleet.live_pane_and_machine_census.scenario.offline_and_foreign]
fn claims_include_foreign_and_expired_and_reject_invalid_queries() -> TestResult {
    const SWARM_SCRIPT: &str = r#"#!/bin/sh
state=""
while [ $# -gt 0 ]; do
  case "$1" in
    --state-dir) state="$2"; shift 2 ;;
    groups)
      if [ -f "$state/fail" ]; then echo "swarm down" >&2; exit 1; fi
      printf '%s\n' '[{"name":"bots.claims","high":1,"low":1,"posting":"y"}]'
      exit 0 ;;
    read)
      if [ -f "$state/fail" ]; then echo "swarm down" >&2; exit 1; fi
      printf '%s\n' '[{"number":1,"message_id":"<foreign-1@swarm.local>","from":"omp on aspen1 <aspen1@swarm.local>","subject":"CLAIM onixresearch/kiln crates/kiln-fleet","date":"Thu, 26 Nov 2026 03:50:00 +0000","references":""}]'
      exit 0 ;;
    *) shift ;;
  esac
done
exit 1
"#;
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    write_enrollment(root)?;
    let state_dir = root.join("swarm-state");
    std::fs::create_dir_all(&state_dir)?;
    let swarm_bin = executable("iroh-news", SWARM_SCRIPT);

    let mut document = config(root, &FAKE_TAILSCALE);
    let object = document
        .as_object_mut()
        .ok_or("configuration is not an object")?;
    object.insert(
        "swarm".into(),
        json!({
            "enabled": true,
            "executable": swarm_bin,
            "state_dir": state_dir,
            "group": "bots.claims",
            "from": "kiln on britton-desktop <kiln-coordinator@swarm.local>",
        }),
    );
    let cfg = FleetConfig::from_json(&serde_json::to_vec(&document)?)?;
    let service = Arc::new(Service::new(cfg)?);

    let base_ms = kiln_impl_core::swarm::parse_rfc2822_ms("Thu, 26 Nov 2026 03:55:00 +0000")
        .ok_or("bad rfc2822 date")?;

    // Acquire one short-lived (1m) claim and one longer (10m) claim.
    let short_claim = service.route(
        PEER,
        &request(
            "POST",
            "/v1/claims",
            Some(json!({
                "scope": "OnixResearch/kiln crates/kiln-core",
                "tool": "omp",
                "session": "short-s",
                "purpose": "expiring claim",
                "lease_minutes": 1,
            })),
        ),
        base_ms,
    );
    assert_eq!(short_claim.status, 201, "{}", short_claim.body);
    let short_id = text(&short_claim.body, "/claim/identity").to_owned();

    let live_claim = service.route(
        PEER,
        &request(
            "POST",
            "/v1/claims",
            Some(json!({
                "scope": "OnixResearch/kiln crates/kiln-web-service",
                "tool": "omp",
                "session": "live-s",
                "purpose": "live claim",
                "lease_minutes": 30,
            })),
        ),
        base_ms,
    );
    assert_eq!(live_claim.status, 201, "{}", live_claim.body);
    let live_id = text(&live_claim.body, "/claim/identity").to_owned();

    // Advance past the 1m lease so short_claim expires.
    let after_expiry_ms = base_ms + 2 * 60_000;

    // Default GET /v1/claims preserves exact backwards-compatible envelope.
    let default_resp = service.route(
        COORDINATOR,
        &request("GET", "/v1/claims", None),
        after_expiry_ms,
    );
    assert_eq!(default_resp.status, 200);
    assert_eq!(
        default_resp.body["claims"].as_array().map(Vec::len),
        Some(1)
    );
    assert_eq!(default_resp.body["claims"][0]["identity"], live_id);
    assert!(default_resp.body.get("foreign_claims").is_none());
    assert!(default_resp.body.get("expired_claims").is_none());

    // ?include=foreign surfaces ForeignClaim with holder, scope, mirror info.
    let foreign_only = service.route(
        COORDINATOR,
        &request("GET", "/v1/claims?include=foreign", None),
        after_expiry_ms,
    );
    assert_eq!(foreign_only.status, 200);
    assert_eq!(
        foreign_only.body["claims"].as_array().map(Vec::len),
        Some(1)
    );
    assert_eq!(
        foreign_only.body["foreign_claims"].as_array().map(Vec::len),
        Some(1)
    );
    assert_eq!(
        foreign_only.body["foreign_claims"][0]["scope_text"],
        "onixresearch/kiln crates/kiln-fleet"
    );
    assert_eq!(
        foreign_only.body["foreign_claims"][0]["mirror_status"],
        "foreign"
    );
    assert_eq!(foreign_only.body["foreign_mirror"]["status"], "ok");
    assert!(foreign_only.body.get("expired_claims").is_none());

    // ?include=expired surfaces the expired claim cleanly.
    let expired_only = service.route(
        COORDINATOR,
        &request("GET", "/v1/claims?include=expired", None),
        after_expiry_ms,
    );
    assert_eq!(expired_only.status, 200);
    assert_eq!(
        expired_only.body["expired_claims"].as_array().map(Vec::len),
        Some(1)
    );
    assert_eq!(expired_only.body["expired_claims"][0]["identity"], short_id);
    assert_eq!(expired_only.body["expired_truncated"], false);
    assert!(expired_only.body.get("foreign_claims").is_none());

    // ?include=foreign,expired returns both alongside live claims.
    let both = service.route(
        COORDINATOR,
        &request("GET", "/v1/claims?include=foreign,expired", None),
        after_expiry_ms,
    );
    assert_eq!(both.status, 200);
    assert_eq!(both.body["claims"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        both.body["foreign_claims"].as_array().map(Vec::len),
        Some(1)
    );
    assert_eq!(
        both.body["expired_claims"].as_array().map(Vec::len),
        Some(1)
    );

    // When swarm read fails past WINDOW_MAX_AGE_MS, foreign_mirror explicitly reports unavailable without hiding live claims.
    std::fs::write(state_dir.join("fail"), b"down")?;
    let degraded = service.route(
        COORDINATOR,
        &request("GET", "/v1/claims?include=foreign", None),
        after_expiry_ms + kiln_fleet::swarm::WINDOW_MAX_AGE_MS + 1,
    );
    assert_eq!(degraded.status, 200);
    assert_eq!(degraded.body["claims"].as_array().map(Vec::len), Some(1));
    assert_eq!(degraded.body["foreign_mirror"]["status"], "unavailable");
    assert!(degraded.body["foreign_mirror"]["error"].is_string());

    // Invalid include tokens and unknown query params fail with 400.
    for bad in [
        "/v1/claims?",
        "/v1/claims?include=",
        "/v1/claims?include=bogus",
        "/v1/claims?include=foreign,foreign",
        "/v1/claims?other=1",
    ] {
        assert_eq!(
            service
                .route(COORDINATOR, &request("GET", bad, None), after_expiry_ms)
                .status,
            400,
            "{bad}"
        );
    }

    Ok(())
}

#[test]
// r[verify kiln.fleet.live_pane_and_machine_census]
fn machine_drain_and_dispatch_pause_require_operator_and_persist_controls() -> TestResult {
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    write_enrollment(root)?;
    let document = config(root, &FAKE_TAILSCALE);
    let cfg = FleetConfig::from_json(&serde_json::to_vec(&document)?)?;
    let service = Arc::new(Service::new(cfg.clone())?);

    // Wrong methods return 405.
    for (method, path) in [
        ("GET", "/v1/machines/aspen3/drain"),
        ("POST", "/v1/dispatch/status"),
        ("GET", "/v1/dispatch/pause"),
        ("GET", "/v1/dispatch/resume"),
    ] {
        assert_eq!(
            service
                .route(COORDINATOR, &request(method, path, None), 1_000)
                .status,
            405,
            "{method} {path}"
        );
    }

    // Unknown machine or malformed label fails closed.
    assert_eq!(
        service
            .route(
                COORDINATOR,
                &request(
                    "POST",
                    "/v1/machines/unknown-host/drain",
                    Some(json!({ "draining": true })),
                ),
                1_000,
            )
            .status,
        404
    );
    assert_eq!(
        service
            .route(
                COORDINATOR,
                &request(
                    "POST",
                    "/v1/machines/BadHost/drain",
                    Some(json!({ "draining": true })),
                ),
                1_000,
            )
            .status,
        400
    );

    // Drain + pause persist across Service::new reload on the same store path.
    let drained = service.route(
        COORDINATOR,
        &request(
            "POST",
            &format!("/v1/machines/{PEER}/drain"),
            Some(json!({ "draining": true, "reason": "kernel upgrade", "request_id": "d-1" })),
        ),
        2_000,
    );
    assert_eq!(drained.status, 200);
    let paused = service.route(
        COORDINATOR,
        &request(
            "POST",
            "/v1/dispatch/pause",
            Some(json!({ "reason": "incident freeze", "request_id": "p-1" })),
        ),
        3_000,
    );
    assert_eq!(paused.status, 200);

    drop(service);
    let reloaded = Arc::new(Service::new(cfg)?);
    let status = reloaded.route(PEER, &request("GET", "/v1/dispatch/status", None), 4_000);
    assert_eq!(status.status, 200);
    assert_eq!(status.body["state"], "paused");
    assert_eq!(status.body["paused_reason"], "incident freeze");
    assert_eq!(status.body["draining_machines"], json!([PEER]));

    let machines = reloaded.route(PEER, &request("GET", "/v1/machines", None), 4_000);
    assert_eq!(machines.status, 200);
    let peer_row = machines.body["machines"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["machine"] == PEER))
        .ok_or("missing peer row")?;
    assert_eq!(peer_row["draining"], true);
    assert_eq!(peer_row["drain_reason"], "kernel upgrade");
    assert_eq!(peer_row["health"], "unavailable");
    assert!(peer_row["slots"].is_null());

    Ok(())
}

#[test]
fn claim_cancel_and_answer_routes_accept_and_deduplicate_request_id() -> TestResult {
    let fixture = fixture()?;
    let now: u64 = 10_000_000_000;

    let granted = fixture.service.route(
        PEER,
        &request(
            "POST",
            "/v1/claims",
            Some(json!({
                "scope": "OnixResearch/kiln crates/kiln-fleet",
                "tool": "omp",
                "session": "s-req",
                "purpose": "idempotency test",
                "request_id": "claim-req-1",
            })),
        ),
        now,
    );
    assert_eq!(granted.status, 201, "{}", granted.body);
    let claim_id = text(&granted.body, "/claim/identity").to_owned();

    let renewed = fixture.service.route(
        COORDINATOR,
        &request(
            "POST",
            &format!("/v1/claims/{claim_id}/renew"),
            Some(json!({ "fence": 1, "lease_minutes": 30, "request_id": "renew-req-1" })),
        ),
        now + 10,
    );
    assert_eq!(renewed.status, 200, "{}", renewed.body);
    assert_eq!(renewed.body["outcome"], "renewed");

    // Replaying the same request_id returns cached 200 even after fence moved to 2.
    let renewed_replay = fixture.service.route(
        COORDINATOR,
        &request(
            "POST",
            &format!("/v1/claims/{claim_id}/renew"),
            Some(json!({ "fence": 1, "lease_minutes": 30, "request_id": "renew-req-1" })),
        ),
        now + 20,
    );
    assert_eq!(renewed_replay.status, 200);
    assert_eq!(renewed_replay.body, renewed.body);

    // Reusing the same request_id with a different payload returns 409.
    let renew_conflict = fixture.service.route(
        COORDINATOR,
        &request(
            "POST",
            &format!("/v1/claims/{claim_id}/renew"),
            Some(json!({ "fence": 2, "lease_minutes": 60, "request_id": "renew-req-1" })),
        ),
        now + 30,
    );
    assert_eq!(renew_conflict.status, 409);

    let released = fixture.service.route(
        COORDINATOR,
        &request(
            "POST",
            &format!("/v1/claims/{claim_id}/release"),
            Some(json!({ "fence": 1, "note": "done", "request_id": "release-req-1" })),
        ),
        now + 40,
    );
    assert_eq!(released.status, 200, "{}", released.body);
    assert_eq!(released.body["outcome"], "released");

    // Create a cancelable attempt and test cancel request_id acceptance & replay.
    let mut store = fixture.service.store.open_coordinator()?;
    let work = common::work(
        &"a".repeat(40),
        &common::content('b'),
        &["crates/kiln-fleet"],
    )?;
    store.admit(&work, None)?;
    let attempt = store
        .claim_next(now + 50, kiln_impl_core::DEFAULT_LEASE_MS)?
        .ok_or("missing attempt")?;
    let attempt_id = attempt.identity.as_str().to_owned();

    let cancelled = fixture.service.route(
        COORDINATOR,
        &request(
            "POST",
            &format!("/v1/attempts/{attempt_id}/cancel"),
            Some(json!({ "reason": "operator stop", "request_id": "cancel-req-1" })),
        ),
        now + 60,
    );
    assert_eq!(cancelled.status, 200, "{}", cancelled.body);
    let cancel_replay = fixture.service.route(
        COORDINATOR,
        &request(
            "POST",
            &format!("/v1/attempts/{attempt_id}/cancel"),
            Some(json!({ "reason": "operator stop", "request_id": "cancel-req-1" })),
        ),
        now + 70,
    );
    assert_eq!(cancel_replay.status, 200);
    assert_eq!(cancel_replay.body, cancelled.body);

    // Invalid request_id fails closed with 400.
    let bad_req_id = fixture.service.route(
        COORDINATOR,
        &request(
            "POST",
            &format!("/v1/attempts/{attempt_id}/cancel"),
            Some(json!({ "reason": "operator stop", "request_id": "bad id with spaces" })),
        ),
        now + 80,
    );
    assert_eq!(bad_req_id.status, 400);

    // Answer accepts optional request_id too (404 when decision does not exist, not 400).
    let missing_decision = "c".repeat(64);
    let ans = fixture.service.route(
        COORDINATOR,
        &request(
            "POST",
            &format!("/v1/decisions/{missing_decision}/answer"),
            Some(json!({ "text": "proceed", "request_id": "answer-req-1" })),
        ),
        now + 90,
    );
    assert_eq!(ans.status, 404, "{}", ans.body);

    Ok(())
}

#[test]
// r[verify kiln.fleet.local_copy_census]
// r[verify kiln.fleet.local_copy_census.scenario.offline_host]
fn repositories_census_observes_local_git_and_jj_and_reports_offline_hosts() -> TestResult {
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    write_enrollment(root)?;

    let find_program = |name: &str| -> TestResult<PathBuf> {
        let path = std::env::var_os("PATH").ok_or("PATH is unset")?;
        std::env::split_paths(&path)
            .map(|dir| dir.join(name))
            .find(|candidate| candidate.is_file())
            .ok_or_else(|| format!("{name} not found on PATH").into())
    };
    let git_bin = find_program("git")?;

    let run_git = |cwd: &Path, args: &[&str]| -> TestResult<String> {
        let out = std::process::Command::new(&git_bin)
            .current_dir(cwd)
            .args(args)
            .output()?;
        if !out.status.success() {
            return Err(format!(
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            )
            .into());
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    };

    // 1. Configured local git checkout (dirty, 2 active cairn changes, GitHub remote).
    let git_repo = root.join("configured-git-repo");
    std::fs::create_dir_all(git_repo.join(".cairn").join("changes").join("change-one"))?;
    std::fs::create_dir_all(git_repo.join(".cairn").join("changes").join("change-two"))?;
    run_git(&git_repo, &["init", "-b", "main"])?;
    run_git(&git_repo, &["config", "user.name", "Kiln Test"])?;
    run_git(&git_repo, &["config", "user.email", "test@kiln.local"])?;
    std::fs::write(git_repo.join("README.md"), b"hello\n")?;
    run_git(&git_repo, &["add", "README.md"])?;
    run_git(&git_repo, &["commit", "-m", "initial"])?;
    let expected_git_head = run_git(&git_repo, &["rev-parse", "HEAD"])?;
    run_git(
        &git_repo,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/OnixResearch/kiln.git",
        ],
    )?;
    // Dirty working tree modification + untracked file.
    std::fs::write(git_repo.join("README.md"), b"modified\n")?;
    std::fs::write(git_repo.join("untracked.txt"), b"dirty\n")?;

    // 2. Scan root with depth-1 repo, depth-2 jj repo, hidden dir (ignored), and depth-3 repo (ignored).
    let scan_root = root.join("scan-root");
    let org_dir = scan_root.join("OnixResearch");
    let jj_repo = org_dir.join("mneme");
    std::fs::create_dir_all(jj_repo.join(".cairn").join("changes").join("jj-cairn"))?;
    run_git(&jj_repo, &["init", "-b", "main"])?;
    run_git(&jj_repo, &["config", "user.name", "Kiln Test"])?;
    run_git(&jj_repo, &["config", "user.email", "test@kiln.local"])?;
    std::fs::write(jj_repo.join("lib.rs"), b"pub fn x() {}\n")?;
    run_git(&jj_repo, &["add", "lib.rs"])?;
    run_git(&jj_repo, &["commit", "-m", "jj base"])?;
    run_git(
        &jj_repo,
        &[
            "remote",
            "add",
            "rad",
            "rad://z2wsvXm5S2sJGvuV1k5JHiwi1PbKE",
        ],
    )?;
    if let Ok(jj_bin) = find_program("jj") {
        let out = std::process::Command::new(jj_bin)
            .current_dir(&jj_repo)
            .args(["git", "init", "--colocate"])
            .output()?;
        if !out.status.success() {
            std::fs::create_dir_all(jj_repo.join(".jj"))?;
        }
    } else {
        std::fs::create_dir_all(jj_repo.join(".jj"))?;
    }

    // Depth-3 repo must NOT be scanned.
    let too_deep = org_dir.join("nested").join("too-deep");
    std::fs::create_dir_all(&too_deep)?;
    run_git(&too_deep, &["init", "-b", "main"])?;

    // Hidden depth-1 dir must NOT be scanned.
    let hidden_repo = scan_root.join(".hidden-repo");
    std::fs::create_dir_all(&hidden_repo)?;
    run_git(&hidden_repo, &["init", "-b", "main"])?;

    // Missing configured checkout must be reported as unavailable.
    let missing_repo = root.join("does-not-exist");

    let worktrees = root.join("worktrees");
    std::fs::create_dir_all(&worktrees)?;
    let inventory = json!({
        "schema": "kiln.fleet-inventory.v1",
        "executable": "/bin/true",
        "session": "kiln-census-test",
        "environment": { "home": root, "path": std::env::var("PATH").unwrap_or_else(|_| "/bin:/usr/bin".to_owned()) },
        "machines": [
            {
                "label": COORDINATOR,
                "worktree_root": worktrees,
                "repositories": {
                    "OnixResearch/kiln": git_repo,
                    "OnixResearch/missing": missing_repo
                },
                "agents": [{ "kind": "omp", "slots": 1 }]
            },
            {
                "label": PEER,
                "herdr_machine": PEER,
                "ssh_target": "brittonr@aspen3",
                "worktree_root": "/home/brittonr/worktrees",
                "repositories": {
                    "OnixResearch/kiln": "/home/brittonr/git/kiln"
                },
                "agents": [{ "kind": "omp", "slots": 1 }]
            }
        ]
    });
    std::fs::write(root.join("inventory.json"), serde_json::to_vec(&inventory)?)?;

    let mut document = config(root, &FAKE_TAILSCALE);
    if let Some(obj) = document.as_object_mut() {
        obj.insert("repository_scan_roots".into(), json!([scan_root]));
    }
    let cfg = FleetConfig::from_json(&serde_json::to_vec(&document)?)?;
    let service = Service::new(cfg)?;

    let ip = |text: &str| text.parse::<IpAddr>().unwrap_or_else(|_| unreachable!());
    // Negative: unauthenticated peer is refused with 403.
    assert_eq!(
        service
            .handle(ip("100.100.1.2"), &request("GET", "/v1/repositories", None))
            .status,
        403
    );
    // Negative: non-GET returns 405.
    assert_eq!(
        service
            .route(
                COORDINATOR,
                &request("POST", "/v1/repositories", None),
                5_000
            )
            .status,
        405
    );
    // Negative: unexpected query returns 400.
    assert_eq!(
        service
            .route(
                COORDINATOR,
                &request("GET", "/v1/repositories?machine=britton-desktop", None),
                5_000,
            )
            .status,
        400
    );
    assert_eq!(
        service
            .route(
                COORDINATOR,
                &request("GET", "/v1/repositories?", None),
                5_000
            )
            .status,
        400
    );

    // Positive: authenticated peer receives full bounded census.
    let response = service.handle(ip("100.100.1.1"), &request("GET", "/v1/repositories", None));
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(response.body["schema"], "kiln.fleet-repositories.v1");
    assert_eq!(response.body["bounded"], true);
    assert_eq!(response.body["truncated"], false);

    let hosts = response.body["hosts"]
        .as_array()
        .ok_or("missing hosts array")?;
    let host_row =
        |name: &str| -> Option<&Value> { hosts.iter().find(|entry| entry["machine"] == name) };
    let coord_host = host_row(COORDINATOR).ok_or("missing coordinator host")?;
    assert_eq!(coord_host["health"], "available");
    assert_eq!(coord_host["copy_count"], 3);

    // Offline/unreachable fleet hosts MUST appear explicitly as unavailable.
    let aspen3_host = host_row(PEER).ok_or("missing aspen3 host")?;
    assert_eq!(aspen3_host["health"], "unavailable");
    assert!(
        aspen3_host["error"].as_str().is_some_and(|s| !s.is_empty()),
        "aspen3 error diagnostic must be non-empty"
    );
    assert_eq!(aspen3_host["copy_count"], 1);

    let aspen1_host = host_row("aspen1").ok_or("missing aspen1 host")?;
    assert_eq!(aspen1_host["health"], "unavailable");
    assert!(aspen1_host["error"].as_str().is_some_and(|s| !s.is_empty()));

    let copies = response.body["copies"]
        .as_array()
        .ok_or("missing copies array")?;
    // Verify depth-3 and hidden repos were not included.
    assert!(
        !copies.iter().any(|c| {
            c["path"]
                .as_str()
                .is_some_and(|p| p.contains("too-deep") || p.contains(".hidden-repo"))
        }),
        "depth-3 and hidden repos must not be scanned: {copies:?}"
    );

    let git_copy = copies
        .iter()
        .find(|c| c["path"] == git_repo.to_string_lossy().as_ref())
        .ok_or("missing git copy")?;
    assert_eq!(git_copy["machine"], COORDINATOR);
    assert_eq!(git_copy["vcs"], "git");
    assert_eq!(git_copy["head_commit"], expected_git_head);
    assert_eq!(git_copy["branch_or_bookmark"], "main");
    assert_eq!(git_copy["dirty"], true);
    assert_eq!(git_copy["cairn_count"], 2);
    assert_eq!(git_copy["health"], "available");
    assert_eq!(
        git_copy["remotes"],
        json!(["https://github.com/OnixResearch/kiln.git"])
    );
    // Read-only check: no index.lock left behind.
    assert!(!git_repo.join(".git").join("index.lock").exists());

    let jj_copy = copies
        .iter()
        .find(|c| c["path"] == jj_repo.to_string_lossy().as_ref())
        .ok_or("missing jj copy")?;
    assert_eq!(jj_copy["machine"], COORDINATOR);
    assert_eq!(jj_copy["vcs"], "jj");
    assert_eq!(jj_copy["cairn_count"], 1);
    assert_eq!(jj_copy["health"], "available");
    assert_eq!(
        jj_copy["remotes"],
        json!(["rad://z2wsvXm5S2sJGvuV1k5JHiwi1PbKE"])
    );
    assert!(
        jj_copy["head_commit"]
            .as_str()
            .is_some_and(|s| s.len() == 40)
    );

    let missing_copy = copies
        .iter()
        .find(|c| c["path"] == missing_repo.to_string_lossy().as_ref())
        .ok_or("missing unavailable local checkout entry")?;
    assert_eq!(missing_copy["health"], "unavailable");
    assert!(
        missing_copy["error"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );

    let remote_copy = copies
        .iter()
        .find(|c| c["machine"] == PEER)
        .ok_or("missing remote host configured copy")?;
    assert_eq!(remote_copy["path"], "/home/brittonr/git/kiln");
    assert_eq!(remote_copy["health"], "unavailable");
    assert!(remote_copy["dirty"].is_null());
    assert!(remote_copy["head_commit"].is_null());
    assert!(remote_copy["error"].as_str().is_some_and(|s| !s.is_empty()));

    Ok(())
}

#[test]
fn work_and_snapshot_endpoints_expose_exhausted_lattice_and_totals() -> TestResult {
    let fixture = fixture()?;
    let profile = common::content('b');
    let mut exhausted = common::work(&"a".repeat(40), &profile, &["src"])?;
    exhausted.title = "greet-by-name".to_owned();
    exhausted.priority = 30;
    exhausted.budget.attempts = 2;

    let mut lattice = common::work(&"a".repeat(40), &profile, &["docs"])?;
    lattice.title = "docs-lattice".to_owned();
    lattice.priority = 20;
    lattice.permitted_effects.clear();
    lattice.aliases = vec![SourceRef {
        kind: WorkSourceKind::CairnTask,
        source: ExternalRef::new("cairn", "task", "docs/task-1").map_err(|error| error.message)?,
        native_id: "docs/task-1".into(),
        version: common::content('3'),
    }];

    let mut blocked = common::work(&"a".repeat(40), &profile, &["tests"])?;
    blocked.title = "blocked-dep".to_owned();
    blocked.priority = 10;
    blocked.dependencies = vec![common::content('c')];
    blocked.aliases = vec![SourceRef {
        kind: WorkSourceKind::CairnTask,
        source: ExternalRef::new("cairn", "task", "tests/task-2").map_err(|error| error.message)?,
        native_id: "tests/task-2".into(),
        version: common::content('4'),
    }];

    let mut store = fixture.service.store.open_coordinator()?;
    store.admit(&exhausted, None)?;
    store.admit(&lattice, None)?;
    store.admit(&blocked, None)?;
    for n in 0..2 {
        let claimed = store
            .claim_next(1_000 + n * 100, 50)?
            .ok_or("exhausted work not claimed")?;
        store.block(&claimed.identity, claimed.fence, 1_010 + n * 100, "failed")?;
    }
    drop(store);

    for path in ["/v1/work", "/v1/snapshot"] {
        let resp = fixture.call(PEER, "GET", path, None);
        assert_eq!(resp.status, 200, "{path}: {}", resp.body);
        let work_obj = if path == "/v1/snapshot" {
            resp.body.get("work").ok_or("missing work in snapshot")?
        } else {
            &resp.body
        };
        assert_eq!(work_obj.get("total_ranked"), Some(&json!(2)));
        assert_eq!(work_obj.get("total_blocked"), Some(&json!(1)));
        assert_eq!(work_obj.get("ready_unclaimed"), Some(&json!(1)));
        assert_eq!(work_obj.get("truncated"), Some(&json!(false)));
        assert_eq!(
            work_obj.pointer("/ranked/0/title"),
            Some(&json!("greet-by-name"))
        );
        assert_eq!(work_obj.pointer("/ranked/0/exhausted"), Some(&json!(true)));
        assert_eq!(work_obj.pointer("/ranked/0/attempt_count"), Some(&json!(2)));
        assert_eq!(
            work_obj.pointer("/ranked/0/dispatch_target"),
            Some(&json!("fleet"))
        );
        assert_eq!(
            work_obj.pointer("/ranked/0/deferral_reason"),
            Some(&json!("attempt budget exhausted"))
        );
        assert_eq!(
            work_obj.pointer("/ranked/1/title"),
            Some(&json!("docs-lattice"))
        );
        assert_eq!(work_obj.pointer("/ranked/1/exhausted"), Some(&json!(false)));
        assert_eq!(
            work_obj.pointer("/ranked/1/dispatch_target"),
            Some(&json!("lattice"))
        );
        assert_eq!(
            work_obj.pointer("/ranked/1/deferral_reason"),
            Some(&json!(
                "work does not permit interactive_agent; left for Lattice"
            ))
        );
    }

    Ok(())
}

fn authed_request(
    method: &str,
    path: &str,
    body: Option<Value>,
    authorization: Option<&str>,
) -> Request {
    let mut req = request(method, path, body);
    req.authorization = authorization.map(str::to_owned);
    req
}

fn mint_token(service: &Service, label: &str, owner: &str, role: &str) -> TestResult<String> {
    let loopback: IpAddr = "127.0.0.1".parse()?;
    let created = service.handle(
        loopback,
        &authed_request(
            "POST",
            "/v1/tokens",
            Some(json!({
                "label": label,
                "owner": owner,
                "role": role,
                "allowed_repos": ["OnixResearch/*"],
                "ttl_secs": 3600
            })),
            None,
        ),
    );
    assert_eq!(created.status, 201, "mint {role} token: {}", created.body);
    let plaintext = created
        .body
        .get("token")
        .and_then(Value::as_str)
        .ok_or("missing plaintext bearer token")?
        .to_owned();
    Ok(format!("Bearer {plaintext}"))
}

#[test]
fn merge_train_authenticated_lifecycle_and_persistence_across_reopen() -> TestResult {
    let directory = tempfile::tempdir()?;
    write_enrollment(directory.path())?;
    let document = config(directory.path(), &FAKE_TAILSCALE);
    let cfg = FleetConfig::from_json(&serde_json::to_vec(&document)?)?;
    let mut service = Service::new(cfg)?;
    service.clock = || 100_000;

    let remote_ip: IpAddr = "203.0.113.42".parse()?;
    let admin_auth = mint_token(&service, "herdr-zulip", "herdr-zulip", "admin")?;
    let ro_auth = mint_token(&service, "observer", "observer", "read_only")?;

    // Read-only token can query initial status.
    let initial = service.handle(
        remote_ip,
        &authed_request("GET", "/v1/merge-train/status", None, Some(&ro_auth)),
    );
    assert_eq!(initial.status, 200, "{}", initial.body);
    assert_eq!(initial.body.get("paused"), Some(&json!(false)));
    assert_eq!(initial.body.get("target_branch"), Some(&json!("dev")));
    assert_eq!(initial.body.get("queue"), Some(&json!([])));
    assert_eq!(
        initial.body.pointer("/metrics/enqueued_total"),
        Some(&json!(0))
    );

    // Enqueue PR #101 and PR #102 with admin bearer token + caller identity.
    let enq1 = service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/merge-train/enqueue",
            Some(json!({
                "pr_number": 101,
                "repository": "OnixResearch/kiln",
                "target_branch": "dev",
                "head_sha": "1111111111111111111111111111111111111111",
                "change_id": "kzvqplma",
                "author": "alice",
                "actor": "zulip:britton",
                "reviewed": true,
                "last_green_ms": 95_000
            })),
            Some(&admin_auth),
        ),
    );
    assert_eq!(enq1.status, 200, "{}", enq1.body);
    assert_eq!(enq1.body.get("actor"), Some(&json!("zulip:britton")));
    assert_eq!(
        enq1.body.get("authenticated_as"),
        Some(&json!("token:herdr-zulip"))
    );
    assert_eq!(
        enq1.body.pointer("/outcome/queue_position"),
        Some(&json!(1))
    );

    let enq2 = service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/merge-train/enqueue",
            Some(json!({
                "pr_number": 102,
                "repository": "OnixResearch/kiln",
                "target_branch": "dev",
                "head_sha": "2222222222222222222222222222222222222222",
                "author": "bob",
                "actor": "zulip:britton",
                "reviewed": true,
                "last_green_ms": 96_000
            })),
            Some(&admin_auth),
        ),
    );
    assert_eq!(enq2.status, 200, "{}", enq2.body);
    assert_eq!(
        enq2.body.pointer("/outcome/queue_position"),
        Some(&json!(2))
    );

    // Status reflects 1-based FIFO queue positions and metrics.
    let status = service.handle(
        remote_ip,
        &authed_request("GET", "/v1/merge-train/status", None, Some(&ro_auth)),
    );
    assert_eq!(status.status, 200, "{}", status.body);
    assert_eq!(status.body.pointer("/queue/0/position"), Some(&json!(1)));
    assert_eq!(
        status.body.pointer("/queue/0/entry/pr_number"),
        Some(&json!(101))
    );
    assert_eq!(status.body.pointer("/queue/1/position"), Some(&json!(2)));
    assert_eq!(
        status.body.pointer("/queue/1/entry/pr_number"),
        Some(&json!(102))
    );
    assert_eq!(
        status.body.pointer("/metrics/enqueued_total"),
        Some(&json!(2))
    );

    // Pause with actor + reason.
    let paused = service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/merge-train/pause",
            Some(json!({
                "actor": "zulip:britton",
                "reason": "investigating ci flake"
            })),
            Some(&admin_auth),
        ),
    );
    assert_eq!(paused.status, 200, "{}", paused.body);
    assert_eq!(paused.body.pointer("/status/paused"), Some(&json!(true)));
    assert_eq!(
        paused.body.pointer("/status/paused_by"),
        Some(&json!("zulip:britton"))
    );
    assert_eq!(
        paused.body.pointer("/status/paused_reason"),
        Some(&json!("investigating ci flake"))
    );

    // Resume with actor.
    let resumed = service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/merge-train/resume",
            Some(json!({ "actor": "zulip:britton" })),
            Some(&admin_auth),
        ),
    );
    assert_eq!(resumed.status, 200, "{}", resumed.body);
    assert_eq!(resumed.body.pointer("/status/paused"), Some(&json!(false)));
    assert_eq!(
        resumed.body.pointer("/status/paused_by"),
        Some(&Value::Null)
    );

    // Reorder PR #102 to position 1.
    let reordered = service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/merge-train/reorder",
            Some(json!({
                "pr_number": 102,
                "new_position": 1,
                "actor": "zulip:britton"
            })),
            Some(&admin_auth),
        ),
    );
    assert_eq!(reordered.status, 200, "{}", reordered.body);
    assert_eq!(
        reordered.body.pointer("/status/queue/0/entry/pr_number"),
        Some(&json!(102))
    );
    assert_eq!(
        reordered.body.pointer("/status/queue/1/entry/pr_number"),
        Some(&json!(101))
    );

    // Dequeue PR #101.
    let dequeued = service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/merge-train/dequeue",
            Some(json!({
                "pr_number": 101,
                "actor": "zulip:britton",
                "reason": "author requested changes"
            })),
            Some(&admin_auth),
        ),
    );
    assert_eq!(dequeued.status, 200, "{}", dequeued.body);
    assert_eq!(
        dequeued
            .body
            .pointer("/status/queue")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(1)
    );
    assert_eq!(
        dequeued.body.pointer("/status/queue/0/entry/pr_number"),
        Some(&json!(102))
    );

    // Pause before restart to verify full SQLite persistence across Service reopen.
    let pre_restart_pause = service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/merge-train/pause",
            Some(json!({
                "actor": "zulip:alice",
                "reason": "persist across restart"
            })),
            Some(&admin_auth),
        ),
    );
    assert_eq!(pre_restart_pause.status, 200, "{}", pre_restart_pause.body);
    drop(service);

    let cfg_reopen = FleetConfig::from_json(&serde_json::to_vec(&document)?)?;
    let mut reopened = Service::new(cfg_reopen)?;
    reopened.clock = || 105_000;
    let after_reopen = reopened.handle(
        remote_ip,
        &authed_request("GET", "/v1/merge-train/status", None, Some(&ro_auth)),
    );
    assert_eq!(after_reopen.status, 200, "{}", after_reopen.body);
    assert_eq!(after_reopen.body.get("paused"), Some(&json!(true)));
    assert_eq!(
        after_reopen.body.get("paused_by"),
        Some(&json!("zulip:alice"))
    );
    assert_eq!(
        after_reopen.body.get("paused_reason"),
        Some(&json!("persist across restart"))
    );
    assert_eq!(
        after_reopen.body.pointer("/queue/0/position"),
        Some(&json!(1))
    );
    assert_eq!(
        after_reopen.body.pointer("/queue/0/entry/pr_number"),
        Some(&json!(102))
    );
    assert_eq!(
        after_reopen.body.pointer("/metrics/enqueued_total"),
        Some(&json!(2))
    );

    Ok(())
}

#[test]
fn merge_train_refuses_unauth_readonly_main_target_missing_actor_and_bad_reorder() -> TestResult {
    let directory = tempfile::tempdir()?;
    write_enrollment(directory.path())?;
    let document = config(directory.path(), &FAKE_TAILSCALE);
    let cfg = FleetConfig::from_json(&serde_json::to_vec(&document)?)?;
    let mut service = Service::new(cfg)?;
    service.clock = || 200_000;

    let remote_ip: IpAddr = "203.0.113.99".parse()?;
    let admin_auth = mint_token(&service, "herdr-zulip", "herdr-zulip", "admin")?;
    let ro_auth = mint_token(&service, "observer", "observer", "read_only")?;

    let valid_enqueue = json!({
        "pr_number": 201,
        "repository": "OnixResearch/kiln",
        "target_branch": "dev",
        "head_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "author": "alice",
        "actor": "zulip:britton",
        "reviewed": true,
        "last_green_ms": 195_000
    });

    // 1. Unauthenticated remote requests are refused (403 fleet_peer) across all routes.
    for (method, path, body) in [
        ("GET", "/v1/merge-train/status", None),
        (
            "POST",
            "/v1/merge-train/enqueue",
            Some(valid_enqueue.clone()),
        ),
        (
            "POST",
            "/v1/merge-train/dequeue",
            Some(json!({ "pr_number": 201, "actor": "zulip:britton" })),
        ),
        (
            "POST",
            "/v1/merge-train/pause",
            Some(json!({ "actor": "zulip:britton", "reason": "hold" })),
        ),
        (
            "POST",
            "/v1/merge-train/resume",
            Some(json!({ "actor": "zulip:britton" })),
        ),
        (
            "POST",
            "/v1/merge-train/reorder",
            Some(json!({ "pr_number": 201, "new_position": 1, "actor": "zulip:britton" })),
        ),
    ] {
        let resp = service.handle(remote_ip, &authed_request(method, path, body, None));
        assert_eq!(resp.status, 403, "unauth {method} {path}: {}", resp.body);
        assert_eq!(resp.body.get("code"), Some(&json!("fleet_peer")));
    }

    // 2. Read-only bearer token is refused (403 fleet_token) on all mutating routes.
    for (path, body) in [
        ("/v1/merge-train/enqueue", valid_enqueue.clone()),
        (
            "/v1/merge-train/dequeue",
            json!({ "pr_number": 201, "actor": "zulip:britton" }),
        ),
        (
            "/v1/merge-train/pause",
            json!({ "actor": "zulip:britton", "reason": "hold" }),
        ),
        (
            "/v1/merge-train/resume",
            json!({ "actor": "zulip:britton" }),
        ),
        (
            "/v1/merge-train/reorder",
            json!({ "pr_number": 201, "new_position": 1, "actor": "zulip:britton" }),
        ),
    ] {
        let resp = service.handle(
            remote_ip,
            &authed_request("POST", path, Some(body), Some(&ro_auth)),
        );
        assert_eq!(resp.status, 403, "read_only POST {path}: {}", resp.body);
        assert_eq!(resp.body.get("code"), Some(&json!("fleet_token")));
    }

    // 3. Non-operator peer machine is refused (403 fleet_operator) on mutating routes.
    let peer_pause = service.route(
        PEER,
        &request(
            "POST",
            "/v1/merge-train/pause",
            Some(json!({ "actor": "zulip:britton", "reason": "hold" })),
        ),
        200_000,
    );
    assert_eq!(peer_pause.status, 403, "{}", peer_pause.body);
    assert_eq!(peer_pause.body.get("code"), Some(&json!("fleet_operator")));

    // 4. Wrong HTTP method returns 405 fleet_method.
    assert_eq!(
        service
            .handle(
                remote_ip,
                &authed_request(
                    "POST",
                    "/v1/merge-train/status",
                    Some(json!({})),
                    Some(&admin_auth)
                ),
            )
            .status,
        405
    );
    assert_eq!(
        service
            .handle(
                remote_ip,
                &authed_request("GET", "/v1/merge-train/pause", None, Some(&admin_auth)),
            )
            .status,
        405
    );

    // 5. Targeting `main` or `master` is refused (400 merge_train_target_branch_forbidden).
    for forbidden_target in ["main", "master"] {
        let resp = service.handle(
            remote_ip,
            &authed_request(
                "POST",
                "/v1/merge-train/enqueue",
                Some(json!({
                    "pr_number": 202,
                    "repository": "OnixResearch/kiln",
                    "target_branch": forbidden_target,
                    "head_sha": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                    "author": "alice",
                    "actor": "zulip:britton",
                    "reviewed": true,
                    "last_green_ms": 195_000
                })),
                Some(&admin_auth),
            ),
        );
        assert_eq!(resp.status, 400, "target {forbidden_target}: {}", resp.body);
        assert_eq!(
            resp.body.get("code"),
            Some(&json!("merge_train_target_branch_forbidden"))
        );
    }

    // 6. Missing, empty, or anonymous caller actor identity is refused (400 merge_train_empty_actor).
    for bad_actor in [
        None,
        Some(""),
        Some("   "),
        Some("anonymous"),
        Some("Unknown"),
    ] {
        let mut pause_body = json!({ "reason": "hold" });
        if let (Some(actor), Some(obj)) = (bad_actor, pause_body.as_object_mut()) {
            obj.insert("actor".to_owned(), json!(actor));
        }
        let resp = service.handle(
            remote_ip,
            &authed_request(
                "POST",
                "/v1/merge-train/pause",
                Some(pause_body),
                Some(&admin_auth),
            ),
        );
        assert_eq!(resp.status, 400, "pause actor={bad_actor:?}: {}", resp.body);
        assert_eq!(
            resp.body.get("code"),
            Some(&json!("merge_train_empty_actor"))
        );
    }
    let enqueue_missing_actor = service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/merge-train/enqueue",
            Some(json!({
                "pr_number": 201,
                "repository": "OnixResearch/kiln",
                "target_branch": "dev",
                "head_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "author": "alice",
                "reviewed": true,
                "last_green_ms": 195_000
            })),
            Some(&admin_auth),
        ),
    );
    assert_eq!(
        enqueue_missing_actor.status, 400,
        "{}",
        enqueue_missing_actor.body
    );
    assert_eq!(
        enqueue_missing_actor.body.get("code"),
        Some(&json!("merge_train_empty_actor"))
    );

    // 7. Admit one valid PR, then test out-of-range reorder (0 and 2), duplicate enqueue (409),
    //    and dequeue of unknown PR (404).
    let admitted = service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/merge-train/enqueue",
            Some(valid_enqueue.clone()),
            Some(&admin_auth),
        ),
    );
    assert_eq!(admitted.status, 200, "{}", admitted.body);

    for bad_pos in [0usize, 2usize] {
        let resp = service.handle(
            remote_ip,
            &authed_request(
                "POST",
                "/v1/merge-train/reorder",
                Some(json!({
                    "pr_number": 201,
                    "new_position": bad_pos,
                    "actor": "zulip:britton"
                })),
                Some(&admin_auth),
            ),
        );
        assert_eq!(resp.status, 400, "pos={bad_pos}: {}", resp.body);
        assert_eq!(
            resp.body.get("code"),
            Some(&json!("merge_train_position_out_of_range"))
        );
    }

    let duplicate = service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/merge-train/enqueue",
            Some(valid_enqueue),
            Some(&admin_auth),
        ),
    );
    assert_eq!(duplicate.status, 409, "{}", duplicate.body);
    assert_eq!(
        duplicate.body.get("code"),
        Some(&json!("merge_train_duplicate_entry"))
    );

    let unknown_dequeue = service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/merge-train/dequeue",
            Some(json!({
                "pr_number": 999,
                "actor": "zulip:britton",
                "reason": "missing"
            })),
            Some(&admin_auth),
        ),
    );
    assert_eq!(unknown_dequeue.status, 404, "{}", unknown_dequeue.body);
    assert_eq!(
        unknown_dequeue.body.get("code"),
        Some(&json!("merge_train_entry_not_found"))
    );

    Ok(())
}

#[test]
fn merge_train_enqueue_touched_paths_persists_and_rolls_back_invalid_paths() -> TestResult {
    let directory = tempfile::tempdir()?;
    write_enrollment(directory.path())?;
    let document = config(directory.path(), &FAKE_TAILSCALE);
    let cfg = FleetConfig::from_json(&serde_json::to_vec(&document)?)?;
    let mut service = Service::new(cfg)?;
    service.clock = || 200_000;

    let remote_ip: IpAddr = "203.0.113.42".parse()?;
    let admin_auth = mint_token(&service, "merge-admin", "merge-admin", "admin")?;
    let ro_auth = mint_token(&service, "merge-ro", "merge-ro", "read_only")?;

    // Valid enqueue with unsorted duplicate touched_paths persists sorted deduplicated paths.
    let enq_ok = service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/merge-train/enqueue",
            Some(json!({
                "pr_number": 301,
                "repository": "OnixResearch/kiln",
                "target_branch": "dev",
                "head_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "author": "alice",
                "actor": "operator:alice",
                "reviewed": true,
                "last_green_ms": 195_000,
                "touched_paths": [
                    "crates/kiln-fleet/src/merge_train.rs",
                    "crates/kiln-fleet/src/api.rs",
                    "crates/kiln-fleet/src/api.rs"
                ]
            })),
            Some(&admin_auth),
        ),
    );
    assert_eq!(enq_ok.status, 200, "{}", enq_ok.body);
    assert_eq!(
        enq_ok.body.pointer("/outcome/queue_position"),
        Some(&json!(1))
    );
    assert_eq!(
        enq_ok.body.pointer("/status/queue/0/entry/touched_paths"),
        Some(&json!([
            "crates/kiln-fleet/src/api.rs",
            "crates/kiln-fleet/src/merge_train.rs"
        ]))
    );

    // Invalid path traversal rolls back the whole SQLite transaction so PR #302 is NOT enqueued.
    let enq_bad = service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/merge-train/enqueue",
            Some(json!({
                "pr_number": 302,
                "repository": "OnixResearch/kiln",
                "target_branch": "dev",
                "head_sha": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                "author": "bob",
                "actor": "operator:bob",
                "reviewed": true,
                "last_green_ms": 196_000,
                "touched_paths": ["crates/ok.rs", "../etc/passwd"]
            })),
            Some(&admin_auth),
        ),
    );
    assert_eq!(enq_bad.status, 400, "{}", enq_bad.body);
    assert_eq!(
        enq_bad.body.get("code"),
        Some(&json!("merge_train_invalid_input"))
    );

    let status = service.handle(
        remote_ip,
        &authed_request("GET", "/v1/merge-train/status", None, Some(&ro_auth)),
    );
    assert_eq!(status.status, 200, "{}", status.body);
    assert_eq!(
        status
            .body
            .pointer("/queue")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(1)
    );
    assert_eq!(
        status.body.pointer("/queue/0/entry/pr_number"),
        Some(&json!(301))
    );
    assert_eq!(
        status.body.pointer("/queue/0/entry/touched_paths"),
        Some(&json!([
            "crates/kiln-fleet/src/api.rs",
            "crates/kiln-fleet/src/merge_train.rs"
        ]))
    );
    assert_eq!(
        status.body.pointer("/metrics/enqueued_total"),
        Some(&json!(1))
    );

    Ok(())
}

#[test]
fn merge_train_event_hooks_invoke_matching_and_skip_filtered_events() -> TestResult {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let directory = tempfile::tempdir()?;
    write_enrollment(directory.path())?;

    let paused_payload = directory.path().join("paused-payload.json");
    let paused_meta = directory.path().join("paused-meta.txt");
    let enqueued_payload = directory.path().join("enqueued-payload.json");
    let enqueued_meta = directory.path().join("enqueued-meta.txt");
    let disabled_marker = directory.path().join("disabled-ran.txt");

    let write_hook_script = |name: &str,
                             payload_path: &Path,
                             meta_path: &Path|
     -> Result<PathBuf, Box<dyn std::error::Error>> {
        let script_path = directory.path().join(name);
        let body = format!(
            "#!/bin/sh\nset -eu\ntmp_payload='{}.tmp'\ncat > \"$tmp_payload\"\nmv \"$tmp_payload\" '{}'\ntmp_meta='{}.tmp'\nprintf '%s|%s|%s|%s|%s\\n' \"$KILN_MERGE_TRAIN_HOOK_ID\" \"$KILN_MERGE_TRAIN_EVENT_KIND\" \"$KILN_MERGE_TRAIN_REPO\" \"$KILN_MERGE_TRAIN_TARGET\" \"$*\" > \"$tmp_meta\"\nmv \"$tmp_meta\" '{}'\n",
            payload_path.display(),
            payload_path.display(),
            meta_path.display(),
            meta_path.display(),
        );
        fs::write(&script_path, body)?;
        fs::set_permissions(&script_path, fs::Permissions::from_mode(0o755))?;
        Ok(script_path)
    };

    let paused_exec = write_hook_script("hook-paused.sh", &paused_payload, &paused_meta)?;
    let enqueued_exec = write_hook_script("hook-enqueued.sh", &enqueued_payload, &enqueued_meta)?;
    let disabled_exec = directory.path().join("hook-disabled.sh");
    fs::write(
        &disabled_exec,
        format!("#!/bin/sh\necho ran > '{}'\n", disabled_marker.display()),
    )?;
    fs::set_permissions(&disabled_exec, fs::Permissions::from_mode(0o755))?;

    let mut document = config(directory.path(), &FAKE_TAILSCALE);
    if let Some(obj) = document.as_object_mut() {
        obj.insert(
            "merge_train_hooks".to_owned(),
            json!([
                {
                    "id": "on-paused",
                    "events": ["paused"],
                    "executable": paused_exec,
                    "args": ["--mode", "pause"],
                    "timeout_ms": 5_000,
                    "enabled": true
                },
                {
                    "id": "on-enqueued",
                    "events": ["enqueued"],
                    "executable": enqueued_exec,
                    "args": ["--mode", "enqueue"],
                    "timeout_ms": 5_000
                },
                {
                    "id": "off-hook",
                    "executable": disabled_exec,
                    "enabled": false
                }
            ]),
        );
    }

    let cfg = FleetConfig::from_json(&serde_json::to_vec(&document)?)?;
    let mut service = Service::new(cfg)?;
    service.clock = || 300_000;

    let remote_ip: IpAddr = "203.0.113.42".parse()?;
    let admin_auth = mint_token(&service, "hook-admin", "hook-admin", "admin")?;

    // 1. Enqueue triggers ONLY `on-enqueued`, NOT `on-paused` or `off-hook`.
    let enq = service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/merge-train/enqueue",
            Some(json!({
                "pr_number": 401,
                "repository": "OnixResearch/kiln",
                "target_branch": "dev",
                "head_sha": "dddddddddddddddddddddddddddddddddddddddd",
                "author": "alice",
                "actor": "operator:alice",
                "reviewed": true,
                "last_green_ms": 295_000
            })),
            Some(&admin_auth),
        ),
    );
    assert_eq!(enq.status, 200, "{}", enq.body);

    let wait_for_file = |path: &Path| -> Result<String, Box<dyn std::error::Error>> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            if path.exists() {
                return Ok(fs::read_to_string(path)?);
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        Err(format!("timed out waiting for hook output {}", path.display()).into())
    };

    let enq_meta_text = wait_for_file(&enqueued_meta)?;
    assert_eq!(
        enq_meta_text.trim(),
        "on-enqueued|enqueued|OnixResearch/kiln|dev|--mode enqueue"
    );
    let enq_event: Value = serde_json::from_str(&fs::read_to_string(&enqueued_payload)?)?;
    assert_eq!(enq_event.get("kind"), Some(&json!("enqueued")));
    assert_eq!(
        enq_event.get("repository"),
        Some(&json!("OnixResearch/kiln"))
    );
    assert_eq!(enq_event.get("target_branch"), Some(&json!("dev")));
    assert_eq!(enq_event.get("pr_numbers"), Some(&json!([401])));
    assert_eq!(enq_event.get("actor"), Some(&json!("operator:alice")));

    // Filtered-out pause hook must not have executed on Enqueued.
    assert!(
        !paused_meta.exists(),
        "filtered-out paused hook should not run"
    );
    assert!(!disabled_marker.exists(), "disabled hook should not run");

    // 2. Pause triggers ONLY `on-paused`, with `KILN_MERGE_TRAIN_EVENT_KIND=paused`.
    let paused = service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/merge-train/pause",
            Some(json!({
                "actor": "operator:britton",
                "reason": "cut release"
            })),
            Some(&admin_auth),
        ),
    );
    assert_eq!(paused.status, 200, "{}", paused.body);

    let pause_meta_text = wait_for_file(&paused_meta)?;
    assert_eq!(
        pause_meta_text.trim(),
        "on-paused|paused|OnixResearch/kiln|dev|--mode pause"
    );
    let pause_event: Value = serde_json::from_str(&fs::read_to_string(&paused_payload)?)?;
    assert_eq!(pause_event.get("kind"), Some(&json!("paused")));
    assert_eq!(
        pause_event.get("repository"),
        Some(&json!("OnixResearch/kiln"))
    );
    assert_eq!(pause_event.get("target_branch"), Some(&json!("dev")));
    assert_eq!(pause_event.get("actor"), Some(&json!("operator:britton")));
    assert_eq!(pause_event.get("details"), Some(&json!("cut release")));
    assert!(!disabled_marker.exists(), "disabled hook should not run");

    Ok(())
}

#[test]
fn merge_train_snapshot_embedding_etag_invalidation_and_flush_positive_and_negative() -> TestResult
{
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let directory = tempfile::tempdir()?;
    write_enrollment(directory.path())?;

    let batch_planned_payload = directory.path().join("batch-planned.json");
    let hook_script = directory.path().join("hook-batch-planned.sh");
    fs::write(
        &hook_script,
        format!(
            "#!/bin/sh\nset -eu\ntmp='{}.tmp'\ncat > \"$tmp\"\nmv \"$tmp\" '{}'\n",
            batch_planned_payload.display(),
            batch_planned_payload.display(),
        ),
    )?;
    fs::set_permissions(&hook_script, fs::Permissions::from_mode(0o755))?;

    let mut document = config(directory.path(), &FAKE_TAILSCALE);
    if let Some(obj) = document.as_object_mut() {
        obj.insert(
            "merge_train_hooks".to_owned(),
            json!([
                {
                    "id": "on-batch-planned",
                    "events": ["batch_planned"],
                    "executable": hook_script,
                    "timeout_ms": 5_000,
                    "enabled": true
                }
            ]),
        );
    }

    let cfg = FleetConfig::from_json(&serde_json::to_vec(&document)?)?;
    let fleet_db = cfg.implementer.database.clone();
    let mut service = Service::new(cfg)?;
    service.clock = || 500_000;

    let remote_ip: IpAddr = "203.0.113.77".parse()?;
    let admin_auth = mint_token(&service, "herdr-zulip", "herdr-zulip", "admin")?;
    let ro_auth = mint_token(&service, "observer", "observer", "read_only")?;

    // 1. Unauthorized / read-only / non-operator / wrong-method flush requests are refused.
    let unauth_flush = service.handle(
        remote_ip,
        &authed_request("POST", "/v1/merge-train/flush", Some(json!({})), None),
    );
    assert_eq!(unauth_flush.status, 403, "{}", unauth_flush.body);
    assert_eq!(unauth_flush.body.get("code"), Some(&json!("fleet_peer")));

    let ro_flush = service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/merge-train/flush",
            Some(json!({})),
            Some(&ro_auth),
        ),
    );
    assert_eq!(ro_flush.status, 403, "{}", ro_flush.body);
    assert_eq!(ro_flush.body.get("code"), Some(&json!("fleet_token")));

    let peer_flush = service.route(
        PEER,
        &request("POST", "/v1/merge-train/flush", Some(json!({}))),
        500_000,
    );
    assert_eq!(peer_flush.status, 403, "{}", peer_flush.body);
    assert_eq!(peer_flush.body.get("code"), Some(&json!("fleet_operator")));

    let wrong_method = service.handle(
        remote_ip,
        &authed_request("GET", "/v1/merge-train/flush", None, Some(&admin_auth)),
    );
    assert_eq!(wrong_method.status, 405, "{}", wrong_method.body);

    let anon_actor = service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/merge-train/flush",
            Some(json!({ "actor": "anonymous" })),
            Some(&admin_auth),
        ),
    );
    assert_eq!(anon_actor.status, 400, "{}", anon_actor.body);
    assert_eq!(
        anon_actor.body.get("code"),
        Some(&json!("merge_train_empty_actor"))
    );

    // 2. Initial GET /v1/merge-train/status emits ETag and returns 304 on matching If-None-Match.
    let status0 = service.handle(
        remote_ip,
        &authed_request("GET", "/v1/merge-train/status", None, Some(&ro_auth)),
    );
    assert_eq!(status0.status, 200, "{}", status0.body);
    assert!(
        status0.body.pointer("/policy/max_batch_size").is_some(),
        "expected policy summary: {}",
        status0.body
    );
    assert_eq!(status0.body.get("next_batch_preview"), Some(&Value::Null));
    assert_eq!(status0.body.get("recent_events"), Some(&json!([])));
    let mt_etag0 = status0
        .etag
        .clone()
        .ok_or("missing ETag on GET /v1/merge-train/status")?;

    let mut cond_status0 = authed_request("GET", "/v1/merge-train/status", None, Some(&ro_auth));
    cond_status0.if_none_match = Some(mt_etag0.clone());
    let status0_304 = service.handle(remote_ip, &cond_status0);
    assert_eq!(status0_304.status, 304);
    assert_eq!(status0_304.etag.as_deref(), Some(mt_etag0.as_str()));

    // 3. GET /v1/snapshot embeds merge_train with policy, next_batch_preview, and recent_events.
    let snap0 = service.handle(
        remote_ip,
        &authed_request("GET", "/v1/snapshot", None, Some(&ro_auth)),
    );
    assert_eq!(snap0.status, 200, "{}", snap0.body);
    assert!(
        snap0
            .body
            .pointer("/merge_train/policy/max_batch_size")
            .is_some(),
        "snapshot missing /merge_train/policy: {}",
        snap0.body
    );
    assert_eq!(
        snap0.body.pointer("/merge_train/next_batch_preview"),
        Some(&Value::Null)
    );
    assert_eq!(
        snap0.body.pointer("/merge_train/recent_events"),
        Some(&json!([]))
    );
    let snap_etag0 = snap0.etag.clone().ok_or("missing ETag on /v1/snapshot")?;

    let mut cond_snap0 = authed_request("GET", "/v1/snapshot", None, Some(&ro_auth));
    cond_snap0.if_none_match = Some(snap_etag0.clone());
    let snap0_304 = service.handle(remote_ip, &cond_snap0);
    assert_eq!(snap0_304.status, 304);

    // 4. Enqueue PR #501 and PR #502 -> invalidates both /v1/merge-train/status and /v1/snapshot ETags.
    for (pr_number, sha, author) in [
        (501_u64, "1111111111111111111111111111111111111111", "alice"),
        (502_u64, "2222222222222222222222222222222222222222", "bob"),
    ] {
        let enq = service.handle(
            remote_ip,
            &authed_request(
                "POST",
                "/v1/merge-train/enqueue",
                Some(json!({
                    "pr_number": pr_number,
                    "repository": "OnixResearch/kiln",
                    "target_branch": "dev",
                    "head_sha": sha,
                    "author": author,
                    "actor": "zulip:britton",
                    "reviewed": true,
                    "last_green_ms": 499_000
                })),
                Some(&admin_auth),
            ),
        );
        assert_eq!(enq.status, 200, "enqueue #{pr_number}: {}", enq.body);
        assert!(
            enq.body
                .pointer("/status/next_batch_preview/planned_prs")
                .is_some(),
            "enqueue response missing live next_batch_preview: {}",
            enq.body
        );
    }

    let mut cond_status_after_enq =
        authed_request("GET", "/v1/merge-train/status", None, Some(&ro_auth));
    cond_status_after_enq.if_none_match = Some(mt_etag0.clone());
    let status1 = service.handle(remote_ip, &cond_status_after_enq);
    assert_eq!(status1.status, 200, "ETag must invalidate after enqueue");
    let mt_etag1 = status1.etag.clone().ok_or("missing updated mt ETag")?;
    assert_ne!(mt_etag1, mt_etag0);
    assert_eq!(
        status1.body.pointer("/next_batch_preview/planned_prs"),
        Some(&json!([501, 502]))
    );
    assert_eq!(
        status1
            .body
            .pointer("/recent_events")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(2)
    );

    let mut cond_snap_after_enq = authed_request("GET", "/v1/snapshot", None, Some(&ro_auth));
    cond_snap_after_enq.if_none_match = Some(snap_etag0.clone());
    let snap1 = service.handle(remote_ip, &cond_snap_after_enq);
    assert_eq!(
        snap1.status, 200,
        "snapshot ETag must invalidate after merge-train enqueue"
    );
    assert_eq!(
        snap1
            .body
            .pointer("/merge_train/next_batch_preview/planned_prs"),
        Some(&json!([501, 502]))
    );
    assert_eq!(
        snap1
            .body
            .pointer("/merge_train/recent_events")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(2)
    );

    // 5. Flush while paused is rejected with 409 merge_train_train_paused.
    let paused = service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/merge-train/pause",
            Some(json!({ "actor": "zulip:britton", "reason": "hold flush" })),
            Some(&admin_auth),
        ),
    );
    assert_eq!(paused.status, 200, "{}", paused.body);

    let paused_flush = service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/merge-train/flush",
            Some(json!({})),
            Some(&admin_auth),
        ),
    );
    assert_eq!(paused_flush.status, 409, "{}", paused_flush.body);
    assert_eq!(
        paused_flush.body.get("code"),
        Some(&json!("merge_train_train_paused"))
    );

    // Resume, verify flush fails closed while target_base_sha is unknown, then seed target_base_sha
    // and flush with empty body -> defaults actor from principal and plans immediate batch!
    let resumed = service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/merge-train/resume",
            Some(json!({ "actor": "zulip:britton" })),
            Some(&admin_auth),
        ),
    );
    assert_eq!(resumed.status, 200, "{}", resumed.body);

    let no_base_flush = service.handle(
        remote_ip,
        &authed_request("POST", "/v1/merge-train/flush", None, Some(&admin_auth)),
    );
    assert_eq!(no_base_flush.status, 400, "{}", no_base_flush.body);
    assert_eq!(
        no_base_flush.body.get("code"),
        Some(&json!("merge_train_invalid_input"))
    );

    let mt_store = kiln_fleet::merge_train::MergeTrainStore::open(&fleet_db)?;
    mt_store
        .apply(
            kiln_review_core::merge_train::MergeTrainCommand::TargetMoved {
                target_branch: "dev".to_owned(),
                new_base_sha: "0000000000000000000000000000000000000001".to_owned(),
                observed_at_ms: 500_500,
            },
            500_500,
        )
        .map_err(|error| error.to_string())?;

    let pre_flush_status = service.handle(
        remote_ip,
        &authed_request("GET", "/v1/merge-train/status", None, Some(&ro_auth)),
    );
    let mt_etag_pre_flush = pre_flush_status
        .etag
        .clone()
        .ok_or("missing pre-flush ETag")?;

    service.clock = || 501_000;
    let flushed = service.handle(
        remote_ip,
        &authed_request("POST", "/v1/merge-train/flush", None, Some(&admin_auth)),
    );
    assert_eq!(flushed.status, 200, "{}", flushed.body);
    assert_eq!(flushed.body.get("actor"), Some(&json!("herdr-zulip")));
    assert_eq!(
        flushed.body.get("authenticated_as"),
        Some(&json!("token:herdr-zulip"))
    );
    assert_eq!(
        flushed
            .body
            .pointer("/outcome/planned_batch/entries/0/pr_number"),
        Some(&json!(501))
    );
    assert_eq!(
        flushed
            .body
            .pointer("/outcome/planned_batch/entries/1/pr_number"),
        Some(&json!(502))
    );
    assert_eq!(
        flushed
            .body
            .pointer("/status/active_batch/entries/0/pr_number"),
        Some(&json!(501))
    );
    assert_eq!(flushed.body.pointer("/status/queue"), Some(&json!([])));

    // 6. Status ETag invalidates after flush, and second flush while batch is active returns 409.
    let mut cond_after_flush =
        authed_request("GET", "/v1/merge-train/status", None, Some(&ro_auth));
    cond_after_flush.if_none_match = Some(mt_etag_pre_flush.clone());
    let status2 = service.handle(remote_ip, &cond_after_flush);
    assert_eq!(status2.status, 200, "ETag must invalidate after flush");
    assert_ne!(status2.etag.as_deref(), Some(mt_etag_pre_flush.as_str()));

    let second_flush = service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/merge-train/flush",
            Some(json!({})),
            Some(&admin_auth),
        ),
    );
    assert_eq!(second_flush.status, 409, "{}", second_flush.body);
    assert_eq!(
        second_flush.body.get("code"),
        Some(&json!("merge_train_batch_already_in_flight"))
    );

    // 7. BatchPlanned hook received the flushed batch payload.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !batch_planned_payload.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    let hook_json: Value = serde_json::from_str(&fs::read_to_string(&batch_planned_payload)?)?;
    assert_eq!(hook_json.get("kind"), Some(&json!("batch_planned")));
    assert_eq!(hook_json.get("pr_numbers"), Some(&json!([501, 502])));
    assert_eq!(hook_json.get("actor"), Some(&json!("herdr-zulip")));
    assert_eq!(
        hook_json.get("base_sha"),
        Some(&json!("0000000000000000000000000000000000000001"))
    );

    Ok(())
}

#[test]
fn hc_window_send_keys_and_interrupt_support_operator_and_admin_tokens_and_reject_invalid_inputs()
-> TestResult {
    let fixture = fixture()?;
    let root = fixture._directory.path();
    let remote_windows = format!("/v1/machines/{PEER}/windows");
    let fake = executable(
        "kiln-fleet-hc-controls",
        r##"#!/bin/sh
printf '%s\n' "$*" >> "$HOME/hc-argv"
case "$*" in
  'ls --json')
    printf '%s\n' '{"hidden_finished":0,"machines":[{"name":"saved-peer","state":"connected"}],"terminals":[{"address":"t2p","agent":"omp","cwd":"/repo","state":"live"},{"address":"saved-peer/t5x","agent":"claude","cwd":"/srv/kiln","state":"live"}]}' ;;
  'send '*) exit 0 ;;
  'keys '*) exit 0 ;;
  'interrupt '*) exit 0 ;;
  *) exit 2 ;;
esac
"##,
    );
    let inventory = json!({
        "schema": "kiln.fleet-inventory.v1",
        "executable": fake,
        "environment": { "home": root, "path": "/bin:/usr/bin" },
        "machines": [
            { "label": COORDINATOR, "worktree_root": root },
            { "label": PEER, "herdr_machine": "saved-peer", "worktree_root": root },
        ],
    });
    fixture
        .service
        .set_herdr(kiln_adapter_herdr::HerdrClient::new(
            kiln_adapter_herdr::HerdrInventory::from_json(&inventory.to_string())?,
        )?);

    let remote_ip: IpAddr = "203.0.113.42".parse()?;
    let admin_auth = mint_token(&fixture.service, "cockpit-admin", "cockpit-admin", "admin")?;
    let ro_auth = mint_token(&fixture.service, "observer", "observer", "read_only")?;

    // Non-operator peer and read-only token are refused with 403.
    let peer_denied = fixture.call(
        PEER,
        "POST",
        &format!("{remote_windows}/t5x/send"),
        Some(json!({ "text": "ls\n" })),
    );
    assert_eq!(peer_denied.status, 403);
    let ro_denied = fixture.service.handle(
        remote_ip,
        &authed_request(
            "POST",
            &format!("{remote_windows}/t5x/keys"),
            Some(json!({ "keys": ["ctrl+c"] })),
            Some(&ro_auth),
        ),
    );
    assert_eq!(ro_denied.status, 403);

    // Invalid payloads fail with 400 before spawning hc.
    for (path, body) in [
        (format!("{remote_windows}/t5x/send"), json!({ "text": "" })),
        (
            format!("{remote_windows}/t5x/send"),
            json!({ "text": "bad\0text" }),
        ),
        (format!("{remote_windows}/t5x/keys"), json!({ "keys": [] })),
        (
            format!("{remote_windows}/t5x/keys"),
            json!({ "keys": ["-rf"] }),
        ),
        (format!("{remote_windows}/bad-id/interrupt"), json!({})),
    ] {
        let resp = fixture.call(COORDINATOR, "POST", &path, Some(body));
        assert_eq!(resp.status, 400, "{path}: {}", resp.body);
    }
    assert!(!root.join("hc-argv").exists());

    // Admin bearer token succeeds for send, keys, and interrupt on observed pane.
    let sent = fixture.service.handle(
        remote_ip,
        &authed_request(
            "POST",
            &format!("{remote_windows}/t5x/send"),
            Some(json!({ "text": "cargo test\n" })),
            Some(&admin_auth),
        ),
    );
    assert_eq!(sent.status, 200, "{}", sent.body);
    assert_eq!(
        sent.body,
        json!({ "machine": PEER, "pane_id": "t5x", "sent": true })
    );

    let keyed = fixture.service.handle(
        remote_ip,
        &authed_request(
            "POST",
            &format!("{remote_windows}/t5x/keys"),
            Some(json!({ "keys": ["ctrl+c", "enter"] })),
            Some(&admin_auth),
        ),
    );
    assert_eq!(keyed.status, 200, "{}", keyed.body);
    assert_eq!(
        keyed.body,
        json!({ "machine": PEER, "pane_id": "t5x", "keys": ["ctrl+c", "enter"] })
    );

    // Coordinator cannot interrupt while cockpit-admin still holds floor control (409 Conflict).
    let contested = fixture.call(
        COORDINATOR,
        "POST",
        &format!("{remote_windows}/t5x/interrupt"),
        Some(json!({})),
    );
    assert_eq!(contested.status, 409, "{}", contested.body);
    assert_eq!(
        text(&contested.body, "/code"),
        "fleet_pane_control_conflict"
    );
    assert_eq!(text(&contested.body, "/holder"), "cockpit-admin");

    // Once cockpit-admin releases floor control, coordinator interrupt succeeds.
    let released = fixture.service.handle(
        remote_ip,
        &authed_request(
            "POST",
            &format!("{remote_windows}/t5x/control/release"),
            Some(json!({})),
            Some(&admin_auth),
        ),
    );
    assert_eq!(released.status, 200, "{}", released.body);

    let interrupted = fixture.call(
        COORDINATOR,
        "POST",
        &format!("{remote_windows}/t5x/interrupt"),
        Some(json!({})),
    );
    assert_eq!(interrupted.status, 200, "{}", interrupted.body);
    assert_eq!(
        interrupted.body,
        json!({ "machine": PEER, "pane_id": "t5x", "interrupted": true })
    );

    // Unobserved pane returns 404 fleet_herdr_window_unknown.
    let missing = fixture.call(
        COORDINATOR,
        "POST",
        &format!("{remote_windows}/t99z/interrupt"),
        Some(json!({})),
    );
    assert_eq!(missing.status, 404, "{}", missing.body);
    assert_eq!(text(&missing.body, "/code"), "fleet_herdr_window_unknown");

    let argv = std::fs::read_to_string(root.join("hc-argv"))?;
    assert!(argv.contains("send saved-peer/t5x cargo test\n"));
    assert!(argv.contains("keys saved-peer/t5x ctrl+c enter"));
    assert!(argv.contains("interrupt saved-peer/t5x"));
    Ok(())
}

#[test]
fn work_queue_operator_endpoints_admit_reprioritize_reset_budget_promote_and_cancel() -> TestResult
{
    let fixture = fixture()?;
    let remote_ip: IpAddr = "203.0.113.42".parse()?;
    let admin_auth = mint_token(&fixture.service, "cockpit-admin", "cockpit-admin", "admin")?;
    let ro_auth = mint_token(&fixture.service, "observer", "observer", "read_only")?;

    // Non-operator peer and read-only token are refused with 403.
    let peer_denied = fixture.call(
        PEER,
        "POST",
        "/v1/work/admit",
        Some(json!({
            "repository": common::REPOSITORY,
            "title": "unauth",
            "requested_outcome": "denied",
            "priority": 50,
            "permitted_paths": ["crates/kiln-fleet"],
            "interactive": true,
            "budget_attempts": 2
        })),
    );
    assert_eq!(peer_denied.status, 403);
    let ro_denied = fixture.service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/work/admit",
            Some(json!({
                "repository": common::REPOSITORY,
                "title": "unauth",
                "requested_outcome": "denied"
            })),
            Some(&ro_auth),
        ),
    );
    assert_eq!(ro_denied.status, 403);

    // Invalid inputs return 400.
    for bad_body in [
        json!({
            "repository": "unknown/repo",
            "title": "bad repo",
            "requested_outcome": "x",
            "priority": 50,
            "permitted_paths": [],
            "interactive": true,
            "budget_attempts": 2
        }),
        json!({
            "repository": common::REPOSITORY,
            "title": "bad prio",
            "requested_outcome": "x",
            "priority": 256,
            "permitted_paths": [],
            "interactive": true,
            "budget_attempts": 2
        }),
        json!({
            "repository": common::REPOSITORY,
            "title": "bad path",
            "requested_outcome": "x",
            "priority": 50,
            "permitted_paths": ["../escape"],
            "interactive": true,
            "budget_attempts": 2
        }),
    ] {
        let resp = fixture.service.handle(
            remote_ip,
            &authed_request("POST", "/v1/work/admit", Some(bad_body), Some(&admin_auth)),
        );
        assert_eq!(resp.status, 400, "{}", resp.body);
    }

    // Admit a new operator work item (initially non-interactive Lattice item, budget 1).
    let admitted = fixture.service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/work/admit",
            Some(json!({
                "repository": common::REPOSITORY,
                "title": "Fix operator queue",
                "requested_outcome": "Wire actionable controls",
                "priority": 40,
                "permitted_paths": ["crates/kiln-fleet"],
                "interactive": false,
                "budget_attempts": 1
            })),
            Some(&admin_auth),
        ),
    );
    assert_eq!(admitted.status, 201, "{}", admitted.body);
    assert_eq!(text(&admitted.body, "/outcome"), "admitted");
    let work_id_1 = text(&admitted.body, "/work_id").to_owned();

    // GET /v1/work & GET /v1/snapshot include requested_outcome, permitted_paths, revision, identity.
    let work_list = fixture.call(COORDINATOR, "GET", "/v1/work", None);
    assert_eq!(work_list.status, 200);
    assert_eq!(
        text(&work_list.body, "/ranked/0/identity"),
        work_id_1.as_str()
    );
    assert_eq!(
        text(&work_list.body, "/ranked/0/requested_outcome"),
        "Wire actionable controls"
    );
    assert_eq!(
        work_list.body.pointer("/ranked/0/revision"),
        Some(&json!(1))
    );
    assert_eq!(
        work_list.body.pointer("/ranked/0/permitted_paths"),
        Some(&json!(["crates/kiln-fleet"]))
    );
    let snapshot = fixture.call(COORDINATOR, "GET", "/v1/snapshot", None);
    assert_eq!(snapshot.status, 200);
    assert_eq!(
        text(&snapshot.body, "/work/ranked/0/requested_outcome"),
        "Wire actionable controls"
    );
    assert_eq!(
        snapshot.body.pointer("/work/ranked/0/revision"),
        Some(&json!(1))
    );

    // Exhaust the 1-attempt budget via Implementer claim + block, then reset-budget (+2 -> 3).
    {
        let mut implementer = fixture.service.store.open_coordinator()?;
        let claimed = implementer
            .claim_next(2_000, 10_000)?
            .ok_or("expected claim")?;
        implementer.block(&claimed.identity, claimed.fence, 2_100, "failed")?;
    }
    let exhausted_view = fixture.call(COORDINATOR, "GET", "/v1/work", None);
    assert_eq!(
        exhausted_view.body.pointer("/ranked/0/exhausted"),
        Some(&json!(true))
    );

    let reset = fixture.service.handle(
        remote_ip,
        &authed_request(
            "POST",
            &format!("/v1/work/{work_id_1}/reset-budget"),
            Some(json!({ "add_attempts": 2 })),
            Some(&admin_auth),
        ),
    );
    assert_eq!(reset.status, 200, "{}", reset.body);
    assert_eq!(reset.body.get("budget_attempts"), Some(&json!(3)));
    let work_id_2 = text(&reset.body, "/new_work_id").to_owned();

    // Reprioritize to 90.
    let reprio = fixture.service.handle(
        remote_ip,
        &authed_request(
            "POST",
            &format!("/v1/work/{work_id_2}/priority"),
            Some(json!({ "priority": 90 })),
            Some(&admin_auth),
        ),
    );
    assert_eq!(reprio.status, 200, "{}", reprio.body);
    assert_eq!(reprio.body.get("priority"), Some(&json!(90)));
    let work_id_3 = text(&reprio.body, "/new_work_id").to_owned();

    // Promote to fleet (interactive = true) with updated permitted_paths.
    let promoted = fixture.service.handle(
        remote_ip,
        &authed_request(
            "POST",
            &format!("/v1/work/{work_id_3}/promote-fleet"),
            Some(json!({
                "interactive": true,
                "permitted_paths": ["crates/kiln-fleet", "crates/kiln-implementer"]
            })),
            Some(&admin_auth),
        ),
    );
    assert_eq!(promoted.status, 200, "{}", promoted.body);
    assert_eq!(promoted.body.get("interactive"), Some(&json!(true)));
    let work_id_4 = text(&promoted.body, "/new_work_id").to_owned();

    let updated_work = fixture.call(COORDINATOR, "GET", "/v1/work", None);
    assert_eq!(
        updated_work.body.pointer("/ranked/0/exhausted"),
        Some(&json!(false))
    );
    assert_eq!(
        updated_work.body.pointer("/ranked/0/priority"),
        Some(&json!(90))
    );
    assert_eq!(
        updated_work.body.pointer("/ranked/0/interactive"),
        Some(&json!(true))
    );
    assert_eq!(
        updated_work.body.pointer("/ranked/0/revision"),
        Some(&json!(4))
    );

    // Cancel work cleanly (empty reason fails 400; valid reason cancels and removes from ranked).
    let bad_cancel = fixture.call(
        COORDINATOR,
        "POST",
        &format!("/v1/work/{work_id_4}/cancel"),
        Some(json!({ "reason": "   " })),
    );
    assert_eq!(bad_cancel.status, 400, "{}", bad_cancel.body);

    let cancelled = fixture.service.handle(
        remote_ip,
        &authed_request(
            "POST",
            &format!("/v1/work/{work_id_4}/cancel"),
            Some(json!({ "reason": "superseded by operator" })),
            Some(&admin_auth),
        ),
    );
    assert_eq!(cancelled.status, 200, "{}", cancelled.body);
    assert_eq!(text(&cancelled.body, "/outcome"), "cancelled");

    let after_cancel = fixture.call(COORDINATOR, "GET", "/v1/work", None);
    assert_eq!(after_cancel.body.pointer("/total_ranked"), Some(&json!(0)));

    // Cancelling again returns 404.
    let repeat_cancel = fixture.call(
        COORDINATOR,
        "POST",
        &format!("/v1/work/{work_id_4}/cancel"),
        Some(json!({ "reason": "twice" })),
    );
    assert_eq!(repeat_cancel.status, 404, "{}", repeat_cancel.body);
    assert_eq!(text(&repeat_cancel.body, "/code"), "fleet_work_not_found");
    Ok(())
}

#[test]
fn dynamic_project_management_enrolls_persists_admits_work_and_removes() -> TestResult {
    let directory = tempfile::tempdir()?;
    write_enrollment(directory.path())?;
    let static_cairn_repo = directory.path().join("static-cairn-repo");
    std::fs::create_dir_all(static_cairn_repo.join(".cairn/changes"))?;

    let mut document = config(directory.path(), &FAKE_TAILSCALE);
    document["cairn_roots"] = json!({
        "onix/observed-static": static_cairn_repo,
    });
    let cfg = FleetConfig::from_json(&serde_json::to_vec(&document)?)?;
    let service = Service::new(cfg.clone())?;

    let admin_auth = mint_token(&service, "proj-admin", "britton", "admin")?;
    let read_auth = mint_token(&service, "proj-read", "viewer", "read_only")?;
    let remote_ip: IpAddr = "203.0.113.21".parse()?;

    // Read-only token & peer machine can read GET /v1/projects.
    let listed_read = service.handle(
        remote_ip,
        &authed_request("GET", "/v1/projects", None, Some(&read_auth)),
    );
    assert_eq!(listed_read.status, 200, "{}", listed_read.body);
    let initial_projects = listed_read.body["projects"]
        .as_array()
        .ok_or("missing projects array")?;
    assert_eq!(initial_projects.len(), 2);

    // Peer machine and read-only token are refused on POST /v1/projects/enroll.
    let dynamic_repo = directory.path().join("dynamic-repo");
    std::fs::create_dir_all(dynamic_repo.join(".cairn"))?;
    let peer_denied = service.route(
        PEER,
        &request(
            "POST",
            "/v1/projects/enroll",
            Some(json!({
                "repository": "onix/dynamic",
                "project": "dynamic",
                "checkout": dynamic_repo,
                "mode": "dispatchable",
            })),
        ),
        1_000,
    );
    assert_eq!(peer_denied.status, 403);
    let read_denied = service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/projects/enroll",
            Some(json!({
                "repository": "onix/dynamic",
                "project": "dynamic",
                "checkout": dynamic_repo,
                "mode": "dispatchable",
            })),
            Some(&read_auth),
        ),
    );
    assert_eq!(read_denied.status, 403);

    // Negative validation: invalid repo and relative checkout path return 400.
    let bad_repo = service.route(
        COORDINATOR,
        &request(
            "POST",
            "/v1/projects/enroll",
            Some(json!({
                "repository": "../escape",
                "project": "bad",
                "checkout": dynamic_repo,
                "mode": "dispatchable",
            })),
        ),
        1_000,
    );
    assert_eq!(bad_repo.status, 400);
    let rel_checkout = service.route(
        COORDINATOR,
        &request(
            "POST",
            "/v1/projects/enroll",
            Some(json!({
                "repository": "onix/badpath",
                "project": "badpath",
                "checkout": "relative/checkout",
                "mode": "observed",
            })),
        ),
        1_000,
    );
    assert_eq!(rel_checkout.status, 400);

    // Admin Bearer token enrolls a new dispatchable project.
    let enrolled = service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/projects/enroll",
            Some(json!({
                "repository": "Onix/Dynamic",
                "project": "dynamic",
                "checkout": dynamic_repo,
                "mode": "dispatchable",
            })),
            Some(&admin_auth),
        ),
    );
    assert_eq!(enrolled.status, 201, "{}", enrolled.body);
    assert_eq!(text(&enrolled.body, "/outcome"), "enrolled");
    assert_eq!(text(&enrolled.body, "/project/repository"), "onix/dynamic");
    assert_eq!(text(&enrolled.body, "/project/mode"), "dispatchable");
    assert_eq!(text(&enrolled.body, "/project/source"), "dynamic");
    assert_eq!(enrolled.body["project"]["cairn_detected"], json!(true));
    assert!(directory.path().join("projects-overlay.json").is_file());

    // Immediately admit work for the newly enrolled repository without restarting Service!
    let admitted = service.route(
        COORDINATOR,
        &request(
            "POST",
            "/v1/work/admit",
            Some(json!({
                "repository": "onix/dynamic",
                "title": "Dynamic work item",
                "requested_outcome": "work item admitted for dynamic project",
            })),
        ),
        2_000,
    );
    assert_eq!(admitted.status, 201, "{}", admitted.body);

    // Reloading Service from disk preserves the dynamic project in projects-overlay.json.
    drop(service);
    let reloaded = Service::new(cfg)?;
    let reloaded_list = reloaded.route(COORDINATOR, &request("GET", "/v1/projects", None), 3_000);
    assert_eq!(reloaded_list.status, 200);
    assert!(
        reloaded_list.body["projects"]
            .as_array()
            .is_some_and(|items| items.iter().any(|p| p["repository"] == "onix/dynamic"))
    );

    // Removing the project with cancel_queued_work=true retires its active WorkLedger entry.
    let removed = reloaded.route(
        COORDINATOR,
        &request(
            "POST",
            "/v1/projects/remove",
            Some(json!({
                "repository": "onix/dynamic",
                "cancel_queued_work": true,
            })),
        ),
        4_000,
    );
    assert_eq!(removed.status, 200, "{}", removed.body);
    assert_eq!(text(&removed.body, "/outcome"), "removed");
    assert_eq!(removed.body["cancelled_work"], json!(1));

    let work_after = reloaded.route(COORDINATOR, &request("GET", "/v1/work", None), 4_500);
    assert_eq!(work_after.body.pointer("/total_ranked"), Some(&json!(0)));

    // Removing again returns 404.
    let missing_remove = reloaded.route(
        COORDINATOR,
        &request(
            "POST",
            "/v1/projects/remove",
            Some(json!({
                "repository": "onix/dynamic",
                "cancel_queued_work": false,
            })),
        ),
        5_000,
    );
    assert_eq!(missing_remove.status, 404);
    Ok(())
}

#[test]
fn cairn_lifecycle_routes_create_edit_validate_depend_promote_and_archive() -> TestResult {
    let directory = tempfile::tempdir()?;
    write_enrollment(directory.path())?;
    let dispatch_repo = directory.path().join("dispatch-repo");
    let observed_repo = directory.path().join("observed-repo");
    std::fs::create_dir_all(&dispatch_repo)?;
    std::fs::create_dir_all(&observed_repo)?;

    let document = config(directory.path(), &FAKE_TAILSCALE);
    let cfg = FleetConfig::from_json(&serde_json::to_vec(&document)?)?;
    let service = Service::new(cfg)?;

    let admin_auth = mint_token(&service, "cairn-admin", "britton", "admin")?;
    let read_auth = mint_token(&service, "cairn-read", "viewer", "read_only")?;
    let remote_ip: IpAddr = "203.0.113.22".parse()?;

    // Enroll a dispatchable repo and an observed repo.
    assert_eq!(
        service
            .route(
                COORDINATOR,
                &request(
                    "POST",
                    "/v1/projects/enroll",
                    Some(json!({
                        "repository": "onix/cairn-app",
                        "project": "cairn-app",
                        "checkout": dispatch_repo,
                        "mode": "dispatchable",
                    })),
                ),
                1_000,
            )
            .status,
        201
    );
    assert_eq!(
        service
            .route(
                COORDINATOR,
                &request(
                    "POST",
                    "/v1/projects/enroll",
                    Some(json!({
                        "repository": "onix/cairn-obs",
                        "project": "cairn-obs",
                        "checkout": observed_repo,
                        "mode": "observed",
                    })),
                ),
                1_000,
            )
            .status,
        201
    );

    // Create a change in dispatchable repo via Admin Bearer token.
    let created = service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/cairn/create",
            Some(json!({
                "repository": "onix/cairn-app",
                "change_id": "add-router",
                "request": "Add typed HTTP router",
                "domain": "fleet",
            })),
            Some(&admin_auth),
        ),
    );
    assert_eq!(created.status, 201, "{}", created.body);
    assert_eq!(text(&created.body, "/outcome"), "created");
    assert_eq!(text(&created.body, "/change/stage"), "proposal");

    // Read-only token can list and inspect, but cannot mutate artifacts.
    let list_read = service.handle(
        remote_ip,
        &authed_request(
            "GET",
            "/v1/cairn/changes?repository=onix/cairn-app",
            None,
            Some(&read_auth),
        ),
    );
    assert_eq!(list_read.status, 200, "{}", list_read.body);
    assert_eq!(list_read.body["changes"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        service
            .handle(
                remote_ip,
                &authed_request(
                    "POST",
                    "/v1/cairn/artifact",
                    Some(json!({
                        "repository": "onix/cairn-app",
                        "change_id": "add-router",
                        "artifact": "design",
                        "content": "forbidden",
                    })),
                    Some(&read_auth),
                ),
            )
            .status,
        403
    );

    // Promote fails with 400 while gates fail (design + tasks missing).
    let gate_fail_promote = service.route(
        COORDINATOR,
        &request(
            "POST",
            "/v1/cairn/promote",
            Some(json!({
                "repository": "onix/cairn-app",
                "change_id": "add-router",
                "priority": 75,
                "interactive": true,
                "permitted_paths": ["crates/kiln-fleet"],
                "budget_attempts": 2,
            })),
        ),
        2_000,
    );
    assert_eq!(gate_fail_promote.status, 400, "{}", gate_fail_promote.body);
    assert_eq!(text(&gate_fail_promote.body, "/code"), "cairn_gates_failed");

    // Update design.md -> stage becomes design; update tasks.md -> stage becomes ready.
    let design_up = service.route(
        COORDINATOR,
        &request(
            "POST",
            "/v1/cairn/artifact",
            Some(json!({
                "repository": "onix/cairn-app",
                "change_id": "add-router",
                "artifact": "design",
                "content": "# Design\nPure router core.",
            })),
        ),
        2_100,
    );
    assert_eq!(design_up.status, 200);
    assert_eq!(text(&design_up.body, "/change/stage"), "design");

    let tasks_up = service.route(
        COORDINATOR,
        &request(
            "POST",
            "/v1/cairn/artifact",
            Some(json!({
                "repository": "onix/cairn-app",
                "change_id": "add-router",
                "artifact": "tasks",
                "content": "- [x] Design\n- [ ] Implement router\n",
            })),
        ),
        2_200,
    );
    assert_eq!(tasks_up.status, 200);
    assert_eq!(text(&tasks_up.body, "/change/stage"), "ready");
    assert_eq!(tasks_up.body["change"]["task_done"], json!(1));
    assert_eq!(tasks_up.body["change"]["task_total"], json!(2));

    // Validate passes cleanly.
    let validated = service.route(
        COORDINATOR,
        &request(
            "POST",
            "/v1/cairn/validate",
            Some(json!({
                "repository": "onix/cairn-app",
                "change_id": "add-router",
            })),
        ),
        2_300,
    );
    assert_eq!(validated.status, 200);
    assert_eq!(validated.body["passed"], json!(true));

    // Inspect detail via GET /v1/cairn/detail.
    let detail = service.handle(
        remote_ip,
        &authed_request(
            "GET",
            "/v1/cairn/detail?repository=onix/cairn-app&change=add-router",
            None,
            Some(&read_auth),
        ),
    );
    assert_eq!(detail.status, 200, "{}", detail.body);
    assert_eq!(detail.body["task_items"].as_array().map(Vec::len), Some(2));

    // Dependency add/remove + cycle rejection.
    assert_eq!(
        service
            .route(
                COORDINATOR,
                &request(
                    "POST",
                    "/v1/cairn/create",
                    Some(json!({
                        "repository": "onix/cairn-app",
                        "change_id": "base-core",
                        "request": "Base core",
                    })),
                ),
                2_400,
            )
            .status,
        201
    );
    let dep_add = service.route(
        COORDINATOR,
        &request(
            "POST",
            "/v1/cairn/depend",
            Some(json!({
                "repository": "onix/cairn-app",
                "change_id": "add-router",
                "dependency": "base-core",
                "action": "add",
            })),
        ),
        2_500,
    );
    assert_eq!(dep_add.status, 200, "{}", dep_add.body);
    assert_eq!(dep_add.body["depends_on"], json!(["base-core"]));

    let dep_cycle = service.route(
        COORDINATOR,
        &request(
            "POST",
            "/v1/cairn/depend",
            Some(json!({
                "repository": "onix/cairn-app",
                "change_id": "base-core",
                "dependency": "add-router",
                "action": "add",
            })),
        ),
        2_600,
    );
    assert_eq!(dep_cycle.status, 409);

    // Promote into WorkLedger succeeds (201) and appears in GET /v1/work.
    let promoted = service.route(
        COORDINATOR,
        &request(
            "POST",
            "/v1/cairn/promote",
            Some(json!({
                "repository": "onix/cairn-app",
                "change_id": "add-router",
                "priority": 80,
                "interactive": true,
                "permitted_paths": ["crates/kiln-fleet"],
                "budget_attempts": 2,
            })),
        ),
        2_700,
    );
    assert_eq!(promoted.status, 201, "{}", promoted.body);
    assert_eq!(text(&promoted.body, "/outcome"), "promoted");

    let work_list = service.route(COORDINATOR, &request("GET", "/v1/work", None), 2_800);
    assert_eq!(work_list.body.pointer("/total_ranked"), Some(&json!(1)));

    // Observed project cannot promote.
    assert_eq!(
        service
            .route(
                COORDINATOR,
                &request(
                    "POST",
                    "/v1/cairn/create",
                    Some(json!({
                        "repository": "onix/cairn-obs",
                        "change_id": "obs-change",
                        "request": "Observed only",
                    })),
                ),
                2_850,
            )
            .status,
        201
    );
    let obs_promote = service.route(
        COORDINATOR,
        &request(
            "POST",
            "/v1/cairn/promote",
            Some(json!({
                "repository": "onix/cairn-obs",
                "change_id": "obs-change",
                "priority": 50,
                "interactive": true,
                "permitted_paths": [],
                "budget_attempts": 2,
            })),
        ),
        2_900,
    );
    assert_eq!(obs_promote.status, 400);
    assert_eq!(text(&obs_promote.body, "/code"), "cairn_project_observed");

    // Archive add-router retires its promoted WorkLedger item and moves it to .cairn/archive/.
    let archived = service.route(
        COORDINATOR,
        &request(
            "POST",
            "/v1/cairn/archive",
            Some(json!({
                "repository": "onix/cairn-app",
                "change_id": "add-router",
                "reason": "shipped",
            })),
        ),
        3_000,
    );
    assert_eq!(archived.status, 200, "{}", archived.body);
    assert_eq!(text(&archived.body, "/outcome"), "archived");
    assert!(text(&archived.body, "/archived_id").ends_with("-add-router"));

    let work_after_archive = service.route(COORDINATOR, &request("GET", "/v1/work", None), 3_100);
    assert_eq!(
        work_after_archive.body.pointer("/total_ranked"),
        Some(&json!(0))
    );

    let archived_detail = service.route(
        COORDINATOR,
        &request(
            "GET",
            "/v1/cairn/detail?repository=onix/cairn-app&change=add-router&archived=true",
            None,
        ),
        3_200,
    );
    assert_eq!(archived_detail.status, 200, "{}", archived_detail.body);
    assert_eq!(text(&archived_detail.body, "/stage"), "archived");
    assert_eq!(archived_detail.body["archived"], json!(true));
    Ok(())
}

#[test]
fn cairn_executable_hook_runs_scaffold_and_strict_validate() -> TestResult {
    let directory = tempfile::tempdir()?;
    write_enrollment(directory.path())?;
    let repo_dir = directory.path().join("exec-repo");
    std::fs::create_dir_all(&repo_dir)?;

    let fake_cairn = executable(
        "fake-cairn",
        r#"#!/bin/sh
if [ "$1" = "scaffold" ] && [ "$2" = "change" ]; then
  change_id="$3"
  root=""
  while [ $# -gt 0 ]; do
    if [ "$1" = "--root" ]; then
      root="$2"
      shift 2
    else
      shift
    fi
  done
  mkdir -p "$root/.cairn/changes/$change_id/specs"
  printf '# Proposal: %s\n\n## Why\nScaffolded by cairn CLI\n' "$change_id" > "$root/.cairn/changes/$change_id/proposal.md"
  : > "$root/.cairn/changes/$change_id/design.md"
  : > "$root/.cairn/changes/$change_id/tasks.md"
  exit 0
fi
if [ "$1" = "validate" ]; then
  echo "strict check failed: missing RFD link" >&2
  exit 1
fi
exit 2
"#,
    );

    let mut document = config(directory.path(), &FAKE_TAILSCALE);
    document["cairn_executable"] = json!(fake_cairn);
    document["cairn_roots"] = json!({
        "onix/kiln": repo_dir,
    });
    let cfg = FleetConfig::from_json(&serde_json::to_vec(&document)?)?;
    let service = Service::new(cfg)?;

    let created = service.route(
        COORDINATOR,
        &request(
            "POST",
            "/v1/cairn/create",
            Some(json!({
                "repository": "onix/kiln",
                "change_id": "cli-scaffolded",
                "request": "Run scaffold CLI",
            })),
        ),
        1_000,
    );
    assert_eq!(created.status, 201, "{}", created.body);
    assert_eq!(
        text(&created.body, "/change/summary"),
        "Scaffolded by cairn CLI"
    );

    // Fill design and tasks so structural gates pass, then verify strict cairn CLI failure propagates.
    assert_eq!(
        service
            .route(
                COORDINATOR,
                &request(
                    "POST",
                    "/v1/cairn/artifact",
                    Some(json!({
                        "repository": "onix/kiln",
                        "change_id": "cli-scaffolded",
                        "artifact": "design",
                        "content": "# Design\nOk.",
                    })),
                ),
                1_100,
            )
            .status,
        200
    );
    assert_eq!(
        service
            .route(
                COORDINATOR,
                &request(
                    "POST",
                    "/v1/cairn/artifact",
                    Some(json!({
                        "repository": "onix/kiln",
                        "change_id": "cli-scaffolded",
                        "artifact": "tasks",
                        "content": "- [ ] Done\n",
                    })),
                ),
                1_200,
            )
            .status,
        200
    );
    let strict_res = service.route(
        COORDINATOR,
        &request(
            "POST",
            "/v1/cairn/validate",
            Some(json!({
                "repository": "onix/kiln",
                "change_id": "cli-scaffolded",
            })),
        ),
        1_300,
    );
    assert_eq!(strict_res.status, 200);
    assert_eq!(strict_res.body["passed"], json!(false));
    assert!(
        strict_res.body["errors"]
            .as_array()
            .is_some_and(|errs| errs.iter().any(|e| e
                .as_str()
                .is_some_and(|s| s.contains("strict check failed"))))
    );
    Ok(())
}

fn mint_scoped_token(
    service: &Service,
    label: &str,
    owner: &str,
    role: &str,
    allowed_repos: &[&str],
) -> TestResult<(String, String)> {
    let loopback: IpAddr = "127.0.0.1".parse()?;
    let created = service.handle(
        loopback,
        &authed_request(
            "POST",
            "/v1/tokens",
            Some(json!({
                "label": label,
                "owner": owner,
                "role": role,
                "allowed_repos": allowed_repos,
                "ttl_secs": 3600
            })),
            None,
        ),
    );
    assert_eq!(created.status, 201, "mint {role} token: {}", created.body);
    let plaintext = created
        .body
        .get("token")
        .and_then(Value::as_str)
        .ok_or("missing plaintext bearer token")?
        .to_owned();
    let token_id = created
        .body
        .pointer("/record/token_id")
        .and_then(Value::as_str)
        .ok_or("missing token_id")?
        .to_owned();
    Ok((format!("Bearer {plaintext}"), token_id))
}

#[test]
fn multi_user_whoami_rbac_repo_scoping_and_401_on_invalid_or_revoked_tokens() -> TestResult {
    let directory = tempfile::tempdir()?;
    write_enrollment(directory.path())?;
    let checkout_a = directory.path().join("kiln-repo");
    let checkout_b = directory.path().join("other-repo");
    std::fs::create_dir_all(checkout_a.join(".cairn"))?;
    std::fs::create_dir_all(checkout_b.join(".cairn"))?;

    let mut document = config(directory.path(), &FAKE_TAILSCALE);
    document["cairn_roots"] = json!({
        "onix/kiln": checkout_a,
        "onix/other": checkout_b,
    });
    let cfg = FleetConfig::from_json(&serde_json::to_vec(&document)?)?;
    let mut service = Service::new_with_wal(cfg, true)?;
    service.clock = || 200_000;

    // Enroll second dispatchable repo as coordinator admin.
    let loopback: IpAddr = "127.0.0.1".parse()?;
    let remote_ip: IpAddr = "203.0.113.55".parse()?;
    let enrolled = service.handle(
        loopback,
        &request(
            "POST",
            "/v1/projects/enroll",
            Some(json!({
                "repository": "onix/other",
                "project": "other",
                "checkout": checkout_b,
                "mode": "dispatchable"
            })),
        ),
    );
    assert_eq!(enrolled.status, 201, "{}", enrolled.body);

    // Mint scoped tokens across all 4 roles.
    let (writer_auth, writer_id) = mint_scoped_token(
        &service,
        "alice-rw",
        "alice@onix.dev",
        "repo_writer",
        &["onix/kiln"],
    )?;
    let (pr_auth, _) = mint_scoped_token(
        &service,
        "bob-pr",
        "bob@onix.dev",
        "pr_author",
        &["onix/kiln"],
    )?;
    let (ro_auth, _) =
        mint_scoped_token(&service, "carol-ro", "carol@onix.dev", "read_only", &["*"])?;

    // 1. GET /v1/whoami reflects role & capabilities accurately.
    let who_admin = service.handle(loopback, &request("GET", "/v1/whoami", None));
    assert_eq!(who_admin.status, 200, "{}", who_admin.body);
    assert_eq!(who_admin.body.get("role"), Some(&json!("admin")));
    assert_eq!(who_admin.body.get("is_admin"), Some(&json!(true)));
    assert_eq!(
        who_admin.body.get("can_manage_projects"),
        Some(&json!(true))
    );

    let who_writer = service.handle(
        remote_ip,
        &authed_request("GET", "/v1/whoami", None, Some(&writer_auth)),
    );
    assert_eq!(who_writer.status, 200, "{}", who_writer.body);
    assert_eq!(
        who_writer.body.get("principal"),
        Some(&json!("alice@onix.dev"))
    );
    assert_eq!(who_writer.body.get("role"), Some(&json!("repo_writer")));
    assert_eq!(who_writer.body.get("can_mutate_work"), Some(&json!(true)));
    assert_eq!(who_writer.body.get("can_write_cairn"), Some(&json!(true)));
    assert_eq!(who_writer.body.get("can_control_panes"), Some(&json!(true)));
    assert_eq!(
        who_writer.body.get("can_manage_projects"),
        Some(&json!(false))
    );
    assert_eq!(who_writer.body.get("is_admin"), Some(&json!(false)));

    let who_ro = service.handle(
        remote_ip,
        &authed_request("GET", "/v1/whoami", None, Some(&ro_auth)),
    );
    assert_eq!(who_ro.status, 200);
    assert_eq!(who_ro.body.get("role"), Some(&json!("read_only")));
    assert_eq!(who_ro.body.get("can_mutate_work"), Some(&json!(false)));
    assert_eq!(who_ro.body.get("can_write_cairn"), Some(&json!(false)));
    assert_eq!(who_ro.body.get("can_control_panes"), Some(&json!(false)));

    // 2. Invalid Bearer token returns 401 Unauthorized (even from loopback!).
    let bad_tok = service.handle(
        loopback,
        &authed_request(
            "GET",
            "/v1/whoami",
            None,
            Some("Bearer kiln_not_a_real_token_1234567890"),
        ),
    );
    assert_eq!(bad_tok.status, 401, "{}", bad_tok.body);

    // 3. RepoWriter scoped to onix/kiln CAN admit work in onix/kiln, CANNOT admit in onix/other, CANNOT enroll projects.
    let admit_ok = service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/work/admit",
            Some(json!({
                "repository": "onix/kiln",
                "title": "scoped work",
                "requested_outcome": "allowed for alice",
                "tenant": "team-alpha"
            })),
            Some(&writer_auth),
        ),
    );
    assert_eq!(admit_ok.status, 201, "{}", admit_ok.body);
    assert_eq!(admit_ok.body.get("owner"), Some(&json!("alice@onix.dev")));
    assert_eq!(admit_ok.body.get("tenant"), Some(&json!("team-alpha")));

    let admit_other_repo = service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/work/admit",
            Some(json!({
                "repository": "onix/other",
                "title": "cross-repo work",
                "requested_outcome": "must fail"
            })),
            Some(&writer_auth),
        ),
    );
    assert_eq!(admit_other_repo.status, 403, "{}", admit_other_repo.body);

    let enroll_denied = service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/projects/enroll",
            Some(json!({
                "repository": "onix/third",
                "mode": "observed"
            })),
            Some(&writer_auth),
        ),
    );
    assert_eq!(enroll_denied.status, 403, "{}", enroll_denied.body);

    // 4. PrAuthor CAN write Cairn changes in onix/kiln, CANNOT admit work.
    let cairn_ok = service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/cairn/create",
            Some(json!({
                "repository": "onix/kiln",
                "change_id": "bob-draft",
                "request": "Draft proposal by PR author"
            })),
            Some(&pr_auth),
        ),
    );
    assert_eq!(cairn_ok.status, 201, "{}", cairn_ok.body);

    let pr_work_denied = service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/work/admit",
            Some(json!({
                "repository": "onix/kiln",
                "title": "denied",
                "requested_outcome": "pr author cannot mutate work"
            })),
            Some(&pr_auth),
        ),
    );
    assert_eq!(pr_work_denied.status, 403, "{}", pr_work_denied.body);

    // 5. ReadOnly CAN post viewer presence heartbeats, CANNOT write Cairn.
    let ro_presence = service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/presence",
            Some(json!({ "view": "cairn", "repository": "onix/kiln", "change_id": "bob-draft" })),
            Some(&ro_auth),
        ),
    );
    assert_eq!(ro_presence.status, 200, "{}", ro_presence.body);
    assert_eq!(
        ro_presence.body.get("principal"),
        Some(&json!("carol@onix.dev"))
    );

    let ro_cairn_denied = service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/cairn/create",
            Some(json!({
                "repository": "onix/kiln",
                "change_id": "carol-denied",
                "request": "must fail"
            })),
            Some(&ro_auth),
        ),
    );
    assert_eq!(ro_cairn_denied.status, 403, "{}", ro_cairn_denied.body);

    // 6. Revoking a token immediately returns 401 Unauthorized.
    let revoked = service.handle(
        loopback,
        &request("POST", &format!("/v1/tokens/{writer_id}/revoke"), None),
    );
    assert_eq!(revoked.status, 200, "{}", revoked.body);
    let after_revoke = service.handle(
        remote_ip,
        &authed_request("GET", "/v1/whoami", None, Some(&writer_auth)),
    );
    assert_eq!(after_revoke.status, 401, "{}", after_revoke.body);
    Ok(())
}

#[test]
fn multi_user_bulk_windows_pane_cache_floor_control_presence_and_stream_fallback() -> TestResult {
    let fixture = fixture()?;
    let root = fixture._directory.path();
    let fake = executable(
        "mu-hc",
        &format!(
            r#"#!/bin/sh
echo "$@" >> "{argv}"
if [ "$1" = "ls" ]; then
  cat <<'JSON'
{{"terminals":[
  {{"id":"t2p","name":"agent-a","state":"live","where":"ws1/t1","cwd":"/tmp"}},
  {{"id":"t5x","machine":"saved-peer","name":"agent-b","state":"live","where":"ws2/t1","cwd":"/tmp"}}
]}}
JSON
  exit 0
fi
if [ "$1" = "send" ]; then
  exit 0
fi
exit 0
"#,
            argv = root.join("mu-hc-argv").display()
        ),
    );
    let inventory = json!({
        "schema": "kiln.fleet-inventory.v1",
        "executable": fake,
        "backend": "hc",
        "session": "fixture",
        "environment": { "home": root, "path": "/bin:/usr/bin" },
        "machines": [
            { "label": COORDINATOR, "worktree_root": root },
            { "label": PEER, "herdr_machine": "saved-peer", "worktree_root": root },
        ],
    });
    fixture
        .service
        .set_herdr(kiln_adapter_herdr::HerdrClient::new(
            kiln_adapter_herdr::HerdrInventory::from_json(&inventory.to_string())?,
        )?);

    let remote_ip: IpAddr = "203.0.113.77".parse()?;
    let (alice_auth, _) = mint_scoped_token(
        &fixture.service,
        "alice",
        "alice@onix.dev",
        "repo_writer",
        &["*"],
    )?;
    let (bob_auth, _) = mint_scoped_token(
        &fixture.service,
        "bob",
        "bob@onix.dev",
        "repo_writer",
        &["*"],
    )?;
    let (admin_auth, _) =
        mint_scoped_token(&fixture.service, "admin", "admin@onix.dev", "admin", &["*"])?;

    // 1. Bulk GET /v1/windows returns all hosts + ETag; repeated hit within TTL uses cache & returns 304 on If-None-Match.
    let bulk1 = fixture.call(COORDINATOR, "GET", "/v1/windows", None);
    assert_eq!(bulk1.status, 200, "{}", bulk1.body);
    let etag1 = bulk1
        .etag
        .as_deref()
        .map(str::to_owned)
        .ok_or("missing ETag on /v1/windows")?;
    let hosts = bulk1
        .body
        .get("hosts")
        .and_then(Value::as_array)
        .ok_or("missing hosts")?;
    assert_eq!(hosts.len(), 2);

    let mut req_304 = request("GET", "/v1/windows", None);
    req_304.if_none_match = Some(etag1);
    let bulk2 = fixture.service.route(COORDINATOR, &req_304, 1_000);
    assert_eq!(bulk2.status, 304);

    // Filtered ?machine=aspen3 returns single host; unknown machine returns 404.
    let single = fixture.call(
        COORDINATOR,
        "GET",
        &format!("/v1/windows?machine={PEER}"),
        None,
    );
    assert_eq!(single.status, 200, "{}", single.body);
    assert_eq!(
        single
            .body
            .get("hosts")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(1)
    );
    let unknown = fixture.call(COORDINATOR, "GET", "/v1/windows?machine=missing-host", None);
    assert_eq!(unknown.status, 404);

    // 2. Floor control: Alice acquires -> Bob gets 409 on acquire & send -> Bob gets 403 on force -> Admin steals with force.
    let ctrl_path = format!("/v1/machines/{PEER}/windows/t5x/control");
    let acquire_path = format!("{ctrl_path}/acquire");
    let release_path = format!("{ctrl_path}/release");

    let acq_alice = fixture.service.handle(
        remote_ip,
        &authed_request("POST", &acquire_path, Some(json!({})), Some(&alice_auth)),
    );
    assert_eq!(acq_alice.status, 200, "{}", acq_alice.body);
    assert_eq!(
        acq_alice.body.get("controller"),
        Some(&json!("alice@onix.dev"))
    );
    assert_eq!(acq_alice.body.get("fence"), Some(&json!(1)));

    let acq_bob = fixture.service.handle(
        remote_ip,
        &authed_request("POST", &acquire_path, Some(json!({})), Some(&bob_auth)),
    );
    assert_eq!(acq_bob.status, 409, "{}", acq_bob.body);
    assert_eq!(
        acq_bob.body.get("code"),
        Some(&json!("fleet_pane_control_conflict"))
    );
    assert_eq!(acq_bob.body.get("holder"), Some(&json!("alice@onix.dev")));

    let send_bob = fixture.service.handle(
        remote_ip,
        &authed_request(
            "POST",
            &format!("/v1/machines/{PEER}/windows/t5x/send"),
            Some(json!({ "text": "echo hi\n" })),
            Some(&bob_auth),
        ),
    );
    assert_eq!(send_bob.status, 409, "{}", send_bob.body);

    let force_bob = fixture.service.handle(
        remote_ip,
        &authed_request(
            "POST",
            &acquire_path,
            Some(json!({ "force": true })),
            Some(&bob_auth),
        ),
    );
    assert_eq!(force_bob.status, 403, "{}", force_bob.body);
    assert_eq!(
        force_bob.body.get("code"),
        Some(&json!("fleet_pane_force_admin"))
    );

    let force_admin = fixture.service.handle(
        remote_ip,
        &authed_request(
            "POST",
            &acquire_path,
            Some(json!({ "force": true })),
            Some(&admin_auth),
        ),
    );
    assert_eq!(force_admin.status, 200, "{}", force_admin.body);
    assert_eq!(
        force_admin.body.get("controller"),
        Some(&json!("admin@onix.dev"))
    );
    assert_eq!(force_admin.body.get("fence"), Some(&json!(2)));

    // Sync SSE fallback records observer in control state.
    let stream_resp = fixture.service.handle(
        remote_ip,
        &authed_request(
            "GET",
            &format!("/v1/machines/{PEER}/windows/t5x/stream?history=200&observe=true"),
            None,
            Some(&bob_auth),
        ),
    );
    assert_eq!(stream_resp.status, 200);
    assert!(
        stream_resp
            .sse
            .as_deref()
            .is_some_and(|s| s.contains("event: fallback")),
        "{stream_resp:?}"
    );

    let state = fixture.service.handle(
        remote_ip,
        &authed_request("GET", &ctrl_path, None, Some(&bob_auth)),
    );
    assert_eq!(state.status, 200, "{}", state.body);
    assert_eq!(state.body.get("observer_count"), Some(&json!(1)));
    assert_eq!(state.body.get("observers"), Some(&json!(["bob@onix.dev"])));

    // Non-holder release without admin force fails with 409; holder release succeeds.
    let rel_bob = fixture.service.handle(
        remote_ip,
        &authed_request("POST", &release_path, Some(json!({})), Some(&bob_auth)),
    );
    assert_eq!(rel_bob.status, 409, "{}", rel_bob.body);

    let rel_admin = fixture.service.handle(
        remote_ip,
        &authed_request("POST", &release_path, Some(json!({})), Some(&admin_auth)),
    );
    assert_eq!(rel_admin.status, 200, "{}", rel_admin.body);
    assert!(rel_admin.body.get("controller").is_none_or(Value::is_null));

    // 3. Presence list & heartbeat + invalid empty view -> 400.
    let bad_presence = fixture.service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/presence",
            Some(json!({ "view": "   " })),
            Some(&alice_auth),
        ),
    );
    assert_eq!(bad_presence.status, 400);

    let hb = fixture.service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/presence",
            Some(json!({ "view": "terminals", "machine": PEER, "pane_id": "t5x" })),
            Some(&alice_auth),
        ),
    );
    assert_eq!(hb.status, 200, "{}", hb.body);
    let listed = fixture.service.handle(
        remote_ip,
        &authed_request("GET", "/v1/presence", None, Some(&bob_auth)),
    );
    assert_eq!(listed.status, 200, "{}", listed.body);
    let entries = listed
        .body
        .get("entries")
        .and_then(Value::as_array)
        .ok_or("missing presence entries")?;
    assert!(
        entries.iter().any(|entry| {
            entry.get("principal") == Some(&json!("alice@onix.dev"))
                && entry.get("pane_id") == Some(&json!("t5x"))
        }),
        "{entries:?}"
    );
    assert!(
        entries.iter().any(|entry| {
            entry.get("principal") == Some(&json!("bob@onix.dev"))
                && entry.get("pane_id") == Some(&json!("t5x"))
        }),
        "{entries:?}"
    );
    Ok(())
}

#[test]
fn multi_user_cas_409_fairness_scoped_work_filters_and_etag_304() -> TestResult {
    let directory = tempfile::tempdir()?;
    write_enrollment(directory.path())?;
    let checkout = directory.path().join("kiln-repo");
    std::fs::create_dir_all(checkout.join(".cairn"))?;
    let mut document = config(directory.path(), &FAKE_TAILSCALE);
    document["cairn_roots"] = json!({ "onix/kiln": checkout });
    let cfg = FleetConfig::from_json(&serde_json::to_vec(&document)?)?;
    let mut service = Service::new_with_wal(cfg, true)?;
    service.clock = || 300_000;

    let loopback: IpAddr = "127.0.0.1".parse()?;
    let remote_ip: IpAddr = "203.0.113.88".parse()?;
    let (alice_auth, _) =
        mint_scoped_token(&service, "alice", "alice@onix.dev", "repo_writer", &["*"])?;
    let (bob_auth, _) = mint_scoped_token(&service, "bob", "bob@onix.dev", "repo_writer", &["*"])?;

    // 1. Admit two work items under different tenants & owners.
    let w1 = service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/work/admit",
            Some(json!({
                "repository": "onix/kiln",
                "title": "alpha task",
                "requested_outcome": "ship alpha",
                "priority": 40,
                "tenant": "team-alpha"
            })),
            Some(&alice_auth),
        ),
    );
    assert_eq!(w1.status, 201, "{}", w1.body);
    let w1_id = text(&w1.body, "/work_id").to_owned();

    let w2 = service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/work/admit",
            Some(json!({
                "repository": "onix/kiln",
                "title": "beta task",
                "requested_outcome": "ship beta",
                "priority": 60,
                "tenant": "team-beta"
            })),
            Some(&bob_auth),
        ),
    );
    assert_eq!(w2.status, 201, "{}", w2.body);

    // 2. Scoped filters on GET /v1/work (?tenant=, ?owner=, ?mine=true, ?repo=).
    let alpha_only = service.handle(
        remote_ip,
        &authed_request("GET", "/v1/work?tenant=team-alpha", None, Some(&alice_auth)),
    );
    assert_eq!(alpha_only.status, 200, "{}", alpha_only.body);
    assert_eq!(alpha_only.body.get("total_ranked"), Some(&json!(1)));
    assert_eq!(
        alpha_only.body.pointer("/ranked/0/tenant"),
        Some(&json!("team-alpha"))
    );

    let mine_alice = service.handle(
        remote_ip,
        &authed_request("GET", "/v1/work?mine=true", None, Some(&alice_auth)),
    );
    assert_eq!(mine_alice.status, 200, "{}", mine_alice.body);
    assert_eq!(mine_alice.body.get("total_ranked"), Some(&json!(1)));
    assert_eq!(
        mine_alice.body.pointer("/ranked/0/owner"),
        Some(&json!("alice@onix.dev"))
    );

    // 3. ETag / 304 Not Modified on /v1/snapshot, /v1/work, /v1/projects, /v1/cairn/changes.
    for path in [
        "/v1/snapshot",
        "/v1/work",
        "/v1/projects",
        "/v1/cairn/changes",
    ] {
        let first = service.handle(loopback, &request("GET", path, None));
        assert_eq!(first.status, 200, "{path}: {}", first.body);
        let etag = first
            .etag
            .as_deref()
            .map(str::to_owned)
            .ok_or_else(|| format!("missing ETag for {path}"))?;
        let mut conditional = request("GET", path, None);
        conditional.if_none_match = Some(etag);
        let second = service.handle(loopback, &conditional);
        assert_eq!(second.status, 304, "expected 304 for {path}");
    }

    // 4. CAS 409 on POST /v1/work/{id}/priority and POST /v1/projects/enroll.
    let snap = service.handle(loopback, &request("GET", "/v1/snapshot", None));
    let current_rv = snap
        .body
        .get("head_rv")
        .and_then(Value::as_u64)
        .ok_or("missing head_rv")?;

    let stale_prio = service.handle(
        remote_ip,
        &authed_request(
            "POST",
            &format!("/v1/work/{w1_id}/priority"),
            Some(json!({ "priority": 80, "expected_rv": current_rv + 99 })),
            Some(&alice_auth),
        ),
    );
    assert_eq!(stale_prio.status, 409, "{}", stale_prio.body);
    assert_eq!(
        stale_prio.body.get("code"),
        Some(&json!("fleet_cas_conflict"))
    );
    assert_eq!(stale_prio.body.get("current_rv"), Some(&json!(current_rv)));

    let ok_prio = service.handle(
        remote_ip,
        &authed_request(
            "POST",
            &format!("/v1/work/{w1_id}/priority"),
            Some(json!({ "priority": 80, "expected_rv": current_rv })),
            Some(&alice_auth),
        ),
    );
    assert_eq!(ok_prio.status, 200, "{}", ok_prio.body);

    let stale_enroll = service.handle(
        loopback,
        &request(
            "POST",
            "/v1/projects/enroll",
            Some(json!({
                "repository": "onix/cas-test",
                "mode": "observed",
                "expected_rv": current_rv + 77
            })),
        ),
    );
    assert_eq!(stale_enroll.status, 409, "{}", stale_enroll.body);
    assert_eq!(
        stale_enroll.body.get("code"),
        Some(&json!("fleet_cas_conflict"))
    );

    // 5. Cairn artifact CAS 409 using BLAKE3 digest.
    let created = service.handle(
        loopback,
        &request(
            "POST",
            "/v1/cairn/create",
            Some(json!({
                "repository": "onix/kiln",
                "change_id": "cas-change",
                "request": "Initial proposal"
            })),
        ),
    );
    assert_eq!(created.status, 201, "{}", created.body);
    let detail = service.handle(
        loopback,
        &request(
            "GET",
            "/v1/cairn/detail?repository=onix/kiln&change=cas-change",
            None,
        ),
    );
    assert_eq!(detail.status, 200, "{}", detail.body);
    let initial_hash = text(&detail.body, "/proposal_blake3").to_owned();
    assert_eq!(initial_hash.len(), 64);

    let bad_cas = service.handle(
        loopback,
        &request(
            "POST",
            "/v1/cairn/artifact",
            Some(json!({
                "repository": "onix/kiln",
                "change_id": "cas-change",
                "artifact": "proposal",
                "content": "# Conflicting write\n",
                "expected_blake3": "0".repeat(64)
            })),
        ),
    );
    assert_eq!(bad_cas.status, 409, "{}", bad_cas.body);
    assert_eq!(bad_cas.body.get("code"), Some(&json!("cairn_cas_conflict")));
    assert_eq!(
        bad_cas.body.get("current_blake3"),
        Some(&json!(initial_hash))
    );

    let good_cas = service.handle(
        loopback,
        &request(
            "POST",
            "/v1/cairn/artifact",
            Some(json!({
                "repository": "onix/kiln",
                "change_id": "cas-change",
                "artifact": "proposal",
                "content": "# Updated proposal\n",
                "expected_blake3": initial_hash
            })),
        ),
    );
    assert_eq!(good_cas.status, 200, "{}", good_cas.body);
    let updated_hash = text(&good_cas.body, "/content_blake3").to_owned();
    assert_eq!(
        updated_hash,
        blake3::hash(b"# Updated proposal\n").to_hex().to_string()
    );

    // 6. GET /v1/fairness reports queued work for both tenants.
    let fairness = service.handle(loopback, &request("GET", "/v1/fairness", None));
    assert_eq!(fairness.status, 200, "{}", fairness.body);
    let tenants = fairness
        .body
        .get("tenants")
        .and_then(Value::as_array)
        .ok_or("missing tenants")?;
    assert!(tenants.iter().any(|t| {
        t.get("tenant") == Some(&json!("team-alpha")) && t.get("queued_work") == Some(&json!(1))
    }));
    assert!(tenants.iter().any(|t| {
        t.get("tenant") == Some(&json!("team-beta")) && t.get("queued_work") == Some(&json!(1))
    }));
    Ok(())
}

#[test]
fn renew_session_renews_multiple_claims_filters_by_tool_and_reports_next_renew_after_ms()
-> TestResult {
    let f = fixture()?;
    let now = 5_000_000;

    // 1. Acquire two claims for (britton-desktop, sess-batch, codex) and one for omp.
    let c1 = f.service.route(
        "britton-desktop",
        &request(
            "POST",
            "/v1/claims",
            Some(json!({
                "scope": "OnixResearch/kiln crates/kiln-fleet",
                "tool": "codex",
                "session": "sess-batch",
                "purpose": "first slice",
                "lease_minutes": 15
            })),
        ),
        now,
    );
    assert_eq!(c1.status, 201, "{}", c1.body);
    assert_eq!(c1.body.get("next_renew_after_ms"), Some(&json!(300_000)));
    let id1 = text(&c1.body, "/claim/identity").to_owned();
    let fence1 = c1
        .body
        .pointer("/claim/fence")
        .and_then(Value::as_u64)
        .ok_or("missing fence1")?;
    let exp1 = c1
        .body
        .pointer("/claim/expires_ms")
        .and_then(Value::as_u64)
        .ok_or("missing exp1")?;

    let c2 = f.service.route(
        "britton-desktop",
        &request(
            "POST",
            "/v1/claims",
            Some(json!({
                "scope": "OnixResearch/kiln crates/kiln-fleet-core",
                "tool": "codex",
                "session": "sess-batch",
                "purpose": "second slice",
                "lease_minutes": 15
            })),
        ),
        now,
    );
    assert_eq!(c2.status, 201, "{}", c2.body);
    let id2 = text(&c2.body, "/claim/identity").to_owned();
    let exp2 = c2
        .body
        .pointer("/claim/expires_ms")
        .and_then(Value::as_u64)
        .ok_or("missing exp2")?;

    let c3 = f.service.route(
        "britton-desktop",
        &request(
            "POST",
            "/v1/claims",
            Some(json!({
                "scope": "OnixResearch/kiln docs",
                "tool": "omp",
                "session": "sess-batch",
                "purpose": "other tool",
                "lease_minutes": 15
            })),
        ),
        now,
    );
    assert_eq!(c3.status, 201, "{}", c3.body);
    let id3 = text(&c3.body, "/claim/identity").to_owned();
    let exp3 = c3
        .body
        .pointer("/claim/expires_ms")
        .and_then(Value::as_u64)
        .ok_or("missing exp3")?;

    // 2. Single renew also includes next_renew_after_ms and extends expires_ms.
    let single = f.service.route(
        "britton-desktop",
        &request(
            "POST",
            &format!("/v1/claims/{id1}/renew"),
            Some(json!({ "fence": fence1, "lease_minutes": 30 })),
        ),
        now + 10_000,
    );
    assert_eq!(single.status, 200, "{}", single.body);
    assert_eq!(
        single.body.get("next_renew_after_ms"),
        Some(&json!(600_000))
    );
    let exp1_after = single
        .body
        .pointer("/claim/expires_ms")
        .and_then(Value::as_u64)
        .ok_or("missing exp1_after")?;
    assert!(exp1_after > exp1);

    // 3. Batch renew with tool filter "codex" renews id1 and id2, leaving id3 untouched.
    let batch_codex = f.service.route(
        "britton-desktop",
        &request(
            "POST",
            "/v1/claims/renew-session",
            Some(json!({
                "session": "sess-batch",
                "tool": "codex",
                "lease_minutes": 30
            })),
        ),
        now + 20_000,
    );
    assert_eq!(batch_codex.status, 200, "{}", batch_codex.body);
    let renewed = batch_codex
        .body
        .get("renewed")
        .and_then(Value::as_array)
        .ok_or("missing renewed array")?;
    assert_eq!(renewed.len(), 2, "{}", batch_codex.body);
    for item in renewed {
        let prev = item
            .get("previous_fence")
            .and_then(Value::as_u64)
            .ok_or("missing previous_fence")?;
        let next = item
            .get("fence")
            .and_then(Value::as_u64)
            .ok_or("missing fence")?;
        let expires = item
            .get("expires_ms")
            .and_then(Value::as_u64)
            .ok_or("missing expires_ms")?;
        assert!(next >= prev, "fence must be preserved or bumped: {item}");
        assert_eq!(expires, now + 20_000 + 30 * 60_000);
        assert_eq!(item.get("next_renew_after_ms"), Some(&json!(600_000)));
    }
    let state = f.service.store.open_coordinator()?.fleet_state()?;
    let claim3 = state
        .claims
        .claims
        .values()
        .find(|c| c.identity.as_str() == id3)
        .ok_or("missing claim3")?;
    assert_eq!(
        claim3.expires_ms, exp3,
        "omp claim should not have been renewed"
    );
    let claim2 = state
        .claims
        .claims
        .values()
        .find(|c| c.identity.as_str() == id2)
        .ok_or("missing claim2")?;
    assert!(claim2.expires_ms > exp2);

    // 4. Empty / unknown session returns 200 with empty renewed list.
    let empty = f.service.route(
        "britton-desktop",
        &request(
            "POST",
            "/v1/claims/renew-session",
            Some(json!({ "session": "nonexistent-session" })),
        ),
        now + 30_000,
    );
    assert_eq!(empty.status, 200, "{}", empty.body);
    assert_eq!(
        empty
            .body
            .get("renewed")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(0)
    );

    // 5. Negative: empty session string and out-of-range lease_minutes are rejected with 400.
    let bad_session = f.service.route(
        "britton-desktop",
        &request(
            "POST",
            "/v1/claims/renew-session",
            Some(json!({ "session": "   " })),
        ),
        now + 30_000,
    );
    assert_eq!(bad_session.status, 400, "{}", bad_session.body);
    let bad_lease = f.service.route(
        "britton-desktop",
        &request(
            "POST",
            "/v1/claims/renew-session",
            Some(json!({ "session": "sess-batch", "lease_minutes": 0 })),
        ),
        now + 30_000,
    );
    assert_eq!(bad_lease.status, 400, "{}", bad_lease.body);
    Ok(())
}

#[test]
fn mcp_auto_renews_claims_in_background_and_substitutes_stale_initial_fence() -> TestResult {
    let f = fixture()?;
    let t0: u64 = 20_000_000_000;
    let fake_clock = FakeHoldClock::new(t0);
    let mode = Arc::new(std::sync::Mutex::new(ProxyMode::Forward));
    let (url, recorded, stop_proxy) =
        spawn_recording_proxy(Arc::clone(&f.service), Arc::clone(&fake_clock.now_ms), mode)?;

    let clock_ref = Arc::clone(&fake_clock.now_ms);
    let mut mcp = McpServer::new(ApiClient::new(&url)?, Some("codex".to_owned()))
        .with_heartbeat_interval(std::time::Duration::from_millis(15))
        .with_clock(Arc::new(move || {
            clock_ref.load(std::sync::atomic::Ordering::SeqCst)
        }));

    // 1. Acquire claim via MCP (lease_minutes = 3 -> 180_000 ms, auto-renew due at +60_000 ms).
    let claim_reply = mcp
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "kiln_claim",
                    "arguments": {
                        "scope": "OnixResearch/kiln crates/kiln-fleet",
                        "purpose": "mcp heartbeat test",
                        "session": "mcp-hb-sess",
                        "lease_minutes": 3
                    }
                }
            })
            .to_string(),
        )
        .ok_or("missing kiln_claim reply")?;
    let claim_outer: Value = serde_json::from_str(&claim_reply)?;
    assert_eq!(claim_outer.pointer("/result/isError"), Some(&json!(false)));
    let claim_inner: Value = serde_json::from_str(text(&claim_outer, "/result/content/0/text"))?;
    let claim_id = text(&claim_inner, "/response/claim/identity").to_owned();
    let initial_fence = claim_inner
        .pointer("/response/claim/fence")
        .and_then(Value::as_u64)
        .ok_or("missing initial_fence")?;
    assert_eq!(mcp.tracked_fence(&claim_id), Some(initial_fence));

    // 2. Advance fake clock past 1/3 lease (60_000 ms) so background heartbeat auto-renews!
    fake_clock
        .now_ms
        .store(t0 + 61_000, std::sync::atomic::Ordering::SeqCst);
    wait_for_recorded(&recorded, |reqs| {
        reqs.iter()
            .any(|req| req.method == "POST" && req.path == format!("/v1/claims/{claim_id}/renew"))
    })?;
    let state_after_bg = f.service.store.open_coordinator()?.fleet_state()?;
    let bg_claim = state_after_bg
        .claims
        .claims
        .values()
        .find(|c| c.identity.as_str() == claim_id)
        .ok_or("missing claim after bg renew")?;
    assert_eq!(bg_claim.expires_ms, t0 + 61_000 + 180_000);

    // 3. Call kiln_renew_session via MCP and verify expires_ms extends again!
    fake_clock
        .now_ms
        .store(t0 + 70_000, std::sync::atomic::Ordering::SeqCst);
    let sess_reply = mcp
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "kiln_renew_session",
                    "arguments": {
                        "session": "mcp-hb-sess",
                        "lease_minutes": 3
                    }
                }
            })
            .to_string(),
        )
        .ok_or("missing kiln_renew_session reply")?;
    let sess_outer: Value = serde_json::from_str(&sess_reply)?;
    assert_eq!(sess_outer.pointer("/result/isError"), Some(&json!(false)));

    // 4. Release with OMITTED fence (tracked claim auto-fills latest fence) and succeed 200.
    let release_reply = mcp
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "kiln_release",
                    "arguments": {
                        "claim": claim_id,
                        "note": "released with omitted fence"
                    }
                }
            })
            .to_string(),
        )
        .ok_or("missing kiln_release reply")?;
    let rel_outer: Value = serde_json::from_str(&release_reply)?;
    assert_eq!(
        rel_outer.pointer("/result/isError"),
        Some(&json!(false)),
        "{rel_outer}"
    );
    let rel_inner: Value = serde_json::from_str(text(&rel_outer, "/result/content/0/text"))?;
    assert_eq!(rel_inner.get("status"), Some(&json!(200)));
    assert_eq!(mcp.tracked_fence(&claim_id), None);

    // Drop McpServer before stopping proxy to verify clean background thread shutdown.
    drop(mcp);
    stop_proxy.store(true, std::sync::atomic::Ordering::SeqCst);

    // 5. Verify stale initial_fence transparent substitution when a coordinator bumps fence
    //    during background auto-renewal and strictly requires the bumped fence on release.
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let mock_claim_id = "a".repeat(64);
    let mock_claim_id_srv = mock_claim_id.clone();
    let mock_clock = Arc::new(std::sync::atomic::AtomicU64::new(30_000_000_000));
    let mock_clock_srv = Arc::clone(&mock_clock);
    let mock_server = std::thread::spawn(move || -> Result<(), String> {
        use std::io::Write as _;
        let mut current_fence: u64 = 100;
        for _ in 0..3 {
            let (mut stream, _) = listener.accept().map_err(|e| e.to_string())?;
            let req = kiln_fleet::http::read_request(&mut stream)
                .map_err(|err| format!("mock read_request failed: {err:?}"))?;
            let path = req.path.as_str();
            let body_val: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
            let now = mock_clock_srv.load(std::sync::atomic::Ordering::SeqCst);
            let (status, resp) = if path == "/v1/claims" {
                (
                    "201 Created",
                    json!({
                        "outcome": "granted",
                        "claim": {
                            "identity": mock_claim_id_srv,
                            "fence": current_fence,
                            "expires_ms": now + 180_000,
                        },
                        "next_renew_after_ms": 60_000,
                    }),
                )
            } else if path.ends_with("/renew") {
                current_fence += 1;
                (
                    "200 OK",
                    json!({
                        "outcome": "renewed",
                        "claim": {
                            "identity": mock_claim_id_srv,
                            "fence": current_fence,
                            "expires_ms": now + 180_000,
                        },
                        "next_renew_after_ms": 60_000,
                    }),
                )
            } else if path.ends_with("/release") {
                if body_val.get("fence").and_then(Value::as_u64) == Some(current_fence) {
                    ("200 OK", json!({ "outcome": "released" }))
                } else {
                    (
                        "409 Conflict",
                        json!({ "code": "fleet_claim_stale", "error": "stale fence" }),
                    )
                }
            } else {
                ("404 Not Found", json!({}))
            };
            let encoded = resp.to_string();
            let http = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{encoded}",
                encoded.len()
            );
            stream
                .write_all(http.as_bytes())
                .map_err(|e| e.to_string())?;
            stream.flush().map_err(|e| e.to_string())?;
        }
        Ok(())
    });

    let mock_clock_client = Arc::clone(&mock_clock);
    let mut mcp_bump = McpServer::new(
        ApiClient::new(&format!("http://{addr}"))?,
        Some("codex".to_owned()),
    )
    .with_heartbeat_interval(std::time::Duration::from_millis(10))
    .with_clock(Arc::new(move || {
        mock_clock_client.load(std::sync::atomic::Ordering::SeqCst)
    }));
    let _ = mcp_bump.handle_line(
        &json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {
                "name": "kiln_claim",
                "arguments": {
                    "scope": "OnixResearch/kiln crates/kiln-fleet",
                    "purpose": "fence bump substitution",
                    "session": "mcp-bump-sess",
                    "lease_minutes": 3
                }
            }
        })
        .to_string(),
    );
    assert_eq!(mcp_bump.tracked_fence(&mock_claim_id), Some(100));
    mock_clock.store(30_000_061_000, std::sync::atomic::Ordering::SeqCst);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while mcp_bump.tracked_fence(&mock_claim_id) != Some(101) {
        if std::time::Instant::now() >= deadline {
            return Err("timed out waiting for bumped fence 101".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    // Pass stale initial_fence (100); MCP must substitute 101 so mock returns 200 (not 409).
    let bump_rel = mcp_bump
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 11,
                "method": "tools/call",
                "params": {
                    "name": "kiln_release",
                    "arguments": {
                        "claim": mock_claim_id,
                        "fence": 100,
                        "note": "stale initial_fence substituted"
                    }
                }
            })
            .to_string(),
        )
        .ok_or("missing bump release reply")?;
    let bump_rel_outer: Value = serde_json::from_str(&bump_rel)?;
    assert_eq!(
        bump_rel_outer.pointer("/result/isError"),
        Some(&json!(false)),
        "{bump_rel_outer}"
    );
    drop(mcp_bump);
    mock_server.join().map_err(|_| "mock server panicked")??;
    Ok(())
}

#[derive(Debug)]
struct ServiceSlurmMock {
    sinfo_calls: std::sync::atomic::AtomicUsize,
    next_job_id: std::sync::atomic::AtomicU64,
    cancelled_ids: std::sync::Mutex<Vec<String>>,
}

impl kiln_fleet::slurm::SlurmCommandRunner for ServiceSlurmMock {
    fn run(
        &self,
        program: &Path,
        args: &[String],
        _current_dir: &Path,
        _stdin: Option<&[u8]>,
    ) -> Result<kiln_fleet::slurm::SlurmCommandOutput, String> {
        let bin = program
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        match bin {
            "sinfo" => {
                self.sinfo_calls
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(kiln_fleet::slurm::SlurmCommandOutput {
                    exit_code: Some(0),
                    stdout: "gpu-a100*|up|0/2/0/2|0/64/0/64|1-00:00:00|gpu:a100:4\n".to_owned(),
                    stderr: String::new(),
                })
            }
            "squeue" => Ok(kiln_fleet::slurm::SlurmCommandOutput {
                exit_code: Some(0),
                stdout: String::new(),
                stderr: String::new(),
            }),
            "sbatch" => {
                let id = self
                    .next_job_id
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(kiln_fleet::slurm::SlurmCommandOutput {
                    exit_code: Some(0),
                    stdout: format!("{id};onix-hpc\n"),
                    stderr: String::new(),
                })
            }
            "scancel" => {
                if let Ok(mut guard) = self.cancelled_ids.lock() {
                    guard.extend(args.iter().cloned());
                }
                Ok(kiln_fleet::slurm::SlurmCommandOutput {
                    exit_code: Some(0),
                    stdout: String::new(),
                    stderr: String::new(),
                })
            }
            other => Err(format!("unexpected binary {other}")),
        }
    }
}

#[test]
fn slurm_endpoints_and_slurm_autoscaler_cover_unconfigured_cached_etag_cas_and_lifecycle()
-> TestResult {
    // Part 1: Unconfigured service returns 200 configured=false on status, 501 on submit/detail/cancel.
    let uncfg = fixture()?;
    let uncfg_status = uncfg.service.route(
        "britton-desktop",
        &request("GET", "/v1/slurm/status", None),
        1_000,
    );
    assert_eq!(uncfg_status.status, 200, "{}", uncfg_status.body);
    assert_eq!(uncfg_status.body.get("configured"), Some(&json!(false)));
    assert_eq!(uncfg_status.body.get("enabled"), Some(&json!(false)));
    let uncfg_etag = uncfg_status
        .etag
        .clone()
        .ok_or("missing slurm status etag")?;
    let mut cond_req = request("GET", "/v1/slurm/status", None);
    cond_req.if_none_match = Some(uncfg_etag);
    let not_mod = uncfg.service.route("britton-desktop", &cond_req, 1_500);
    assert_eq!(not_mod.status, 304);

    let uncfg_submit = uncfg.service.route(
        "britton-desktop",
        &request(
            "POST",
            "/v1/slurm/submit",
            Some(json!({
                "partition": "gpu-a100",
                "cpus": 4,
                "memory_mb": 4096,
                "gpus": 1,
                "time_limit_minutes": 30,
                "command": ["echo", "hi"]
            })),
        ),
        1_500,
    );
    assert_eq!(uncfg_submit.status, 501, "{}", uncfg_submit.body);
    assert_eq!(
        uncfg_submit.body.get("code"),
        Some(&json!("slurm_not_configured"))
    );
    let uncfg_get = uncfg.service.route(
        "britton-desktop",
        &request("GET", "/v1/slurm/jobs/12345", None),
        1_500,
    );
    assert_eq!(uncfg_get.status, 501, "{}", uncfg_get.body);
    let uncfg_cancel = uncfg.service.route(
        "britton-desktop",
        &request("POST", "/v1/slurm/jobs/12345/cancel", Some(json!({}))),
        1_500,
    );
    assert_eq!(uncfg_cancel.status, 501, "{}", uncfg_cancel.body);

    // Part 2: Configured service with mock SlurmCommandRunner.
    let dir = tempfile::tempdir()?;
    let slurm_work = dir.path().join("slurm-work");
    std::fs::create_dir_all(&slurm_work)?;
    let mut cfg = config(
        dir.path(),
        Path::new("/run/current-system/sw/bin/tailscale"),
    );
    if let Some(obj) = cfg.as_object_mut() {
        obj.insert(
            "slurm".into(),
            json!({
                "enabled": true,
                "cluster": "onix-hpc",
                "default_partition": "gpu-a100",
                "allowed_partitions": ["gpu-a100", "cpu"],
                "account": "research",
                "sbatch": "/usr/bin/sbatch",
                "squeue": "/usr/bin/squeue",
                "scancel": "/usr/bin/scancel",
                "sacct": "/usr/bin/sacct",
                "sinfo": "/usr/bin/sinfo",
                "work_dir": slurm_work,
                "max_cpus": 32,
                "max_memory_mb": 65_536,
                "max_gpus": 4,
                "max_time_limit_minutes": 1_440,
                "max_in_flight": 8,
                "gres_gpu_prefix": "gpu:a100"
            }),
        );
    }
    write_enrollment(dir.path())?;
    let parsed_cfg = FleetConfig::from_json(&serde_json::to_vec(&cfg)?)?;
    let mock = Arc::new(ServiceSlurmMock {
        sinfo_calls: std::sync::atomic::AtomicUsize::new(0),
        next_job_id: std::sync::atomic::AtomicU64::new(700),
        cancelled_ids: std::sync::Mutex::new(Vec::new()),
    });
    let service = Service::new(parsed_cfg)?
        .with_slurm_runner(Arc::clone(&mock) as Arc<dyn kiln_fleet::slurm::SlurmCommandRunner>);

    // Cached status + ETag / 304 Not Modified.
    let s1 = service.route(
        "britton-desktop",
        &request("GET", "/v1/slurm/status", None),
        10_000,
    );
    assert_eq!(s1.status, 200, "{}", s1.body);
    assert_eq!(s1.body.get("configured"), Some(&json!(true)));
    assert_eq!(s1.body.get("enabled"), Some(&json!(true)));
    assert_eq!(
        mock.sinfo_calls.load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    let etag1 = s1.etag.clone().ok_or("missing configured slurm etag")?;
    let mut s2_req = request("GET", "/v1/slurm/status", None);
    s2_req.if_none_match = Some(etag1);
    let s2 = service.route("britton-desktop", &s2_req, 12_000);
    assert_eq!(s2.status, 304);
    assert_eq!(
        mock.sinfo_calls.load(std::sync::atomic::Ordering::SeqCst),
        1
    );

    // CAS mismatch returns 409 before sbatch runs.
    let cas_fail = service.route(
        "britton-desktop",
        &request(
            "POST",
            "/v1/slurm/submit",
            Some(json!({
                "partition": "gpu-a100",
                "cpus": 4,
                "memory_mb": 4096,
                "gpus": 1,
                "time_limit_minutes": 30,
                "command": ["echo", "cas"],
                "expected_rv": 999_999
            })),
        ),
        12_500,
    );
    assert_eq!(cas_fail.status, 409, "{}", cas_fail.body);
    assert_eq!(
        cas_fail.body.get("code"),
        Some(&json!("fleet_cas_conflict"))
    );

    // Out-of-bounds submit fails closed with 400.
    let oob = service.route(
        "britton-desktop",
        &request(
            "POST",
            "/v1/slurm/submit",
            Some(json!({
                "partition": "gpu-a100",
                "cpus": 999,
                "memory_mb": 4096,
                "gpus": 1,
                "time_limit_minutes": 30,
                "command": ["echo", "too-many-cpus"]
            })),
        ),
        12_600,
    );
    assert_eq!(oob.status, 400, "{}", oob.body);

    // Valid submit returns 201 with BLAKE3 correlation_id and slurm:<id> external_ref.
    let submitted = service.route(
        "britton-desktop",
        &request(
            "POST",
            "/v1/slurm/submit",
            Some(json!({
                "partition": "gpu-a100",
                "cpus": 4,
                "memory_mb": 8192,
                "gpus": 2,
                "time_limit_minutes": 60,
                "command": ["nix", "build"],
                "tenant": "alice@onix.dev",
                "job_label": "train-run-1"
            })),
        ),
        13_000,
    );
    assert_eq!(submitted.status, 201, "{}", submitted.body);
    let corr_id = text(&submitted.body, "/correlation_id").to_owned();
    assert_eq!(corr_id.len(), 64);
    assert_eq!(text(&submitted.body, "/external_ref"), "slurm:700");

    // Job detail returns bounded stdout tail and 404 on unknown job.
    std::fs::write(
        slurm_work.join(format!("kiln-{corr_id}.out")),
        "step 1 ok\n",
    )?;
    let detail = service.route(
        "britton-desktop",
        &request("GET", &format!("/v1/slurm/jobs/{corr_id}"), None),
        13_500,
    );
    assert_eq!(detail.status, 200, "{}", detail.body);
    assert_eq!(detail.body.get("stdout_tail"), Some(&json!("step 1 ok\n")));
    let missing = service.route(
        "britton-desktop",
        &request("GET", "/v1/slurm/jobs/missing-job-id", None),
        13_500,
    );
    assert_eq!(missing.status, 404, "{}", missing.body);

    // Cancel job by correlation_id returns 200 and invokes scancel 700.
    let cancelled = service.route(
        "britton-desktop",
        &request(
            "POST",
            &format!("/v1/slurm/jobs/{corr_id}/cancel"),
            Some(json!({ "reason": "operator stop" })),
        ),
        14_000,
    );
    assert_eq!(cancelled.status, 200, "{}", cancelled.body);
    assert_eq!(text(&cancelled.body, "/phase"), "cancelled");

    // Compute scale apply with provider="slurm" scales up and down cleanly.
    let scale_up = service.route(
        "britton-desktop",
        &request(
            "POST",
            "/v1/compute/scale/apply",
            Some(json!({
                "spec": {
                    "pool_id": "hpc-workers",
                    "provider": "slurm",
                    "min_workers": 0,
                    "max_workers": 4,
                    "target_queue_per_worker": 2,
                    "scale_up_cooldown_ms": 30_000,
                    "scale_down_cooldown_ms": 60_000,
                    "max_scale_step": 4,
                    "unit_cost_cents_per_hour": 100,
                    "max_hourly_budget_cents": 1_000
                },
                "observation": {
                    "queue_depth": 4,
                    "active_workers": 0,
                    "idle_workers": 0,
                    "pressure_permille": 600
                }
            })),
        ),
        50_000,
    );
    assert_eq!(scale_up.status, 200, "{}", scale_up.body);
    assert_eq!(
        scale_up
            .body
            .pointer("/report/provisioned")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(2)
    );
    let scale_down = service.route(
        "britton-desktop",
        &request(
            "POST",
            "/v1/compute/scale/apply",
            Some(json!({
                "spec": {
                    "pool_id": "hpc-workers",
                    "provider": "slurm",
                    "min_workers": 0,
                    "max_workers": 4,
                    "target_queue_per_worker": 2,
                    "scale_up_cooldown_ms": 30_000,
                    "scale_down_cooldown_ms": 60_000,
                    "max_scale_step": 4,
                    "unit_cost_cents_per_hour": 100,
                    "max_hourly_budget_cents": 1_000
                },
                "observation": {
                    "queue_depth": 0,
                    "active_workers": 1,
                    "idle_workers": 1,
                    "pressure_permille": 100,
                    "last_scale_ms": 50_000
                }
            })),
        ),
        150_000,
    );
    assert_eq!(scale_down.status, 200, "{}", scale_down.body);
    assert_eq!(
        scale_down
            .body
            .pointer("/report/retired")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(1)
    );
    Ok(())
}

#[test]
fn per_user_hc_connections_isolation_routing_and_cas() -> TestResult {
    let fixture = fixture()?;
    let root = fixture._directory.path();
    let argv_log = root.join("hc-conn-argv.log");
    let alice_sock = "/run/user/1001/herdr-core/alice.sock";
    let fake = executable(
        "hc-per-user",
        &format!(
            r#"#!/bin/sh
printf 'SOCK=%s ARGS=%s\n' "${{HERDR_SOCKET:-UNSET}}" "$*" >> "{argv}"
if [ "$1" = "ls" ]; then
  if [ "$HERDR_SOCKET" = "{alice_sock}" ]; then
    printf '%s\n' '{{"terminals":[{{"address":"t9a","name":"alice-shell","state":"live","where":"alice-ws/t1","cwd":"/home/alice"}}]}}'
  else
    printf '%s\n' '{{"machines":[{{"name":"saved-peer","state":"connected"}}],"terminals":[{{"address":"t1a","name":"shared-local","state":"live","where":"fleet/t1","cwd":"/tmp"}},{{"address":"saved-peer/t2b","name":"shared-peer","state":"live","where":"fleet/t2","cwd":"/tmp"}}]}}'
  fi
  exit 0
fi
if [ "$1" = "send" ] || [ "$1" = "keys" ] || [ "$1" = "interrupt" ]; then
  exit 0
fi
exit 0
"#,
            argv = argv_log.display(),
            alice_sock = alice_sock,
        ),
    );
    let inventory = json!({
        "schema": "kiln.fleet-inventory.v1",
        "executable": fake,
        "backend": "hc",
        "session": "fixture",
        "environment": { "home": root, "path": "/bin:/usr/bin" },
        "machines": [
            { "label": COORDINATOR, "worktree_root": root },
            { "label": PEER, "herdr_machine": "saved-peer", "worktree_root": root },
        ],
    });
    fixture
        .service
        .set_herdr(kiln_adapter_herdr::HerdrClient::new(
            kiln_adapter_herdr::HerdrInventory::from_json(&inventory.to_string())?,
        )?);

    let remote_ip: IpAddr = "203.0.113.88".parse()?;
    let (alice_auth, _) = mint_scoped_token(
        &fixture.service,
        "alice",
        "alice@onix.dev",
        "repo_writer",
        &["*"],
    )?;
    let (bob_auth, _) = mint_scoped_token(
        &fixture.service,
        "bob",
        "bob@onix.dev",
        "repo_writer",
        &["*"],
    )?;
    let (ro_auth, _) = mint_scoped_token(
        &fixture.service,
        "viewer",
        "viewer@onix.dev",
        "read_only",
        &["*"],
    )?;
    let (admin_auth, _) =
        mint_scoped_token(&fixture.service, "admin", "admin@onix.dev", "admin", &["*"])?;

    // 1. Initial GET /v1/hc/connections returns built-in "all" + ETag + 304 Not Modified.
    let list0 = fixture.service.handle(
        remote_ip,
        &authed_request("GET", "/v1/hc/connections", None, Some(&alice_auth)),
    );
    assert_eq!(list0.status, 200, "{}", list0.body);
    let initial_rv = list0
        .body
        .get("rv")
        .and_then(Value::as_u64)
        .ok_or("missing rv")?;
    let list0_etag = list0
        .etag
        .as_deref()
        .map(str::to_owned)
        .ok_or("missing ETag")?;
    assert_eq!(
        list0
            .body
            .get("connections")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(1)
    );
    let mut req_304 = authed_request("GET", "/v1/hc/connections", None, Some(&alice_auth));
    req_304.if_none_match = Some(list0_etag);
    let list0_304 = fixture.service.handle(remote_ip, &req_304);
    assert_eq!(list0_304.status, 304);

    // 2. Negative registration checks: read-only 403, hijack owner 403, reserved "all" 400, stale CAS 409.
    let ro_reg = fixture.service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/hc/connections/register",
            Some(json!({ "id": "ro-conn", "label": "RO" })),
            Some(&ro_auth),
        ),
    );
    assert_eq!(ro_reg.status, 403, "{}", ro_reg.body);

    let hijack = fixture.service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/hc/connections/register",
            Some(json!({ "id": "bob-hijack", "label": "Hijack", "owner": "bob@onix.dev" })),
            Some(&alice_auth),
        ),
    );
    assert_eq!(hijack.status, 403, "{}", hijack.body);

    let reserved = fixture.service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/hc/connections/register",
            Some(json!({ "id": "all", "label": "Override All" })),
            Some(&alice_auth),
        ),
    );
    assert_eq!(reserved.status, 400, "{}", reserved.body);

    let bad_cas = fixture.service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/hc/connections/register",
            Some(json!({
                "id": "alice-local",
                "label": "Alice Local",
                "machine": COORDINATOR,
                "socket_path": alice_sock,
                "expected_rv": initial_rv + 42
            })),
            Some(&alice_auth),
        ),
    );
    assert_eq!(bad_cas.status, 409, "{}", bad_cas.body);

    // 3. Alice registers her private hc connection (201) -> visible to Alice & Admin, hidden from Bob.
    let reg = fixture.service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/hc/connections/register",
            Some(json!({
                "id": "alice-local",
                "label": "Alice Local",
                "machine": COORDINATOR,
                "socket_path": alice_sock,
                "expected_rv": initial_rv
            })),
            Some(&alice_auth),
        ),
    );
    assert_eq!(reg.status, 201, "{}", reg.body);
    assert_eq!(reg.body.get("id"), Some(&json!("alice-local")));
    assert_eq!(reg.body.get("owner"), Some(&json!("alice@onix.dev")));
    assert_eq!(reg.body.get("source"), Some(&json!("dynamic")));

    let alice_list = fixture.service.handle(
        remote_ip,
        &authed_request("GET", "/v1/hc/connections", None, Some(&alice_auth)),
    );
    assert_eq!(alice_list.status, 200);
    let rv_after_reg = alice_list
        .body
        .get("rv")
        .and_then(Value::as_u64)
        .ok_or("missing rv after register")?;
    assert_eq!(rv_after_reg, initial_rv + 1);
    assert_eq!(
        alice_list
            .body
            .get("connections")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(2)
    );

    let bob_list = fixture.service.handle(
        remote_ip,
        &authed_request("GET", "/v1/hc/connections", None, Some(&bob_auth)),
    );
    assert_eq!(bob_list.status, 200);
    assert_eq!(
        bob_list
            .body
            .get("connections")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(1),
        "Bob must not see Alice's private hc connection"
    );

    let admin_list = fixture.service.handle(
        remote_ip,
        &authed_request("GET", "/v1/hc/connections", None, Some(&admin_auth)),
    );
    assert_eq!(admin_list.status, 200);
    assert_eq!(
        admin_list
            .body
            .get("connections")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(2)
    );

    // 4. Scoped routing, HERDR_SOCKET env isolation, cache isolation, and 403 cross-user protection.
    let shared_windows = fixture.service.handle(
        remote_ip,
        &authed_request("GET", "/v1/windows", None, Some(&alice_auth)),
    );
    assert_eq!(shared_windows.status, 200, "{}", shared_windows.body);
    assert_eq!(shared_windows.body.get("connection"), Some(&json!("all")));
    assert_eq!(shared_windows.body.get("owner"), Some(&json!("all")));
    assert_eq!(
        shared_windows.body.pointer("/hosts/0/windows/0/pane_id"),
        Some(&json!("t1a"))
    );

    let alice_windows = fixture.service.handle(
        remote_ip,
        &authed_request(
            "GET",
            "/v1/windows?connection=alice-local",
            None,
            Some(&alice_auth),
        ),
    );
    assert_eq!(alice_windows.status, 200, "{}", alice_windows.body);
    assert_eq!(
        alice_windows.body.get("connection"),
        Some(&json!("alice-local"))
    );
    assert_eq!(
        alice_windows.body.get("owner"),
        Some(&json!("alice@onix.dev"))
    );
    assert_eq!(
        alice_windows.body.pointer("/hosts/0/windows/0/pane_id"),
        Some(&json!("t9a"))
    );
    assert_ne!(
        shared_windows.etag, alice_windows.etag,
        "ETag must differ per connection"
    );

    // ?owner= filter resolves Alice's connection for Alice and refuses Bob with 403.
    let owner_alice = fixture.service.handle(
        remote_ip,
        &authed_request(
            "GET",
            "/v1/windows?owner=alice@onix.dev",
            None,
            Some(&alice_auth),
        ),
    );
    assert_eq!(owner_alice.status, 200, "{}", owner_alice.body);
    assert_eq!(
        owner_alice.body.get("connection"),
        Some(&json!("alice-local"))
    );

    let bob_forbidden_win = fixture.service.handle(
        remote_ip,
        &authed_request(
            "GET",
            "/v1/windows?connection=alice-local",
            None,
            Some(&bob_auth),
        ),
    );
    assert_eq!(bob_forbidden_win.status, 403, "{}", bob_forbidden_win.body);
    assert_eq!(
        bob_forbidden_win.body.get("code"),
        Some(&json!("fleet_hc_connection_forbidden"))
    );

    let bob_forbidden_owner = fixture.service.handle(
        remote_ip,
        &authed_request(
            "GET",
            "/v1/windows?owner=alice@onix.dev",
            None,
            Some(&bob_auth),
        ),
    );
    assert_eq!(
        bob_forbidden_owner.status, 403,
        "{}",
        bob_forbidden_owner.body
    );

    // Send & stream scoped to ?connection=alice-local pass HERDR_SOCKET and block Bob.
    let send_path = format!("/v1/machines/{COORDINATOR}/windows/t9a/send?connection=alice-local");
    let send_bob = fixture.service.handle(
        remote_ip,
        &authed_request(
            "POST",
            &send_path,
            Some(json!({ "text": "echo secret\n" })),
            Some(&bob_auth),
        ),
    );
    assert_eq!(send_bob.status, 403, "{}", send_bob.body);

    let send_alice = fixture.service.handle(
        remote_ip,
        &authed_request(
            "POST",
            &send_path,
            Some(json!({ "text": "echo hi\n" })),
            Some(&alice_auth),
        ),
    );
    assert_eq!(send_alice.status, 200, "{}", send_alice.body);

    let stream_path =
        format!("/v1/machines/{COORDINATOR}/windows/t9a/stream?connection=alice-local");
    let stream_bob = fixture.service.handle(
        remote_ip,
        &authed_request("GET", &stream_path, None, Some(&bob_auth)),
    );
    assert_eq!(stream_bob.status, 403, "{}", stream_bob.body);
    let stream_alice = fixture.service.handle(
        remote_ip,
        &authed_request("GET", &stream_path, None, Some(&alice_auth)),
    );
    assert_eq!(stream_alice.status, 200);

    // Confirm fake hc saw HERDR_SOCKET=/run/user/1001/herdr-core/alice.sock on alice-local send.
    let log_text = std::fs::read_to_string(&argv_log)?;
    assert!(
        log_text.contains(&format!("SOCK={alice_sock} ARGS=send t9a echo hi")),
        "expected HERDR_SOCKET in send invocation log, got:\n{log_text}"
    );
    assert!(
        log_text.contains("SOCK=UNSET ARGS=ls --json"),
        "expected unset HERDR_SOCKET for shared all listing, got:\n{log_text}"
    );

    // 5. Remove checks: 400 on "all", 403 for Bob, 409 on stale CAS, 200 for Alice -> 404 thereafter.
    let rm_all = fixture.service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/hc/connections/remove",
            Some(json!({ "id": "all" })),
            Some(&admin_auth),
        ),
    );
    assert_eq!(rm_all.status, 400, "{}", rm_all.body);

    let rm_bob = fixture.service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/hc/connections/remove",
            Some(json!({ "id": "alice-local" })),
            Some(&bob_auth),
        ),
    );
    assert_eq!(rm_bob.status, 403, "{}", rm_bob.body);

    let rm_cas = fixture.service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/hc/connections/remove",
            Some(json!({ "id": "alice-local", "expected_rv": initial_rv })),
            Some(&alice_auth),
        ),
    );
    assert_eq!(rm_cas.status, 409, "{}", rm_cas.body);

    let rm_ok = fixture.service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/hc/connections/remove",
            Some(json!({ "id": "alice-local", "expected_rv": rv_after_reg })),
            Some(&alice_auth),
        ),
    );
    assert_eq!(rm_ok.status, 200, "{}", rm_ok.body);

    let after_rm = fixture.service.handle(
        remote_ip,
        &authed_request(
            "GET",
            "/v1/windows?connection=alice-local",
            None,
            Some(&alice_auth),
        ),
    );
    assert_eq!(after_rm.status, 404, "{}", after_rm.body);
    Ok(())
}

#[derive(Debug)]
struct DagSlurmMock {
    next_job_id: std::sync::atomic::AtomicU64,
    sbatch_args: std::sync::Mutex<Vec<Vec<String>>>,
}

impl kiln_fleet::slurm::SlurmCommandRunner for DagSlurmMock {
    fn run(
        &self,
        program: &Path,
        args: &[String],
        _current_dir: &Path,
        _stdin: Option<&[u8]>,
    ) -> Result<kiln_fleet::slurm::SlurmCommandOutput, String> {
        let bin = program
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        match bin {
            "sinfo" => Ok(kiln_fleet::slurm::SlurmCommandOutput {
                exit_code: Some(0),
                stdout: "cpu|up|0/4/0/4|0/64/0/64|infinite|(null)\n".to_owned(),
                stderr: String::new(),
            }),
            "squeue" => Ok(kiln_fleet::slurm::SlurmCommandOutput {
                exit_code: Some(0),
                stdout: String::new(),
                stderr: String::new(),
            }),
            "sbatch" => {
                if let Ok(mut guard) = self.sbatch_args.lock() {
                    guard.push(args.to_vec());
                }
                let id = self
                    .next_job_id
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(kiln_fleet::slurm::SlurmCommandOutput {
                    exit_code: Some(0),
                    stdout: format!("{id};onix-hpc\n"),
                    stderr: String::new(),
                })
            }
            other => Err(format!("unexpected binary {other}")),
        }
    }
}

fn seed_cairn_change(
    checkout: &Path,
    change_id: &str,
    design: bool,
    tasks: Option<&str>,
    deps: &[&str],
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = checkout.join(".cairn").join("changes").join(change_id);
    std::fs::create_dir_all(&dir)?;
    std::fs::write(
        dir.join("proposal.md"),
        format!("# Proposal: {change_id}\n\nShip {change_id}.\n"),
    )?;
    if design {
        std::fs::write(dir.join("design.md"), format!("# Design: {change_id}\n"))?;
    }
    if let Some(tasks_md) = tasks {
        std::fs::write(dir.join("tasks.md"), tasks_md)?;
    }
    if !deps.is_empty() {
        std::fs::write(
            dir.join("dependencies.json"),
            serde_json::to_vec(&json!({ "depends_on": deps }))?,
        )?;
    }
    Ok(())
}

#[test]
fn cairn_auto_import_on_enroll_sync_cairns_and_slurm_dag_launch_end_to_end()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let slurm_work = dir.path().join("slurm-work");
    std::fs::create_dir_all(&slurm_work)?;
    let repo_checkout = dir.path().join("demo-repo");
    seed_cairn_change(
        &repo_checkout,
        "node-base",
        true,
        Some("- [ ] Build base\n"),
        &[],
    )?;
    seed_cairn_change(
        &repo_checkout,
        "node-child",
        true,
        Some("- [ ] Build child\n"),
        &["node-base"],
    )?;
    seed_cairn_change(
        &repo_checkout,
        "node-done",
        true,
        Some("- [x] Already finished\n"),
        &[],
    )?;
    seed_cairn_change(&repo_checkout, "node-design-only", true, None, &[])?;

    // Build configured service with mock Slurm runner.
    let mut cfg = config(
        dir.path(),
        Path::new("/run/current-system/sw/bin/tailscale"),
    );
    if let Some(obj) = cfg.as_object_mut() {
        obj.insert(
            "slurm".into(),
            json!({
                "enabled": true,
                "cluster": "onix-hpc",
                "default_partition": "cpu",
                "allowed_partitions": ["cpu", "gpu-a100"],
                "sbatch": "/usr/bin/sbatch",
                "squeue": "/usr/bin/squeue",
                "scancel": "/usr/bin/scancel",
                "sacct": "/usr/bin/sacct",
                "sinfo": "/usr/bin/sinfo",
                "work_dir": slurm_work,
                "max_cpus": 32,
                "max_memory_mb": 65_536,
                "max_gpus": 4,
                "max_time_limit_minutes": 1_440,
                "max_in_flight": 16
            }),
        );
    }
    write_enrollment(dir.path())?;
    let parsed_cfg = FleetConfig::from_json(&serde_json::to_vec(&cfg)?)?;
    let mock = Arc::new(DagSlurmMock {
        next_job_id: std::sync::atomic::AtomicU64::new(900),
        sbatch_args: std::sync::Mutex::new(Vec::new()),
    });
    let service = Service::new(parsed_cfg)?
        .with_slurm_runner(Arc::clone(&mock) as Arc<dyn kiln_fleet::slurm::SlurmCommandRunner>);

    // Mint a read-only token to test negative auth rejections.
    let ro_auth = mint_token(&service, "ro-viewer", "viewer", "read_only")?;
    let remote_ip: IpAddr = "100.64.0.99".parse()?;

    // 1. POST /v1/projects/enroll automatically imports Ready Cairn changes and returns cairn_import.
    let enrolled = service.route(
        COORDINATOR,
        &request(
            "POST",
            "/v1/projects/enroll",
            Some(json!({
                "repository": "onix/demo",
                "project": "demo",
                "checkout": repo_checkout,
                "mode": "dispatchable",
            })),
        ),
        2_000,
    );
    assert_eq!(enrolled.status, 201, "{}", enrolled.body);
    assert_eq!(enrolled.body["project"]["cairn_detected"], json!(true));
    let enroll_imported = enrolled.body["cairn_import"]["imported"]
        .as_array()
        .ok_or("missing cairn_import.imported")?;
    assert_eq!(enroll_imported.len(), 2);
    assert_eq!(enrolled.body["cairn_import"]["total_scanned"], json!(4));
    assert_eq!(
        enrolled.body["cairn_import"]["skipped"],
        json!(["node-design-only", "node-done"])
    );

    // 1b. GET /v1/cairn/changes exposes tasks_complete + launchable + launch_block_reason
    //     while preserving legacy `stage: "ready"` wire compatibility.
    let list_resp = service.route(
        COORDINATOR,
        &request("GET", "/v1/cairn/changes?repository=onix/demo", None),
        2_100,
    );
    assert_eq!(list_resp.status, 200, "{}", list_resp.body);
    let listed = list_resp.body["changes"]
        .as_array()
        .ok_or("missing changes array")?;
    let node_done_row = listed
        .iter()
        .find(|row| row["change_id"] == "node-done")
        .ok_or("missing node-done row")?;
    assert_eq!(node_done_row["stage"], json!("ready"));
    assert_eq!(node_done_row["tasks_complete"], json!(true));
    assert_eq!(node_done_row["launchable"], json!(false));
    assert!(
        node_done_row["launch_block_reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("complete"))
    );
    let node_base_row = listed
        .iter()
        .find(|row| row["change_id"] == "node-base")
        .ok_or("missing node-base row")?;
    assert_eq!(node_base_row["tasks_complete"], json!(false));
    assert_eq!(node_base_row["launchable"], json!(true));
    assert!(node_base_row.get("launch_block_reason").is_none());

    // 1c. POST /v1/cairn/validate includes completion warning & tasks_complete=true,
    //     and POST /v1/cairn/promote rejects 100%-completed change with 409.
    let val_done = service.route(
        COORDINATOR,
        &request(
            "POST",
            "/v1/cairn/validate",
            Some(json!({ "repository": "onix/demo", "change_id": "node-done" })),
        ),
        2_200,
    );
    assert_eq!(val_done.status, 200, "{}", val_done.body);
    assert_eq!(val_done.body["tasks_complete"], json!(true));
    assert!(val_done.body["warnings"].as_array().is_some_and(|w| {
        w.iter()
            .any(|v| v.as_str().is_some_and(|s| s.contains("complete")))
    }));
    let promote_done = service.route(
        COORDINATOR,
        &request(
            "POST",
            "/v1/cairn/promote",
            Some(json!({
                "repository": "onix/demo",
                "change_id": "node-done",
                "priority": 50,
                "budget_attempts": 2,
            })),
        ),
        2_300,
    );
    assert_eq!(promote_done.status, 409, "{}", promote_done.body);
    assert_eq!(
        promote_done.body["code"],
        json!("cairn_tasks_already_completed")
    );

    // 2. POST /v1/projects/sync-cairns: idempotent re-sync skips already-imported items.
    let sync_idempotent = service.route(
        COORDINATOR,
        &request(
            "POST",
            "/v1/projects/sync-cairns",
            Some(json!({ "repository": "onix/demo" })),
        ),
        3_000,
    );
    assert_eq!(sync_idempotent.status, 200, "{}", sync_idempotent.body);
    assert_eq!(sync_idempotent.body["total_imported"], json!(0));
    assert_eq!(sync_idempotent.body["total_skipped"], json!(4));

    // include_incomplete: true imports node-design-only once.
    let sync_incomplete = service.route(
        COORDINATOR,
        &request(
            "POST",
            "/v1/projects/sync-cairns",
            Some(json!({ "repository": "onix/demo", "include_incomplete": true })),
        ),
        4_000,
    );
    assert_eq!(sync_incomplete.status, 200, "{}", sync_incomplete.body);
    assert_eq!(sync_incomplete.body["total_imported"], json!(1));
    assert_eq!(
        sync_incomplete.body["summaries"][0]["imported"],
        json!(["node-design-only"])
    );

    // Negative auth and 404 on /v1/projects/sync-cairns.
    let peer_sync = service.route(
        PEER,
        &request("POST", "/v1/projects/sync-cairns", Some(json!({}))),
        4_500,
    );
    assert_eq!(peer_sync.status, 403, "{}", peer_sync.body);
    let ro_sync = service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/projects/sync-cairns",
            Some(json!({})),
            Some(&ro_auth),
        ),
    );
    assert_eq!(ro_sync.status, 403, "{}", ro_sync.body);
    let missing_repo_sync = service.route(
        COORDINATOR,
        &request(
            "POST",
            "/v1/projects/sync-cairns",
            Some(json!({ "repository": "onix/nope" })),
        ),
        4_600,
    );
    assert_eq!(missing_repo_sync.status, 404, "{}", missing_repo_sync.body);

    // 3. POST /v1/slurm/cairn-dag/launch (dry_run: true).
    let dry_launch = service.route(
        COORDINATOR,
        &request(
            "POST",
            "/v1/slurm/cairn-dag/launch",
            Some(json!({
                "repository": "onix/demo",
                "agent_kind": "omp",
                "dry_run": true
            })),
        ),
        5_000,
    );
    assert_eq!(dry_launch.status, 200, "{}", dry_launch.body);
    assert!(text(&dry_launch.body, "/wave_id").starts_with("cdw-"));
    assert_eq!(dry_launch.body["dry_run"], json!(true));
    assert_eq!(dry_launch.body["submitted_count"], json!(0));
    assert_eq!(dry_launch.body["skipped_count"], json!(1));
    assert!(mock.sbatch_args.lock().is_ok_and(|g| g.is_empty()));

    // 4. POST /v1/slurm/cairn-dag/launch (live mock sbatch) chains afterok:<parent_id>.
    let live_launch = service.route(
        COORDINATOR,
        &request(
            "POST",
            "/v1/slurm/cairn-dag/launch",
            Some(json!({
                "repository": "onix/demo",
                "root_change_id": "node-child",
                "agent_kind": "claude",
                "dry_run": false
            })),
        ),
        6_000,
    );
    assert_eq!(live_launch.status, 201, "{}", live_launch.body);
    assert_eq!(live_launch.body["submitted_count"], json!(2));
    assert_eq!(live_launch.body["skipped_count"], json!(0));
    assert_eq!(
        live_launch.body["nodes"][0]["change_id"],
        json!("node-base")
    );
    assert_eq!(live_launch.body["nodes"][0]["slurm_job_id"], json!("900"));
    assert_eq!(
        live_launch.body["nodes"][1]["change_id"],
        json!("node-child")
    );
    assert_eq!(live_launch.body["nodes"][1]["slurm_job_id"], json!("901"));
    assert_eq!(
        live_launch.body["nodes"][1]["dependency_expr"],
        json!("afterok:900")
    );
    let recorded = mock
        .sbatch_args
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();
    assert_eq!(recorded.len(), 2);
    assert!(
        recorded
            .get(1)
            .is_some_and(|args| args.iter().any(|a| a == "--dependency=afterok:900"))
    );

    // 5. Negative rejections on /v1/slurm/cairn-dag/launch: auth, unknown agent, unknown root, cycle.
    let peer_dag = service.route(
        PEER,
        &request(
            "POST",
            "/v1/slurm/cairn-dag/launch",
            Some(json!({ "repository": "onix/demo", "dry_run": true })),
        ),
        6_100,
    );
    assert_eq!(peer_dag.status, 403, "{}", peer_dag.body);
    let ro_dag = service.handle(
        remote_ip,
        &authed_request(
            "POST",
            "/v1/slurm/cairn-dag/launch",
            Some(json!({ "repository": "onix/demo", "dry_run": true })),
            Some(&ro_auth),
        ),
    );
    assert_eq!(ro_dag.status, 403, "{}", ro_dag.body);
    let bad_agent = service.route(
        COORDINATOR,
        &request(
            "POST",
            "/v1/slurm/cairn-dag/launch",
            Some(json!({
                "repository": "onix/demo",
                "agent_kind": "sh -c evil",
                "dry_run": true
            })),
        ),
        6_200,
    );
    assert_eq!(bad_agent.status, 400, "{}", bad_agent.body);
    assert_eq!(text(&bad_agent.body, "/code"), "cairn_dag_agent_invalid");

    let missing_root = service.route(
        COORDINATOR,
        &request(
            "POST",
            "/v1/slurm/cairn-dag/launch",
            Some(json!({
                "repository": "onix/demo",
                "root_change_id": "nonexistent",
                "dry_run": true
            })),
        ),
        6_300,
    );
    assert_eq!(missing_root.status, 404, "{}", missing_root.body);

    // Inject a cycle cyc-a <-> cyc-b and verify 409 cairn_dag_cycle.
    seed_cairn_change(
        &repo_checkout,
        "cyc-a",
        true,
        Some("- [ ] Cycle A\n"),
        &["cyc-b"],
    )?;
    seed_cairn_change(
        &repo_checkout,
        "cyc-b",
        true,
        Some("- [ ] Cycle B\n"),
        &["cyc-a"],
    )?;
    let cycle_resp = service.route(
        COORDINATOR,
        &request(
            "POST",
            "/v1/slurm/cairn-dag/launch",
            Some(json!({ "repository": "onix/demo", "dry_run": true })),
        ),
        6_400,
    );
    assert_eq!(cycle_resp.status, 409, "{}", cycle_resp.body);
    assert_eq!(text(&cycle_resp.body, "/code"), "cairn_dag_cycle");

    // 405 on wrong HTTP method for both new endpoints.
    let wrong_sync = service.route(
        COORDINATOR,
        &request("GET", "/v1/projects/sync-cairns", None),
        6_500,
    );
    assert_eq!(wrong_sync.status, 405);
    let wrong_dag = service.route(
        COORDINATOR,
        &request("GET", "/v1/slurm/cairn-dag/launch", None),
        6_500,
    );
    assert_eq!(wrong_dag.status, 405);

    Ok(())
}

#[test]
fn linear_work_items_list_cleanly_and_live_claim_mirror_isolates_failures() -> TestResult {
    use kiln_adapter_linear::mirror::{
        LinearClaimMirror, LinearMirrorConfig, LinearMirrorTransport,
    };
    use kiln_provider_api::{InfrastructureFailure, PortFailure, PortResult};
    use std::collections::BTreeSet;
    use std::sync::{Arc, Mutex};

    struct ScriptedLinearTransport {
        responses: Mutex<Vec<PortResult<Vec<u8>>>>,
        requests: Arc<Mutex<Vec<Value>>>,
    }

    impl LinearMirrorTransport for ScriptedLinearTransport {
        fn post_graphql(&self, payload: &Value) -> PortResult<Vec<u8>> {
            if let Ok(mut guard) = self.requests.lock() {
                guard.push(payload.clone());
            }
            let mut guard = self.responses.lock().unwrap_or_else(|_| unreachable!());
            if guard.is_empty() {
                return Err(PortFailure::Infrastructure(InfrastructureFailure {
                    code: "linear_server_error".to_owned(),
                    message: "simulated 503".to_owned(),
                }));
            }
            guard.remove(0)
        }
    }

    let lookup_ok = || -> PortResult<Vec<u8>> {
        Ok(serde_json::to_vec(&json!({
            "data": {
                "issue": {
                    "id": "uuid-eng-777",
                    "identifier": "ENG-777",
                    "labelIds": [],
                    "team": {
                        "states": {
                            "nodes": [
                                { "id": "st-todo", "name": "Todo" },
                                { "id": "st-prog", "name": "In Progress" },
                                { "id": "st-rev", "name": "In Review" }
                            ]
                        }
                    }
                }
            }
        }))
        .unwrap_or_else(|_| unreachable!()))
    };
    let update_ok = || -> PortResult<Vec<u8>> {
        Ok(serde_json::to_vec(&json!({
            "data": { "issueUpdate": { "success": true, "issue": { "id": "uuid-eng-777", "identifier": "ENG-777" } } }
        }))
        .unwrap_or_else(|_| unreachable!()))
    };
    let comment_ok = |id: &str| -> PortResult<Vec<u8>> {
        Ok(serde_json::to_vec(&json!({
            "data": { "commentCreate": { "success": true, "comment": { "id": id } } }
        }))
        .unwrap_or_else(|_| unreachable!()))
    };

    let requests = Arc::new(Mutex::new(Vec::new()));
    let transport = ScriptedLinearTransport {
        responses: Mutex::new(vec![
            // 1. Grant ENG-777 -> lookup + update(In Progress) + comment
            lookup_ok(),
            update_ok(),
            comment_ok("c-grant"),
            // 2. Renew ENG-777 (new TTL) -> lookup + comment
            lookup_ok(),
            comment_ok("c-renew"),
            // 3. Release ENG-777 -> simulated 401/429/500 failure (must NOT block Kiln SQLite!)
            Err(PortFailure::Unknown(InfrastructureFailure {
                code: "linear_rate_limited".to_owned(),
                message: "HTTP 429".to_owned(),
            })),
        ]),
        requests: Arc::clone(&requests),
    };
    let mirror_cfg = LinearMirrorConfig {
        enabled: true,
        endpoint: Some("http://127.0.0.1:18080/graphql".to_owned()),
        secret_file: Some(std::path::PathBuf::from("/run/secrets/linear-api-key")),
        timeout_ms: 5_000,
        in_progress_state: Some("In Progress".to_owned()),
        in_review_state: Some("In Review".to_owned()),
        todo_state: Some("Todo".to_owned()),
        claim_label_id: Some("lbl-claimed".to_owned()),
        team_keys: BTreeSet::from(["ENG".to_owned()]),
    };
    let mirror = Arc::new(LinearClaimMirror::with_transport(
        mirror_cfg,
        Box::new(transport),
    ));

    let mut fixture = fixture()?;
    let service = Arc::try_unwrap(fixture.service)
        .map_err(|_| "fixture service unexpectedly shared")?
        .with_linear_mirror(Some(mirror));
    fixture.service = Arc::new(service);

    // Admit a LinearIssue work item and verify /v1/work exposes source_kind=linear_issue.
    let profile = common::content('b');
    let mut linear_work = common::work(&"a".repeat(40), &profile, &["src"])?;
    linear_work.title = "ENG-777: Wire Linear claim mirror".to_owned();
    linear_work.aliases = vec![SourceRef {
        kind: WorkSourceKind::LinearIssue,
        source: ExternalRef::new("linear", "issue", "ENG-777").map_err(|error| error.message)?,
        native_id: "ENG-777".to_owned(),
        version: common::content('7'),
    }];
    let mut store = fixture.service.store.open_coordinator()?;
    store.admit(&linear_work, None)?;
    drop(store);

    let work_resp = fixture.call(PEER, "GET", "/v1/work", None);
    assert_eq!(work_resp.status, 200);
    assert_eq!(
        work_resp.body.pointer("/ranked/0/source_kind"),
        Some(&json!("linear_issue"))
    );
    assert_eq!(
        work_resp.body.pointer("/ranked/0/sources/0/kind"),
        Some(&json!("linear_issue"))
    );
    assert_eq!(
        work_resp.body.pointer("/ranked/0/sources/0/native_id"),
        Some(&json!("ENG-777"))
    );

    // 1. Grant claim referencing ENG-777 -> 201 and mirrored to Linear.
    let grant = fixture.service.route(
        PEER,
        &request(
            "POST",
            "/v1/claims",
            Some(json!({
                "scope": format!("{} src", common::REPOSITORY),
                "tool": "antigravity",
                "session": "sess-linear-1",
                "purpose": "ENG-777 implement linear intake",
                "lease_minutes": 30
            })),
        ),
        1_000_000,
    );
    assert_eq!(grant.status, 201, "{}", grant.body);
    let claim_id = text(&grant.body, "/claim/identity").to_owned();
    let fence = grant
        .body
        .pointer("/claim/fence")
        .and_then(Value::as_u64)
        .ok_or("missing fence")?;

    // 2. Renew with identical TTL (same timestamp + same 30m lease) -> 200, zero extra GraphQL calls!
    let noop_renew = fixture.service.route(
        PEER,
        &request(
            "POST",
            &format!("/v1/claims/{claim_id}/renew"),
            Some(json!({ "fence": fence, "lease_minutes": 30 })),
        ),
        1_000_000,
    );
    assert_eq!(noop_renew.status, 200, "{}", noop_renew.body);
    let fence_2 = noop_renew
        .body
        .pointer("/claim/fence")
        .and_then(Value::as_u64)
        .ok_or("missing fence 2")?;

    // 3. Renew with extended TTL (+10 minutes later) -> 200 and mirrored!
    let real_renew = fixture.service.route(
        PEER,
        &request(
            "POST",
            &format!("/v1/claims/{claim_id}/renew"),
            Some(json!({ "fence": fence_2, "lease_minutes": 30 })),
        ),
        1_600_000,
    );
    assert_eq!(real_renew.status, 200, "{}", real_renew.body);
    let fence_3 = real_renew
        .body
        .pointer("/claim/fence")
        .and_then(Value::as_u64)
        .ok_or("missing fence 3")?;

    // 4. Release when Linear returns 429 -> Kiln SQLite STILL commits and returns 200!
    let release = fixture.service.route(
        PEER,
        &request(
            "POST",
            &format!("/v1/claims/{claim_id}/release"),
            Some(json!({ "fence": fence_3, "note": "done" })),
        ),
        1_700_000,
    );
    assert_eq!(release.status, 200, "{}", release.body);
    assert_eq!(text(&release.body, "/outcome"), "released");

    // Verify exact GraphQL calls: 3 (grant) + 0 (identical TTL renew) + 2 (real renew) + 1 (failed release lookup) = 6.
    let sent = requests.lock().unwrap_or_else(|_| unreachable!());
    assert_eq!(sent.len(), 6, "unexpected GraphQL call count: {sent:?}");
    assert_eq!(
        sent.get(1)
            .and_then(|v| v.pointer("/variables/input/stateId")),
        Some(&json!("st-prog"))
    );
    assert_eq!(
        sent.get(1)
            .and_then(|v| v.pointer("/variables/input/labelIds")),
        Some(&json!(["lbl-claimed"]))
    );
    Ok(())
}
