use super::capability::{
    CapabilityAuthError, MAX_WORKER_TOKEN_TTL_MS, RevocationTarget, WORKER_UCAN_PREFIX,
    WorkerAbility, WorkerCapabilityAuthority, WorkerRouteScope, WorkerTokenIssueRequest,
};

fn test_credentials(
    operator: &str,
    legacy_worker: &str,
    viewers: Vec<(crate::access::Principal, super::TokenVerifier)>,
    proxy: Option<super::TokenVerifier>,
    access: crate::access::AccessProfile,
) -> super::Credentials {
    let seed = blake3::derive_key(
        super::WORKER_AUTHORITY_KEY_CONTEXT,
        legacy_worker.as_bytes(),
    );
    let worker_authority = WorkerCapabilityAuthority::from_seed(seed, "https://localhost:9443")
        .unwrap_or_else(|error| unreachable!("fixture authority failed: {error}"));
    super::Credentials {
        operator: super::TokenVerifier::new(operator.as_bytes())
            .unwrap_or_else(|error| unreachable!("fixture operator failed: {error}")),
        legacy_worker_seed: super::TokenVerifier::new(legacy_worker.as_bytes())
            .unwrap_or_else(|error| unreachable!("fixture worker failed: {error}")),
        worker_authority,
        viewers,
        proxy,
        feed: None,
        access,
    }
}

fn issue_log_token(
    credentials: &super::Credentials,
    worker_id: &str,
    host_target: &str,
    run_id: &str,
    parent_delegations: Vec<String>,
    not_before_ms: u64,
    ttl_ms: u64,
) -> super::capability::IssuedWorkerToken {
    credentials
        .worker_authority()
        .issue_token(&WorkerTokenIssueRequest {
            worker_id: worker_id.to_owned(),
            host_target: host_target.to_owned(),
            session_id: format!("sess-{worker_id}-{run_id}"),
            resource: format!("run:{run_id}"),
            abilities: vec![WorkerAbility::LogAppend],
            parent_delegation_refs: parent_delegations,
            not_before_ms,
            ttl_ms,
        })
        .unwrap_or_else(|error| unreachable!("fixture token issuance failed: {error:?}"))
}

#[test]
fn feed_token_reloads_after_file_rotation() {
    use std::os::unix::fs::PermissionsExt as _;

    let directory = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
    let path = directory.path().join("feed.token");
    let first = "a".repeat(64);
    std::fs::write(&path, &first).unwrap_or_else(|_| unreachable!());
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
        .unwrap_or_else(|_| unreachable!());
    let token = super::FeedToken::new(
        path.clone(),
        super::TokenVerifier::new(first.as_bytes()).unwrap_or_else(|_| unreachable!()),
    );
    assert!(token.matches(first.as_bytes()));
    let second = "b".repeat(64);
    std::fs::write(&path, &second).unwrap_or_else(|_| unreachable!());
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
        .unwrap_or_else(|_| unreachable!());
    assert!(token.matches(second.as_bytes()));
    assert!(!token.matches(first.as_bytes()));
}

// r[verify kiln.web.authentication.scenario.operator] r[verify kiln.web.authentication.scenario.denied]
// r[verify kiln.aspen_molten.capability_auth]
#[test]
fn bearer_roles_cannot_be_substituted_or_partially_matched() {
    let operator = "a".repeat(64);
    let legacy_worker = "b".repeat(64);
    let credentials = test_credentials(
        &operator,
        &legacy_worker,
        Vec::new(),
        None,
        crate::access::AccessProfile::default(),
    );
    assert!(matches!(
        credentials.authenticate(Some(&format!("Bearer {operator}"))),
        Some(crate::access::Principal {
            role: crate::engine::Role::Operator,
            ..
        })
    ));
    // Static shared 64-hex `local:worker` secret is denied fail-closed.
    assert!(
        credentials
            .authenticate(Some(&format!("Bearer {legacy_worker}")))
            .is_none()
    );
    // Short-lived attenuated UCAN worker token authenticates as its distinct worker principal.
    let now_ms = crate::host::wall_ms();
    let issued = issue_log_token(
        &credentials,
        "worker:aspen3-vm-01",
        "aspen3",
        "run-alpha",
        Vec::new(),
        now_ms.saturating_sub(1_000),
        60_000,
    );
    let worker = credentials
        .authenticate_at(Some(&format!("Bearer {}", issued.bearer)), now_ms)
        .unwrap_or_else(|| unreachable!("valid worker UCAN must authenticate"));
    assert_eq!(worker.id, "worker:aspen3-vm-01");
    assert_eq!(worker.role, crate::engine::Role::Worker);
    assert!(
        credentials
            .authenticate(Some(&format!(
                "Bearer {}c",
                operator.chars().take(63).collect::<String>()
            )))
            .is_none()
    );
    assert!(
        credentials
            .authenticate(Some(&format!("Basic {operator}")))
            .is_none()
    );
    assert!(credentials.authenticate(None).is_none());
    assert!(credentials.authenticate(Some("Bearer a")).is_none());
}

// r[verify kiln.web.network.boundaries]
#[test]
fn proxy_identity_requires_distinct_credential_and_explicit_binding() {
    let secret = "c".repeat(64);
    let access: crate::access::AccessProfile = serde_json::from_value(serde_json::json!({
        "schema": "kiln.web-access.v1",
        "proxy": {
            "listen_address": "127.0.0.1:8099",
            "credential_file": "/private/proxy",
            "tailscaled_socket_path": "/run/tailscale/tailscaled.sock",
            "principals": [{
                "user_id": "47256370424925063",
                "login_name": "reader@example.com",
                "label": "Reader",
                "role": "viewer"
            }]
        }
    }))
    .unwrap_or_else(|error| unreachable!("fixture failed: {error:?}"));
    let credentials = test_credentials(
        &"a".repeat(64),
        &"b".repeat(64),
        vec![(
            crate::access::Principal {
                id: "viewer:private".into(),
                label: "Private viewer".into(),
                role: crate::engine::Role::Viewer,
                agent: None,
            },
            super::TokenVerifier::new("d".repeat(64).as_bytes())
                .unwrap_or_else(|error| unreachable!("fixture failed: {error:?}")),
        )],
        Some(
            super::TokenVerifier::new(secret.as_bytes())
                .unwrap_or_else(|error| unreachable!("fixture failed: {error:?}")),
        ),
        access,
    );
    let id = "tailscale:47256370424925063";
    let admitted = credentials
        .authenticate_request(None, Some(&secret), Some(id))
        .unwrap_or_else(|| unreachable!("registered principal not admitted"));
    assert_eq!(admitted.id, id);
    assert_eq!(admitted.role, crate::engine::Role::Viewer);
    assert_eq!(admitted.label, "Reader");
    let viewer = credentials
        .authenticate(Some(&format!("Bearer {}", "d".repeat(64))))
        .unwrap_or_else(|| unreachable!("registered viewer not admitted"));
    assert_eq!(viewer.id, "viewer:private");
    assert_eq!(viewer.role, crate::engine::Role::Viewer);
    for (authorization, key, principal) in [
        (None, None, Some(id)),
        (None, Some(secret.as_str()), None),
        (None, Some(secret.as_str()), Some("tailscale:123")),
        (None, Some("wrong"), Some(id)),
        (Some("Bearer operator"), Some(secret.as_str()), Some(id)),
    ] {
        assert!(
            credentials
                .authenticate_request(authorization, key, principal)
                .is_none()
        );
    }
    assert!(credentials.authenticate_request(None, None, None).is_none());
}

// r[verify kiln.aspen_molten.capability_auth]
// r[verify kiln.aspen_molten.capability_auth.scenario]
#[test]
fn worker_ucan_capability_admits_exact_scope_and_enforces_expiry() {
    let credentials = test_credentials(
        &"a".repeat(64),
        &"b".repeat(64),
        Vec::new(),
        None,
        crate::access::AccessProfile::default(),
    );
    let issued = credentials
        .worker_authority()
        .issue_token(&WorkerTokenIssueRequest {
            worker_id: "worker:aspen3-vm-01".to_owned(),
            host_target: "aspen3".to_owned(),
            session_id: "sess-01".to_owned(),
            resource: "run:run-alpha".to_owned(),
            abilities: vec![
                WorkerAbility::LogAppend,
                WorkerAbility::ArtifactUpload,
                WorkerAbility::CacheRead,
            ],
            parent_delegation_refs: Vec::new(),
            not_before_ms: 10_000,
            ttl_ms: 30_000,
        })
        .unwrap_or_else(|error| unreachable!("token issuance failed: {error:?}"));
    assert!(issued.bearer.starts_with(WORKER_UCAN_PREFIX));
    let auth_header = format!("Bearer {}", issued.bearer);

    // Positive: admitted for each granted ability on exact run within [not_before, expires_at).
    for (ability, target) in [
        (WorkerAbility::LogAppend, "/api/runs/run-alpha/logs"),
        (
            WorkerAbility::ArtifactUpload,
            "/api/runs/run-alpha/artifacts",
        ),
        (
            WorkerAbility::CacheRead,
            "/api/runs/run-alpha/cache/restore",
        ),
    ] {
        let scope = WorkerRouteScope::for_run("run-alpha", ability)
            .unwrap_or_else(|error| unreachable!("scope failed: {error:?}"))
            .with_host_target("aspen3");
        let grant = credentials
            .authenticate_worker_capability(Some(&auth_header), &scope, 25_000)
            .unwrap_or_else(|error| unreachable!("expected admission for {ability:?}: {error:?}"));
        assert_eq!(grant.principal.id, "worker:aspen3-vm-01");
        assert_eq!(grant.principal.role, crate::engine::Role::Worker);
        assert_eq!(grant.host_target, "aspen3");
        assert_eq!(grant.resource, "run:run-alpha");
        assert_eq!(grant.ability, ability);
        assert!(grant.authority_receipt_ref.starts_with("blake3:"));
        assert!(grant.capability_receipt_ref.starts_with("blake3:"));
        assert!(grant.ucan_receipt_ref.starts_with("blake3:"));

        assert!(matches!(
            credentials.authenticate_http_target(
                Some(&auth_header),
                None,
                None,
                "POST",
                target,
                25_000,
            ),
            super::HttpAuthDecision::Admitted(principal) if principal.id == "worker:aspen3-vm-01"
        ));
    }

    // Boundary: last valid millisecond (expires_at - 1) is admitted; exact expires_at is rejected.
    let log_scope = WorkerRouteScope::for_run("run-alpha", WorkerAbility::LogAppend)
        .unwrap_or_else(|error| unreachable!("scope failed: {error:?}"));
    assert!(
        credentials
            .authenticate_worker_capability(Some(&auth_header), &log_scope, 39_999)
            .is_ok()
    );
    assert_eq!(
        credentials
            .authenticate_worker_capability(Some(&auth_header), &log_scope, 40_000)
            .err(),
        Some(CapabilityAuthError::Expired)
    );
    assert!(
        credentials
            .authenticate_at(Some(&auth_header), 40_000)
            .is_none()
    );
    assert!(matches!(
        credentials.authenticate_http_target(
            Some(&auth_header),
            None,
            None,
            "POST",
            "/api/runs/run-alpha/logs",
            40_000,
        ),
        super::HttpAuthDecision::Unauthenticated
    ));

    // Negative: premature use before not_before_ms is rejected fail-closed.
    assert_eq!(
        credentials
            .authenticate_worker_capability(Some(&auth_header), &log_scope, 9_999)
            .err(),
        Some(CapabilityAuthError::NotYetValid)
    );
    assert!(
        credentials
            .authenticate_at(Some(&auth_header), 9_999)
            .is_none()
    );

    // Negative: over-long or zero TTL refused at issuance.
    for bad_ttl in [0, MAX_WORKER_TOKEN_TTL_MS + 1] {
        assert_eq!(
            credentials
                .worker_authority()
                .issue_token(&WorkerTokenIssueRequest {
                    worker_id: "worker:aspen3-vm-01".to_owned(),
                    host_target: "aspen3".to_owned(),
                    session_id: "sess-bad-ttl".to_owned(),
                    resource: "run:run-alpha".to_owned(),
                    abilities: vec![WorkerAbility::LogAppend],
                    parent_delegation_refs: Vec::new(),
                    not_before_ms: 10_000,
                    ttl_ms: bad_ttl,
                })
                .err(),
            Some(CapabilityAuthError::Malformed)
        );
    }

    // Positive: project-scoped RunLookup works on exact GET /api/runs?project_id=...&source_revision=...
    let lookup = credentials
        .worker_authority()
        .issue_token(&WorkerTokenIssueRequest {
            worker_id: "worker:aspen1-vm-02".to_owned(),
            host_target: "aspen1".to_owned(),
            session_id: "sess-lookup".to_owned(),
            resource: "project:fixture".to_owned(),
            abilities: vec![WorkerAbility::RunLookup],
            parent_delegation_refs: Vec::new(),
            not_before_ms: 10_000,
            ttl_ms: 15_000,
        })
        .unwrap_or_else(|error| unreachable!("lookup token issuance failed: {error:?}"));
    let lookup_header = format!("Bearer {}", lookup.bearer);
    let project_scope = WorkerRouteScope::for_project("fixture", WorkerAbility::RunLookup)
        .unwrap_or_else(|error| unreachable!("project scope failed: {error:?}"));
    assert!(
        credentials
            .authenticate_worker_capability(Some(&lookup_header), &project_scope, 15_000)
            .is_ok()
    );
    assert!(matches!(
        credentials.authenticate_http_target(
            Some(&lookup_header),
            None,
            None,
            "GET",
            "/api/runs?project_id=fixture&source_revision=abc123",
            15_000,
        ),
        super::HttpAuthDecision::Admitted(principal) if principal.id == "worker:aspen1-vm-02"
    ));
    assert!(matches!(
        credentials.authenticate_http_target(
            Some(&lookup_header),
            None,
            None,
            "GET",
            "/api/runs?project_id=other-project&source_revision=abc123",
            15_000,
        ),
        super::HttpAuthDecision::Forbidden {
            code: "capability_scope_denied",
            ..
        }
    ));
}

// r[verify kiln.aspen_molten.capability_auth]
// r[verify kiln.aspen_molten.capability_auth.scenario]
#[test]
fn worker_ucan_denies_scope_escalation_operator_routes_and_wrong_host() {
    let credentials = test_credentials(
        &"a".repeat(64),
        &"b".repeat(64),
        Vec::new(),
        None,
        crate::access::AccessProfile::default(),
    );
    let issued = issue_log_token(
        &credentials,
        "worker:aspen3-vm-01",
        "aspen3",
        "run-a",
        Vec::new(),
        10_000,
        60_000,
    );
    let auth_header = format!("Bearer {}", issued.bearer);

    // Negative: different run ID (`run:run-b`) is denied fail-closed.
    let other_run = WorkerRouteScope::for_run("run-b", WorkerAbility::LogAppend)
        .unwrap_or_else(|error| unreachable!("scope failed: {error:?}"));
    assert_eq!(
        credentials
            .authenticate_worker_capability(Some(&auth_header), &other_run, 20_000)
            .err(),
        Some(CapabilityAuthError::ScopeDenied)
    );
    assert!(matches!(
        credentials.authenticate_http_target(
            Some(&auth_header),
            None,
            None,
            "POST",
            "/api/runs/run-b/logs",
            20_000,
        ),
        super::HttpAuthDecision::Forbidden {
            code: "capability_scope_denied",
            ..
        }
    ));

    // Negative: widened ability on same run (`artifact:upload`, `cache:write`, `execution:binding`).
    for (ability, method, target) in [
        (
            WorkerAbility::ArtifactUpload,
            "POST",
            "/api/runs/run-a/artifacts",
        ),
        (
            WorkerAbility::CacheWrite,
            "POST",
            "/api/runs/run-a/cache/publish",
        ),
        (
            WorkerAbility::ExecutionBinding,
            "GET",
            "/api/runs/run-a/execution-binding",
        ),
    ] {
        let widened = WorkerRouteScope::for_run("run-a", ability)
            .unwrap_or_else(|error| unreachable!("scope failed: {error:?}"));
        assert_eq!(
            credentials
                .authenticate_worker_capability(Some(&auth_header), &widened, 20_000)
                .err(),
            Some(CapabilityAuthError::ScopeDenied)
        );
        assert!(matches!(
            credentials.authenticate_http_target(
                Some(&auth_header),
                None,
                None,
                method,
                target,
                20_000,
            ),
            super::HttpAuthDecision::Forbidden {
                code: "capability_scope_denied",
                ..
            }
        ));
    }

    // Negative: ungranted operator, deploy, fleet, and SSE routes are denied.
    for (method, target, expected_code) in [
        ("GET", "/api/projects", "worker_scope"),
        ("POST", "/api/deploy", "worker_scope"),
        ("POST", "/api/fleet/placement/move", "worker_scope"),
        ("GET", "/api/events", "events_forbidden"),
    ] {
        assert!(matches!(
            credentials.authenticate_http_target(
                Some(&auth_header),
                None,
                None,
                method,
                target,
                20_000,
            ),
            super::HttpAuthDecision::Forbidden { code, .. } if code == expected_code
        ));
    }

    // Negative: wrong host target fails closed.
    let wrong_host = WorkerRouteScope::for_run("run-a", WorkerAbility::LogAppend)
        .unwrap_or_else(|error| unreachable!("scope failed: {error:?}"))
        .with_host_target("aspen1");
    assert_eq!(
        credentials
            .authenticate_worker_capability(Some(&auth_header), &wrong_host, 20_000)
            .err(),
        Some(CapabilityAuthError::HostMismatch)
    );

    // Negative: wildcard/operator abilities, wildcard resources, and `local:worker` identity rejected.
    for invalid_ability in ["*", "operator:*", "deploy:host", "projects:write", ""] {
        assert!(WorkerAbility::parse(invalid_ability).is_none());
    }
    for (worker_id, resource) in [
        ("local:worker", "run:run-a"),
        ("worker:aspen3-vm-01", "*"),
        ("worker:aspen3-vm-01", "run:*"),
        ("worker:aspen3-vm-01", "operator:all"),
    ] {
        assert_eq!(
            credentials
                .worker_authority()
                .issue_token(&WorkerTokenIssueRequest {
                    worker_id: worker_id.to_owned(),
                    host_target: "aspen3".to_owned(),
                    session_id: "sess-invalid".to_owned(),
                    resource: resource.to_owned(),
                    abilities: vec![WorkerAbility::LogAppend],
                    parent_delegation_refs: Vec::new(),
                    not_before_ms: 10_000,
                    ttl_ms: 30_000,
                })
                .err(),
            Some(CapabilityAuthError::Malformed)
        );
    }
}

// r[verify kiln.aspen_molten.capability_auth]
// r[verify kiln.aspen_molten.capability_auth.scenario]
#[test]
fn worker_ucan_revocation_immediately_denies_context_delegation_principal_and_key() {
    let credentials = test_credentials(
        &"a".repeat(64),
        &"b".repeat(64),
        Vec::new(),
        None,
        crate::access::AccessProfile::default(),
    );
    let parent_delegation_a = format!("blake3:{}", blake3::hash(b"parent-cohort-a").to_hex());
    let parent_delegation_b = format!("blake3:{}", blake3::hash(b"parent-cohort-b").to_hex());

    let token_a = issue_log_token(
        &credentials,
        "worker:aspen3-vm-01",
        "aspen3",
        "run-a",
        vec![parent_delegation_a.clone()],
        10_000,
        120_000,
    );
    let token_b = issue_log_token(
        &credentials,
        "worker:aspen3-vm-02",
        "aspen3",
        "run-b",
        vec![parent_delegation_a.clone()],
        10_000,
        120_000,
    );
    let token_c = issue_log_token(
        &credentials,
        "worker:aspen1-vm-03",
        "aspen1",
        "run-c",
        vec![parent_delegation_b],
        10_000,
        120_000,
    );
    assert_eq!(credentials.worker_authority().active_grant_count(), 3);

    let scope_a = WorkerRouteScope::for_run("run-a", WorkerAbility::LogAppend)
        .unwrap_or_else(|error| unreachable!("scope failed: {error:?}"));
    let scope_b = WorkerRouteScope::for_run("run-b", WorkerAbility::LogAppend)
        .unwrap_or_else(|error| unreachable!("scope failed: {error:?}"));
    let scope_c = WorkerRouteScope::for_run("run-c", WorkerAbility::LogAppend)
        .unwrap_or_else(|error| unreachable!("scope failed: {error:?}"));

    let header_a = format!("Bearer {}", token_a.bearer);
    let header_b = format!("Bearer {}", token_b.bearer);
    let header_c = format!("Bearer {}", token_c.bearer);

    // 1. Revoking token_a's context sweeps its bound assertion and rejects only token_a.
    let sweep = credentials
        .worker_authority()
        .revoke(
            RevocationTarget::Context(&token_a.context_ref),
            "worker lease terminated",
            20_000,
        )
        .unwrap_or_else(|error| unreachable!("context revoke failed: {error:?}"));
    assert_eq!(sweep.removed_assertions, 1);
    assert_eq!(credentials.worker_authority().active_grant_count(), 2);
    assert!(sweep.revocation_ref.starts_with("blake3:"));
    assert!(sweep.cleanup_receipt_ref.starts_with("blake3:"));

    assert_eq!(
        credentials
            .authenticate_worker_capability(Some(&header_a), &scope_a, 20_000)
            .err(),
        Some(CapabilityAuthError::Revoked)
    );
    assert!(
        credentials
            .authenticate_at(Some(&header_a), 20_000)
            .is_none()
    );
    assert!(
        credentials
            .authenticate_worker_capability(Some(&header_b), &scope_b, 20_000)
            .is_ok()
    );

    // 2. Revoking parent_delegation_a immediately revokes token_b while sparing token_c.
    credentials
        .worker_authority()
        .revoke(
            RevocationTarget::Delegation(&parent_delegation_a),
            "parent delegation revoked",
            25_000,
        )
        .unwrap_or_else(|error| unreachable!("delegation revoke failed: {error:?}"));
    assert_eq!(
        credentials
            .authenticate_worker_capability(Some(&header_b), &scope_b, 25_000)
            .err(),
        Some(CapabilityAuthError::Revoked)
    );
    assert!(matches!(
        credentials.authenticate_http_target(
            Some(&header_b),
            None,
            None,
            "POST",
            "/api/runs/run-b/logs",
            25_000,
        ),
        super::HttpAuthDecision::Unauthenticated
    ));
    assert!(
        credentials
            .authenticate_worker_capability(Some(&header_c), &scope_c, 25_000)
            .is_ok()
    );

    // 3. Future-dated principal revocation takes effect at its exact effective_at_ms timestamp.
    credentials
        .worker_authority()
        .revoke(
            RevocationTarget::Principal(&token_c.subject_ref),
            "scheduled worker drain",
            30_000,
        )
        .unwrap_or_else(|error| unreachable!("principal revoke failed: {error:?}"));
    assert!(
        credentials
            .authenticate_worker_capability(Some(&header_c), &scope_c, 29_999)
            .is_ok()
    );
    assert_eq!(
        credentials
            .authenticate_worker_capability(Some(&header_c), &scope_c, 30_000)
            .err(),
        Some(CapabilityAuthError::Revoked)
    );

    // 4. Revoking the root signing key immediately invalidates new/other tokens signed by it.
    let token_d = issue_log_token(
        &credentials,
        "worker:aspen1-vm-04",
        "aspen1",
        "run-d",
        Vec::new(),
        10_000,
        120_000,
    );
    let header_d = format!("Bearer {}", token_d.bearer);
    let scope_d = WorkerRouteScope::for_run("run-d", WorkerAbility::LogAppend)
        .unwrap_or_else(|error| unreachable!("scope failed: {error:?}"));
    assert!(
        credentials
            .authenticate_worker_capability(Some(&header_d), &scope_d, 35_000)
            .is_ok()
    );
    credentials
        .worker_authority()
        .revoke(
            RevocationTarget::Key(&token_d.key_ref),
            "signing key rotation",
            36_000,
        )
        .unwrap_or_else(|error| unreachable!("key revoke failed: {error:?}"));
    assert_eq!(
        credentials
            .authenticate_worker_capability(Some(&header_d), &scope_d, 36_000)
            .err(),
        Some(CapabilityAuthError::StaleKey)
    );
    assert!(
        credentials
            .worker_authority()
            .root_delegation_ref()
            .starts_with("blake3:")
    );
}

// r[verify kiln.aspen_molten.capability_auth]
// r[verify kiln.aspen_molten.capability_auth.scenario]
#[test]
fn worker_ucan_rejects_tampered_signatures_malformed_envelopes_and_static_worker_secret() {
    let legacy_worker = "b".repeat(64);
    let credentials = test_credentials(
        &"a".repeat(64),
        &legacy_worker,
        Vec::new(),
        None,
        crate::access::AccessProfile::default(),
    );
    let other_credentials = test_credentials(
        &"a".repeat(64),
        &"f".repeat(64),
        Vec::new(),
        None,
        crate::access::AccessProfile::default(),
    );
    let issued = issue_log_token(
        &credentials,
        "worker:aspen3-vm-01",
        "aspen3",
        "run-alpha",
        Vec::new(),
        10_000,
        60_000,
    );
    let scope = WorkerRouteScope::for_run("run-alpha", WorkerAbility::LogAppend)
        .unwrap_or_else(|error| unreachable!("scope failed: {error:?}"));

    // Tampered signature byte (preserving valid 64-byte base64url) -> InvalidSignature.
    let body = issued
        .bearer
        .strip_prefix(WORKER_UCAN_PREFIX)
        .unwrap_or_else(|| unreachable!());
    let (payload_b64, sig_b64) = body.split_once('.').unwrap_or_else(|| unreachable!());
    let mut sig_chars = sig_b64.chars();
    let first_sig = sig_chars.next().unwrap_or_else(|| unreachable!());
    let mut tampered_sig_b64 = String::with_capacity(sig_b64.len());
    tampered_sig_b64.push(if first_sig == 'A' { 'B' } else { 'A' });
    tampered_sig_b64.extend(sig_chars);
    let tampered_sig = format!("{WORKER_UCAN_PREFIX}{payload_b64}.{tampered_sig_b64}");
    assert_eq!(
        credentials
            .authenticate_worker_capability(Some(&format!("Bearer {tampered_sig}")), &scope, 20_000)
            .err(),
        Some(CapabilityAuthError::InvalidSignature)
    );
    assert!(
        credentials
            .authenticate_at(Some(&format!("Bearer {tampered_sig}")), 20_000)
            .is_none()
    );

    // Tampered payload byte -> InvalidSignature (or Malformed if base64 invalid).
    let mut tampered_payload = payload_b64.to_owned();
    let payload_last = tampered_payload.pop().unwrap_or_else(|| unreachable!());
    tampered_payload.push(if payload_last == 'A' { 'B' } else { 'A' });
    let tampered_token = format!("{WORKER_UCAN_PREFIX}{tampered_payload}.{sig_b64}");
    assert!(
        credentials
            .authenticate_worker_capability(
                Some(&format!("Bearer {tampered_token}")),
                &scope,
                20_000
            )
            .is_err()
    );

    // Token minted by another authority's key -> InvalidSignature.
    let foreign = issue_log_token(
        &other_credentials,
        "worker:aspen3-vm-01",
        "aspen3",
        "run-alpha",
        Vec::new(),
        10_000,
        60_000,
    );
    assert_eq!(
        credentials
            .authenticate_worker_capability(
                Some(&format!("Bearer {}", foreign.bearer)),
                &scope,
                20_000
            )
            .err(),
        Some(CapabilityAuthError::InvalidSignature)
    );

    // Malformed envelopes -> rejected fail-closed.
    for bad in [
        "Bearer kiln-ucan.v1.",
        "Bearer kiln-ucan.v1.not-base64.sig",
        "Bearer kiln-ucan.v1.a.b.c",
        "Bearer kiln-ucan.v1..sig",
        "Bearer kiln-ucan.v1.payload.",
        "Bearer not-a-ucan",
    ] {
        assert!(
            credentials
                .authenticate_worker_capability(Some(bad), &scope, 20_000)
                .is_err(),
            "expected denial for {bad}"
        );
        assert!(credentials.authenticate_at(Some(bad), 20_000).is_none());
    }

    // Static shared 64-hex `local:worker` secret is rejected on every capability & HTTP route.
    let static_header = format!("Bearer {legacy_worker}");
    assert_eq!(
        credentials
            .authenticate_worker_capability(Some(&static_header), &scope, 20_000)
            .err(),
        Some(CapabilityAuthError::StaticWorkerSecretRejected)
    );
    assert!(
        credentials
            .authenticate_at(Some(&static_header), 20_000)
            .is_none()
    );
    assert!(matches!(
        credentials.authenticate_http_target(
            Some(&static_header),
            None,
            None,
            "POST",
            "/api/runs/run-alpha/logs",
            20_000,
        ),
        super::HttpAuthDecision::Unauthenticated
    ));
    assert!(matches!(
        credentials.authenticate_http_target(
            Some(&static_header),
            None,
            None,
            "GET",
            "/api/projects",
            20_000,
        ),
        super::HttpAuthDecision::Forbidden {
            status: 403,
            principal: None,
            code: "worker_scope",
        }
    ));
    assert!(matches!(
        credentials.authenticate_http_target(
            Some(&static_header),
            None,
            None,
            "GET",
            "/api/events",
            20_000,
        ),
        super::HttpAuthDecision::Forbidden {
            status: 403,
            principal: None,
            code: "events_forbidden",
        }
    ));
}

#[test]
fn stateless_worker_ucan_admits_run_lookup_heartbeat_and_snapshot_routes() {
    let operator = "a".repeat(64);
    let legacy_worker = "b".repeat(64);
    let credentials = test_credentials(
        &operator,
        &legacy_worker,
        Vec::new(),
        None,
        crate::access::AccessProfile::default(),
    );

    let cases = [
        (
            "project:kiln-self-ci",
            WorkerAbility::RunLookup,
            "GET",
            "/api/runs?project_id=kiln-self-ci",
        ),
        (
            "worker:heartbeat",
            WorkerAbility::Heartbeat,
            "POST",
            "/api/workers/heartbeat",
        ),
        (
            "project:kiln-self-ci",
            WorkerAbility::SnapshotRead,
            "GET",
            "/api/snapshots/kiln-self-ci/deadbeef",
        ),
    ];
    for (resource, ability, method, target) in cases {
        let issued = credentials
            .worker_authority()
            .issue_stateless_token(&WorkerTokenIssueRequest {
                worker_id: "worker:local".to_owned(),
                host_target: "local".to_owned(),
                session_id: "worker-session".to_owned(),
                resource: resource.to_owned(),
                abilities: vec![ability],
                parent_delegation_refs: Vec::new(),
                not_before_ms: 10_000,
                ttl_ms: 60_000,
            })
            .unwrap_or_else(|err| unreachable!("stateless UCAN must issue for {target}: {err:?}"));
        assert!(issued.bearer.starts_with("kiln-ucan.v1."));
        assert!(!issued.bearer.contains(&legacy_worker));
        let header = format!("Bearer {}", issued.bearer);
        assert!(matches!(
            credentials.authenticate_http_target(Some(&header), None, None, method, target, 20_000),
            super::HttpAuthDecision::Admitted(principal)
                if principal.role == crate::engine::Role::Worker
        ));
    }
    // Stateless minting does not grow active_grants on the authority.
    assert_eq!(credentials.worker_authority().active_grant_count(), 0);
}

#[test]
fn bearer_and_proxy_tokens_reject_uppercase_hex() {
    let lower = "a".repeat(64);
    let upper = "A".repeat(64);
    let mixed = format!("{}A", "a".repeat(63));
    let short = "a".repeat(63);

    assert!(super::token(&lower));
    assert!(!super::token(&upper));
    assert!(!super::token(&mixed));
    assert!(!super::token(&short));

    // Even if a verifier holds uppercase bytes, `token()` rejects non-canonical
    // uppercase hex fail-closed for bearer and proxy credentials.
    let upper_proxy = "C".repeat(64);
    let credentials = test_credentials(
        &upper,
        &"b".repeat(64),
        Vec::new(),
        Some(
            super::TokenVerifier::new(upper_proxy.as_bytes())
                .unwrap_or_else(|error| unreachable!("fixture proxy failed: {error}")),
        ),
        crate::access::AccessProfile::default(),
    );
    assert!(
        credentials
            .authenticate(Some(&format!("Bearer {upper}")))
            .is_none()
    );
    assert!(matches!(
        credentials.authenticate_http_target(
            Some(&format!("Bearer {upper}")),
            None,
            None,
            "GET",
            "/api/runs",
            10_000,
        ),
        super::HttpAuthDecision::Unauthenticated
    ));
    assert!(!credentials.proxy_matches(&upper_proxy));
}
