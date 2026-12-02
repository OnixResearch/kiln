//! Profile validation, registration, and reservation commit tests.

#[test]
fn export_admits_with_the_derived_policy_account_and_queue_row() {
    let profile = super::fixture::profile();
    let policy = super::fixture::ok(profile.policy());
    assert_eq!(
        policy.accounting_basis,
        super::fixture::ok(profile.accounting_basis())
    );
    assert_eq!(policy.shares.len(), 1);
    let item = super::fixture::ok(
        profile.queue_item(&super::fixture::sandbox(&profile, 1), super::fixture::NOW),
    );
    assert_eq!(item.repository.as_str(), "onixresearch/implementer-sandbox");
    assert_eq!(
        item.required_owners,
        alloc::collections::BTreeMap::from([(
            profile.owner.provider.clone(),
            kiln_ci_core::fair_admission::ChargeKind::Execution
        )])
    );
    assert_eq!(item.budget, profile.per_work);
    assert_eq!(item.deadline_ms, profile.deadline_ms);
    // A capacity value change keeps the accounting basis and policy identity.
    let mut grown = profile.clone();
    grown.owner.capacity =
        alloc::collections::BTreeMap::from([(super::fixture::alias("worker_slots"), 2)]);
    grown.owner.generation = 2;
    assert_eq!(super::fixture::ok(grown.policy()), policy);
}

#[test]
fn rust_readmission_refuses_what_the_contract_refuses() {
    let mut over = super::fixture::profile();
    over.per_work =
        alloc::collections::BTreeMap::from([(super::fixture::alias("worker_slots"), 2)]);
    over.quota = alloc::collections::BTreeMap::from([(super::fixture::alias("worker_slots"), 4)]);
    assert_eq!(super::fixture::code(over.validate()), "host_owner_profile");
    let mut window = super::fixture::profile();
    window.owner.observation_ttl_ms = window.limits.max_observation_age_ms + 1;
    assert_eq!(
        super::fixture::code(window.validate()),
        "host_owner_profile"
    );
    let mut upper = super::fixture::profile();
    super::fixture::ok(upper.repositories.first_mut().ok_or(())).repository =
        "OnixResearch/implementer-sandbox".into();
    assert_eq!(super::fixture::code(upper.validate()), "host_owner_profile");
    let mut empty = super::fixture::profile();
    empty.repositories.clear();
    assert_eq!(super::fixture::code(empty.validate()), "host_owner_profile");
    let mut class = super::fixture::profile();
    super::fixture::ok(
        class
            .repositories
            .first_mut()
            .and_then(|entry| entry.classes.get_mut(1))
            .ok_or(()),
    )
    .name = super::fixture::alias("bug");
    assert_eq!(super::fixture::code(class.validate()), "host_owner_profile");
    let mut quota = super::fixture::profile();
    quota.quota = alloc::collections::BTreeMap::from([(super::fixture::alias("cpu_ms"), 4)]);
    assert_eq!(super::fixture::code(quota.validate()), "host_owner_profile");
    let mut generation = super::fixture::profile();
    generation.owner.generation = 0;
    assert_eq!(
        super::fixture::code(generation.validate()),
        "host_owner_profile"
    );
}

#[test]
fn unregistered_repository_or_class_is_never_queued_or_reserved() {
    let profile = super::fixture::profile();
    let other = super::fixture::work(&profile, "onixresearch/other", 1);
    assert_eq!(
        super::fixture::code(profile.queue_item(&other, super::fixture::NOW)),
        "host_owner_unregistered"
    );
    let mut unknown_class = super::fixture::sandbox(&profile, 1);
    unknown_class.verification_profile = super::fixture::id("unregistered-checks");
    assert_eq!(
        super::fixture::code(profile.queue_item(&unknown_class, super::fixture::NOW)),
        "host_owner_unregistered"
    );
    let ledger = super::fixture::admitted(&profile, &[]);
    assert_eq!(
        super::fixture::code(profile.plan_reservation(
            &ledger,
            &other,
            &super::fixture::claim("a"),
            u64::MAX,
            super::fixture::NOW
        )),
        "host_owner_unregistered"
    );
    // Registered but never queued work has no owner request either.
    assert_eq!(
        super::fixture::code(profile.plan_reservation(
            &ledger,
            &super::fixture::sandbox(&profile, 1),
            &super::fixture::claim("a"),
            u64::MAX,
            super::fixture::NOW
        )),
        "host_owner_unqueued"
    );
}

#[test]
fn reservation_commits_for_the_sandbox_claim_and_permits_dispatch_intent() {
    let profile = super::fixture::profile();
    let issue = super::fixture::sandbox(&profile, 1);
    let work_version = super::fixture::ok(issue.identity());
    let mut ledger = super::fixture::admitted(&profile, &[&issue]);
    let attempt = super::fixture::claim("attempt-1");
    // An unclaimed queue row cannot be reserved.
    assert_eq!(
        super::fixture::code(profile.plan_reservation(
            &ledger,
            &issue,
            &attempt,
            u64::MAX,
            super::fixture::NOW
        )),
        "host_owner_claim"
    );
    super::fixture::ok(ledger.bind_claim(&work_version, attempt.clone()));
    let request =
        super::fixture::reserve(&profile, &mut ledger, &issue, &attempt, super::fixture::NOW);
    let retained = super::fixture::ok(ledger.reservations.get(&request.operation).ok_or(()));
    assert_eq!(
        retained.state,
        kiln_ci_core::fair_admission::ReservationState::Committed
    );
    assert_eq!(
        retained.kind,
        kiln_ci_core::fair_admission::ChargeKind::Execution
    );
    let account = super::fixture::ok(
        ledger
            .accounts
            .get(&super::fixture::ok(profile.account_identity()))
            .ok_or(()),
    );
    assert_eq!(
        account.available,
        alloc::collections::BTreeMap::from([(super::fixture::alias("worker_slots"), 3)])
    );
    // Replay plans the retained operation and never a second request.
    assert_eq!(
        super::fixture::ok(profile.plan_reservation(
            &ledger,
            &issue,
            &attempt,
            u64::MAX,
            super::fixture::NOW + 1
        )),
        crate::guard::nodes::HostReservationPlan::Retained(retained.clone())
    );
    // The campaign root is recognised as a host-owner account; another is not.
    assert!(super::fixture::ok(
        crate::guard::nodes::is_host_owner_account(
            &ledger,
            &super::fixture::ok(profile.account_identity())
        )
    ));
    assert!(!super::fixture::ok(
        crate::guard::nodes::is_host_owner_account(&ledger, &super::fixture::id("other-account"))
    ));
    let policy = super::fixture::ok(ledger.policy_ref());
    super::fixture::ok(ledger.dispatch_intent(
        &request.operation,
        &policy,
        &attempt,
        1,
        super::fixture::NOW + 1,
    ));
}
