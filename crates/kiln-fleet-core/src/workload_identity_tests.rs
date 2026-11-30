use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use revocation_view_core::{AuthenticityObservation, CompletenessObservation, RevocationSnapshot};

use super::super::admission::admit_revocation_snapshot;
use super::*;

fn sample_policy() -> WorkloadIdentityPolicy {
    WorkloadIdentityPolicy {
        issuer_url: String::from("https://kiln.onix.example"),
        allowed_audiences: vec![
            String::from("https://vault.onix.example"),
            String::from("did:web:executor.onix.example"),
        ],
        default_ttl_secs: DEFAULT_WORKLOAD_TOKEN_TTL_SECS,
        max_ttl_secs: MAX_WORKLOAD_TOKEN_TTL_SECS,
        allow_pr_issuance: false,
    }
}

fn sample_oidc_request() -> WorkloadTokenRequest {
    WorkloadTokenRequest {
        audience: String::from("https://vault.onix.example"),
        format: WorkloadTokenFormat::OidcJwt,
        repository: String::from("OnixResearch/kiln"),
        revision: String::from("0123456789abcdef0123456789abcdef01234567"),
        branch: String::from("main"),
        candidate_id: String::from("cand-9f8e7d6c5b4a"),
        attempt_id: Some(String::from("attempt-42")),
        fence: Some(1436),
        is_pull_request: false,
        actor: String::from("aspen3-worker"),
        requested_ttl_secs: None,
        requested_capabilities: Vec::new(),
    }
}

fn sample_ucan_request() -> WorkloadTokenRequest {
    let mut req = sample_oidc_request();
    req.audience = String::from("did:web:executor.onix.example");
    req.format = WorkloadTokenFormat::Ucan;
    req.requested_ttl_secs = Some(120);
    req.requested_capabilities = vec![
        UcanCapability {
            with: String::from("kiln:repo:OnixResearch/kiln"),
            can: String::from("nix/build"),
        },
        UcanCapability {
            with: String::from("kiln:cache:onix-prod"),
            can: String::from("nar/read"),
        },
    ];
    req
}

fn decode_b64url_sextet(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'-' => Some(62),
        b'_' => Some(63),
        _ => None,
    }
}

fn base64url_decode_for_test(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    if bytes.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::new();
    for chunk in bytes.chunks(4) {
        let s0 = decode_b64url_sextet(*chunk.first()?)?;
        let s1 = decode_b64url_sextet(*chunk.get(1)?)?;
        out.push((s0 << 2) | (s1 >> 4));
        if let Some(&b2) = chunk.get(2) {
            let s2 = decode_b64url_sextet(b2)?;
            out.push((s1 << 4) | (s2 >> 2));
            if let Some(&b3) = chunk.get(3) {
                let s3 = decode_b64url_sextet(b3)?;
                out.push((s2 << 6) | s3);
            }
        }
    }
    Some(out)
}

fn active_revocation_snapshot(revoked: &[&str]) -> RevocationSnapshot {
    admit_revocation_snapshot(
        "kiln-workload-revocations",
        7,
        1_700_000_050,
        1_700_000_000,
        1_700_003_600,
        CompletenessObservation::Complete,
        AuthenticityObservation::Verified,
        revoked,
        64,
        1,
    )
    .unwrap_or_else(|err| unreachable!("{err:?}"))
}

#[test]
fn base64url_encode_matches_rfc4648_vectors_and_urlsafe_alphabet() {
    let vectors: [(&[u8], &str); 10] = [
        (b"", ""),
        (b"f", "Zg"),
        (b"fo", "Zm8"),
        (b"foo", "Zm9v"),
        (b"foob", "Zm9vYg"),
        (b"fooba", "Zm9vYmE"),
        (b"foobar", "Zm9vYmFy"),
        (&[0xfb], "-w"),
        (&[0xff], "_w"),
        (&[0xfb, 0xff, 0xbf], "-_-_"),
    ];
    for (raw, expected) in vectors {
        let encoded = base64url_encode(raw);
        assert_eq!(encoded, expected);
        assert!(!encoded.contains('='));
        assert!(!encoded.contains('+'));
        assert!(!encoded.contains('/'));
        let decoded = base64url_decode_for_test(&encoded)
            .unwrap_or_else(|| unreachable!("encoded vector must decode"));
        assert_eq!(decoded, raw);
    }
}

#[test]
fn prepares_valid_oidc_jwt_with_exact_claims_and_header() {
    let policy = sample_policy();
    let req = sample_oidc_request();
    let now_ms = 1_700_001_000_500;

    let prepared = prepare_workload_token(&policy, &req, now_ms, "ed25519-key-2026", None)
        .unwrap_or_else(|err| unreachable!("{err:?}"));

    assert_eq!(prepared.claims.iss, "https://kiln.onix.example");
    assert_eq!(prepared.claims.aud, "https://vault.onix.example");
    assert_eq!(
        prepared.claims.sub,
        "repo:OnixResearch/kiln:branch:main:candidate:cand-9f8e7d6c5b4a:actor:aspen3-worker"
    );
    assert_eq!(prepared.claims.iat, 1_700_001_000);
    assert_eq!(prepared.claims.nbf, 1_700_001_000);
    assert_eq!(
        prepared.claims.exp,
        1_700_001_000 + DEFAULT_WORKLOAD_TOKEN_TTL_SECS
    );
    assert_eq!(
        prepared.expires_ms,
        now_ms + DEFAULT_WORKLOAD_TOKEN_TTL_SECS * 1_000
    );
    assert_eq!(prepared.claims.jti, prepared.jti);
    assert_eq!(prepared.jti.len(), 64);
    assert_eq!(prepared.claims.repository, req.repository);
    assert_eq!(prepared.claims.revision, req.revision);
    assert_eq!(prepared.claims.branch, req.branch);
    assert_eq!(prepared.claims.candidate_id, req.candidate_id);
    assert_eq!(prepared.claims.attempt_id, req.attempt_id);
    assert_eq!(prepared.claims.fence, req.fence);
    assert_eq!(prepared.claims.actor, req.actor);
    assert!(!prepared.claims.is_pull_request);
    assert_eq!(prepared.claims.ucan_version, None);
    assert!(prepared.claims.att.is_empty());
    assert_eq!(
        prepared.signing_input,
        format!("{}.{}", prepared.protected_header_b64, prepared.payload_b64)
    );

    let header_bytes = base64url_decode_for_test(&prepared.protected_header_b64)
        .unwrap_or_else(|| unreachable!("header must decode"));
    let header_json: serde_json::Value =
        serde_json::from_slice(&header_bytes).unwrap_or_else(|err| unreachable!("{err:?}"));
    assert_eq!(header_json.get("alg"), Some(&serde_json::json!("EdDSA")));
    assert_eq!(header_json.get("typ"), Some(&serde_json::json!("JWT")));
    assert_eq!(
        header_json.get("kid"),
        Some(&serde_json::json!("ed25519-key-2026"))
    );

    let payload_bytes = base64url_decode_for_test(&prepared.payload_b64)
        .unwrap_or_else(|| unreachable!("payload must decode"));
    let decoded_claims: WorkloadTokenClaims =
        serde_json::from_slice(&payload_bytes).unwrap_or_else(|err| unreachable!("{err:?}"));
    assert_eq!(decoded_claims, prepared.claims);
}

#[test]
fn prepares_valid_ucan_token_and_enforces_capability_bounds() {
    let policy = sample_policy();
    let req = sample_ucan_request();
    let now_ms = 1_700_001_000_000;

    let prepared = prepare_workload_token(&policy, &req, now_ms, "ucan-key-1", None)
        .unwrap_or_else(|err| unreachable!("{err:?}"));

    assert_eq!(
        prepared.claims.ucan_version.as_deref(),
        Some(UCAN_SPEC_VERSION)
    );
    assert_eq!(prepared.claims.att, req.requested_capabilities);
    assert_eq!(prepared.claims.exp, 1_700_001_000 + 120);
    assert_eq!(prepared.expires_ms, now_ms + 120_000);

    let header_bytes = base64url_decode_for_test(&prepared.protected_header_b64)
        .unwrap_or_else(|| unreachable!("header must decode"));
    let header_json: serde_json::Value =
        serde_json::from_slice(&header_bytes).unwrap_or_else(|err| unreachable!("{err:?}"));
    assert_eq!(header_json.get("alg"), Some(&serde_json::json!("EdDSA")));
    assert_eq!(header_json.get("typ"), Some(&serde_json::json!("ucan+jwt")));
    assert_eq!(
        header_json.get("kid"),
        Some(&serde_json::json!("ucan-key-1"))
    );

    // Negative: UCAN format with zero capabilities fails closed.
    let mut empty_caps = req.clone();
    empty_caps.requested_capabilities.clear();
    let err = prepare_workload_token(&policy, &empty_caps, now_ms, "ucan-key-1", None)
        .err()
        .unwrap_or_else(|| unreachable!("empty UCAN capabilities must fail"));
    assert_eq!(err.code, "workload_identity_ucan_capabilities");

    // Negative: UCAN format exceeding MAX_UCAN_CAPABILITIES fails closed.
    let mut too_many_caps = req.clone();
    too_many_caps.requested_capabilities = (0..=MAX_UCAN_CAPABILITIES)
        .map(|idx| UcanCapability {
            with: format!("kiln:resource:{idx}"),
            can: String::from("read"),
        })
        .collect();
    let err = prepare_workload_token(&policy, &too_many_caps, now_ms, "ucan-key-1", None)
        .err()
        .unwrap_or_else(|| unreachable!("excessive UCAN capabilities must fail"));
    assert_eq!(err.code, "workload_identity_ucan_capabilities");

    // Negative: UCAN capability with empty `with` or `can` fails closed.
    let mut bad_cap = req;
    bad_cap.requested_capabilities = vec![UcanCapability {
        with: String::new(),
        can: String::from("read"),
    }];
    let err = prepare_workload_token(&policy, &bad_cap, now_ms, "ucan-key-1", None)
        .err()
        .unwrap_or_else(|| unreachable!("empty capability resource must fail"));
    assert_eq!(err.code, "workload_identity_input");
}

#[test]
fn jti_and_claims_bind_exact_candidate_identity_deterministically() {
    let policy = sample_policy();
    let base = sample_oidc_request();
    let now_ms = 1_700_001_000_000;

    let first = prepare_workload_token(&policy, &base, now_ms, "kid-1", None)
        .unwrap_or_else(|err| unreachable!("{err:?}"));
    let second = prepare_workload_token(&policy, &base, now_ms, "kid-1", None)
        .unwrap_or_else(|err| unreachable!("{err:?}"));
    assert_eq!(first, second);

    let mut diff_rev = base.clone();
    diff_rev.revision = String::from("fedcba9876543210fedcba9876543210fedcba98");
    let p_rev = prepare_workload_token(&policy, &diff_rev, now_ms, "kid-1", None)
        .unwrap_or_else(|err| unreachable!("{err:?}"));
    assert_ne!(p_rev.jti, first.jti);

    let mut diff_candidate = base.clone();
    diff_candidate.candidate_id = String::from("cand-other");
    let p_cand = prepare_workload_token(&policy, &diff_candidate, now_ms, "kid-1", None)
        .unwrap_or_else(|err| unreachable!("{err:?}"));
    assert_ne!(p_cand.jti, first.jti);

    let mut diff_fence = base.clone();
    diff_fence.fence = Some(1437);
    let p_fence = prepare_workload_token(&policy, &diff_fence, now_ms, "kid-1", None)
        .unwrap_or_else(|err| unreachable!("{err:?}"));
    assert_ne!(p_fence.jti, first.jti);

    let mut no_attempt = base.clone();
    no_attempt.attempt_id = None;
    let p_no_attempt = prepare_workload_token(&policy, &no_attempt, now_ms, "kid-1", None)
        .unwrap_or_else(|err| unreachable!("{err:?}"));
    assert_ne!(p_no_attempt.jti, first.jti);

    let p_later = prepare_workload_token(&policy, &base, now_ms + 1_000, "kid-1", None)
        .unwrap_or_else(|err| unreachable!("{err:?}"));
    assert_ne!(p_later.jti, first.jti);
}

#[test]
fn refuses_unauthorized_or_invalid_audience_allowlist() {
    let mut policy = sample_policy();
    let mut req = sample_oidc_request();
    let now_ms = 1_700_001_000_000;

    req.audience = String::from("https://untrusted.example");
    let err = prepare_workload_token(&policy, &req, now_ms, "kid-1", None)
        .err()
        .unwrap_or_else(|| unreachable!("unlisted audience must fail"));
    assert_eq!(err.code, "workload_identity_audience");

    // Empty allowlist fails closed.
    policy.allowed_audiences.clear();
    req.audience = String::from("https://vault.onix.example");
    let err = prepare_workload_token(&policy, &req, now_ms, "kid-1", None)
        .err()
        .unwrap_or_else(|| unreachable!("empty allowlist must fail"));
    assert_eq!(err.code, "workload_identity_audience");

    // Oversized allowlist fails closed.
    policy.allowed_audiences = (0..=MAX_AUDIENCE_ALLOWLIST)
        .map(|idx| format!("https://aud-{idx}.example"))
        .collect();
    req.audience = String::from("https://aud-0.example");
    let err = prepare_workload_token(&policy, &req, now_ms, "kid-1", None)
        .err()
        .unwrap_or_else(|| unreachable!("oversized allowlist must fail"));
    assert_eq!(err.code, "workload_identity_policy");
}

#[test]
fn denies_pull_request_issuance_by_default_and_allows_when_enabled() {
    let mut policy = sample_policy();
    let mut req = sample_oidc_request();
    req.is_pull_request = true;
    let now_ms = 1_700_001_000_000;

    let err = prepare_workload_token(&policy, &req, now_ms, "kid-1", None)
        .err()
        .unwrap_or_else(|| unreachable!("PR issuance must be denied by default"));
    assert_eq!(err.code, "workload_identity_pr_denied");

    policy.allow_pr_issuance = true;
    let prepared = prepare_workload_token(&policy, &req, now_ms, "kid-1", None)
        .unwrap_or_else(|err| unreachable!("{err:?}"));
    assert!(prepared.claims.is_pull_request);
}

#[test]
fn refuses_ttl_outside_policy_and_global_bounds() {
    let mut policy = sample_policy();
    let mut req = sample_oidc_request();
    let now_ms = 1_700_001_000_000;

    // Below minimum TTL.
    req.requested_ttl_secs = Some(MIN_WORKLOAD_TOKEN_TTL_SECS - 1);
    let err = prepare_workload_token(&policy, &req, now_ms, "kid-1", None)
        .err()
        .unwrap_or_else(|| unreachable!("sub-minimum TTL must fail"));
    assert_eq!(err.code, "workload_identity_ttl");

    // Above policy max TTL.
    policy.max_ttl_secs = 120;
    req.requested_ttl_secs = Some(121);
    let err = prepare_workload_token(&policy, &req, now_ms, "kid-1", None)
        .err()
        .unwrap_or_else(|| unreachable!("above policy max TTL must fail"));
    assert_eq!(err.code, "workload_identity_ttl");

    // Within clamped policy max TTL succeeds even if default_ttl_secs > max_ttl_secs.
    req.requested_ttl_secs = Some(MIN_WORKLOAD_TOKEN_TTL_SECS);
    assert!(prepare_workload_token(&policy, &req, now_ms, "kid-1", None).is_ok());

    // Above global MAX_WORKLOAD_TOKEN_TTL_SECS even when policy.max_ttl_secs is higher.
    policy.max_ttl_secs = 3_600;
    req.requested_ttl_secs = Some(MAX_WORKLOAD_TOKEN_TTL_SECS + 1);
    let err = prepare_workload_token(&policy, &req, now_ms, "kid-1", None)
        .err()
        .unwrap_or_else(|| unreachable!("above hard max TTL must fail"));
    assert_eq!(err.code, "workload_identity_ttl");

    // Policy max below global minimum fails closed.
    policy.max_ttl_secs = MIN_WORKLOAD_TOKEN_TTL_SECS - 1;
    req.requested_ttl_secs = Some(MIN_WORKLOAD_TOKEN_TTL_SECS);
    let err = prepare_workload_token(&policy, &req, now_ms, "kid-1", None)
        .err()
        .unwrap_or_else(|| unreachable!("policy max below min must fail"));
    assert_eq!(err.code, "workload_identity_ttl");

    // Timestamp overflow fails closed.
    let normal_policy = sample_policy();
    let normal_req = sample_oidc_request();
    let err = prepare_workload_token(&normal_policy, &normal_req, u64::MAX, "kid-1", None)
        .err()
        .unwrap_or_else(|| unreachable!("timestamp overflow must fail"));
    assert_eq!(err.code, "workload_identity_time_overflow");
}

#[test]
fn validates_issuer_url_and_kid_bounds() {
    let req = sample_oidc_request();
    let now_ms = 1_700_001_000_000;

    for bad_issuer in [
        "",
        "ftp://kiln.onix.example",
        "https://",
        "https:///path",
        "https://kiln.onix.example?a=b",
        "https://kiln.onix.example#frag",
        "https://kiln.onix.example with-space",
    ] {
        let mut policy = sample_policy();
        policy.issuer_url = bad_issuer.to_string();
        let err = prepare_workload_token(&policy, &req, now_ms, "kid-1", None)
            .err()
            .unwrap_or_else(|| unreachable!("bad issuer {bad_issuer} must fail"));
        assert_eq!(err.code, "workload_identity_issuer");
    }

    let mut oversized_issuer_policy = sample_policy();
    oversized_issuer_policy.issuer_url =
        format!("https://{}.example", "a".repeat(MAX_ISSUER_URL_BYTES));
    let err = prepare_workload_token(&oversized_issuer_policy, &req, now_ms, "kid-1", None)
        .err()
        .unwrap_or_else(|| unreachable!("oversized issuer must fail"));
    assert_eq!(err.code, "workload_identity_issuer");

    let policy = sample_policy();
    let oversized_kid = "k".repeat(MAX_KID_BYTES + 1);
    for bad_kid in ["", "bad kid", oversized_kid.as_str()] {
        let err = prepare_workload_token(&policy, &req, now_ms, bad_kid, None)
            .err()
            .unwrap_or_else(|| unreachable!("bad kid {bad_kid} must fail"));
        assert_eq!(err.code, "workload_identity_kid");
    }
}

#[test]
fn enforces_revocation_view_core_for_actor_and_candidate_id() {
    let policy = sample_policy();
    let req = sample_oidc_request();
    let now_ms = 1_700_001_000_000;

    // Active actor and candidate are admitted when snapshot is verified, complete, and current.
    let active_snapshot = active_revocation_snapshot(&["unrelated-actor"]);
    assert!(prepare_workload_token(&policy, &req, now_ms, "kid-1", Some(&active_snapshot)).is_ok());

    // Revoked actor is refused.
    let revoked_actor_snap = active_revocation_snapshot(&["aspen3-worker"]);
    let err = prepare_workload_token(&policy, &req, now_ms, "kid-1", Some(&revoked_actor_snap))
        .err()
        .unwrap_or_else(|| unreachable!("revoked actor must be refused"));
    assert_eq!(err.code, "workload_identity_revoked");
    assert_eq!(err.field, "actor");

    // Revoked candidate_id is refused.
    let revoked_candidate_snap = active_revocation_snapshot(&["cand-9f8e7d6c5b4a"]);
    let err = prepare_workload_token(
        &policy,
        &req,
        now_ms,
        "kid-1",
        Some(&revoked_candidate_snap),
    )
    .err()
    .unwrap_or_else(|| unreachable!("revoked candidate must be refused"));
    assert_eq!(err.code, "workload_identity_revoked");
    assert_eq!(err.field, "candidate_id");

    // Expired revocation snapshot fails closed.
    let expired_now_ms = 1_700_003_601_000;
    let err = prepare_workload_token(
        &policy,
        &req,
        expired_now_ms,
        "kid-1",
        Some(&active_snapshot),
    )
    .err()
    .unwrap_or_else(|| unreachable!("expired snapshot must fail closed"));
    assert_eq!(err.code, "workload_identity_revocation_untrusted");

    // Not-yet-effective revocation snapshot fails closed.
    let early_now_ms = 1_699_999_999_000;
    let err = prepare_workload_token(&policy, &req, early_now_ms, "kid-1", Some(&active_snapshot))
        .err()
        .unwrap_or_else(|| unreachable!("not-yet-effective snapshot must fail closed"));
    assert_eq!(err.code, "workload_identity_revocation_untrusted");

    // Partial snapshot fails closed.
    let partial_snapshot = admit_revocation_snapshot(
        "kiln-workload-revocations",
        7,
        1_700_000_050,
        1_700_000_000,
        1_700_003_600,
        CompletenessObservation::Partial,
        AuthenticityObservation::Verified,
        &[],
        64,
        1,
    )
    .unwrap_or_else(|err| unreachable!("{err:?}"));
    let err = prepare_workload_token(&policy, &req, now_ms, "kid-1", Some(&partial_snapshot))
        .err()
        .unwrap_or_else(|| unreachable!("partial snapshot must fail closed"));
    assert_eq!(err.code, "workload_identity_revocation_untrusted");

    // Unverified snapshot fails closed.
    let unverified_snapshot = admit_revocation_snapshot(
        "kiln-workload-revocations",
        7,
        1_700_000_050,
        1_700_000_000,
        1_700_003_600,
        CompletenessObservation::Complete,
        AuthenticityObservation::Unverified,
        &[],
        64,
        1,
    )
    .unwrap_or_else(|err| unreachable!("{err:?}"));
    let err = prepare_workload_token(&policy, &req, now_ms, "kid-1", Some(&unverified_snapshot))
        .err()
        .unwrap_or_else(|| unreachable!("unverified snapshot must fail closed"));
    assert_eq!(err.code, "workload_identity_revocation_untrusted");
}

#[test]
fn builds_oidc_discovery_and_ed25519_jwks_documents() {
    let discovery = build_oidc_discovery("https://kiln.onix.example/")
        .unwrap_or_else(|err| unreachable!("{err:?}"));
    assert_eq!(discovery.issuer, "https://kiln.onix.example/");
    assert_eq!(discovery.jwks_uri, "https://kiln.onix.example/jwks.json");
    assert_eq!(
        discovery.id_token_signing_alg_values_supported,
        vec![String::from("EdDSA")]
    );
    assert_eq!(
        discovery.subject_types_supported,
        vec![String::from("public")]
    );
    assert_eq!(
        discovery.response_types_supported,
        vec![String::from("id_token")]
    );
    assert!(
        discovery
            .claims_supported
            .iter()
            .any(|c| c == "candidate_id")
    );
    assert!(
        discovery
            .claims_supported
            .iter()
            .any(|c| c == "ucan_version")
    );

    assert_eq!(
        build_oidc_discovery("not-a-url").err().map(|e| e.code),
        Some(String::from("workload_identity_issuer"))
    );

    let pubkey = [0x42u8; 32];
    let jwks =
        build_ed25519_jwks("ed25519-main", &pubkey).unwrap_or_else(|err| unreachable!("{err:?}"));
    assert_eq!(jwks.keys.len(), 1);
    let jwk = jwks
        .keys
        .first()
        .unwrap_or_else(|| unreachable!("JWKS must contain one key"));
    assert_eq!(jwk.kty, "OKP");
    assert_eq!(jwk.crv, "Ed25519");
    assert_eq!(jwk.key_use, "sig");
    assert_eq!(jwk.alg, "EdDSA");
    assert_eq!(jwk.kid, "ed25519-main");
    assert_eq!(jwk.x, base64url_encode(&pubkey));

    let jwk_json = serde_json::to_value(jwk).unwrap_or_else(|err| unreachable!("{err:?}"));
    assert_eq!(jwk_json.get("use"), Some(&serde_json::json!("sig")));

    assert_eq!(
        build_ed25519_jwks("", &pubkey).err().map(|e| e.code),
        Some(String::from("workload_identity_kid"))
    );
}

#[test]
fn assembles_three_part_compact_jws() {
    let policy = sample_policy();
    let req = sample_ucan_request();
    let prepared = prepare_workload_token(&policy, &req, 1_700_001_000_000, "kid-1", None)
        .unwrap_or_else(|err| unreachable!("{err:?}"));

    let sig = [0xABu8; 64];
    let token = assemble_signed_jwt(&prepared, &sig);
    let parts: Vec<&str> = token.split('.').collect();
    assert_eq!(parts.len(), 3);
    assert_eq!(
        parts.first().copied(),
        Some(prepared.protected_header_b64.as_str())
    );
    assert_eq!(parts.get(1).copied(), Some(prepared.payload_b64.as_str()));
    let expected_sig = base64url_encode(&sig);
    assert_eq!(expected_sig.len(), 86);
    assert_eq!(parts.get(2).copied(), Some(expected_sig.as_str()));
}
