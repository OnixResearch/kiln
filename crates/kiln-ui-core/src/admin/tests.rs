//! Unit tests for read-only control-plane DTOs and JSON projections.

fn sample_token() -> super::ApiTokenSummary {
    super::ApiTokenSummary {
        token_id: alloc::string::String::from("tok-01"),
        label: alloc::string::String::from("ci-bot"),
        owner: alloc::string::String::from("britton"),
        role: alloc::string::String::from("repo_writer"),
        allowed_repos: alloc::vec![alloc::string::String::from("onixresearch/kiln")],
        created_ms: 1_000,
        expires_ms: 50_000,
        revoked_at_ms: None,
    }
}

fn sample_approval() -> super::PrApprovalSummary {
    super::PrApprovalSummary {
        approval_id: alloc::string::String::from("appr-42"),
        repository: alloc::string::String::from("onixresearch/kiln"),
        pull_request_number: 108,
        candidate_id: alloc::string::String::from("cand-abc"),
        revision: alloc::string::String::from("deadbeef"),
        author: alloc::string::String::from("external-contrib"),
        status: alloc::string::String::from("pending"),
        decided_by: None,
        reason: None,
    }
}

#[test]
fn control_plane_dtos_serde_roundtrip_without_secret_fields() {
    let token = sample_token();
    assert_eq!(super::decode::serde_roundtrip(&token), Ok(token.clone()));
    assert!(token.is_active_at(25_000));
    assert!(!token.is_active_at(50_000));
    assert!(token.matches("KILN"));

    let approval = sample_approval();
    assert_eq!(
        super::decode::serde_roundtrip(&approval),
        Ok(approval.clone())
    );
    assert!(approval.is_pending());
    assert!(approval.matches("external"));

    let remediation = super::RemediationSummary {
        fingerprint: alloc::string::String::from("fp-999"),
        repository: alloc::string::String::from("onixresearch/kiln"),
        branch: alloc::string::String::from("main"),
        action_kind: alloc::string::String::from("escalate_operator"),
        reason: alloc::string::String::from("max attempts exhausted"),
        attempt_number: 3,
    };
    assert_eq!(
        super::decode::serde_roundtrip(&remediation),
        Ok(remediation.clone())
    );
    assert!(remediation.is_escalated());
    assert!(remediation.matches("exhausted"));

    let workload = super::WorkloadIdentitySummary {
        issuer: alloc::string::String::from("https://kiln.internal:8095"),
        active_kid: alloc::string::String::from("kid-0123456789abcdef"),
        key_count: 2,
        allowed_audiences: alloc::vec![
            alloc::string::String::from("kiln-deploy"),
            alloc::string::String::from("nix-cache"),
        ],
    };
    assert_eq!(
        super::decode::serde_roundtrip(&workload),
        Ok(workload.clone())
    );
    assert!(workload.is_ready());
    assert!(workload.allows_audience("nix-cache"));
    assert!(!workload.allows_audience("unknown-aud"));

    let projection = super::ControlPlaneProjection {
        tokens: alloc::vec![token],
        approvals: alloc::vec![approval],
        remediations: alloc::vec![remediation],
        workload_identity: Some(workload),
    };
    assert_eq!(
        super::decode::serde_roundtrip(&projection),
        Ok(projection.clone())
    );
    assert_eq!(projection.active_token_count(10_000), 1);
    assert_eq!(projection.pending_approvals().len(), 1);
    assert_eq!(projection.filtered_remediations("main").len(), 1);
}

#[test]
fn parses_tokens_and_approvals_json_and_strips_secret_digests() {
    let tokens_raw = r#"{
        "tokens": [
            {
                "token_id": "tok-1",
                "label": "deploy",
                "owner": "alice",
                "role": "admin",
                "allowed_repos": ["onixresearch/kiln"],
                "digest_blake3": "should-never-appear",
                "plaintext": "kiln_secret_never_stored",
                "created_ms": 100,
                "expires_ms": 200,
                "revoked_at_ms": null
            },
            {
                "token_id": "",
                "label": "ignored-empty-id"
            }
        ]
    }"#;
    let tokens = super::parse_tokens_json(tokens_raw);
    assert_eq!(tokens.len(), 1);
    assert_eq!(tokens.first().map(|t| t.token_id.as_str()), Some("tok-1"));
    let encoded = tokens
        .first()
        .and_then(|t| serde::Serialize::serialize(t, super::harness::ValSerializer).ok());
    assert!(matches!(encoded, Some(super::harness::TestVal::Map(_))));
    if let Some(super::harness::TestVal::Map(map)) = encoded {
        assert!(!map.contains_key("digest_blake3"));
        assert!(!map.contains_key("plaintext"));
    }

    let approvals_raw = r#"{
        "approvals": [
            {
                "approval_id": "appr-1",
                "repository": "onixresearch/kiln",
                "pull_request_number": 7,
                "candidate_id": "cand-1",
                "revision": "rev-1",
                "author": "bob",
                "status": "approved",
                "decided_by": "britton",
                "reason": "reviewed diff"
            }
        ]
    }"#;
    let approvals = super::parse_approvals_json(approvals_raw);
    assert_eq!(approvals.len(), 1);
    assert_eq!(
        approvals.first().and_then(|a| a.decided_by.as_deref()),
        Some("britton")
    );
}

#[test]
fn parses_remediation_and_workload_identity_json() {
    let rem_raw = r#"{
        "decision": {
            "outcome": "enqueue_repair_work",
            "fingerprint": "fp-1",
            "repository": "onixresearch/kiln",
            "branch": "main",
            "attempt_number": 2,
            "prompt_summary": "fix broken derivation"
        }
    }"#;
    let rem = super::parse_remediation_decision_json(rem_raw, "fallback", "dev");
    assert_eq!(
        rem,
        Some(super::RemediationSummary {
            fingerprint: alloc::string::String::from("fp-1"),
            repository: alloc::string::String::from("onixresearch/kiln"),
            branch: alloc::string::String::from("main"),
            action_kind: alloc::string::String::from("enqueue_repair_work"),
            reason: alloc::string::String::from("fix broken derivation"),
            attempt_number: 2,
        })
    );

    let disc_raw =
        r#"{"issuer":"http://aspen3:8095","jwks_uri":"http://aspen3:8095/.well-known/jwks.json"}"#;
    let jwks_raw = r#"{"keys":[{"kty":"OKP","crv":"Ed25519","use":"sig","alg":"EdDSA","kid":"kid-a","x":"abc"}]}"#;
    let wid = super::parse_workload_identity_json(
        disc_raw,
        jwks_raw,
        alloc::vec![alloc::string::String::from("aws")],
    );
    assert_eq!(
        wid,
        Some(super::WorkloadIdentitySummary {
            issuer: alloc::string::String::from("http://aspen3:8095"),
            active_kid: alloc::string::String::from("kid-a"),
            key_count: 1,
            allowed_audiences: alloc::vec![alloc::string::String::from("aws")],
        })
    );
}

#[test]
fn control_plane_parsers_fail_closed_on_malformed_or_empty_inputs() {
    assert!(super::parse_tokens_json("{bad").is_empty());
    assert!(super::parse_approvals_json(r#"{"approvals":[{}]}"#).is_empty());
    assert_eq!(
        super::parse_remediation_decision_json(r#"{"outcome":"unknown_variant"}"#, "r", "b"),
        None
    );
    assert_eq!(
        super::parse_workload_identity_json(
            r#"{"issuer":""}"#,
            r#"{"keys":[{"kid":"k"}]}"#,
            alloc::vec![]
        ),
        None
    );
    assert_eq!(
        super::parse_workload_identity_json(
            r#"{"issuer":"https://kiln.local"}"#,
            r#"{"keys":[]}"#,
            alloc::vec![]
        ),
        None
    );
    assert!(!super::WorkloadIdentitySummary::default().is_ready());
}
