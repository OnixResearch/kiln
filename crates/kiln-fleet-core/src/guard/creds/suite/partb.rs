use alloc::string::ToString;

#[test]
fn jti_and_claims_bind_exact_candidate_identity_deterministically() -> crate::types::CoreResult<()>
{
    let policy = super::sample_policy();
    let base = super::sample_oidc_request();
    let now_ms = 1_700_001_000_000;

    let first = super::super::prepare_workload_token(&policy, &base, now_ms, "kid-1", None)?;
    let second = super::super::prepare_workload_token(&policy, &base, now_ms, "kid-1", None)?;
    assert_eq!(first, second);

    let mut diff_rev = base.clone();
    diff_rev.revision = alloc::string::String::from("fedcba9876543210fedcba9876543210fedcba98");
    assert_ne!(
        super::super::prepare_workload_token(&policy, &diff_rev, now_ms, "kid-1", None)?.jti,
        first.jti
    );

    let mut diff_candidate = base.clone();
    diff_candidate.candidate_id = alloc::string::String::from("cand-other");
    assert_ne!(
        super::super::prepare_workload_token(&policy, &diff_candidate, now_ms, "kid-1", None)?.jti,
        first.jti
    );

    let mut diff_fence = base.clone();
    diff_fence.fence = Some(1437);
    assert_ne!(
        super::super::prepare_workload_token(&policy, &diff_fence, now_ms, "kid-1", None)?.jti,
        first.jti
    );

    let mut no_attempt = base.clone();
    no_attempt.attempt_id = None;
    assert_ne!(
        super::super::prepare_workload_token(&policy, &no_attempt, now_ms, "kid-1", None)?.jti,
        first.jti
    );

    assert_ne!(
        super::super::prepare_workload_token(&policy, &base, now_ms + 1_000, "kid-1", None)?.jti,
        first.jti
    );
    Ok(())
}

#[test]
fn refuses_unauthorized_or_invalid_audience_allowlist() {
    let mut policy = super::sample_policy();
    let mut req = super::sample_oidc_request();
    let now_ms = 1_700_001_000_000;

    req.audience = alloc::string::String::from("https://untrusted.example");
    assert!(matches!(
        super::super::prepare_workload_token(&policy, &req, now_ms, "kid-1", None),
        Err(ref err) if err.code == "workload_identity_audience"
    ));

    policy.allowed_audiences.clear();
    req.audience = alloc::string::String::from("https://vault.onix.example");
    assert!(matches!(
        super::super::prepare_workload_token(&policy, &req, now_ms, "kid-1", None),
        Err(ref err) if err.code == "workload_identity_audience"
    ));

    policy.allowed_audiences = (0..=super::super::MAX_AUDIENCE_ALLOWLIST)
        .map(|idx| alloc::format!("https://aud-{idx}.example"))
        .collect();
    req.audience = alloc::string::String::from("https://aud-0.example");
    assert!(matches!(
        super::super::prepare_workload_token(&policy, &req, now_ms, "kid-1", None),
        Err(ref err) if err.code == "workload_identity_policy"
    ));
}

#[test]
fn denies_pull_request_issuance_by_default_and_allows_when_enabled() -> crate::types::CoreResult<()>
{
    let mut policy = super::sample_policy();
    let mut req = super::sample_oidc_request();
    req.is_pull_request = true;
    let now_ms = 1_700_001_000_000;

    assert!(matches!(
        super::super::prepare_workload_token(&policy, &req, now_ms, "kid-1", None),
        Err(ref err) if err.code == "workload_identity_pr_denied"
    ));

    policy.allow_pr_issuance = true;
    let prepared = super::super::prepare_workload_token(&policy, &req, now_ms, "kid-1", None)?;
    assert!(prepared.claims.is_pull_request);
    Ok(())
}

#[test]
fn refuses_ttl_outside_policy_and_global_bounds() {
    let mut policy = super::sample_policy();
    let mut req = super::sample_oidc_request();
    let now_ms = 1_700_001_000_000;

    req.requested_ttl_secs = Some(super::super::MIN_WORKLOAD_TOKEN_TTL_SECS - 1);
    assert!(matches!(
        super::super::prepare_workload_token(&policy, &req, now_ms, "kid-1", None),
        Err(ref err) if err.code == "workload_identity_ttl"
    ));

    policy.max_ttl_secs = 120;
    req.requested_ttl_secs = Some(121);
    assert!(matches!(
        super::super::prepare_workload_token(&policy, &req, now_ms, "kid-1", None),
        Err(ref err) if err.code == "workload_identity_ttl"
    ));

    req.requested_ttl_secs = Some(super::super::MIN_WORKLOAD_TOKEN_TTL_SECS);
    assert!(super::super::prepare_workload_token(&policy, &req, now_ms, "kid-1", None).is_ok());

    policy.max_ttl_secs = 3_600;
    req.requested_ttl_secs = Some(super::super::MAX_WORKLOAD_TOKEN_TTL_SECS + 1);
    assert!(matches!(
        super::super::prepare_workload_token(&policy, &req, now_ms, "kid-1", None),
        Err(ref err) if err.code == "workload_identity_ttl"
    ));

    policy.max_ttl_secs = super::super::MIN_WORKLOAD_TOKEN_TTL_SECS - 1;
    req.requested_ttl_secs = Some(super::super::MIN_WORKLOAD_TOKEN_TTL_SECS);
    assert!(matches!(
        super::super::prepare_workload_token(&policy, &req, now_ms, "kid-1", None),
        Err(ref err) if err.code == "workload_identity_ttl"
    ));

    let normal_policy = super::sample_policy();
    let normal_req = super::sample_oidc_request();
    assert!(matches!(
        super::super::prepare_workload_token(&normal_policy, &normal_req, u64::MAX, "kid-1", None),
        Err(ref err) if err.code == "workload_identity_time_overflow"
    ));
}

#[test]
fn validates_issuer_url_and_kid_bounds() {
    let req = super::sample_oidc_request();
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
        let mut policy = super::sample_policy();
        policy.issuer_url = bad_issuer.to_string();
        assert!(matches!(
            super::super::prepare_workload_token(&policy, &req, now_ms, "kid-1", None),
            Err(ref err) if err.code == "workload_identity_issuer"
        ));
    }

    let mut oversized_issuer_policy = super::sample_policy();
    oversized_issuer_policy.issuer_url = alloc::format!(
        "https://{}.example",
        "a".repeat(super::super::MAX_ISSUER_URL_BYTES)
    );
    assert!(matches!(
        super::super::prepare_workload_token(&oversized_issuer_policy, &req, now_ms, "kid-1", None),
        Err(ref err) if err.code == "workload_identity_issuer"
    ));

    let policy = super::sample_policy();
    let oversized_kid = "k".repeat(super::super::MAX_KID_BYTES + 1);
    for bad_kid in ["", "bad kid", oversized_kid.as_str()] {
        assert!(matches!(
            super::super::prepare_workload_token(&policy, &req, now_ms, bad_kid, None),
            Err(ref err) if err.code == "workload_identity_kid"
        ));
    }
}
