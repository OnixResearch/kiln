//! Capacity, staleness, duplicate, release, and blocked-work tests.

#[test]
fn stale_or_foreign_generation_observation_is_refused() {
    let profile = super::fixture::profile();
    let issue = super::fixture::sandbox(&profile, 1);
    let mut ledger = super::fixture::admitted(&profile, &[&issue]);
    let attempt = super::fixture::claim("attempt-1");
    super::fixture::ok(ledger.bind_claim(&super::fixture::ok(issue.identity()), attempt.clone()));
    let later = super::fixture::NOW + profile.owner.observation_ttl_ms;
    assert_eq!(
        super::fixture::code(profile.plan_reservation(&ledger, &issue, &attempt, u64::MAX, later)),
        "host_owner_stale"
    );
    let mut bumped = profile.clone();
    bumped.owner.generation = 2;
    assert_eq!(
        super::fixture::code(bumped.plan_reservation(
            &ledger,
            &issue,
            &attempt,
            u64::MAX,
            super::fixture::NOW
        )),
        "host_owner_stale"
    );
}

fn assert_only_one_slot_invited(
    profile: &crate::guard::nodes::HostOwnerProfile,
    first: &crate::ImplementationWork,
    second: &crate::ImplementationWork,
) {
    let mut capped = kiln_ci_core::fair_admission::AdmissionLedger::default();
    super::fixture::ok(capped.configure(super::fixture::ok(profile.policy())));
    super::fixture::ok(capped.add_root(super::fixture::ok(profile.root_account())));
    for item in [first, second] {
        super::fixture::ok(capped.enqueue(
            super::fixture::ok(profile.queue_item(item, super::fixture::NOW)),
            super::fixture::NOW,
        ));
    }
    let invited = super::fixture::ok(profile.eligibility(
        &capped,
        &super::fixture::work_ledger(&[first, second]),
        &crate::AttemptLedger::default(),
        &super::fixture::enrollment(),
        super::fixture::NOW,
    ));
    assert_eq!(
        invited
            .iter()
            .filter(|input| input.reason == kiln_ci_core::fair_admission::AdmissionReason::Eligible)
            .count(),
        1
    );
}

#[test]
fn second_work_beyond_registered_capacity_is_refused_and_waits() {
    let profile = super::fixture::two_active();
    let first = super::fixture::sandbox(&profile, 1);
    let second = super::fixture::sandbox(&profile, 2);
    assert_only_one_slot_invited(&profile, &first, &second);
    let mut wide = profile.clone();
    wide.owner.capacity =
        alloc::collections::BTreeMap::from([(super::fixture::alias("worker_slots"), 2)]);
    let mut ledger = super::fixture::admitted(&wide, &[&first, &second]);
    let (a, b) = (
        super::fixture::claim("attempt-1"),
        super::fixture::claim("attempt-2"),
    );
    super::fixture::ok(ledger.bind_claim(&super::fixture::ok(first.identity()), a.clone()));
    super::fixture::ok(ledger.bind_claim(&super::fixture::ok(second.identity()), b.clone()));
    super::fixture::reserve(&profile, &mut ledger, &first, &a, super::fixture::NOW);
    assert_eq!(
        super::fixture::code(profile.plan_reservation(
            &ledger,
            &second,
            &b,
            u64::MAX,
            super::fixture::NOW
        )),
        "host_owner_capacity"
    );
    let inputs = super::fixture::ok(profile.eligibility(
        &ledger,
        &crate::WorkLedger::default(),
        &crate::AttemptLedger::default(),
        &super::fixture::enrollment(),
        super::fixture::NOW + 1,
    ));
    let waiting = super::fixture::ok(
        inputs
            .iter()
            .find(|input| input.work_version == super::fixture::ok(second.identity()))
            .ok_or(()),
    );
    assert_eq!(
        waiting.reason,
        kiln_ci_core::fair_admission::AdmissionReason::Waiting
    );
    let mut freed = profile.clone();
    freed.owner.capacity =
        alloc::collections::BTreeMap::from([(super::fixture::alias("worker_slots"), 2)]);
    let crate::guard::nodes::HostReservationPlan::Request(raced) = super::fixture::ok(
        freed.plan_reservation(&ledger, &second, &b, u64::MAX, super::fixture::NOW),
    ) else {
        unreachable!("unheld second work plans a request")
    };
    assert_eq!(
        super::fixture::ok(profile.decide(&ledger, &raced, super::fixture::NOW)),
        crate::guard::nodes::HostOwnerDecision::OverCapacity
    );
}

#[test]
fn duplicate_reservation_for_the_same_work_is_refused() {
    let profile = super::fixture::profile();
    let issue = super::fixture::sandbox(&profile, 1);
    let mut ledger = super::fixture::admitted(&profile, &[&issue]);
    let attempt = super::fixture::claim("attempt-1");
    super::fixture::ok(ledger.bind_claim(&super::fixture::ok(issue.identity()), attempt.clone()));
    super::fixture::reserve(&profile, &mut ledger, &issue, &attempt, super::fixture::NOW);
    // A new registration generation cannot mint a second grant for held work.
    let mut bumped = profile.clone();
    bumped.owner.generation = 2;
    let fresh = super::fixture::ok(bumped.eligibility(
        &ledger,
        &crate::WorkLedger::default(),
        &crate::AttemptLedger::default(),
        &super::fixture::enrollment(),
        super::fixture::NOW + 1,
    ));
    super::fixture::ok(ledger.select(&fresh, super::fixture::NOW + 1));
    assert_eq!(
        super::fixture::code(bumped.plan_reservation(
            &ledger,
            &issue,
            &attempt,
            u64::MAX,
            super::fixture::NOW + 1
        )),
        "host_owner_duplicate"
    );
    assert_eq!(ledger.reservations.len(), 1);
}

#[test]
fn release_needs_an_observed_terminal_attempt() {
    let profile = super::fixture::profile();
    let issue = super::fixture::sandbox(&profile, 1);
    let mut ledger = super::fixture::admitted(&profile, &[&issue]);
    let attempt = super::fixture::claim("attempt-1");
    super::fixture::ok(ledger.bind_claim(&super::fixture::ok(issue.identity()), attempt.clone()));
    // Nothing reserved: nothing to release.
    assert_eq!(
        super::fixture::code(profile.plan_release(
            &ledger,
            &crate::AttemptLedger::default(),
            &attempt
        )),
        "host_owner_release_missing"
    );
    super::fixture::reserve(&profile, &mut ledger, &issue, &attempt, super::fixture::NOW);
    // The attempt ledger has no terminal observation of the holder.
    assert_eq!(
        super::fixture::code(profile.plan_release(
            &ledger,
            &crate::AttemptLedger::default(),
            &attempt
        )),
        "host_owner_release_unobserved"
    );
}

#[test]
fn a_live_claim_on_work_that_is_no_longer_ready_does_not_take_the_slot() {
    let profile = super::fixture::two_active();
    // The claimed work now depends on work that does not exist: not ready.
    let mut blocked = super::fixture::sandbox(&profile, 1);
    blocked.dependencies = alloc::vec![super::fixture::id("missing-dependency")];
    let ready = super::fixture::sandbox(&profile, 2);
    let works = super::fixture::work_ledger(&[&blocked, &ready]);
    let mut attempts = crate::AttemptLedger::default();
    let live =
        super::fixture::ok(attempts.claim(&blocked, super::fixture::NOW, crate::DEFAULT_LEASE_MS));
    let mut ledger = kiln_ci_core::fair_admission::AdmissionLedger::default();
    super::fixture::ok(ledger.configure(super::fixture::ok(profile.policy())));
    super::fixture::ok(ledger.add_root(super::fixture::ok(profile.root_account())));
    for item in [&blocked, &ready] {
        super::fixture::ok(ledger.enqueue(
            super::fixture::ok(profile.queue_item(item, super::fixture::NOW)),
            super::fixture::NOW,
        ));
    }
    super::fixture::ok(ledger.bind_claim(
        &super::fixture::ok(blocked.identity()),
        kiln_ci_core::fair_admission::ClaimRef {
            attempt: live.identity.clone(),
            fence: live.fence,
        },
    ));
    let inputs = super::fixture::ok(profile.eligibility(
        &ledger,
        &works,
        &attempts,
        &super::fixture::enrollment(),
        super::fixture::NOW + 1,
    ));
    let reason = |item: &crate::ImplementationWork| {
        super::fixture::ok(
            inputs
                .iter()
                .find(|input| input.work_version == super::fixture::ok(item.identity()))
                .map(|input| input.reason)
                .ok_or(()),
        )
    };
    assert_eq!(
        reason(&ready),
        kiln_ci_core::fair_admission::AdmissionReason::Eligible
    );
    assert_eq!(
        reason(&blocked),
        kiln_ci_core::fair_admission::AdmissionReason::Waiting
    );
}
