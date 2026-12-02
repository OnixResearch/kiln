//! Open observation, terminal recording, and binding validation tests.

use alloc::string::ToString;

pub(super) fn content(character: char) -> crate::types::ContentId {
    crate::types::ContentId::from_blake3_hex(character.to_string().repeat(64))
        .unwrap_or_else(|_| unreachable!())
}

pub(super) fn work() -> crate::ImplementationWork {
    crate::ImplementationWork {
        schema: crate::IMPLEMENTATION_WORK_SCHEMA.to_string(),
        revision: 1,
        actor: "operator".to_string(),
        repository: "onix/kiln".to_string(),
        project: "kiln".to_string(),
        base: None,
        title: "Metrics work".to_string(),
        requested_outcome: "implement".to_string(),
        acceptance: alloc::vec![crate::AcceptanceObligation {
            id: "accepted".to_string(),
            statement: "verified".to_string(),
        }],
        dependencies: alloc::vec::Vec::new(),
        permitted_paths: alloc::vec!["crates".to_string()],
        permitted_effects: alloc::collections::BTreeSet::from(["write_source".to_string()]),
        verification_profile: content('9'),
        budget: crate::WorkBudget {
            attempts: 2,
            minutes_per_attempt: 60,
        },
        terminal_policy: crate::TerminalPolicy::VerifiedPullRequest,
        priority: 1,
        aliases: alloc::vec![crate::SourceRef {
            kind: crate::WorkSourceKind::GitHubIssue,
            source: crate::types::ExternalRef::new("github", "issue", "onix/kiln#56")
                .unwrap_or_else(|_| unreachable!()),
            native_id: "onix/kiln#56".to_string(),
            version: content('1'),
        }],
    }
}

#[test]
// r[verify kiln.implementation.metrics.scenario.open] r[verify kiln.implementation.metrics.scenario.default_off]
fn observes_an_open_attempt_without_cost_data() {
    let mut ledger = crate::AttemptLedger::default();
    let attempt = ledger
        .claim(&work(), 1_000, crate::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    let metrics = ledger
        .observe_metrics(
            &attempt.identity,
            attempt.fence,
            1_250,
            super::super::AttemptUsage::default(),
            alloc::vec::Vec::new(),
        )
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    assert!(metrics.open);
    assert_eq!(metrics.elapsed_ms, 250);
    assert_eq!(
        metrics.usage.tokens,
        super::super::TokenObservation::Absent {
            reason: super::super::AbsenceReason::NotReported,
        }
    );
    assert_eq!(
        metrics.usage.auxiliary_calls,
        super::super::AuxiliaryCallObservation::Absent {
            reason: super::super::AbsenceReason::NotReported,
        }
    );
    assert!(
        ledger.metrics(&attempt.identity).is_none(),
        "observation alone records nothing"
    );
}

#[test]
// r[verify kiln.implementation.metrics.scenario.terminal] r[verify kiln.implementation.metrics.scenario.retained]
fn records_a_terminal_receipt_once_with_observed_usage() {
    let mut ledger = crate::AttemptLedger::default();
    let attempt = ledger
        .claim(&work(), 1_000, crate::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    ledger
        .cancel(
            &attempt.identity,
            attempt.fence,
            1_400,
            "operator cancelled",
        )
        .unwrap_or_else(|_| unreachable!());
    let usage = super::super::AttemptUsage {
        tokens: super::super::TokenObservation::Observed { tokens: 1_234 },
        auxiliary_calls: super::super::AuxiliaryCallObservation::Observed { calls: 3 },
        model_turns: super::super::ModelTurnObservation::Observed { turns: 9 },
    };
    let trace = crate::types::ExternalRef::new("lattice", "trace", "run-one")
        .unwrap_or_else(|_| unreachable!());
    let first = ledger
        .record_metrics(
            &attempt.identity,
            attempt.fence,
            1_500,
            usage.clone(),
            alloc::vec![trace.clone()],
        )
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    assert!(!first.open);
    assert_eq!(first.elapsed_ms, 400);
    assert_eq!(first.usage, usage);
    assert_eq!(first.traces, alloc::vec![trace]);
    first
        .validate_for(
            ledger
                .get(&attempt.identity)
                .unwrap_or_else(|| unreachable!()),
        )
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    let second = ledger
        .record_metrics(
            &attempt.identity,
            attempt.fence,
            1_700,
            super::super::AttemptUsage::default(),
            alloc::vec::Vec::new(),
        )
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    assert_eq!(second, first);
}

#[test]
// r[verify kiln.implementation.metrics.scenario.binding]
fn refuses_stale_fences_and_malformed_trace_sets() {
    let mut ledger = crate::AttemptLedger::default();
    let attempt = ledger
        .claim(&work(), 1_000, crate::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    assert!(
        ledger
            .observe_metrics(
                &attempt.identity,
                attempt.fence + 1,
                1_100,
                super::super::AttemptUsage::default(),
                alloc::vec::Vec::new(),
            )
            .is_err()
    );
    let trace = crate::types::ExternalRef::new("lattice", "trace", "run-one")
        .unwrap_or_else(|_| unreachable!());
    assert!(
        ledger
            .observe_metrics(
                &attempt.identity,
                attempt.fence,
                1_100,
                super::super::AttemptUsage::default(),
                alloc::vec![trace.clone(), trace],
            )
            .is_err()
    );
    assert!(
        ledger
            .observe_metrics(
                &attempt.identity,
                attempt.fence,
                999,
                super::super::AttemptUsage::default(),
                alloc::vec::Vec::new(),
            )
            .is_err()
    );
}
