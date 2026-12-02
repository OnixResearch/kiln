//! Shared fixtures and ledger helpers for host-owner unit tests.

pub(super) const HOST_OWNER_EXPORT: &str =
    include_str!("../../../../../../fixtures/fair-admission/host-owner.json");
pub(super) const NOW: u64 = 1_000_000;

pub(super) fn id(value: &str) -> crate::types::ContentId {
    crate::types::ContentId::from_blake3_hex(blake3::hash(value.as_bytes()).to_hex().as_str())
        .unwrap_or_else(|_| unreachable!())
}

pub(super) fn alias(value: &str) -> crate::types::Alias {
    crate::types::Alias::new(value).unwrap_or_else(|_| unreachable!())
}

pub(super) fn ok<T, E: core::fmt::Debug>(result: core::result::Result<T, E>) -> T {
    match result {
        Ok(value) => value,
        Err(error) => unreachable!("{error:?}"),
    }
}

pub(super) fn code<T: core::fmt::Debug>(
    result: crate::types::CoreResult<T>,
) -> alloc::string::String {
    match result {
        Ok(value) => unreachable!("expected refusal, got {value:?}"),
        Err(error) => error.code,
    }
}

pub(super) fn profile() -> crate::guard::nodes::HostOwnerProfile {
    let profile: crate::guard::nodes::HostOwnerProfile =
        ok(serde_json::from_str(HOST_OWNER_EXPORT));
    ok(profile.validate());
    profile
}

/// Two concurrently active works on a one-slot host.
pub(super) fn two_active() -> crate::guard::nodes::HostOwnerProfile {
    let mut profile = profile();
    profile.limits.max_active = 2;
    ok(profile.validate());
    profile
}

pub(super) fn work(
    profile: &crate::guard::nodes::HostOwnerProfile,
    repository: &str,
    issue: u64,
) -> crate::ImplementationWork {
    let native = alloc::format!("{repository}#{issue}");
    crate::ImplementationWork {
        schema: crate::IMPLEMENTATION_WORK_SCHEMA.into(),
        revision: 1,
        actor: "operator".into(),
        repository: repository.into(),
        project: "implementer-sandbox".into(),
        base: None,
        title: alloc::format!("issue {issue}"),
        requested_outcome: "fix".into(),
        acceptance: alloc::vec![crate::AcceptanceObligation {
            id: "a".into(),
            statement: "tested".into(),
        }],
        dependencies: alloc::vec![],
        permitted_paths: alloc::vec!["src".into()],
        permitted_effects: alloc::collections::BTreeSet::from(["write_source".into()]),
        verification_profile: ok(profile
            .repositories
            .first()
            .and_then(|entry| entry.classes.first())
            .ok_or(()))
        .verification_profile
        .clone(),
        budget: crate::WorkBudget {
            attempts: 1,
            minutes_per_attempt: 20,
        },
        terminal_policy: crate::TerminalPolicy::VerifiedPullRequest,
        priority: 1,
        aliases: alloc::vec![crate::SourceRef {
            kind: crate::WorkSourceKind::GitHubIssue,
            source: ok(crate::types::ExternalRef::new("github", "issue", &native)),
            native_id: native.clone(),
            version: id(&native),
        }],
    }
}

pub(super) fn sandbox(
    profile: &crate::guard::nodes::HostOwnerProfile,
    issue: u64,
) -> crate::ImplementationWork {
    work(profile, "onixresearch/implementer-sandbox", issue)
}

pub(super) fn claim(name: &str) -> kiln_ci_core::fair_admission::ClaimRef {
    kiln_ci_core::fair_admission::ClaimRef {
        attempt: id(name),
        fence: 1,
    }
}

pub(super) fn enrollment() -> crate::Enrollment {
    crate::Enrollment {
        repositories: alloc::collections::BTreeSet::from([
            "onixresearch/implementer-sandbox".into()
        ]),
        actors: alloc::collections::BTreeSet::from(["operator".into()]),
    }
}

/// The current ready work ledger for `works`.
pub(super) fn work_ledger(works: &[&crate::ImplementationWork]) -> crate::WorkLedger {
    let enrollment = enrollment();
    let mut ledger = crate::WorkLedger::default();
    for item in works {
        ok(ledger.admit(item, None, &enrollment));
    }
    ledger
}

/// Configure, root, queue, observe and claim through the existing ledger.
pub(super) fn admitted(
    profile: &crate::guard::nodes::HostOwnerProfile,
    works: &[&crate::ImplementationWork],
) -> kiln_ci_core::fair_admission::AdmissionLedger {
    let mut ledger = kiln_ci_core::fair_admission::AdmissionLedger::default();
    ok(ledger.configure(ok(profile.policy())));
    ok(ledger.add_root(ok(profile.root_account())));
    for item in works {
        let reason = ok(ledger.enqueue(ok(profile.queue_item(item, NOW)), NOW));
        assert_eq!(
            reason,
            kiln_ci_core::fair_admission::AdmissionReason::Waiting
        );
    }
    ok(ledger.observe(ok(profile.usage_observation(&ledger, NOW))));
    let inputs = ok(profile.eligibility(
        &ledger,
        &work_ledger(works),
        &crate::AttemptLedger::default(),
        &enrollment(),
        NOW,
    ));
    assert_eq!(inputs.len(), works.len());
    ok(ledger.select(&inputs, NOW));
    ledger
}

pub(super) fn reserve(
    profile: &crate::guard::nodes::HostOwnerProfile,
    ledger: &mut kiln_ci_core::fair_admission::AdmissionLedger,
    item: &crate::ImplementationWork,
    claim_ref: &kiln_ci_core::fair_admission::ClaimRef,
    now: u64,
) -> kiln_ci_core::fair_admission::OwnerReservation {
    let crate::guard::nodes::HostReservationPlan::Request(request) =
        ok(profile.plan_reservation(ledger, item, claim_ref, u64::MAX, now))
    else {
        unreachable!("fresh claim must plan a new request")
    };
    ok(ledger.request(request.clone(), now));
    let crate::guard::nodes::HostOwnerDecision::Committed(reply) =
        ok(profile.decide(ledger, &request, now))
    else {
        unreachable!("free host capacity must commit")
    };
    assert_eq!(
        ok(ledger.owner_reply(&reply, now)),
        kiln_ci_core::fair_admission::AdmissionReason::Eligible
    );
    request
}
