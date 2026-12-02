#![cfg(unix)]

mod common;

use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::LazyLock;

use common::{COORDINATOR, PEER, config, executable, write_enrollment};
use ed25519_dalek::{Signature, VerifyingKey};
use kiln_fleet::api::Service;
use kiln_fleet::config::FleetConfig;
use kiln_fleet::http::Request;
use serde_json::{Value, json};
use tempfile::TempDir;

const REMOTE_IP: IpAddr = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 10));
const LOOPBACK_IP: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
const FIXED_NOW_MS: u64 = 1_750_000_000_000;

static FAKE_TAILSCALE: LazyLock<PathBuf> = LazyLock::new(|| {
    executable(
        "tailscale-nixbot",
        "#!/bin/sh\nprintf '{\"Node\":{\"Name\":\"aspen3-1.bison-tailor.ts.net.\"}}\\n'\n",
    )
});

fn fixed_clock() -> u64 {
    FIXED_NOW_MS
}

fn test_service() -> Result<(TempDir, Service), String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    write_enrollment(dir.path()).map_err(|error| error.to_string())?;
    let document = config(dir.path(), &FAKE_TAILSCALE);
    let bytes = serde_json::to_vec(&document).map_err(|error| error.to_string())?;
    let fleet_config = FleetConfig::from_json(&bytes)?;
    let mut service = Service::new(fleet_config)?;
    service.clock = fixed_clock;
    Ok((dir, service))
}

fn req(
    method: &str,
    path: &str,
    body: Option<Value>,
    authorization: Option<&str>,
) -> Result<Request, String> {
    let bytes = match body {
        Some(value) => serde_json::to_vec(&value).map_err(|error| error.to_string())?,
        None => Vec::new(),
    };
    Ok(Request {
        method: method.to_owned(),
        path: path.to_owned(),
        query: None,
        body: bytes,
        authorization: authorization.map(str::to_owned),
        if_none_match: None,
    })
}

fn decode_sextet(byte: u8) -> Result<u8, String> {
    match byte {
        b'A'..=b'Z' => Ok(byte - b'A'),
        b'a'..=b'z' => Ok(byte - b'a' + 26),
        b'0'..=b'9' => Ok(byte - b'0' + 52),
        b'-' => Ok(62),
        b'_' => Ok(63),
        _ => Err(format!("invalid base64url byte: {byte}")),
    }
}

fn base64url_decode_nopad(input: &str) -> Result<Vec<u8>, String> {
    let bytes = input.as_bytes();
    if bytes.len() % 4 == 1 {
        return Err("invalid base64url length".to_owned());
    }
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3 + 3);
    for chunk in bytes.chunks(4) {
        match (
            chunk.first().copied(),
            chunk.get(1).copied(),
            chunk.get(2).copied(),
            chunk.get(3).copied(),
        ) {
            (Some(c0), Some(c1), Some(c2), Some(c3)) => {
                let s0 = decode_sextet(c0)?;
                let s1 = decode_sextet(c1)?;
                let s2 = decode_sextet(c2)?;
                let s3 = decode_sextet(c3)?;
                out.push((s0 << 2) | (s1 >> 4));
                out.push(((s1 & 0x0f) << 4) | (s2 >> 2));
                out.push(((s2 & 0x03) << 6) | s3);
            }
            (Some(c0), Some(c1), Some(c2), None) => {
                let s0 = decode_sextet(c0)?;
                let s1 = decode_sextet(c1)?;
                let s2 = decode_sextet(c2)?;
                out.push((s0 << 2) | (s1 >> 4));
                out.push(((s1 & 0x0f) << 4) | (s2 >> 2));
            }
            (Some(c0), Some(c1), None, None) => {
                let s0 = decode_sextet(c0)?;
                let s1 = decode_sextet(c1)?;
                out.push((s0 << 2) | (s1 >> 4));
            }
            _ => return Err("invalid base64url chunk".to_owned()),
        }
    }
    Ok(out)
}

fn verify_jwt_against_jwks(jwt: &str, jwks_body: &Value) -> Result<(Value, Value), String> {
    let mut parts = jwt.split('.');
    let header_b64 = parts.next().ok_or_else(|| "missing header".to_owned())?;
    let payload_b64 = parts.next().ok_or_else(|| "missing payload".to_owned())?;
    let sig_b64 = parts.next().ok_or_else(|| "missing signature".to_owned())?;
    if parts.next().is_some() {
        return Err("unexpected 4th JWT segment".to_owned());
    }

    let header: Value = serde_json::from_slice(&base64url_decode_nopad(header_b64)?)
        .map_err(|error| format!("invalid header JSON: {error}"))?;
    let kid = header
        .get("kid")
        .and_then(Value::as_str)
        .ok_or_else(|| "header missing kid".to_owned())?;

    let keys = jwks_body
        .get("keys")
        .and_then(Value::as_array)
        .ok_or_else(|| "jwks missing keys array".to_owned())?;
    let jwk = keys
        .iter()
        .find(|entry| entry.get("kid").and_then(Value::as_str) == Some(kid))
        .ok_or_else(|| format!("kid {kid} not present in JWKS"))?;
    let x = jwk
        .get("x")
        .and_then(Value::as_str)
        .ok_or_else(|| "jwk missing x".to_owned())?;

    let pub_bytes: [u8; 32] = base64url_decode_nopad(x)?
        .try_into()
        .map_err(|_| "public key must be 32 bytes".to_owned())?;
    let verifying_key = VerifyingKey::from_bytes(&pub_bytes)
        .map_err(|error| format!("invalid verifying key: {error}"))?;

    let sig_bytes: [u8; 64] = base64url_decode_nopad(sig_b64)?
        .try_into()
        .map_err(|_| "signature must be 64 bytes".to_owned())?;
    let signature = Signature::from_bytes(&sig_bytes);

    let signing_input = format!("{header_b64}.{payload_b64}");
    verifying_key
        .verify_strict(signing_input.as_bytes(), &signature)
        .map_err(|error| format!("Ed25519 verify_strict failed: {error}"))?;

    let claims: Value = serde_json::from_slice(&base64url_decode_nopad(payload_b64)?)
        .map_err(|error| format!("invalid payload JSON: {error}"))?;
    Ok((header, claims))
}

#[test]
fn oidc_discovery_jwks_and_ed25519_jwt_and_ucan_issuance_verify_end_to_end() -> Result<(), String> {
    let (_dir, service) = test_service()?;

    // Unauthenticated remote IP can read OIDC discovery and JWKS.
    let discovery = service.handle(
        REMOTE_IP,
        &req("GET", "/.well-known/openid-configuration", None, None)?,
    );
    assert_eq!(discovery.status, 200, "{}", discovery.body);
    assert_eq!(
        discovery.body.get("issuer").and_then(Value::as_str),
        Some("http://britton-desktop:8095")
    );
    assert_eq!(
        discovery.body.get("jwks_uri").and_then(Value::as_str),
        Some("http://britton-desktop:8095/jwks.json")
    );

    let jwks = service.handle(
        REMOTE_IP,
        &req("GET", "/.well-known/jwks.json", None, None)?,
    );
    assert_eq!(jwks.status, 200, "{}", jwks.body);
    assert_eq!(
        jwks.body.pointer("/keys/0/crv").and_then(Value::as_str),
        Some("Ed25519")
    );

    // `/jwks.json` (pointed to by discovery.jwks_uri) serves the exact same JWKS.
    let jwks_direct = service.handle(REMOTE_IP, &req("GET", "/jwks.json", None, None)?);
    assert_eq!(jwks_direct.status, 200, "{}", jwks_direct.body);
    assert_eq!(jwks_direct.body, jwks.body);

    // Non-GET on well-known endpoints returns 405 Method Not Allowed.
    let bad_method = service.handle(
        REMOTE_IP,
        &req("POST", "/.well-known/jwks.json", Some(json!({})), None)?,
    );
    assert_eq!(bad_method.status, 405, "{}", bad_method.body);

    // Issue an OIDC JWT from loopback coordinator and verify Ed25519 signature strictly.
    let oidc_res = service.handle(
        LOOPBACK_IP,
        &req(
            "POST",
            "/v1/workload-identity/token",
            Some(json!({
                "audience": "kiln-deploy",
                "format": "oidc_jwt",
                "repository": "OnixResearch/kiln",
                "revision": "0123456789abcdef",
                "branch": "main",
                "candidate_id": "cand-oidc-1",
                "attempt_id": "attempt-1",
                "fence": 7,
                "is_pull_request": false,
                "actor": "aspen3",
                "requested_ttl_secs": 180,
                "requested_capabilities": []
            })),
            None,
        )?,
    );
    assert_eq!(oidc_res.status, 200, "{}", oidc_res.body);
    let oidc_token = oidc_res
        .body
        .get("token")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing oidc token".to_owned())?;
    let (oidc_header, oidc_claims) = verify_jwt_against_jwks(oidc_token, &jwks.body)?;
    assert_eq!(
        oidc_header.get("alg").and_then(Value::as_str),
        Some("EdDSA")
    );
    assert_eq!(oidc_header.get("typ").and_then(Value::as_str), Some("JWT"));
    assert_eq!(
        oidc_claims.get("aud").and_then(Value::as_str),
        Some("kiln-deploy")
    );
    assert_eq!(
        oidc_claims.get("candidate_id").and_then(Value::as_str),
        Some("cand-oidc-1")
    );

    // Issue a UCAN JWT with attenuated capabilities and verify strictly.
    let ucan_res = service.handle(
        LOOPBACK_IP,
        &req(
            "POST",
            "/v1/workload-identity/token",
            Some(json!({
                "audience": "nix-cache",
                "format": "ucan",
                "repository": "OnixResearch/kiln",
                "revision": "fedcba9876543210",
                "branch": "main",
                "candidate_id": "cand-ucan-2",
                "is_pull_request": false,
                "actor": "aspen1",
                "requested_capabilities": [
                    { "with": "kiln://cache/onix", "can": "nar/upload" }
                ]
            })),
            None,
        )?,
    );
    assert_eq!(ucan_res.status, 200, "{}", ucan_res.body);
    let ucan_token = ucan_res
        .body
        .get("token")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing ucan token".to_owned())?;
    let (ucan_header, ucan_claims) = verify_jwt_against_jwks(ucan_token, &jwks.body)?;
    assert_eq!(
        ucan_header.get("typ").and_then(Value::as_str),
        Some("ucan+jwt")
    );
    assert_eq!(
        ucan_claims.get("ucan_version").and_then(Value::as_str),
        Some("0.10.0")
    );
    assert_eq!(
        ucan_claims.pointer("/att/0/can").and_then(Value::as_str),
        Some("nar/upload")
    );

    // Negative: unauthorized audience is refused with 403.
    let bad_aud = service.handle(
        LOOPBACK_IP,
        &req(
            "POST",
            "/v1/workload-identity/token",
            Some(json!({
                "audience": "rogue-audience",
                "repository": "OnixResearch/kiln",
                "revision": "abc123",
                "branch": "main",
                "candidate_id": "cand-bad-aud"
            })),
            None,
        )?,
    );
    assert_eq!(bad_aud.status, 403, "{}", bad_aud.body);
    assert_eq!(
        bad_aud.body.get("code").and_then(Value::as_str),
        Some("workload_identity_audience")
    );

    // Negative: pull request issuance is refused by default policy with 403.
    let pr_denied = service.handle(
        LOOPBACK_IP,
        &req(
            "POST",
            "/v1/workload-identity/token",
            Some(json!({
                "audience": "kiln-deploy",
                "repository": "OnixResearch/kiln",
                "revision": "abc123",
                "branch": "pr-42",
                "candidate_id": "cand-pr-42",
                "is_pull_request": true
            })),
            None,
        )?,
    );
    assert_eq!(pr_denied.status, 403, "{}", pr_denied.body);
    assert_eq!(
        pr_denied.body.get("code").and_then(Value::as_str),
        Some("workload_identity_pr_denied")
    );

    Ok(())
}

#[test]
fn api_token_lifecycle_redaction_remote_bearer_auth_and_revocation() -> Result<(), String> {
    let (_dir, service) = test_service()?;

    // Remote non-tailnet IP without Bearer token is refused with 403 fleet_peer.
    let no_auth = service.handle(REMOTE_IP, &req("GET", "/v1/health", None, None)?);
    assert_eq!(no_auth.status, 403, "{}", no_auth.body);
    assert_eq!(
        no_auth.body.get("code").and_then(Value::as_str),
        Some("fleet_peer")
    );

    // Create an admin token and a read_only token from loopback operator.
    let created_admin = service.handle(
        LOOPBACK_IP,
        &req(
            "POST",
            "/v1/tokens",
            Some(json!({
                "label": "ci-deployer",
                "owner": "alice",
                "role": "admin",
                "allowed_repos": ["OnixResearch/*"],
                "ttl_secs": 3600
            })),
            None,
        )?,
    );
    assert_eq!(created_admin.status, 201, "{}", created_admin.body);
    let admin_plaintext = created_admin
        .body
        .get("token")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing admin plaintext token".to_owned())?
        .to_owned();
    assert!(admin_plaintext.starts_with("kiln_"));
    assert_eq!(admin_plaintext.len(), 5 + 48);
    // digest_blake3 must NEVER be exposed in create response.
    assert!(
        created_admin
            .body
            .pointer("/record/digest_blake3")
            .is_none(),
        "digest_blake3 leaked in POST /v1/tokens: {}",
        created_admin.body
    );
    let admin_token_id = created_admin
        .body
        .pointer("/record/token_id")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing token_id".to_owned())?
        .to_owned();

    let created_ro = service.handle(
        LOOPBACK_IP,
        &req(
            "POST",
            "/v1/tokens",
            Some(json!({
                "label": "observer-laptop",
                "owner": "bob",
                "role": "read_only",
                "allowed_repos": ["*"],
                "ttl_secs": 3600
            })),
            None,
        )?,
    );
    assert_eq!(created_ro.status, 201, "{}", created_ro.body);
    let ro_plaintext = created_ro
        .body
        .get("token")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing read_only plaintext token".to_owned())?
        .to_owned();

    // GET /v1/tokens lists tokens with digest_blake3 omitted.
    let listed = service.handle(LOOPBACK_IP, &req("GET", "/v1/tokens", None, None)?);
    assert_eq!(listed.status, 200, "{}", listed.body);
    let tokens = listed
        .body
        .get("tokens")
        .and_then(Value::as_array)
        .ok_or_else(|| "missing tokens array".to_owned())?;
    assert_eq!(tokens.len(), 2);
    for entry in tokens {
        assert!(
            entry.get("digest_blake3").is_none(),
            "digest_blake3 leaked in GET /v1/tokens: {entry}"
        );
    }

    // Authenticate from non-tailnet IP 203.0.113.10 using Bearer admin token.
    let admin_auth = format!("Bearer {admin_plaintext}");
    let remote_health = service.handle(
        REMOTE_IP,
        &req("GET", "/v1/health", None, Some(&admin_auth))?,
    );
    assert_eq!(remote_health.status, 200, "{}", remote_health.body);
    assert_eq!(
        remote_health.body.get("peer").and_then(Value::as_str),
        Some("token:alice")
    );

    // ReadOnly Bearer token can GET /v1/health, but is refused on POST /v1/tokens (ManageTokens).
    let ro_auth = format!("Bearer {ro_plaintext}");
    let ro_health = service.handle(REMOTE_IP, &req("GET", "/v1/health", None, Some(&ro_auth))?);
    assert_eq!(ro_health.status, 200, "{}", ro_health.body);
    let ro_forbidden = service.handle(
        REMOTE_IP,
        &req(
            "POST",
            "/v1/tokens",
            Some(json!({ "label": "escalate", "owner": "bob", "role": "admin" })),
            Some(&ro_auth),
        )?,
    );
    assert_eq!(ro_forbidden.status, 403, "{}", ro_forbidden.body);
    assert_eq!(
        ro_forbidden.body.get("code").and_then(Value::as_str),
        Some("fleet_token")
    );

    // Revoke the admin token via remote Bearer auth itself!
    let revoke_path = format!("/v1/tokens/{admin_token_id}/revoke");
    let revoked = service.handle(
        REMOTE_IP,
        &req("POST", &revoke_path, Some(json!({})), Some(&admin_auth))?,
    );
    assert_eq!(revoked.status, 200, "{}", revoked.body);
    assert!(
        revoked
            .body
            .pointer("/token/revoked_at_ms")
            .and_then(Value::as_u64)
            == Some(FIXED_NOW_MS)
    );
    assert!(revoked.body.pointer("/token/digest_blake3").is_none());

    // Revoked token is immediately refused with 401 fleet_token_revoked.
    let after_revoke = service.handle(
        REMOTE_IP,
        &req("GET", "/v1/health", None, Some(&admin_auth))?,
    );
    assert_eq!(after_revoke.status, 401, "{}", after_revoke.body);
    assert_eq!(
        after_revoke.body.get("code").and_then(Value::as_str),
        Some("fleet_token_revoked")
    );

    // Double revoke returns 409 Conflict; unknown token returns 404 Not Found.
    let double_revoke = service.handle(LOOPBACK_IP, &req("POST", &revoke_path, None, None)?);
    assert_eq!(double_revoke.status, 409, "{}", double_revoke.body);
    assert_eq!(
        double_revoke.body.get("code").and_then(Value::as_str),
        Some("fleet_token_already_revoked")
    );

    let missing_revoke = service.handle(
        LOOPBACK_IP,
        &req("POST", "/v1/tokens/nonexistent-id/revoke", None, None)?,
    );
    assert_eq!(missing_revoke.status, 404, "{}", missing_revoke.body);

    Ok(())
}

#[test]
fn pr_approval_create_toctou_refusal_role_check_and_approve() -> Result<(), String> {
    let (_dir, service) = test_service()?;

    // Missing approval without creation fields returns 404.
    let missing = service.route(
        COORDINATOR,
        &req(
            "POST",
            "/v1/approvals/does-not-exist/approve",
            Some(json!({ "expected_candidate_id": "cand-1", "approve": true })),
            None,
        )?,
        FIXED_NOW_MS,
    );
    assert_eq!(missing.status, 404, "{}", missing.body);

    // Create a pending PR approval bound to exact candidate_id.
    let created = service.route(
        COORDINATOR,
        &req(
            "POST",
            "/v1/approvals/new/approve",
            Some(json!({
                "repository": "OnixResearch/kiln",
                "pull_request_number": 99,
                "candidate_id": "cand-pr-99-v1",
                "revision": "1111222233334444",
                "author": "external-contributor",
                "association": "first_time_contributor"
            })),
            None,
        )?,
        FIXED_NOW_MS,
    );
    assert_eq!(created.status, 201, "{}", created.body);
    assert_eq!(
        created
            .body
            .pointer("/approval/status")
            .and_then(Value::as_str),
        Some("pending")
    );
    let approval_id = created
        .body
        .pointer("/approval/approval_id")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing approval_id".to_owned())?
        .to_owned();

    // GET /v1/approvals lists the pending record.
    let listed = service.route(
        COORDINATOR,
        &req("GET", "/v1/approvals", None, None)?,
        FIXED_NOW_MS,
    );
    assert_eq!(listed.status, 200, "{}", listed.body);
    let approvals = listed
        .body
        .get("approvals")
        .and_then(Value::as_array)
        .ok_or_else(|| "missing approvals array".to_owned())?;
    assert_eq!(approvals.len(), 1);

    let approve_path = format!("/v1/approvals/{approval_id}/approve");

    // Negative: non-operator peer is refused with 403.
    let non_op = service.route(
        PEER,
        &req(
            "POST",
            &approve_path,
            Some(json!({
                "expected_candidate_id": "cand-pr-99-v1",
                "approve": true
            })),
            None,
        )?,
        FIXED_NOW_MS + 10,
    );
    assert_eq!(non_op.status, 403, "{}", non_op.body);
    assert_eq!(
        non_op.body.get("code").and_then(Value::as_str),
        Some("fleet_pr_approval_forbidden")
    );

    // Negative: TOCTOU candidate mismatch returns 409 Conflict without mutating status.
    let mismatch = service.route(
        COORDINATOR,
        &req(
            "POST",
            &approve_path,
            Some(json!({
                "expected_candidate_id": "cand-pr-99-v2-force-pushed",
                "approve": true,
                "reason": "stale review"
            })),
            None,
        )?,
        FIXED_NOW_MS + 20,
    );
    assert_eq!(mismatch.status, 409, "{}", mismatch.body);
    assert_eq!(
        mismatch.body.get("code").and_then(Value::as_str),
        Some("fleet_pr_approval_candidate_mismatch")
    );

    // Positive: exact candidate match approves the PR candidate.
    let approved = service.route(
        COORDINATOR,
        &req(
            "POST",
            &approve_path,
            Some(json!({
                "expected_candidate_id": "cand-pr-99-v1",
                "approve": true,
                "reason": "verified clean diff"
            })),
            None,
        )?,
        FIXED_NOW_MS + 30,
    );
    assert_eq!(approved.status, 200, "{}", approved.body);
    assert_eq!(
        approved
            .body
            .pointer("/approval/status")
            .and_then(Value::as_str),
        Some("approved")
    );
    assert_eq!(
        approved
            .body
            .pointer("/approval/decided_by")
            .and_then(Value::as_str),
        Some(COORDINATOR)
    );

    // Negative: re-deciding an already-decided record returns 409 Conflict.
    let repeat = service.route(
        COORDINATOR,
        &req(
            "POST",
            &approve_path,
            Some(json!({
                "expected_candidate_id": "cand-pr-99-v1",
                "approve": false
            })),
            None,
        )?,
        FIXED_NOW_MS + 40,
    );
    assert_eq!(repeat.status, 409, "{}", repeat.body);
    assert_eq!(
        repeat.body.get("code").and_then(Value::as_str),
        Some("fleet_pr_approval_already_decided")
    );

    Ok(())
}

#[test]
fn remediate_plan_handles_enqueue_cooldown_and_escalation() -> Result<(), String> {
    let (_dir, service) = test_service()?;

    let report = json!({
        "repository": "OnixResearch/kiln",
        "branch": "main",
        "revision": "aaaabbbbccccdddd",
        "candidate_id": "cand-rem-1",
        "source": {
            "kind": "nix_build",
            "attr_path": "packages.x86_64-linux.kiln-fleet",
            "drv_path": null
        },
        "error_summary": "error[E0308]: mismatched types in api.rs",
        "log_tail": "line 1\nline 2",
        "eval_warnings": [],
        "reported_ms": FIXED_NOW_MS
    });

    // 1. Fresh failure on main -> enqueue_repair_work.
    let first = service.route(
        COORDINATOR,
        &req(
            "POST",
            "/v1/remediate/plan",
            Some(json!({ "report": report })),
            None,
        )?,
        FIXED_NOW_MS,
    );
    assert_eq!(first.status, 200, "{}", first.body);
    let fingerprint = first
        .body
        .get("fingerprint")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing fingerprint".to_owned())?
        .to_owned();
    assert_eq!(
        first
            .body
            .pointer("/decision/outcome")
            .and_then(Value::as_str),
        Some("enqueue_repair_work")
    );
    assert_eq!(
        first
            .body
            .pointer("/decision/attempt_number")
            .and_then(Value::as_u64),
        Some(1)
    );

    // 2. Recent prior attempt within cooldown -> defer_cooldown.
    let cooldown = service.route(
        COORDINATOR,
        &req(
            "POST",
            "/v1/remediate/plan",
            Some(json!({
                "report": report,
                "history": [
                    {
                        "fingerprint": fingerprint,
                        "candidate_id": "cand-rem-0",
                        "attempt_number": 1,
                        "started_ms": FIXED_NOW_MS - 60_000,
                        "active": false
                    }
                ]
            })),
            None,
        )?,
        FIXED_NOW_MS,
    );
    assert_eq!(cooldown.status, 200, "{}", cooldown.body);
    assert_eq!(
        cooldown
            .body
            .pointer("/decision/outcome")
            .and_then(Value::as_str),
        Some("defer_cooldown")
    );
    assert_eq!(
        cooldown
            .body
            .pointer("/decision/retry_after_ms")
            .and_then(Value::as_u64),
        Some(240_000)
    );

    // 3. Exhausted attempt budget (3/3) -> escalate_operator.
    let exhausted = service.route(
        COORDINATOR,
        &req(
            "POST",
            "/v1/remediate/plan",
            Some(json!({
                "report": report,
                "history": [
                    {
                        "fingerprint": fingerprint,
                        "candidate_id": "cand-1",
                        "attempt_number": 1,
                        "started_ms": FIXED_NOW_MS - 900_000,
                        "active": false
                    },
                    {
                        "fingerprint": fingerprint,
                        "candidate_id": "cand-2",
                        "attempt_number": 2,
                        "started_ms": FIXED_NOW_MS - 600_000,
                        "active": false
                    },
                    {
                        "fingerprint": fingerprint,
                        "candidate_id": "cand-3",
                        "attempt_number": 3,
                        "started_ms": FIXED_NOW_MS - 400_000,
                        "active": false
                    }
                ]
            })),
            None,
        )?,
        FIXED_NOW_MS,
    );
    assert_eq!(exhausted.status, 200, "{}", exhausted.body);
    assert_eq!(
        exhausted
            .body
            .pointer("/decision/outcome")
            .and_then(Value::as_str),
        Some("escalate_operator")
    );
    assert_eq!(
        exhausted
            .body
            .pointer("/decision/attempts_exhausted")
            .and_then(Value::as_u64),
        Some(3)
    );

    Ok(())
}

#[test]
fn workload_identity_jwks_persists_across_service_restart_and_key_rotation() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    write_enrollment(dir.path()).map_err(|error| error.to_string())?;
    let build_service = || -> Result<Service, String> {
        let document = config(dir.path(), &FAKE_TAILSCALE);
        let bytes = serde_json::to_vec(&document).map_err(|error| error.to_string())?;
        let fleet_config = FleetConfig::from_json(&bytes)?;
        let mut service = Service::new(fleet_config)?;
        service.clock = fixed_clock;
        Ok(service)
    };

    let service_v1 = build_service()?;
    let jwks_v1 = service_v1.handle(
        REMOTE_IP,
        &req("GET", "/.well-known/jwks.json", None, None)?,
    );
    assert_eq!(jwks_v1.status, 200, "{}", jwks_v1.body);
    let kid_v1 = jwks_v1
        .body
        .pointer("/keys/0/kid")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing initial kid".to_owned())?
        .to_owned();

    let token_before_restart = service_v1.handle(
        LOOPBACK_IP,
        &req(
            "POST",
            "/v1/workload-identity/token",
            Some(json!({
                "audience": "kiln-deploy",
                "format": "oidc_jwt",
                "repository": "OnixResearch/kiln",
                "revision": "1234567890abcdef",
                "branch": "main",
                "candidate_id": "cand-persist-1",
                "is_pull_request": false,
                "actor": "aspen3"
            })),
            None,
        )?,
    );
    assert_eq!(
        token_before_restart.status, 200,
        "{}",
        token_before_restart.body
    );
    let jwt_before_restart = token_before_restart
        .body
        .get("token")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing jwt before restart".to_owned())?
        .to_owned();
    drop(service_v1);

    // Recreate Service against the same store directory: kid and JWKS survive restart!
    let service_v2 = build_service()?;
    let jwks_v2 = service_v2.handle(
        REMOTE_IP,
        &req("GET", "/.well-known/jwks.json", None, None)?,
    );
    assert_eq!(jwks_v2.status, 200, "{}", jwks_v2.body);
    assert_eq!(
        jwks_v2.body.pointer("/keys/0/kid").and_then(Value::as_str),
        Some(kid_v1.as_str())
    );
    let _ = verify_jwt_against_jwks(&jwt_before_restart, &jwks_v2.body)?;

    // Rotate key on live Service: old token still verifies strictly while new token signs under new kid.
    let rotated_kid = service_v2.rotate_workload_identity_key()?;
    assert_ne!(rotated_kid, kid_v1);
    let jwks_rotated = service_v2.handle(
        REMOTE_IP,
        &req("GET", "/.well-known/jwks.json", None, None)?,
    );
    assert_eq!(jwks_rotated.status, 200, "{}", jwks_rotated.body);
    assert_eq!(
        jwks_rotated
            .body
            .get("keys")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(2)
    );
    let _ = verify_jwt_against_jwks(&jwt_before_restart, &jwks_rotated.body)?;

    let token_after_rotate = service_v2.handle(
        LOOPBACK_IP,
        &req(
            "POST",
            "/v1/workload-identity/token",
            Some(json!({
                "audience": "kiln-deploy",
                "format": "oidc_jwt",
                "repository": "OnixResearch/kiln",
                "revision": "1234567890abcdef",
                "branch": "main",
                "candidate_id": "cand-persist-2",
                "is_pull_request": false,
                "actor": "aspen3"
            })),
            None,
        )?,
    );
    assert_eq!(
        token_after_rotate.status, 200,
        "{}",
        token_after_rotate.body
    );
    let jwt_after_rotate = token_after_rotate
        .body
        .get("token")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing jwt after rotate".to_owned())?
        .to_owned();
    let (rotated_header, _) = verify_jwt_against_jwks(&jwt_after_rotate, &jwks_rotated.body)?;
    assert_eq!(
        rotated_header.get("kid").and_then(Value::as_str),
        Some(rotated_kid.as_str())
    );

    Ok(())
}

#[test]
fn report_machine_status_degraded_attaches_remediation_plan() -> Result<(), String> {
    let (_dir, service) = test_service()?;

    // Healthy status report preserves existing response keys and omits remediation.
    let healthy = service.route(
        COORDINATOR,
        &req(
            "POST",
            "/v1/machines/aspen3/status",
            Some(json!({
                "observed_rev": "rev-healthy-1",
                "observed_generation": 1,
                "conditions": [{
                    "kind": "ready",
                    "status": "true",
                    "observed_generation": 1,
                    "reason": "all units active",
                    "updated_ms": FIXED_NOW_MS
                }]
            })),
            None,
        )?,
        FIXED_NOW_MS,
    );
    assert_eq!(healthy.status, 200, "{}", healthy.body);
    assert!(healthy.body.get("report").is_some());
    assert!(healthy.body.get("rv").is_some());
    assert!(healthy.body.get("remediation").is_none());

    // Degraded=True triggers automatic deploy-guard remediation planning.
    let degraded = service.route(
        COORDINATOR,
        &req(
            "POST",
            "/v1/machines/aspen3/status",
            Some(json!({
                "observed_rev": "rev-broken-2",
                "observed_generation": 2,
                "conditions": [{
                    "kind": "degraded",
                    "status": "true",
                    "observed_generation": 2,
                    "reason": "systemd unit kiln-fleet.service failed health check",
                    "updated_ms": FIXED_NOW_MS + 10
                }]
            })),
            None,
        )?,
        FIXED_NOW_MS + 10,
    );
    assert_eq!(degraded.status, 200, "{}", degraded.body);
    assert!(degraded.body.get("report").is_some());
    assert!(degraded.body.get("rv").is_some());
    let degraded_fp = degraded
        .body
        .pointer("/remediation/fingerprint")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing remediation fingerprint: {}", degraded.body))?;
    assert!(!degraded_fp.is_empty());
    let degraded_outcome = degraded
        .body
        .pointer("/remediation/decision/outcome")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing remediation outcome: {}", degraded.body))?;
    assert!(
        matches!(
            degraded_outcome,
            "enqueue_repair_work" | "escalate_operator"
        ),
        "unexpected remediation outcome: {degraded_outcome}"
    );
    assert_eq!(
        degraded
            .body
            .pointer("/remediation/decision/priority_label")
            .and_then(Value::as_str),
        Some("urgent")
    );

    // SmokePassed=False also triggers deploy-guard remediation planning.
    let smoke_failed = service.route(
        COORDINATOR,
        &req(
            "POST",
            "/v1/machines/aspen3/status",
            Some(json!({
                "observed_rev": "rev-broken-3",
                "observed_generation": 3,
                "conditions": [{
                    "kind": "smoke_passed",
                    "status": "false",
                    "observed_generation": 3,
                    "reason": "nix smoke check returned exit code 1",
                    "updated_ms": FIXED_NOW_MS + 20
                }]
            })),
            None,
        )?,
        FIXED_NOW_MS + 20,
    );
    assert_eq!(smoke_failed.status, 200, "{}", smoke_failed.body);
    assert!(
        smoke_failed
            .body
            .pointer("/remediation/fingerprint")
            .and_then(Value::as_str)
            .is_some_and(|fp| !fp.is_empty())
    );
    assert_eq!(
        smoke_failed
            .body
            .pointer("/remediation/decision/outcome")
            .and_then(Value::as_str),
        Some("enqueue_repair_work")
    );

    Ok(())
}
