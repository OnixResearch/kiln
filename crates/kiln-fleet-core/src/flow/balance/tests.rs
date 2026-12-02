use alloc::string::ToString;

fn cand(id: &str, tenant: &str, priority: u8, needs_gpu: bool) -> super::FairWorkCandidate {
    super::FairWorkCandidate {
        work_id: id.to_string(),
        tenant: tenant.to_string(),
        repository: "onixresearch/kiln".to_string(),
        priority,
        needs_gpu,
    }
}

#[test]
fn anti_starvation_heavy_p1_user_cannot_starve_idle_teammate() {
    let mut candidates = alloc::vec::Vec::with_capacity(52);
    for idx in 0..50 {
        candidates.push(cand(&alloc::format!("alice-{idx:02}"), "alice", 1, false));
    }
    candidates.push(cand("bob-01", "bob", 50, false));
    candidates.push(cand("bob-02", "bob", 50, false));

    let plan = super::rank_work_fair_share(
        &candidates,
        &[],
        &[],
        super::FleetCapacity {
            total_attempt_slots: 4,
            total_gpu_slots: 1,
        },
    );

    assert_eq!(plan.admitted_count, 4);
    assert_eq!(plan.borrowed_count, 0);
    let admitted_ids: alloc::vec::Vec<&str> = plan
        .entries
        .iter()
        .filter(|e| e.decision.is_admitted())
        .map(|e| e.work_id.as_str())
        .collect();
    assert_eq!(
        admitted_ids,
        alloc::vec!["alice-00", "bob-01", "alice-01", "bob-02"]
    );
    assert_eq!(plan.deferred_capacity_count, 48);
}

#[test]
fn weighted_share_grants_proportional_slots_and_exact_u128_order() {
    let candidates = alloc::vec![
        cand("heavy-1", "heavy", 10, false),
        cand("heavy-2", "heavy", 10, false),
        cand("heavy-3", "heavy", 10, false),
        cand("light-1", "light", 10, false),
        cand("light-2", "light", 10, false),
    ];
    let quotas = alloc::vec![
        super::TenantQuota {
            tenant: "heavy".to_string(),
            weight: 2,
            max_active_attempts: 4,
            max_gpu_slots: 1,
            borrow_idle: false,
        },
        super::TenantQuota {
            tenant: "light".to_string(),
            weight: 1,
            max_active_attempts: 4,
            max_gpu_slots: 1,
            borrow_idle: false,
        },
    ];
    let plan = super::rank_work_fair_share(
        &candidates,
        &quotas,
        &[],
        super::FleetCapacity {
            total_attempt_slots: 3,
            total_gpu_slots: 0,
        },
    );
    let admitted: alloc::vec::Vec<&str> = plan
        .entries
        .iter()
        .filter(|e| e.decision == super::FairWorkDecision::Admit)
        .map(|e| e.tenant.as_str())
        .collect();
    assert_eq!(admitted, alloc::vec!["heavy", "light", "heavy"]);
}

#[test]
fn idle_borrowing_and_hard_cap_refusal_work_accurately() {
    let candidates = alloc::vec![
        cand("a1", "alice", 10, false),
        cand("a2", "alice", 10, false),
        cand("a3", "alice", 10, false),
        cand("a4", "alice", 10, false),
        cand("b1", "bob", 10, false),
        cand("b2", "bob", 10, false),
        cand("b3", "bob", 10, false),
    ];
    let quotas = alloc::vec![
        super::TenantQuota {
            tenant: "alice".to_string(),
            weight: 1,
            max_active_attempts: 2,
            max_gpu_slots: 1,
            borrow_idle: true,
        },
        super::TenantQuota {
            tenant: "bob".to_string(),
            weight: 1,
            max_active_attempts: 1,
            max_gpu_slots: 1,
            borrow_idle: false,
        },
    ];
    let plan = super::rank_work_fair_share(
        &candidates,
        &quotas,
        &[],
        super::FleetCapacity {
            total_attempt_slots: 5,
            total_gpu_slots: 1,
        },
    );

    assert_eq!(plan.admitted_count, 3);
    assert_eq!(plan.borrowed_count, 2);
    assert_eq!(plan.deferred_quota_count, 2);
    assert_eq!(plan.deferred_capacity_count, 0);

    let bob_deferred: alloc::vec::Vec<&super::FairScheduleEntry> = plan
        .entries
        .iter()
        .filter(|e| {
            e.tenant == "bob" && matches!(e.decision, super::FairWorkDecision::DeferQuota { .. })
        })
        .collect();
    assert_eq!(bob_deferred.len(), 2);
}

#[test]
fn gpu_dominant_share_prefers_lower_gpu_consumer_and_handles_zero_capacity() {
    let candidates = alloc::vec![
        cand("gpu-alice", "alice", 1, true),
        cand("gpu-bob", "bob", 50, true),
    ];
    let usage = alloc::vec![
        super::TenantUsage {
            tenant: "alice".to_string(),
            active_attempts: 1,
            active_gpu_slots: 1,
        },
        super::TenantUsage {
            tenant: "bob".to_string(),
            active_attempts: 2,
            active_gpu_slots: 0,
        },
    ];
    let quotas = alloc::vec![
        super::TenantQuota {
            tenant: "alice".to_string(),
            weight: 1,
            max_active_attempts: 4,
            max_gpu_slots: 2,
            borrow_idle: true,
        },
        super::TenantQuota {
            tenant: "bob".to_string(),
            weight: 1,
            max_active_attempts: 4,
            max_gpu_slots: 2,
            borrow_idle: true,
        },
    ];
    let plan = super::rank_work_fair_share(
        &candidates,
        &quotas,
        &usage,
        super::FleetCapacity {
            total_attempt_slots: 10,
            total_gpu_slots: 2,
        },
    );
    assert_eq!(plan.admitted_count, 1);
    assert_eq!(
        plan.entries.first().map(|e| e.work_id.as_str()),
        Some("gpu-bob")
    );
    assert_eq!(
        plan.entries.get(1).map(|e| &e.decision),
        Some(&super::FairWorkDecision::DeferCapacity)
    );
    assert_eq!(plan.status.active_attempts, 3);
    assert_eq!(plan.status.active_gpu_slots, 1);

    let zero_plan = super::rank_work_fair_share(
        &candidates,
        &quotas,
        &[],
        super::FleetCapacity {
            total_attempt_slots: 0,
            total_gpu_slots: 0,
        },
    );
    assert_eq!(zero_plan.admitted_count, 0);
    assert_eq!(zero_plan.deferred_capacity_count, 2);
}

#[test]
fn deterministic_tie_breaking_and_weight_zero_guard() {
    let candidates = alloc::vec![
        cand("w-charlie", "t1", 20, false),
        cand("w-alpha", "t1", 20, false),
        cand("w-bravo", "t1", 10, false),
    ];
    let quotas = alloc::vec![super::TenantQuota {
        tenant: "t1".to_string(),
        weight: 0,
        max_active_attempts: 3,
        max_gpu_slots: 1,
        borrow_idle: false,
    }];
    let plan = super::rank_work_fair_share(
        &candidates,
        &quotas,
        &[],
        super::FleetCapacity {
            total_attempt_slots: 3,
            total_gpu_slots: 0,
        },
    );
    let order: alloc::vec::Vec<&str> = plan.entries.iter().map(|e| e.work_id.as_str()).collect();
    assert_eq!(order, alloc::vec!["w-bravo", "w-alpha", "w-charlie"]);
    assert_eq!(
        plan.status.tenants.first().map(|t| t.weight),
        Some(super::DEFAULT_TENANT_WEIGHT)
    );
}

#[test]
fn rational_widening_cross_multiplication_never_overflows() {
    let big_a = super::math::Rational::new(u128::MAX - 1, u128::MAX);
    let big_b = super::math::Rational::new(u128::MAX - 2, u128::MAX);
    assert_eq!(big_a.cmp(&big_b), core::cmp::Ordering::Greater);
    assert_eq!(big_a.cmp(&big_a), core::cmp::Ordering::Equal);
}
