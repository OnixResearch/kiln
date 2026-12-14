//! Unit tests for approval and remediation plan parsers.

#[test]
fn parses_approvals_and_approve_accepted() {
    assert_eq!(
        super::super::decode::parse_simple_get(&super::args(&[]), "/v1/approvals"),
        Ok(super::super::args::ParsedRequest {
            server: None,
            method: "GET",
            path: "/v1/approvals".to_owned(),
            body: None,
        })
    );

    let approved = super::super::decode::review::parse_approve(&super::args(&[
        "pr-42",
        "--candidate",
        "cand-42",
        "--reason",
        "reviewed diff",
        "--repo",
        "OnixResearch/kiln",
        "--pr",
        "42",
        "--rev",
        "deadbeef",
        "--author",
        "external-dev",
    ]));
    assert_eq!(
        approved,
        Ok(super::super::args::ParsedRequest {
            server: None,
            method: "POST",
            path: "/v1/approvals/pr-42/approve".to_owned(),
            body: Some(serde_json::json!({
                "expected_candidate_id": "cand-42",
                "candidate_id": "cand-42",
                "approve": true,
                "reason": "reviewed diff",
                "repository": "OnixResearch/kiln",
                "pull_request_number": 42,
                "revision": "deadbeef",
                "author": "external-dev",
            })),
        })
    );
}

#[test]
fn parses_approve_rejected_and_rejects_invalid_inputs() {
    let rejected = super::super::decode::review::parse_approve(&super::args(&[
        "pr-42",
        "--candidate",
        "cand-42",
        "--reject",
        "--reason",
        "needs tests",
    ]));
    assert_eq!(
        rejected,
        Ok(super::super::args::ParsedRequest {
            server: None,
            method: "POST",
            path: "/v1/approvals/pr-42/approve".to_owned(),
            body: Some(serde_json::json!({
                "expected_candidate_id": "cand-42",
                "candidate_id": "cand-42",
                "approve": false,
                "reason": "needs tests",
            })),
        })
    );

    assert!(
        super::super::decode::review::parse_approve(&super::args(&["--candidate", "cand-1"]))
            .is_err()
    );
    assert!(super::super::decode::review::parse_approve(&super::args(&["pr-42"])).is_err());
    assert!(
        super::super::decode::review::parse_approve(&super::args(&[
            "../bad",
            "--candidate",
            "cand-1",
        ]))
        .is_err()
    );
    assert!(
        super::super::decode::review::parse_approve(&super::args(&[
            "pr-42",
            "--candidate",
            "cand-1",
            "--reject",
            "--reject",
        ]))
        .is_err()
    );
}

#[test]
fn parses_remediate_plan_nix_build() {
    let nix_build = super::super::decode::review::parse_remediate_request(
        &super::args(&[
            "--repo",
            "OnixResearch/kiln",
            "--branch",
            "main",
            "--rev",
            "abc123",
            "--candidate",
            "cand-9",
            "--summary",
            "clippy failed",
            "--attr",
            "packages.x86_64-linux.kiln",
        ]),
        "/v1/remediate/plan",
    );
    assert_eq!(
        nix_build,
        Ok(super::super::args::ParsedRequest {
            server: None,
            method: "POST",
            path: "/v1/remediate/plan".to_owned(),
            body: Some(serde_json::json!({
                "report": {
                    "repository": "OnixResearch/kiln",
                    "branch": "main",
                    "revision": "abc123",
                    "candidate_id": "cand-9",
                    "source": {
                        "kind": "nix_build",
                        "attr_path": "packages.x86_64-linux.kiln",
                        "drv_path": null,
                    },
                    "error_summary": "clippy failed",
                }
            })),
        })
    );
}

#[test]
fn parses_remediate_plan_nix_eval() {
    let nix_eval = super::super::decode::review::parse_remediate_request(
        &super::args(&[
            "--repo",
            "OnixResearch/kiln",
            "--branch",
            "main",
            "--rev",
            "abc123",
            "--candidate",
            "cand-11",
            "--summary",
            "flake eval failed",
        ]),
        "/v1/remediate/plan",
    );
    assert_eq!(
        nix_eval,
        Ok(super::super::args::ParsedRequest {
            server: None,
            method: "POST",
            path: "/v1/remediate/plan".to_owned(),
            body: Some(serde_json::json!({
                "report": {
                    "repository": "OnixResearch/kiln",
                    "branch": "main",
                    "revision": "abc123",
                    "candidate_id": "cand-11",
                    "source": { "kind": "nix_eval" },
                    "error_summary": "flake eval failed",
                }
            })),
        })
    );
}

#[test]
fn parses_remediate_plan_deploy_guard() {
    let deploy_guard = super::super::decode::review::parse_remediate_request(
        &super::args(&[
            "--repo",
            "OnixResearch/onix-core",
            "--branch",
            "main",
            "--rev",
            "def456",
            "--candidate",
            "cand-10",
            "--summary",
            "systemd unit degraded",
            "--host",
            "aspen1",
            "--failed-check",
            "kiln-fleet.service",
        ]),
        "/v1/remediate/plan",
    );
    assert_eq!(
        deploy_guard,
        Ok(super::super::args::ParsedRequest {
            server: None,
            method: "POST",
            path: "/v1/remediate/plan".to_owned(),
            body: Some(serde_json::json!({
                "report": {
                    "repository": "OnixResearch/onix-core",
                    "branch": "main",
                    "revision": "def456",
                    "candidate_id": "cand-10",
                    "source": {
                        "kind": "deploy_guard_degraded",
                        "host": "aspen1",
                        "failed_check": "kiln-fleet.service",
                    },
                    "error_summary": "systemd unit degraded",
                }
            })),
        })
    );
}
