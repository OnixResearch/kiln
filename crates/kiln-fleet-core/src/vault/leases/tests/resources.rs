use alloc::string::ToString;
use alloc::vec;
use core::num::NonZeroU32;

use super::super::{
    DEFAULT_CLAIM_LEASE_MS, FleetClaimRegistry, MIN_CLAIM_LEASE_MS, ResourceLeaseRequest,
    ResourceLeaseState, ResourceLockError, ResourceLockMode, ResourceLockRequest,
    acquire_resource_leases, lease_proofs_for, release_resource_lease, renew_resource_lease,
    sweep_resource_leases,
};
use super::{NOW, agent};

fn nz(value: u32) -> NonZeroU32 {
    NonZeroU32::new(value).unwrap_or_else(|| unreachable!())
}

fn exclusive(resource: &str) -> ResourceLockRequest {
    ResourceLockRequest {
        resource: resource.to_string(),
        mode: ResourceLockMode::Exclusive,
    }
}

fn counting(resource: &str, limit: u32) -> ResourceLockRequest {
    ResourceLockRequest {
        resource: resource.to_string(),
        mode: ResourceLockMode::Counting { limit: nz(limit) },
    }
}

#[test]
// r[verify kiln.ci.effects.witness] r[verify kiln.ci.effects.witness.scenario]
fn exclusive_and_counting_permits_enforce_limits_and_monotonic_fences() {
    let reg = FleetClaimRegistry::default();
    let a1 = agent("kiln", "aspen1", "eff-1");
    let a2 = agent("kiln", "aspen2", "eff-2");
    let a3 = agent("kiln", "aspen3", "eff-3");

    // Acquire exclusive deploy lock + 1 counting permit from a pool of 2 atomically.
    let Ok((reg, lease1)) = acquire_resource_leases(
        &reg,
        ResourceLeaseRequest {
            resources: vec![exclusive("deploy/staging"), counting("pool/builders", 2)],
            holder: a1.clone(),
            purpose: "deploy staging".to_string(),
            lease_ms: DEFAULT_CLAIM_LEASE_MS,
            attempt: None,
        },
        NOW,
    ) else {
        unreachable!("expected lease1 to succeed");
    };
    assert_eq!(lease1.fence, 1);
    assert_eq!(reg.next_fence, 2);
    assert_eq!(reg.active_resource_permits("deploy/staging", NOW), 1);
    assert_eq!(reg.active_resource_permits("pool/builders", NOW), 1);

    // Second holder can take the 2nd counting permit on pool/builders.
    let Ok((reg, lease2)) = acquire_resource_leases(
        &reg,
        ResourceLeaseRequest {
            resources: vec![counting("pool/builders", 2)],
            holder: a2.clone(),
            purpose: "warm cache".to_string(),
            lease_ms: DEFAULT_CLAIM_LEASE_MS,
            attempt: None,
        },
        NOW + 10,
    ) else {
        unreachable!("expected lease2 to succeed");
    };
    assert_eq!(lease2.fence, 2);
    assert_eq!(reg.active_resource_permits("pool/builders", NOW + 10), 2);

    // Third holder is rejected because pool/builders (limit=2) is exhausted.
    let exhausted = acquire_resource_leases(
        &reg,
        ResourceLeaseRequest {
            resources: vec![counting("pool/builders", 2)],
            holder: a3.clone(),
            purpose: "extra build".to_string(),
            lease_ms: DEFAULT_CLAIM_LEASE_MS,
            attempt: None,
        },
        NOW + 20,
    );
    assert_eq!(
        exhausted,
        Err(ResourceLockError::CountingExhausted {
            resource: "pool/builders".to_string(),
            limit: 2,
            active_permits: 2,
        })
    );
    // Registry fence did not advance on rejection.
    assert_eq!(reg.next_fence, 3);

    // Concurrent counting holders both obtain valid lease proofs with matching fences.
    let Ok(proofs1) = lease_proofs_for(&reg, &lease1.identity, NOW + 20) else {
        unreachable!("expected proofs1");
    };
    assert_eq!(proofs1.len(), 2);
    for proof in &proofs1 {
        assert!(proof.active);
        assert_eq!(proof.lease_fence, proof.current_authority_fence);
    }

    // Releasing lease2 frees one counting permit so a3 can acquire it.
    let Ok((reg, released2)) = release_resource_lease(
        &reg,
        &lease2.identity,
        lease2.fence,
        "done".to_string(),
        NOW + 30,
    ) else {
        unreachable!("expected release2");
    };
    assert!(matches!(
        released2.state,
        ResourceLeaseState::Released { .. }
    ));
    let Ok((reg, lease3)) = acquire_resource_leases(
        &reg,
        ResourceLeaseRequest {
            resources: vec![counting("pool/builders", 2)],
            holder: a3,
            purpose: "extra build".to_string(),
            lease_ms: DEFAULT_CLAIM_LEASE_MS,
            attempt: None,
        },
        NOW + 40,
    ) else {
        unreachable!("expected lease3 after release");
    };
    assert_eq!(lease3.fence, 3);
    assert_eq!(reg.active_resource_permits("pool/builders", NOW + 40), 2);
}

#[test]
// r[verify kiln.ci.effects.witness]
fn atomic_multi_resource_acquisition_rolls_back_completely_on_partial_conflict() {
    let reg = FleetClaimRegistry::default();
    let holder_a = agent("kiln", "aspen1", "sess-a");
    let holder_b = agent("kiln", "aspen2", "sess-b");
    let holder_c = agent("kiln", "aspen3", "sess-c");

    // Holder A holds `deploy/beta` exclusively and the only permit of `pool/gpu` (limit=1).
    let Ok((reg, held_a)) = acquire_resource_leases(
        &reg,
        ResourceLeaseRequest {
            resources: vec![exclusive("deploy/beta"), counting("pool/gpu", 1)],
            holder: holder_a.clone(),
            purpose: "hold beta + gpu".to_string(),
            lease_ms: DEFAULT_CLAIM_LEASE_MS,
            attempt: None,
        },
        NOW,
    ) else {
        unreachable!("expected holder_a lease");
    };
    let snapshot_before = reg.clone();

    // Case 1: Holder B requests [deploy/alpha (free), deploy/beta (held)].
    // Must fail with ExclusiveConflict on deploy/beta and acquire ZERO resources.
    let err_exclusive = acquire_resource_leases(
        &reg,
        ResourceLeaseRequest {
            resources: vec![exclusive("deploy/alpha"), exclusive("deploy/beta")],
            holder: holder_b.clone(),
            purpose: "atomic deploy".to_string(),
            lease_ms: DEFAULT_CLAIM_LEASE_MS,
            attempt: None,
        },
        NOW + 10,
    );
    assert_eq!(
        err_exclusive,
        Err(ResourceLockError::ExclusiveConflict {
            resource: "deploy/beta".to_string(),
            held_by: holder_a.label(),
            holder_fence: held_a.fence,
            lease_identity: held_a.identity.clone(),
        })
    );
    assert_eq!(reg, snapshot_before);
    assert_eq!(reg.active_resource_permits("deploy/alpha", NOW + 10), 0);

    // Case 2: Holder B requests [deploy/alpha (free), pool/gpu (exhausted)].
    // Must fail with CountingExhausted on pool/gpu and acquire ZERO resources.
    let err_counting = acquire_resource_leases(
        &reg,
        ResourceLeaseRequest {
            resources: vec![exclusive("deploy/alpha"), counting("pool/gpu", 1)],
            holder: holder_b.clone(),
            purpose: "atomic gpu deploy".to_string(),
            lease_ms: DEFAULT_CLAIM_LEASE_MS,
            attempt: None,
        },
        NOW + 20,
    );
    assert_eq!(
        err_counting,
        Err(ResourceLockError::CountingExhausted {
            resource: "pool/gpu".to_string(),
            limit: 1,
            active_permits: 1,
        })
    );
    assert_eq!(reg.active_resource_permits("deploy/alpha", NOW + 20), 0);

    // Case 3: Mode mismatch on `pool/gpu` (requesting Exclusive while Counting is active).
    let err_mode = acquire_resource_leases(
        &reg,
        ResourceLeaseRequest {
            resources: vec![exclusive("deploy/alpha"), exclusive("pool/gpu")],
            holder: holder_b,
            purpose: "wrong mode".to_string(),
            lease_ms: DEFAULT_CLAIM_LEASE_MS,
            attempt: None,
        },
        NOW + 30,
    );
    assert_eq!(
        err_mode,
        Err(ResourceLockError::ModeMismatch {
            resource: "pool/gpu".to_string(),
            existing_mode: ResourceLockMode::Counting { limit: nz(1) },
            requested_mode: ResourceLockMode::Exclusive,
        })
    );
    assert_eq!(reg.active_resource_permits("deploy/alpha", NOW + 30), 0);

    // Proof of zero partial leak: Holder C can immediately acquire `deploy/alpha`.
    let Ok((reg, lease_c)) = acquire_resource_leases(
        &reg,
        ResourceLeaseRequest {
            resources: vec![exclusive("deploy/alpha")],
            holder: holder_c,
            purpose: "confirm alpha unheld".to_string(),
            lease_ms: DEFAULT_CLAIM_LEASE_MS,
            attempt: None,
        },
        NOW + 40,
    ) else {
        unreachable!("expected holder_c to acquire unheld deploy/alpha");
    };
    assert_eq!(lease_c.fence, 2);
    assert_eq!(reg.active_resource_permits("deploy/alpha", NOW + 40), 1);
}

#[test]
fn renew_expire_sweep_and_stale_fence_detection_work_cleanly() {
    let reg = FleetClaimRegistry::default();
    let holder_a = agent("kiln", "aspen1", "sess-a");
    let holder_b = agent("kiln", "aspen2", "sess-b");

    let Ok((reg, lease_a)) = acquire_resource_leases(
        &reg,
        ResourceLeaseRequest {
            resources: vec![exclusive("deploy/prod")],
            holder: holder_a,
            purpose: "prod deploy".to_string(),
            lease_ms: MIN_CLAIM_LEASE_MS,
            attempt: None,
        },
        NOW,
    ) else {
        unreachable!("expected lease_a");
    };

    // Wrong fence on renew/release fails closed.
    assert_eq!(
        renew_resource_lease(
            &reg,
            &lease_a.identity,
            lease_a.fence + 99,
            MIN_CLAIM_LEASE_MS,
            NOW + 1_000,
        ),
        Err(ResourceLockError::StaleFence {
            identity: lease_a.identity.clone(),
            expected_fence: lease_a.fence,
            provided_fence: lease_a.fence + 99,
        })
    );

    // Valid renew extends expiry.
    let Ok((reg, renewed_a)) = renew_resource_lease(
        &reg,
        &lease_a.identity,
        lease_a.fence,
        MIN_CLAIM_LEASE_MS * 2,
        NOW + 1_000,
    ) else {
        unreachable!("expected renew_a");
    };
    assert_eq!(renewed_a.expires_ms, NOW + 1_000 + MIN_CLAIM_LEASE_MS * 2);

    // After expiry, sweep marks lease_a expired and holder_b can acquire fence 2.
    let after_expiry = renewed_a.expires_ms + 1;
    let (reg, swept) = sweep_resource_leases(&reg, after_expiry);
    assert_eq!(swept, vec![lease_a.identity.clone()]);

    let Ok((reg, lease_b)) = acquire_resource_leases(
        &reg,
        ResourceLeaseRequest {
            resources: vec![exclusive("deploy/prod")],
            holder: holder_b,
            purpose: "takeover deploy".to_string(),
            lease_ms: MIN_CLAIM_LEASE_MS,
            attempt: None,
        },
        after_expiry + 10,
    ) else {
        unreachable!("expected lease_b after sweep");
    };
    assert_eq!(lease_b.fence, 2);

    // Old lease_a now yields inactive proof with stale fence (lease_fence=1 < current_authority_fence=2).
    let Ok(stale_proofs) = lease_proofs_for(&reg, &lease_a.identity, after_expiry + 10) else {
        unreachable!("expected stale proofs");
    };
    let Some(first_proof) = stale_proofs.first() else {
        unreachable!("expected proof entry");
    };
    assert!(!first_proof.active);
    assert_eq!(first_proof.lease_fence, 1);
    assert_eq!(first_proof.current_authority_fence, 2);
}

#[test]
fn legacy_fleet_claim_registry_json_without_resource_leases_still_deserializes() {
    let empty_registry = FleetClaimRegistry::default();
    let Ok(json) = serde_json::to_string(&empty_registry) else {
        unreachable!("expected serialization");
    };
    assert!(!json.contains("resource_leases"));

    let legacy_json = r#"{"claims":{},"next_fence":1}"#;
    let decoded: Result<FleetClaimRegistry, _> = serde_json::from_str(legacy_json);
    assert_eq!(decoded.ok(), Some(empty_registry));
}
