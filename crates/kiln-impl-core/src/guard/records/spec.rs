//! Unit tests for fleet claim records, carved-unit overlap, and legacy serde.

use alloc::string::ToString;

fn parsed(text: &str) -> crate::guard::bounds::FleetScope {
    crate::guard::bounds::parse_scope_text(text).unwrap_or_else(|_| unreachable!())
}

fn id(fill: char) -> crate::types::ContentId {
    crate::types::ContentId::from_blake3_hex(fill.to_string().repeat(64))
        .unwrap_or_else(|_| unreachable!())
}

fn base_claim(scope_text: &str) -> super::FleetClaim {
    super::FleetClaim {
        identity: id('a'),
        scope: parsed(scope_text),
        extra_scopes: alloc::vec::Vec::new(),
        holder: super::FleetAgent {
            tool: "omp".to_string(),
            host: "aspen3".to_string(),
            session: "s1".to_string(),
        },
        purpose: "test".to_string(),
        fence: 7,
        initial_fence: Some(7),
        granted_ms: 1_000,
        expires_ms: 60_000,
        state: super::ClaimState::Open,
        attempt: None,
        claim_mirror: super::MirrorStatus::Pending,
        release_mirror: super::MirrorStatus::Pending,
        touched: alloc::vec::Vec::new(),
        pinned: alloc::vec::Vec::new(),
        carved_units: alloc::vec::Vec::new(),
        renew_count: 0,
        whole_reason: None,
        holder_pid: None,
        rex_block_id: None,
        last_heartbeat_ms: None,
        orphaned_since_ms: None,
    }
}

#[test]
fn is_whole_repo_distinguishes_repo_whole_from_narrow_and_machine() {
    assert!(parsed("OnixResearch/kiln .").is_whole_repo());
    assert!(!parsed("OnixResearch/kiln crates/kiln-core").is_whole_repo());
    assert!(!parsed("aspen3 system").is_whole_repo());
    assert!(!parsed("aspen3 /var/lib").is_whole_repo());
}

#[test]
fn legacy_fleet_claim_json_deserializes_and_skips_empty_fields() {
    let legacy = serde_json::json!({
        "identity": id('b').as_str(),
        "scope": {
            "target": { "repository": "onixresearch/kiln" },
            "path": { "path": "crates/kiln-core" }
        },
        "holder": { "tool": "codex", "host": "aspen1", "session": "s-legacy" },
        "purpose": "legacy claim",
        "fence": 3,
        "granted_ms": 100,
        "expires_ms": 200,
        "state": "open",
        "attempt": null,
        "claim_mirror": "pending",
        "release_mirror": "pending"
    });
    let decoded: super::FleetClaim =
        serde_json::from_value(legacy).unwrap_or_else(|_| unreachable!());
    assert!(decoded.extra_scopes.is_empty());
    assert!(decoded.touched.is_empty());
    assert!(decoded.pinned.is_empty());
    assert!(decoded.carved_units.is_empty());
    assert_eq!(decoded.renew_count, 0);
    assert_eq!(decoded.whole_reason, None);
    assert_eq!(decoded.holder_pid, None);
    assert_eq!(decoded.rex_block_id, None);
    assert_eq!(decoded.last_heartbeat_ms, None);
    assert_eq!(decoded.orphaned_since_ms, None);
    assert!(!decoded.is_orphaned());
    assert!(!decoded.has_liveness_identity());
    assert_eq!(decoded.initial_fence(), 3);

    let reserialized = serde_json::to_value(&decoded).unwrap_or_else(|_| unreachable!());
    assert!(reserialized.get("extra_scopes").is_none());
    assert!(reserialized.get("touched").is_none());
    assert!(reserialized.get("pinned").is_none());
    assert!(reserialized.get("carved_units").is_none());
    assert!(reserialized.get("renew_count").is_none());
    assert!(reserialized.get("whole_reason").is_none());
    assert!(reserialized.get("holder_pid").is_none());
    assert!(reserialized.get("rex_block_id").is_none());
    assert!(reserialized.get("last_heartbeat_ms").is_none());
    assert!(reserialized.get("orphaned_since_ms").is_none());
}

#[test]
fn liveness_fields_round_trip_and_accept_wire_orphaned_flag() {
    let mut claim = base_claim("OnixResearch/kiln crates/kiln-fleet");
    claim.holder_pid = Some(42_424);
    claim.rex_block_id = Some("rex-blk-9".to_string());
    claim.last_heartbeat_ms = Some(10_000);
    claim.orphaned_since_ms = Some(20_000);
    assert!(claim.is_orphaned());
    assert!(claim.has_liveness_identity());

    let mut value = serde_json::to_value(&claim).unwrap_or_else(|_| unreachable!());
    if let Some(obj) = value.as_object_mut() {
        obj.insert("orphaned".to_string(), serde_json::json!(true));
    }
    let decoded: super::FleetClaim =
        serde_json::from_value(value).unwrap_or_else(|_| unreachable!());
    assert_eq!(decoded, claim);
}

#[test]
fn extra_scopes_and_carved_units_control_overlap_and_coverage() {
    let mut multi = base_claim("OnixResearch/kiln crates/kiln-core");
    multi
        .extra_scopes
        .push(parsed("OnixResearch/kiln crates/kiln-fleet"));
    assert_eq!(multi.all_scopes().count(), 2);
    assert!(multi.overlaps_scope(&parsed("OnixResearch/kiln crates/kiln-fleet/src")));
    assert!(multi.covers_scope(&parsed("OnixResearch/kiln crates/kiln-fleet/src")));
    assert!(!multi.overlaps_scope(&parsed("OnixResearch/kiln docs")));
    assert!(!multi.covers_scope(&parsed("OnixResearch/kiln crates")));

    let mut whole = base_claim("OnixResearch/kiln .");
    whole.carved_units.push("crates/kiln-fleet".to_string());
    assert!(!whole.overlaps_scope(&parsed("OnixResearch/kiln crates/kiln-fleet")));
    assert!(!whole.overlaps_scope(&parsed("OnixResearch/kiln crates/kiln-fleet/src/lib.rs")));
    assert!(!whole.covers_scope(&parsed("OnixResearch/kiln crates/kiln-fleet")));
    assert!(!whole.covers_scope(&parsed("OnixResearch/kiln crates")));
    assert!(!whole.covers_scope(&parsed("OnixResearch/kiln .")));
    assert!(whole.overlaps_scope(&parsed("OnixResearch/kiln crates")));
    assert!(whole.overlaps_scope(&parsed("OnixResearch/kiln crates/kiln-core")));
    assert!(whole.covers_scope(&parsed("OnixResearch/kiln crates/kiln-core")));
    assert!(whole.overlaps_scope(&parsed("OnixResearch/kiln crates/kiln-fleet-core")));
    assert!(!whole.overlaps_scope(&parsed("OnixResearch/other crates/kiln-core")));
}

#[test]
fn waiter_and_teaching_conflict_round_trip() {
    let waiter = super::ClaimWaiter {
        id: id('c'),
        claim_identity: id('a'),
        waiter: super::FleetAgent {
            tool: "claude".to_string(),
            host: "aspen2".to_string(),
            session: "w1".to_string(),
        },
        requested_scope: parsed("OnixResearch/kiln crates/kiln-fleet"),
        requested_at_ms: 10_000,
        auto_carve_at_ms: 310_000,
    };
    let conflict = super::TeachingConflict {
        code: "fleet_claim_conflict".to_string(),
        message: "unit is held by another session".to_string(),
        conflict: super::ClaimConflict::Claim {
            identity: id('a'),
            holder: "omp on aspen3, session s1".to_string(),
            scope: "onixresearch/kiln .".to_string(),
        },
        holder_touched: alloc::vec!["crates/kiln-core/src/lib.rs".to_string()],
        holder_pinned: alloc::vec!["crates/kiln-core".to_string()],
        suggested_units: alloc::vec!["crates/kiln-fleet".to_string()],
        open_neighbors: alloc::vec![super::OpenNeighborView {
            identity: id('a'),
            fence: 7,
            holder: "omp on aspen3, session s1".to_string(),
            scopes: alloc::vec!["onixresearch/kiln .".to_string()],
            touched: alloc::vec!["crates/kiln-core/src/lib.rs".to_string()],
            expires_ms: 60_000,
            orphaned: false,
            orphaned_since_ms: None,
        }],
        waiter: Some(waiter),
        retry_after_ms: Some(300_000),
        orphaned: false,
        orphaned_since_ms: None,
    };
    let json = serde_json::to_string(&conflict).unwrap_or_else(|_| unreachable!());
    let restored: super::TeachingConflict =
        serde_json::from_str(&json).unwrap_or_else(|_| unreachable!());
    assert_eq!(restored, conflict);
}
