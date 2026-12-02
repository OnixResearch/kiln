//! Unit tests for multi-user optional fields, whoami/pane/bulk DTOs, and session renewal DTOs.

use alloc::string::ToString;

#[test]
fn multi_user_optional_fields_roundtrip() {
    let admit: Result<crate::surface::frames::WorkAdmitRequest, _> = serde_json::from_str(
        r#"{
            "repository": "Onix/Kiln",
            "title": "Fairness work",
            "requested_outcome": "Scheduled",
            "tenant": "Alice@Onix.dev"
        }"#,
    );
    assert!(admit.is_ok());
    if let Ok(req) = admit {
        assert_eq!(
            req.tenant
                .as_ref()
                .map(crate::surface::frames::TenantId::as_str),
            Some("alice@onix.dev")
        );
    }

    let prio: Result<crate::surface::frames::WorkPriorityRequest, _> =
        serde_json::from_str(r#"{"priority": 10}"#);
    assert_eq!(prio.ok().and_then(|r| r.expected_rv), None);
    let prio_cas: Result<crate::surface::frames::WorkPriorityRequest, _> =
        serde_json::from_str(r#"{"priority": 10, "expected_rv": 42}"#);
    assert_eq!(prio_cas.ok().and_then(|r| r.expected_rv), Some(42));

    let enroll: Result<crate::surface::frames::ProjectEnrollRequest, _> =
        serde_json::from_str(r#"{"repository": "onix/kiln", "mode": "observed"}"#);
    assert_eq!(enroll.ok().and_then(|r| r.expected_rv), None);

    let remove: Result<crate::surface::frames::ProjectRemoveRequest, _> =
        serde_json::from_str(r#"{"repository": "onix/kiln", "expected_rv": 7}"#);
    assert_eq!(remove.ok().and_then(|r| r.expected_rv), Some(7));

    let artifact: Result<crate::surface::frames::CairnArtifactRequest, _> = serde_json::from_str(
        r#"{
            "repository": "onix/kiln",
            "change_id": "add-fairness",
            "artifact": "design",
            "content": "hello",
            "expected_blake3": "abc"
        }"#,
    );
    assert_eq!(
        artifact.ok().and_then(|r| r.expected_blake3),
        Some("abc".to_string())
    );
}

#[test]
fn multi_user_whoami_pane_control_and_bulk_windows_roundtrip() {
    let whoami = crate::surface::frames::CallerWhoamiDto {
        principal: "alice@onix.dev".to_string(),
        machine: "dev-laptop".to_string(),
        user_login: Some("alice@onix.dev".to_string()),
        token_id: None,
        role: crate::tokens::TokenRole::RepoWriter,
        allowed_repos: alloc::vec!["onixresearch/*".to_string()],
        can_mutate_work: true,
        can_write_cairn: true,
        can_manage_projects: false,
        can_control_panes: true,
        is_admin: false,
    };
    let encoded = super::to_json(&whoami);
    assert_eq!(
        serde_json::from_str::<crate::surface::frames::CallerWhoamiDto>(&encoded).ok(),
        Some(whoami)
    );

    let acquire: Result<crate::surface::frames::PaneControlAcquireRequest, _> =
        serde_json::from_str("{}");
    assert_eq!(
        acquire.ok(),
        Some(crate::surface::frames::PaneControlAcquireRequest {
            ttl_ms: None,
            force: false,
        })
    );
    let release: Result<crate::surface::frames::PaneControlReleaseRequest, _> =
        serde_json::from_str("{}");
    assert_eq!(
        release.ok(),
        Some(crate::surface::frames::PaneControlReleaseRequest { force: false })
    );

    let bulk = crate::surface::frames::BulkWindowsResponse {
        rv: 9,
        cached_at_ms: 1_000,
        hosts: alloc::vec![crate::surface::frames::BulkWindowsHostDto {
            machine: "aspen3".to_string(),
            windows: alloc::vec::Vec::new(),
            cached_at_ms: 1_000,
            stale: false,
            error: None,
        }],
        connection: None,
        owner: None,
    };
    let bulk_json = super::to_json(&bulk);
    assert!(!bulk_json.contains("\"connection\""));
    assert!(!bulk_json.contains("\"owner\""));
    assert_eq!(
        serde_json::from_str::<crate::surface::frames::BulkWindowsResponse>(&bulk_json).ok(),
        Some(bulk)
    );
}

#[test]
fn renew_session_request_roundtrips_and_rejects_invalid() {
    let minimal: Result<crate::surface::frames::RenewSessionRequest, _> =
        serde_json::from_str(r#"{"session":"sess-42"}"#);
    assert_eq!(
        minimal.ok(),
        Some(crate::surface::frames::RenewSessionRequest {
            session: "sess-42".to_string(),
            tool: None,
            lease_minutes: None,
        })
    );

    let full = crate::surface::frames::RenewSessionRequest {
        session: "sess-42".to_string(),
        tool: Some("antigravity".to_string()),
        lease_minutes: Some(30),
    };
    let encoded_req = super::to_json(&full);
    assert_eq!(
        serde_json::from_str::<crate::surface::frames::RenewSessionRequest>(&encoded_req).ok(),
        Some(full)
    );

    let minimal_req = crate::surface::frames::RenewSessionRequest {
        session: "sess-1".to_string(),
        tool: None,
        lease_minutes: None,
    };
    let minimal_json = super::to_json(&minimal_req);
    assert!(!minimal_json.contains("\"tool\""));
    assert!(!minimal_json.contains("\"lease_minutes\""));

    assert!(
        serde_json::from_str::<crate::surface::frames::RenewSessionRequest>(
            r#"{"session":"sess-1","unexpected":true}"#
        )
        .is_err()
    );
    assert!(
        serde_json::from_str::<crate::surface::frames::RenewSessionRequest>(r#"{"tool":"omp"}"#)
            .is_err()
    );
}

#[test]
fn renew_session_response_roundtrips_and_rejects_malformed_hex() {
    let valid_hex = "0123456789abcdef".repeat(4);
    let identity = match crate::surface::frames::HexIdentity::parse(&valid_hex) {
        Ok(id) => id,
        Err(err) => {
            assert_eq!(err, "");
            return;
        }
    };
    let response = crate::surface::frames::RenewSessionResponse {
        session: "sess-42".to_string(),
        renewed: alloc::vec![crate::surface::frames::RenewedClaimSummaryDto {
            identity,
            scope: "onixresearch/kiln crates/kiln-fleet-core".to_string(),
            previous_fence: 1802,
            fence: 1803,
            expires_ms: 1_700_000_000_000,
            next_renew_after_ms: 600_000,
        }],
        skipped: alloc::vec!["already-expired".to_string()],
    };
    let encoded_resp = super::to_json(&response);
    assert_eq!(
        serde_json::from_str::<crate::surface::frames::RenewSessionResponse>(&encoded_resp).ok(),
        Some(response)
    );

    assert!(
        serde_json::from_str::<crate::surface::frames::RenewedClaimSummaryDto>(
            r#"{
                "identity": "not-64-hex",
                "scope": "onixresearch/kiln .",
                "previous_fence": 1,
                "fence": 2,
                "expires_ms": 1000,
                "next_renew_after_ms": 300
            }"#
        )
        .is_err()
    );
}
