//! Unit tests for `hc` connection profile, register, remove, list, and scoped bulk DTOs.

use alloc::string::ToString;

#[test]
fn hc_connection_scope_and_minimal_register_roundtrip() {
    assert_eq!(
        serde_json::to_string(&crate::surface::frames::HcConnectionScope::All)
            .ok()
            .as_deref(),
        Some("\"all\"")
    );
    assert_eq!(
        serde_json::to_string(&crate::surface::frames::HcConnectionScope::User)
            .ok()
            .as_deref(),
        Some("\"user\"")
    );
    assert_eq!(
        serde_json::from_str::<crate::surface::frames::HcConnectionScope>("\"all\"").ok(),
        Some(crate::surface::frames::HcConnectionScope::All)
    );
    assert_eq!(
        serde_json::from_str::<crate::surface::frames::HcConnectionScope>("\"user\"").ok(),
        Some(crate::surface::frames::HcConnectionScope::User)
    );
    assert!(
        serde_json::from_str::<crate::surface::frames::HcConnectionScope>("\"fleet\"").is_err()
    );

    let minimal_reg: Result<crate::surface::frames::HcConnectionRegisterRequest, _> =
        serde_json::from_str(r#"{"label":"Alice Laptop"}"#);
    assert_eq!(
        minimal_reg.ok(),
        Some(crate::surface::frames::HcConnectionRegisterRequest {
            id: None,
            label: "Alice Laptop".to_string(),
            owner: None,
            machine: None,
            socket_path: None,
            herdr_machine: None,
            expected_rv: None,
        })
    );
}

#[test]
fn hc_connection_full_register_roundtrip() {
    let full_reg: Result<crate::surface::frames::HcConnectionRegisterRequest, _> =
        serde_json::from_str(
            r#"{
                "id": "Alice-Main.1",
                "label": "Alice Primary HC",
                "owner": "Alice@Onix.dev",
                "machine": "aspen3",
                "socket_path": "/run/user/1000/hc.sock",
                "herdr_machine": "aspen3",
                "expected_rv": 17
            }"#,
        );
    assert!(full_reg.is_ok());
    if let Ok(req) = full_reg {
        assert_eq!(
            req.id
                .as_ref()
                .map(crate::surface::frames::HcConnectionId::as_str),
            Some("alice-main.1")
        );
        assert_eq!(
            req.owner
                .as_ref()
                .map(crate::surface::frames::TenantId::as_str),
            Some("alice@onix.dev")
        );
        assert_eq!(
            req.machine
                .as_ref()
                .map(crate::surface::frames::MachineLabel::as_str),
            Some("aspen3")
        );
        assert_eq!(req.expected_rv, Some(17));
        let encoded = super::to_json(&req);
        assert_eq!(
            serde_json::from_str::<crate::surface::frames::HcConnectionRegisterRequest>(&encoded)
                .ok(),
            Some(req)
        );
    }
}

#[test]
fn hc_connection_register_and_remove_reject_invalid() {
    assert!(
        serde_json::from_str::<crate::surface::frames::HcConnectionRegisterRequest>(
            r#"{"id":"../escape","label":"bad"}"#
        )
        .is_err()
    );
    assert!(
        serde_json::from_str::<crate::surface::frames::HcConnectionRegisterRequest>(
            r#"{"label":"bad","owner":"../escape"}"#
        )
        .is_err()
    );
    assert!(
        serde_json::from_str::<crate::surface::frames::HcConnectionRegisterRequest>(
            r#"{"label":"bad","machine":"ASPEN3"}"#
        )
        .is_err()
    );
    assert!(
        serde_json::from_str::<crate::surface::frames::HcConnectionRegisterRequest>(
            r#"{"label":"ok","unexpected":true}"#
        )
        .is_err()
    );
    assert!(
        serde_json::from_str::<crate::surface::frames::HcConnectionRegisterRequest>(
            r#"{"id":"work"}"#
        )
        .is_err()
    );

    let remove: Result<crate::surface::frames::HcConnectionRemoveRequest, _> =
        serde_json::from_str(r#"{"id":"Work_1","expected_rv":9}"#);
    assert!(remove.is_ok());
    if let Ok(req) = remove {
        assert_eq!(req.id.as_str(), "work_1");
        assert_eq!(req.expected_rv, Some(9));
        let encoded = super::to_json(&req);
        assert_eq!(
            serde_json::from_str::<crate::surface::frames::HcConnectionRemoveRequest>(&encoded)
                .ok(),
            Some(req)
        );
    }
    assert!(
        serde_json::from_str::<crate::surface::frames::HcConnectionRemoveRequest>(
            r#"{"id":"bad/id"}"#
        )
        .is_err()
    );
    assert!(
        serde_json::from_str::<crate::surface::frames::HcConnectionRemoveRequest>(
            r#"{"id":"work","extra":1}"#
        )
        .is_err()
    );
    assert!(
        serde_json::from_str::<crate::surface::frames::HcConnectionRemoveRequest>(r#"{}"#).is_err()
    );
}

#[test]
fn hc_connection_list_and_scoped_bulk_windows_roundtrip() {
    let list = crate::surface::frames::HcConnectionsListResponse {
        rv: 42,
        active_principal: "alice@onix.dev".to_string(),
        connections: alloc::vec![
            crate::surface::frames::HcConnectionProfileDto {
                id: crate::surface::frames::HC_CONNECTION_ALL_ID.to_string(),
                owner: "fleet".to_string(),
                label: "All Fleet".to_string(),
                scope: crate::surface::frames::HcConnectionScope::All,
                backend: "fleet".to_string(),
                machine: None,
                socket_path: None,
                herdr_machine: None,
                active: true,
                source: "builtin".to_string(),
                created_at_ms: 0,
            },
            crate::surface::frames::HcConnectionProfileDto {
                id: "alice-dev".to_string(),
                owner: "alice@onix.dev".to_string(),
                label: "Alice Dev".to_string(),
                scope: crate::surface::frames::HcConnectionScope::User,
                backend: "hc_socket".to_string(),
                machine: Some("britton-desktop".to_string()),
                socket_path: Some("/run/user/1000/hc.sock".to_string()),
                herdr_machine: Some("britton-desktop".to_string()),
                active: true,
                source: "dynamic".to_string(),
                created_at_ms: 1_700_000_000_000,
            },
        ],
    };
    let list_json = super::to_json(&list);
    assert_eq!(
        serde_json::from_str::<crate::surface::frames::HcConnectionsListResponse>(&list_json).ok(),
        Some(list)
    );

    let legacy_bulk: Result<crate::surface::frames::BulkWindowsResponse, _> =
        serde_json::from_str(r#"{"rv":3,"cached_at_ms":100,"hosts":[]}"#);
    assert_eq!(
        legacy_bulk.ok(),
        Some(crate::surface::frames::BulkWindowsResponse {
            rv: 3,
            cached_at_ms: 100,
            hosts: alloc::vec::Vec::new(),
            connection: None,
            owner: None,
        })
    );
    let scoped_bulk = crate::surface::frames::BulkWindowsResponse {
        rv: 4,
        cached_at_ms: 200,
        hosts: alloc::vec::Vec::new(),
        connection: Some("alice-dev".to_string()),
        owner: Some("alice@onix.dev".to_string()),
    };
    let scoped_json = super::to_json(&scoped_bulk);
    assert!(scoped_json.contains("\"connection\":\"alice-dev\""));
    assert!(scoped_json.contains("\"owner\":\"alice@onix.dev\""));
    assert_eq!(
        serde_json::from_str::<crate::surface::frames::BulkWindowsResponse>(&scoped_json).ok(),
        Some(scoped_bulk)
    );
}
