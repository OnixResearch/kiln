//! Unit tests for machine label, hex identity, Herdr pane, attempt lifecycle, requests, and tenant id.

use alloc::string::ToString;

#[test]
fn machine_label_and_hex_identity_validate_strictly() {
    assert_eq!(
        crate::surface::frames::MachineLabel::parse("britton-desktop")
            .as_ref()
            .map(crate::surface::frames::MachineLabel::as_str),
        Ok("britton-desktop")
    );
    assert_eq!(
        crate::surface::frames::MachineLabel::parse("aspen3")
            .as_ref()
            .map(crate::surface::frames::MachineLabel::as_str),
        Ok("aspen3")
    );
    let too_long = "a".repeat(crate::surface::frames::MachineLabel::MAX_BYTES + 1);
    for bad in ["", "-bad", "Aspen3", "a_b", "a/b", "a.b", too_long.as_str()] {
        assert!(
            crate::surface::frames::MachineLabel::parse(bad).is_err(),
            "expected reject for `{bad:?}`"
        );
    }

    let valid_hex = "0123456789abcdef".repeat(4);
    assert_eq!(
        crate::surface::frames::HexIdentity::parse(&valid_hex)
            .as_ref()
            .map(crate::surface::frames::HexIdentity::as_str),
        Ok(valid_hex.as_str())
    );
    let upper_hex = "0123456789ABCDEF".repeat(4);
    let short_hex = "a".repeat(63);
    let long_hex = "a".repeat(65);
    let bad_hex = "g".repeat(64);
    for bad in [
        "",
        upper_hex.as_str(),
        short_hex.as_str(),
        long_hex.as_str(),
        bad_hex.as_str(),
    ] {
        assert!(
            crate::surface::frames::HexIdentity::parse(bad).is_err(),
            "expected reject for `{bad:?}`"
        );
    }
}

#[test]
fn wire_herdr_pane_never_serializes_raw_terminal_title() {
    let raw_json = r#"{
        "pane_id": "t2p",
        "workspace_id": "ws-1",
        "tab_id": "tab-1",
        "agent_status": "working",
        "label": "build",
        "terminal_title": "SECRET RAW TITLE",
        "terminal_title_stripped": "safe title",
        "scroll": { "offset_from_bottom": 4, "max_offset_from_bottom": 100, "viewport_rows": 40 }
    }"#;
    let pane: crate::surface::frames::WireHerdrPane = match serde_json::from_str(raw_json) {
        Ok(v) => v,
        Err(err) => {
            assert_eq!(err.to_string(), "");
            return;
        }
    };
    assert_eq!(pane.pane_id, "t2p");
    assert_eq!(pane.pane_label.as_deref(), Some("build"));
    assert_eq!(pane.terminal_title_stripped.as_deref(), Some("safe title"));

    let serialized = super::to_json(&pane);
    assert!(!serialized.contains("SECRET RAW TITLE"));
    assert!(!serialized.contains("\"terminal_title\""));
    assert!(serialized.contains("\"terminal_title_stripped\""));
}

#[test]
fn attempt_lifecycle_state_distinguishes_active_terminal_unknown() {
    for active in [
        "active",
        "claimed",
        "executing",
        "candidate_produced",
        "verifying",
    ] {
        let state = crate::surface::frames::AttemptLifecycleState::from_wire_state(active);
        assert_eq!(state, crate::surface::frames::AttemptLifecycleState::Active);
        assert!(state.is_active());
        assert!(!state.is_terminal());
    }
    for terminal in [
        "terminal",
        "verified",
        "blocked",
        "failed",
        "cancelled",
        "superseded",
    ] {
        let state = crate::surface::frames::AttemptLifecycleState::from_wire_state(terminal);
        assert_eq!(
            state,
            crate::surface::frames::AttemptLifecycleState::Terminal
        );
        assert!(!state.is_active());
        assert!(state.is_terminal());
    }
    for unknown in ["", "mystery", "unknown"] {
        let state = crate::surface::frames::AttemptLifecycleState::from_wire_state(unknown);
        assert_eq!(
            state,
            crate::surface::frames::AttemptLifecycleState::Unknown
        );
        assert!(!state.is_active());
        assert!(!state.is_terminal());
    }
}

#[test]
fn request_dtos_roundtrip_and_enforce_newtype_invariants() {
    let admit: Result<crate::surface::frames::WorkAdmitRequest, _> = serde_json::from_str(
        r#"{
            "repository": "Onix/Kiln",
            "title": "Fix bug",
            "requested_outcome": "Bug fixed"
        }"#,
    );
    assert!(admit.is_ok());
    if let Ok(req) = admit {
        assert_eq!(req.repository.as_str(), "onix/kiln");
        assert_eq!(
            req.priority.get(),
            crate::surface::frames::DEFAULT_OPERATOR_WORK_PRIORITY
        );
        assert_eq!(
            req.budget_attempts.get(),
            crate::surface::frames::DEFAULT_OPERATOR_ATTEMPT_BUDGET
        );
        assert!(req.interactive);
        assert_eq!(
            req.permitted_paths,
            alloc::vec::Vec::<alloc::string::String>::new()
        );
    }

    assert!(
        serde_json::from_str::<crate::surface::frames::WorkPriorityRequest>(r#"{"priority": 0}"#)
            .is_err()
    );
    assert!(
        serde_json::from_str::<crate::surface::frames::WorkPriorityRequest>(r#"{"priority": 256}"#)
            .is_err()
    );
    assert!(
        serde_json::from_str::<crate::surface::frames::WorkResetBudgetRequest>(
            r#"{"add_attempts": 0}"#
        )
        .is_err()
    );
    assert!(
        serde_json::from_str::<crate::surface::frames::WorkResetBudgetRequest>(
            r#"{"add_attempts": 11}"#
        )
        .is_err()
    );
    assert!(
        serde_json::from_str::<crate::surface::frames::CairnValidateRequest>(
            r#"{"repository": "onix/kiln", "change_id": "../bad"}"#
        )
        .is_err()
    );

    let keys = crate::surface::frames::WindowSendKeysRequest {
        keys: alloc::vec!["ctrl+c".to_string()],
    };
    let encoded = super::to_json(&keys);
    assert_eq!(
        serde_json::from_str::<crate::surface::frames::WindowSendKeysRequest>(&encoded).ok(),
        Some(keys)
    );
}

#[test]
fn tenant_id_normalizes_and_rejects_invalid_values() {
    assert_eq!(
        crate::surface::frames::TenantId::parse("Alice.Smith_1@Onix-Research.dev")
            .as_ref()
            .map(crate::surface::frames::TenantId::as_str),
        Ok("alice.smith_1@onix-research.dev")
    );
    let parsed: Result<crate::surface::frames::TenantId, _> =
        serde_json::from_str(r#""Bob-Team@Onix.io""#);
    assert_eq!(
        parsed
            .as_ref()
            .map(crate::surface::frames::TenantId::as_str)
            .ok(),
        Some("bob-team@onix.io")
    );

    let max_valid = "a".repeat(crate::surface::frames::TenantId::MAX_BYTES);
    assert!(crate::surface::frames::TenantId::parse(&max_valid).is_ok());
    let too_long = "a".repeat(crate::surface::frames::TenantId::MAX_BYTES + 1);

    for bad in [
        "",
        "-leading",
        ".leading",
        "_leading",
        "@leading",
        "alice..bob",
        "alice/bob",
        "alice\\bob",
        "alice bob",
        "alice\nbob",
        "alice:bob",
        too_long.as_str(),
    ] {
        assert!(
            crate::surface::frames::TenantId::parse(bad).is_err(),
            "expected reject for `{bad:?}`"
        );
        let json = super::to_json(&bad);
        assert!(
            serde_json::from_str::<crate::surface::frames::TenantId>(&json).is_err(),
            "expected serde reject for `{bad:?}`"
        );
    }
}
