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

fn setup_swarm_service(
    root: &std::path::Path,
) -> crate::support::harness::TestResult<(
    std::sync::Arc<kiln_fleet::api::Service>,
    std::path::PathBuf,
)> {
    crate::support::harness::write_enrollment(root)?;
    let state_dir = root.join("swarm-state");
    std::fs::create_dir_all(&state_dir)?;
    let swarm_bin = crate::support::harness::executable("iroh-news", SWARM_SCRIPT)?;
    let mut document =
        crate::support::harness::config(root, crate::support::harness::fake_tailscale()?);
    let object = document
        .as_object_mut()
        .ok_or("configuration is not an object")?;
    object.insert(
        "swarm".into(),
        serde_json::json!({
            "enabled": true,
            "executable": swarm_bin,
            "state_dir": state_dir,
            "group": "bots.claims",
            "from": "kiln on britton-desktop <kiln-coordinator@swarm.local>",
        }),
    );
    let cfg = kiln_fleet::config::FleetConfig::from_json(&serde_json::to_vec(&document)?)?;
    Ok((
        std::sync::Arc::new(kiln_fleet::api::Service::new(cfg)?),
        state_dir,
    ))
}

fn seed_short_and_live_claims(
    service: &kiln_fleet::api::Service,
    base_ms: u64,
) -> (String, String) {
    let peer = crate::support::harness::PEER;
    let short_claim = service.route(
        peer,
        &crate::support::harness::request(
            "POST",
            "/v1/claims",
            Some(serde_json::json!({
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
    let short_id = crate::support::harness::text(&short_claim.body, "/claim/identity").to_owned();

    let live_claim = service.route(
        peer,
        &crate::support::harness::request(
            "POST",
            "/v1/claims",
            Some(serde_json::json!({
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
    let live_id = crate::support::harness::text(&live_claim.body, "/claim/identity").to_owned();
    (short_id, live_id)
}

fn array_len(body: &serde_json::Value, pointer: &str) -> Option<usize> {
    body.pointer(pointer)
        .and_then(serde_json::Value::as_array)
        .map(Vec::len)
}

fn assert_include_queries(
    service: &kiln_fleet::api::Service,
    after_expiry_ms: u64,
    short_id: &str,
    live_id: &str,
) {
    let coord = crate::support::harness::COORDINATOR;
    let default_resp = service.route(
        coord,
        &crate::support::harness::request("GET", "/v1/claims", None),
        after_expiry_ms,
    );
    assert_eq!(default_resp.status, 200);
    assert_eq!(array_len(&default_resp.body, "/claims"), Some(1));
    assert_eq!(
        default_resp.body.pointer("/claims/0/identity"),
        Some(&serde_json::json!(live_id))
    );
    assert!(default_resp.body.get("foreign_claims").is_none());
    assert!(default_resp.body.get("expired_claims").is_none());

    let foreign_only = service.route(
        coord,
        &crate::support::harness::request("GET", "/v1/claims?include=foreign", None),
        after_expiry_ms,
    );
    assert_eq!(foreign_only.status, 200);
    assert_eq!(array_len(&foreign_only.body, "/claims"), Some(1));
    assert_eq!(array_len(&foreign_only.body, "/foreign_claims"), Some(1));
    assert_eq!(
        foreign_only.body.pointer("/foreign_claims/0/scope_text"),
        Some(&serde_json::json!("onixresearch/kiln crates/kiln-fleet"))
    );
    assert_eq!(
        foreign_only.body.pointer("/foreign_claims/0/mirror_status"),
        Some(&serde_json::json!("foreign"))
    );
    assert_eq!(
        foreign_only.body.pointer("/foreign_mirror/status"),
        Some(&serde_json::json!("ok"))
    );
    assert!(foreign_only.body.get("expired_claims").is_none());

    let expired_only = service.route(
        coord,
        &crate::support::harness::request("GET", "/v1/claims?include=expired", None),
        after_expiry_ms,
    );
    assert_eq!(expired_only.status, 200);
    assert_eq!(array_len(&expired_only.body, "/expired_claims"), Some(1));
    assert_eq!(
        expired_only.body.pointer("/expired_claims/0/identity"),
        Some(&serde_json::json!(short_id))
    );
    assert_eq!(
        expired_only.body.get("expired_truncated"),
        Some(&serde_json::json!(false))
    );
    assert!(expired_only.body.get("foreign_claims").is_none());
}

fn assert_combined_degraded_and_invalid(
    service: &kiln_fleet::api::Service,
    state_dir: &std::path::Path,
    after_expiry_ms: u64,
) -> crate::support::harness::TestResult {
    let coord = crate::support::harness::COORDINATOR;
    let both = service.route(
        coord,
        &crate::support::harness::request("GET", "/v1/claims?include=foreign,expired", None),
        after_expiry_ms,
    );
    assert_eq!(both.status, 200);
    assert_eq!(array_len(&both.body, "/claims"), Some(1));
    assert_eq!(array_len(&both.body, "/foreign_claims"), Some(1));
    assert_eq!(array_len(&both.body, "/expired_claims"), Some(1));

    std::fs::write(state_dir.join("fail"), b"down")?;
    let degraded = service.route(
        coord,
        &crate::support::harness::request("GET", "/v1/claims?include=foreign", None),
        after_expiry_ms + kiln_fleet::swarm::WINDOW_MAX_AGE_MS + 1,
    );
    assert_eq!(degraded.status, 200);
    assert_eq!(array_len(&degraded.body, "/claims"), Some(1));
    assert_eq!(
        degraded.body.pointer("/foreign_mirror/status"),
        Some(&serde_json::json!("unavailable"))
    );
    assert!(
        degraded
            .body
            .pointer("/foreign_mirror/error")
            .is_some_and(serde_json::Value::is_string)
    );

    for bad in [
        "/v1/claims?",
        "/v1/claims?include=",
        "/v1/claims?include=bogus",
        "/v1/claims?include=foreign,foreign",
        "/v1/claims?other=1",
    ] {
        assert_eq!(
            service
                .route(
                    coord,
                    &crate::support::harness::request("GET", bad, None),
                    after_expiry_ms,
                )
                .status,
            400,
            "{bad}"
        );
    }
    Ok(())
}

#[test]
// r[verify kiln.fleet.live_pane_and_machine_census]
// r[verify kiln.fleet.live_pane_and_machine_census.scenario.offline_and_foreign]
fn claims_include_foreign_and_expired_and_reject_invalid_queries()
-> crate::support::harness::TestResult {
    let directory = tempfile::tempdir()?;
    let (service, state_dir) = setup_swarm_service(directory.path())?;
    let base_ms = kiln_impl_core::swarm::parse_rfc2822_ms("Thu, 26 Nov 2026 03:55:00 +0000")
        .ok_or("bad rfc2822 date")?;
    let (short_id, live_id) = seed_short_and_live_claims(&service, base_ms);
    let after_expiry_ms = base_ms + 2 * 60_000;
    assert_include_queries(&service, after_expiry_ms, &short_id, &live_id);
    assert_combined_degraded_and_invalid(&service, &state_dir, after_expiry_ms)
}
