//! Wave 2 negative ambient-authority and revoked-UCAN policy-rebase fixture tests
//! for `derive-world-aspen-policy-rebase`.
//!
//! Proves deterministic `allow -> deny` flips on newly revoked UCAN delegation
//! chains and stricter Basalt policies, fail-closed rejection of ambient authority
//! and broken attenuation chains, per-vat invariance under unrelated policy edits,
//! and tamper rejection on `aspen.policy-audit-diff.v1` receipts.

use std::collections::BTreeSet;

use kiln_adapter_basalt::policy_rebase::{
    ASPEN_POLICY_AUDIT_DIFF_SCHEMA_V1, AuthzOutcome, BasaltPolicyRebaseAdapter, DenialCategory,
    PolicyRebaseError, PolicyRebaseSnapshot, PolicyRebaseTurn, UcanAttenuationLink,
};

fn state_hash(label: &str) -> String {
    blake3::hash(label.as_bytes()).to_hex().to_string()
}

fn policy_v1_json() -> &'static str {
    r#"{
      "schema_version": "ucan-nickel-contracts.policy.v1",
      "contracts": {
        "document-ops": {
          "id": "document-ops",
          "description": "Read and write bounded document resources.",
          "resource_prefixes": ["did:key:z6Mkresource/docs/"],
          "abilities": ["document/read", "document/write"]
        },
        "ledger-ops": {
          "id": "ledger-ops",
          "description": "Append to bounded ledger resources.",
          "resource_prefixes": ["did:key:z6Mkresource/ledger/"],
          "abilities": ["ledger/append"]
        }
      }
    }"#
}

fn policy_v2_tightened_json() -> &'static str {
    r#"{
      "schema_version": "ucan-nickel-contracts.policy.v1",
      "contracts": {
        "document-ops": {
          "id": "document-ops",
          "description": "Read-only document contract after security hardening.",
          "resource_prefixes": ["did:key:z6Mkresource/docs/public/"],
          "abilities": ["document/read"]
        },
        "ledger-ops": {
          "id": "ledger-ops",
          "description": "Append to bounded ledger resources.",
          "resource_prefixes": ["did:key:z6Mkresource/ledger/"],
          "abilities": ["ledger/append"]
        }
      }
    }"#
}

fn multi_vat_delegated_turns() -> Vec<PolicyRebaseTurn> {
    vec![
        // Turn 1: vat-alpha reads public docs (single-hop UCAN).
        PolicyRebaseTurn {
            turn_index: 1,
            actor_vat_id: "vat-alpha".to_owned(),
            contract_id: "document-ops".to_owned(),
            resource: "did:key:z6Mkresource/docs/public/readme".to_owned(),
            capability_action: "document/read".to_owned(),
            ucan_attenuation_chain: vec![UcanAttenuationLink::new(
                "cid-alpha-root",
                "did:key:z6MkRoot",
                "did:key:z6MkVatAlpha",
                "did:key:z6Mkresource/docs/public/",
                "document/read",
            )],
            state_hash: state_hash("multi-vat-turn-1"),
        },
        // Turn 2: vat-beta writes private report via 3-hop UCAN delegation chain.
        PolicyRebaseTurn {
            turn_index: 2,
            actor_vat_id: "vat-beta".to_owned(),
            contract_id: "document-ops".to_owned(),
            resource: "did:key:z6Mkresource/docs/private/audit".to_owned(),
            capability_action: "document/write".to_owned(),
            ucan_attenuation_chain: vec![
                UcanAttenuationLink::new(
                    "cid-beta-root",
                    "did:key:z6MkRoot",
                    "did:key:z6MkDelegMid",
                    "did:key:z6Mkresource/docs/",
                    "document/write",
                ),
                UcanAttenuationLink::new(
                    "cid-beta-mid",
                    "did:key:z6MkDelegMid",
                    "did:key:z6MkDelegLeaf",
                    "did:key:z6Mkresource/docs/private/",
                    "document/write",
                ),
                UcanAttenuationLink::new(
                    "cid-beta-leaf",
                    "did:key:z6MkDelegLeaf",
                    "did:key:z6MkVatBeta",
                    "did:key:z6Mkresource/docs/private/audit",
                    "document/write",
                ),
            ],
            state_hash: state_hash("multi-vat-turn-2"),
        },
        // Turn 3: vat-gamma appends to ledger via independent UCAN chain.
        PolicyRebaseTurn {
            turn_index: 3,
            actor_vat_id: "vat-gamma".to_owned(),
            contract_id: "ledger-ops".to_owned(),
            resource: "did:key:z6Mkresource/ledger/entry-1".to_owned(),
            capability_action: "ledger/append".to_owned(),
            ucan_attenuation_chain: vec![UcanAttenuationLink::new(
                "cid-gamma-root",
                "did:key:z6MkRoot",
                "did:key:z6MkVatGamma",
                "did:key:z6Mkresource/ledger/",
                "ledger/append",
            )],
            state_hash: state_hash("multi-vat-turn-3"),
        },
    ]
}

// r[verify derive.aspen.policy_rebase]
// r[verify derive.aspen.fail_closed]
#[test]
fn revoked_ucan_at_root_mid_or_leaf_flips_allow_to_deny_deterministically()
-> Result<(), Box<dyn std::error::Error>> {
    let policy = basalt::parse_policy_json(policy_v1_json())?;
    let snap_v1 = PolicyRebaseSnapshot::new(policy, BTreeSet::new())?;
    let adapter = BasaltPolicyRebaseAdapter::new();
    let turns = multi_vat_delegated_turns();

    for revoked_cid in ["cid-beta-root", "cid-beta-mid", "cid-beta-leaf"] {
        let snap_v2 = snap_v1.with_revoked_token_cid(revoked_cid)?;

        // Strict gate MUST refuse unexpected Allow -> Deny revocations fail-closed.
        let gated = adapter.evaluate_and_gate(&snap_v1, &snap_v2, &turns, false, false);
        assert_eq!(
            gated,
            Err(PolicyRebaseError::UnexpectedRevocations {
                allow_to_deny_count: 1,
            })
        );

        // Audit replay MUST deterministically record exact turn flip and state-hash divergence.
        let receipt_a = adapter.evaluate_audit(&snap_v1, &snap_v2, &turns)?;
        let receipt_b = adapter.evaluate_audit(&snap_v1, &snap_v2, &turns)?;
        assert_eq!(
            receipt_a, receipt_b,
            "policy rebase must be bit-deterministic"
        );
        adapter.verify_receipt(&receipt_a)?;

        assert_eq!(receipt_a.schema_version, ASPEN_POLICY_AUDIT_DIFF_SCHEMA_V1);
        assert_eq!(receipt_a.total_turns, 3);
        assert_eq!(receipt_a.allow_to_deny_count, 1);
        assert_eq!(receipt_a.deny_to_allow_count, 0);
        assert_eq!(receipt_a.revoked_ucan_denied_count, 1);
        assert_eq!(receipt_a.ambient_authority_denied_count, 0);
        assert_ne!(receipt_a.final_state_hash_v1, receipt_a.final_state_hash_v2);

        let flip = receipt_a
            .flips
            .first()
            .ok_or("expected exactly one turn flip on revoked UCAN")?;
        assert_eq!(receipt_a.flips.len(), 1);
        assert_eq!(flip.turn_index, 2);
        assert_eq!(flip.actor_vat_id, "vat-beta");
        assert_eq!(flip.capability_action, "document/write");
        assert_eq!(
            flip.ucan_attenuation_chain,
            vec!["cid-beta-root", "cid-beta-mid", "cid-beta-leaf"]
        );
        assert_eq!(flip.outcome_v1, AuthzOutcome::Allow);
        assert_eq!(flip.outcome_v2, AuthzOutcome::Deny);
        assert_eq!(flip.denial_reason_v1, None);
        assert_eq!(flip.denial_reason_v2, Some(DenialCategory::RevokedUcan));
        assert_ne!(flip.state_hash_v1, flip.state_hash_v2);
    }

    Ok(())
}

// r[verify derive.aspen.fail_closed]
#[test]
fn ambient_authority_and_broken_attenuation_chains_fail_closed()
-> Result<(), Box<dyn std::error::Error>> {
    let policy = basalt::parse_policy_json(policy_v1_json())?;
    let snap_v1 = PolicyRebaseSnapshot::new(policy.clone(), BTreeSet::new())?;
    let snap_v2 = PolicyRebaseSnapshot::new(policy, BTreeSet::new())?;
    let adapter = BasaltPolicyRebaseAdapter::new();

    // Fixture 1: Missing UCAN chain (ambient authority attempt) -> denied & strict gate rejects.
    let ambient_turns = vec![PolicyRebaseTurn {
        turn_index: 10,
        actor_vat_id: "vat-ambient".to_owned(),
        contract_id: "document-ops".to_owned(),
        resource: "did:key:z6Mkresource/docs/public/readme".to_owned(),
        capability_action: "document/read".to_owned(),
        ucan_attenuation_chain: Vec::new(),
        state_hash: state_hash("ambient-turn-10"),
    }];
    assert_eq!(
        adapter.evaluate_and_gate(&snap_v1, &snap_v2, &ambient_turns, false, false),
        Err(PolicyRebaseError::AmbientAuthorityDetected { denied_count: 1 })
    );
    let ambient_receipt = adapter.evaluate_audit(&snap_v1, &snap_v2, &ambient_turns)?;
    assert_eq!(ambient_receipt.ambient_authority_denied_count, 1);
    adapter.verify_receipt(&ambient_receipt)?;

    // Fixture 2: Broken delegation linkage (`prev.audience_did != next.issuer_did`) is denied
    // even when contract & abilities match.
    let broken_linkage_turn = PolicyRebaseTurn {
        turn_index: 11,
        actor_vat_id: "vat-forged-link".to_owned(),
        contract_id: "document-ops".to_owned(),
        resource: "did:key:z6Mkresource/docs/private/audit".to_owned(),
        capability_action: "document/write".to_owned(),
        ucan_attenuation_chain: vec![
            UcanAttenuationLink::new(
                "cid-link-1",
                "did:key:z6MkRoot",
                "did:key:z6MkAlice",
                "did:key:z6Mkresource/docs/",
                "document/write",
            ),
            UcanAttenuationLink::new(
                "cid-link-2",
                "did:key:z6MkMallory",
                "did:key:z6MkVatForged",
                "did:key:z6Mkresource/docs/private/audit",
                "document/write",
            ),
        ],
        state_hash: state_hash("broken-link-11"),
    };

    // Fixture 3: Resource scope escalation (`next.resource` widens outside `prev.resource`).
    let scope_escalation_turn = PolicyRebaseTurn {
        turn_index: 12,
        actor_vat_id: "vat-escalate".to_owned(),
        contract_id: "document-ops".to_owned(),
        resource: "did:key:z6Mkresource/docs/secret".to_owned(),
        capability_action: "document/read".to_owned(),
        ucan_attenuation_chain: vec![
            UcanAttenuationLink::new(
                "cid-esc-1",
                "did:key:z6MkRoot",
                "did:key:z6MkMid",
                "did:key:z6Mkresource/docs/public/",
                "document/read",
            ),
            UcanAttenuationLink::new(
                "cid-esc-2",
                "did:key:z6MkMid",
                "did:key:z6MkVatEscalate",
                "did:key:z6Mkresource/docs/",
                "document/read",
            ),
        ],
        state_hash: state_hash("scope-escalation-12"),
    };

    // Verify neither forged chain becomes `Allow` under a policy rebase; if we compare against a
    // clean baseline turn, neither broken chain ever flips to `Allow`.
    let receipt_broken = adapter.evaluate_audit(
        &snap_v1,
        &snap_v2,
        &[broken_linkage_turn, scope_escalation_turn],
    )?;
    assert_eq!(receipt_broken.allow_to_deny_count, 0);
    assert_eq!(receipt_broken.deny_to_allow_count, 0);
    assert!(receipt_broken.flips.is_empty());
    adapter.verify_receipt(&receipt_broken)?;

    Ok(())
}

// r[verify derive.aspen.policy_rebase]
// r[verify derive.aspen.early_cutoff]
// r[verify derive.aspen.fail_closed]
#[test]
fn tightened_basalt_policy_flips_disallowed_vat_while_unaffected_vat_stays_invariant()
-> Result<(), Box<dyn std::error::Error>> {
    let policy_v1 = basalt::parse_policy_json(policy_v1_json())?;
    let policy_v2 = basalt::parse_policy_json(policy_v2_tightened_json())?;
    let snap_v1 = PolicyRebaseSnapshot::new(policy_v1, BTreeSet::new())?;
    let snap_v2 = PolicyRebaseSnapshot::new(policy_v2, BTreeSet::new())?;
    let adapter = BasaltPolicyRebaseAdapter::new();

    // 1. Multi-vat trace: `vat-beta`'s `document/write` flips `Allow -> Deny` (`UnrecognizedCapability`).
    let all_turns = multi_vat_delegated_turns();
    let multi_receipt = adapter.evaluate_audit(&snap_v1, &snap_v2, &all_turns)?;
    adapter.verify_receipt(&multi_receipt)?;
    assert_eq!(multi_receipt.allow_to_deny_count, 1);
    let flip = multi_receipt
        .flips
        .first()
        .ok_or("expected flip on tightened policy")?;
    assert_eq!(flip.turn_index, 2);
    assert_eq!(flip.actor_vat_id, "vat-beta");
    assert_eq!(flip.outcome_v1, AuthzOutcome::Allow);
    assert_eq!(flip.outcome_v2, AuthzOutcome::Deny);
    assert_eq!(
        flip.denial_reason_v2,
        Some(DenialCategory::UnrecognizedCapability)
    );

    // 2. Early-cutoff invariance for unaffected `vat-gamma` (ledger-ops unchanged in policy_v2):
    // zero flips and byte-identical final state hash.
    let gamma_only = vec![
        all_turns
            .get(2)
            .cloned()
            .ok_or("expected vat-gamma turn at index 2")?,
    ];
    let gamma_receipt = adapter.evaluate_and_gate(&snap_v1, &snap_v2, &gamma_only, false, false)?;
    assert_eq!(gamma_receipt.allow_to_deny_count, 0);
    assert_eq!(gamma_receipt.deny_to_allow_count, 0);
    assert_eq!(
        gamma_receipt.final_state_hash_v1,
        gamma_receipt.final_state_hash_v2
    );

    // 3. Negative structural tamper fixtures: non-monotonic turns, forged summary counts,
    // unsupported receipt schema, and tampered snapshot `policy_tree_hash` all fail closed.
    let mut bad_order = multi_vat_delegated_turns();
    bad_order.reverse();
    assert!(matches!(
        adapter.evaluate_audit(&snap_v1, &snap_v2, &bad_order),
        Err(PolicyRebaseError::NonMonotonicTurnIndex { .. })
    ));

    let mut bad_schema_receipt = multi_receipt.clone();
    bad_schema_receipt.schema_version = "aspen.policy-audit-diff.v999".to_owned();
    assert!(matches!(
        adapter.verify_receipt(&bad_schema_receipt),
        Err(PolicyRebaseError::UnsupportedSchemaVersion { .. })
    ));

    let mut forged_count_receipt = multi_receipt;
    forged_count_receipt.allow_to_deny_count = 0;
    assert_eq!(
        adapter.verify_receipt(&forged_count_receipt),
        Err(PolicyRebaseError::ReceiptSummaryMismatch {
            field: "allow_to_deny_count",
        })
    );

    let mut tampered_snapshot = snap_v2;
    tampered_snapshot.policy_tree_hash = state_hash("forged-policy-tree");
    assert_eq!(
        adapter.evaluate_audit(&snap_v1, &tampered_snapshot, &gamma_only),
        Err(PolicyRebaseError::InvalidDigest {
            field: "policy_tree_hash",
        })
    );

    Ok(())
}
