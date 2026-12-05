use alloc::string::ToString;

#[test]
fn pane_lease_acquire_renew_and_conflict() -> Result<(), super::PaneControlConflict> {
    let mut reg = super::PaneLeaseRegistry::new();
    let now = 10_000;

    let s1 = reg.acquire(&super::PaneLeaseAcquireInput {
        machine: "aspen3",
        pane_id: "t2p",
        principal: "alice@onix.dev",
        holder_machine: "alice-laptop",
        ttl_ms: Some(super::MAX_PANE_LEASE_MS + 99_999),
        force_admin: false,
        now_ms: now,
    })?;
    assert_eq!(s1.controller.as_deref(), Some("alice@onix.dev"));
    assert_eq!(s1.controller_machine.as_deref(), Some("alice-laptop"));
    assert_eq!(s1.fence, 1);
    assert_eq!(s1.expires_ms, Some(now + super::MAX_PANE_LEASE_MS));

    let conflict = reg.acquire(&super::PaneLeaseAcquireInput {
        machine: "aspen3",
        pane_id: "t2p",
        principal: "bob@onix.dev",
        holder_machine: "bob-laptop",
        ttl_ms: Some(60_000),
        force_admin: false,
        now_ms: now + 5_000,
    });
    assert!(matches!(
        conflict,
        Err(ref err) if err.holder == "alice@onix.dev" && err.fence == 1
    ));

    let s2 = reg.check_control(
        "aspen3",
        "t2p",
        "alice@onix.dev",
        "alice-laptop",
        now + 10_000,
    )?;
    assert_eq!(s2.fence, 1);
    assert_eq!(
        s2.expires_ms,
        Some(now + 10_000 + super::DEFAULT_PANE_LEASE_MS)
    );
    assert!(
        reg.release("aspen3", "t2p", "bob@onix.dev", false, now + 11_000)
            .is_err()
    );
    Ok(())
}

#[test]
fn pane_lease_force_steal_expiry_and_release() -> Result<(), super::PaneControlConflict> {
    let mut reg = super::PaneLeaseRegistry::new();
    let now = 10_000;
    let _first = reg.acquire(&super::PaneLeaseAcquireInput {
        machine: "aspen3",
        pane_id: "t2p",
        principal: "alice@onix.dev",
        holder_machine: "alice-laptop",
        ttl_ms: Some(60_000),
        force_admin: false,
        now_ms: now,
    })?;

    let stolen = reg.acquire(&super::PaneLeaseAcquireInput {
        machine: "aspen3",
        pane_id: "t2p",
        principal: "admin@onix.dev",
        holder_machine: "britton-desktop",
        ttl_ms: Some(120_000),
        force_admin: true,
        now_ms: now + 12_000,
    })?;
    assert_eq!(stolen.controller.as_deref(), Some("admin@onix.dev"));
    assert_eq!(stolen.fence, 2);
    assert_eq!(stolen.expires_ms, Some(now + 132_000));

    let after_exp =
        reg.check_control("aspen3", "t2p", "bob@onix.dev", "bob-laptop", now + 132_000)?;
    assert_eq!(after_exp.controller.as_deref(), Some("bob@onix.dev"));
    assert_eq!(after_exp.fence, 3);

    let released = reg.release("aspen3", "t2p", "bob@onix.dev", false, now + 133_000)?;
    assert_eq!(released.controller, None);
    assert_eq!(released.expires_ms, None);
    assert_eq!(reg.tracked_pane_count(), 0);
    Ok(())
}

#[test]
fn observers_presence_and_sweep_respect_ttls_and_bounds() -> Result<(), super::PaneControlConflict>
{
    let mut reg = super::PaneLeaseRegistry::new();
    let t0 = 1_000;

    let _acquired = reg.acquire(&super::PaneLeaseAcquireInput {
        machine: "aspen3",
        pane_id: "w1:p1",
        principal: "alice@onix.dev",
        holder_machine: "alice-box",
        ttl_ms: Some(60_000),
        force_admin: false,
        now_ms: t0,
    })?;
    let st = reg.record_observer("aspen3", "w1:p1", "bob@onix.dev", t0 + 1_000);
    assert_eq!(st.observer_count, 1);
    assert_eq!(st.observers, alloc::vec!["bob@onix.dev".to_string()]);

    let _ = reg.record_presence(
        "carol@onix.dev",
        "carol-box",
        &crate::wire_types::PresenceHeartbeatRequest {
            view: "cairn".to_string(),
            machine: None,
            pane_id: None,
            repository: Some("onixresearch/kiln".to_string()),
            change_id: Some("multi-user".to_string()),
        },
        t0 + 2_000,
    );

    let all = reg.all_presence(t0 + 5_000);
    assert_eq!(all.len(), 3);
    let principals: alloc::vec::Vec<&str> = all.iter().map(|e| e.principal.as_str()).collect();
    assert_eq!(
        principals,
        alloc::vec!["alice@onix.dev", "bob@onix.dev", "carol@onix.dev"]
    );

    let t_mid = t0 + 2_000 + super::OBSERVER_TTL_MS;
    let state_mid = reg.state("aspen3", "w1:p1", t_mid);
    assert_eq!(state_mid.controller.as_deref(), Some("alice@onix.dev"));
    assert_eq!(state_mid.observer_count, 0);

    reg.sweep_expired(t_mid);
    let all_mid = reg.all_presence(t_mid);
    assert_eq!(all_mid.len(), 1);
    assert_eq!(
        all_mid.first().map(|e| e.principal.as_str()),
        Some("alice@onix.dev")
    );

    for idx in 0..(super::MAX_OBSERVERS_PER_PANE + 10) {
        let _ = reg.record_observer("aspen3", "w1:p1", &alloc::format!("viewer-{idx:03}"), t_mid);
    }
    let capped = reg.state("aspen3", "w1:p1", t_mid);
    assert_eq!(capped.observer_count, super::MAX_OBSERVERS_PER_PANE);

    reg.sweep_expired(t0 + 60_000 + super::OBSERVER_TTL_MS);
    assert_eq!(reg.tracked_pane_count(), 0);
    assert!(
        reg.all_presence(t0 + 60_000 + super::OBSERVER_TTL_MS)
            .is_empty()
    );
    Ok(())
}

#[test]
fn chaoscontrol_regression_clock_saturation_and_monotonic_fence_after_release_and_sweep() {
    let mut reg = super::PaneLeaseRegistry::new();
    let t0 = 1_733_000_000_000_u64;

    // 1. Saturated u64::MAX clock must fail closed rather than granting a dead-on-arrival lease.
    assert!(
        reg.acquire(&super::PaneLeaseAcquireInput {
            machine: "aspen3",
            pane_id: "t11",
            principal: "alice@onix.dev",
            holder_machine: "aspen3",
            ttl_ms: Some(15_000),
            force_admin: false,
            now_ms: u64::MAX,
        })
        .is_err()
    );

    // 2. Per-pane fence must never regress to 0 after release or sweep_expired.
    let acquired = reg
        .acquire(&super::PaneLeaseAcquireInput {
            machine: "aspen3",
            pane_id: "t11",
            principal: "alice@onix.dev",
            holder_machine: "aspen3",
            ttl_ms: Some(15_000),
            force_admin: false,
            now_ms: t0,
        })
        .unwrap_or_else(|e| unreachable!("acquire failed: {e:?}"));
    assert!(acquired.fence > 0);

    let released = reg
        .release("aspen3", "t11", "alice@onix.dev", false, t0 + 1_000)
        .unwrap_or_else(|e| unreachable!("release failed: {e:?}"));
    assert_eq!(released.fence, acquired.fence);
    assert_eq!(
        reg.state("aspen3", "t11", t0 + 2_000).fence,
        acquired.fence
    );

    reg.sweep_expired(t0 + 60_000);
    assert_eq!(
        reg.state("aspen3", "t11", t0 + 60_000).fence,
        acquired.fence
    );
    assert_eq!(
        reg.record_observer("aspen3", "t11", "bob@onix.dev", t0 + 61_000)
            .fence,
        acquired.fence
    );
}
