//! Unit tests for workload identity and API token argument parsers.

#[test]
fn parses_id_token_oidc() {
    let oidc = super::super::decode::identity::parse_id_token(&super::args(&[
        "--audience",
        "kiln-deploy",
        "--repo",
        "OnixResearch/kiln",
        "--rev",
        "abcdef0123456789",
        "--branch",
        "main",
        "--candidate",
        "cand-1",
        "--server",
        "http://127.0.0.1:8095",
    ]));
    assert_eq!(
        oidc,
        Ok(super::super::args::ParsedRequest {
            server: Some("http://127.0.0.1:8095".to_owned()),
            method: "POST",
            path: "/v1/workload-identity/token".to_owned(),
            body: Some(serde_json::json!({
                "audience": "kiln-deploy",
                "format": "oidc_jwt",
                "repository": "OnixResearch/kiln",
                "revision": "abcdef0123456789",
                "branch": "main",
                "candidate_id": "cand-1",
                "is_pull_request": false,
            })),
        })
    );
}

#[test]
fn parses_id_token_ucan() {
    let ucan = super::super::decode::identity::parse_id_token(&super::args(&[
        "--audience",
        "aws",
        "--repo",
        "OnixResearch/kiln",
        "--rev",
        "1234567890",
        "--branch",
        "pr/42",
        "--candidate",
        "cand-2",
        "--format",
        "ucan",
        "--ttl",
        "120",
        "--actor",
        "agent-1",
        "--fence",
        "7",
        "--attempt",
        "att-9",
        "--pr",
        "--cap",
        "repo:OnixResearch/kiln=deploy:write",
    ]));
    assert_eq!(
        ucan,
        Ok(super::super::args::ParsedRequest {
            server: None,
            method: "POST",
            path: "/v1/workload-identity/token".to_owned(),
            body: Some(serde_json::json!({
                "audience": "aws",
                "format": "ucan",
                "repository": "OnixResearch/kiln",
                "revision": "1234567890",
                "branch": "pr/42",
                "candidate_id": "cand-2",
                "is_pull_request": true,
                "actor": "agent-1",
                "attempt_id": "att-9",
                "fence": 7,
                "requested_ttl_secs": 120,
                "requested_capabilities": [
                    { "with": "repo:OnixResearch/kiln", "can": "deploy:write" }
                ],
            })),
        })
    );
}

#[test]
fn rejects_invalid_id_token_inputs() {
    assert!(
        super::super::decode::identity::parse_id_token(&super::args(&["--audience", "aws",]))
            .is_err()
    );
    assert!(
        super::super::decode::identity::parse_id_token(&super::args(&[
            "--audience",
            "aws",
            "--repo",
            "a/b",
            "--rev",
            "r",
            "--branch",
            "main",
            "--candidate",
            "c",
            "--format",
            "saml",
        ]))
        .is_err()
    );
    assert!(
        super::super::decode::identity::parse_id_token(&super::args(&[
            "--audience",
            "aws",
            "--repo",
            "a/b",
            "--rev",
            "r",
            "--branch",
            "main",
            "--candidate",
            "c",
            "--pr",
            "--pr",
        ]))
        .is_err()
    );
    assert!(
        super::super::decode::identity::parse_id_token(&super::args(&[
            "--audience",
            "aws",
            "--repo",
            "a/b",
            "--rev",
            "r",
            "--branch",
            "main",
            "--candidate",
            "c",
            "--cap",
            "missing-equals",
        ]))
        .is_err()
    );
}

#[test]
fn parses_tokens_query() {
    assert_eq!(
        super::super::decode::parse_simple_get(
            &super::args(&["--server", "http://127.0.0.1:8095"]),
            "/v1/tokens",
        ),
        Ok(super::super::args::ParsedRequest {
            server: Some("http://127.0.0.1:8095".to_owned()),
            method: "GET",
            path: "/v1/tokens".to_owned(),
            body: None,
        })
    );
    assert!(
        super::super::decode::parse_simple_get(&super::args(&["--bogus", "1"]), "/v1/tokens")
            .is_err()
    );
}

#[test]
fn parses_token_create_and_rejects_invalid() {
    let created = super::super::decode::identity::parse_token_create(&super::args(&[
        "--label",
        "ci-bot",
        "--owner",
        "britton",
        "--role",
        "repo_writer",
        "--repo",
        "OnixResearch/*",
        "--repo",
        "brittonr/nix-redox",
        "--ttl-secs",
        "3600",
    ]));
    assert_eq!(
        created,
        Ok(super::super::args::ParsedRequest {
            server: None,
            method: "POST",
            path: "/v1/tokens".to_owned(),
            body: Some(serde_json::json!({
                "label": "ci-bot",
                "owner": "britton",
                "role": "repo_writer",
                "allowed_repos": ["OnixResearch/*", "brittonr/nix-redox"],
                "ttl_secs": 3600,
            })),
        })
    );
    assert!(
        super::super::decode::identity::parse_token_create(&super::args(&[
            "--label",
            "ci-bot",
            "--owner",
            "britton",
            "--role",
            "superuser",
        ]))
        .is_err()
    );
    assert!(
        super::super::decode::identity::parse_token_create(&super::args(&[
            "--label",
            "only-label",
        ]))
        .is_err()
    );
}

#[test]
fn parses_token_revoke_and_rejects_invalid() {
    let tok_id = "a".repeat(64);
    assert_eq!(
        super::super::decode::identity::parse_token_revoke(&super::args(&[
            &tok_id,
            "--server",
            "http://127.0.0.1:8095",
        ])),
        Ok(super::super::args::ParsedRequest {
            server: Some("http://127.0.0.1:8095".to_owned()),
            method: "POST",
            path: format!("/v1/tokens/{tok_id}/revoke"),
            body: Some(serde_json::json!({})),
        })
    );
    assert!(super::super::decode::identity::parse_token_revoke(&super::args(&[])).is_err());
    assert!(super::super::decode::identity::parse_token_revoke(&super::args(&["../etc"])).is_err());
    assert!(
        super::super::decode::identity::parse_token_revoke(&super::args(&["tok-1", "tok-2"]))
            .is_err()
    );
}
