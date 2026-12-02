//! Snapshot and obligation plan test fixtures.

use alloc::string::ToString;

pub(super) fn h(c: char) -> crate::types::ContentId {
    crate::types::ContentId::from_blake3_hex(c.to_string().repeat(64))
        .unwrap_or_else(|_| unreachable!())
}

pub(super) fn requirement(
    predicate: &str,
    kind: super::super::EvidenceKind,
    revision: char,
) -> super::super::EvidenceRequirement {
    super::super::EvidenceRequirement {
        predicate: predicate.into(),
        kind,
        requirement_id: alloc::format!("req.{predicate}"),
        owner: "cairn.receipt-owner".into(),
        accepted_revision: h(revision),
        reference: h('e'),
    }
}

pub(super) fn leaf(
    id: &str,
    selection: super::super::NodeSelection,
    evidence: super::super::EvidenceRequirement,
) -> super::super::ObligationNode {
    super::super::ObligationNode {
        id: id.into(),
        kind: super::super::ObligationNodeKind::Evidence,
        parent: Some("verify".into()),
        alternative: None,
        children: alloc::vec::Vec::new(),
        selection,
        conditions: alloc::vec::Vec::new(),
        evidence: alloc::vec![evidence],
        obligation: h('1'),
        guidance: h('2'),
        condition: h('3'),
    }
}

fn plan_nodes() -> alloc::vec::Vec<super::super::ObligationNode> {
    let root = super::super::ObligationNode {
        id: "verify".into(),
        kind: super::super::ObligationNodeKind::AllOf,
        parent: None,
        alternative: None,
        children: alloc::vec![
            "verify.contract".into(),
            "verify.receipt".into(),
            "verify.manual".into(),
        ],
        selection: super::super::NodeSelection::Required,
        conditions: alloc::vec::Vec::new(),
        evidence: alloc::vec::Vec::new(),
        obligation: h('4'),
        guidance: h('5'),
        condition: h('6'),
    };
    alloc::vec![
        root,
        leaf(
            "verify.contract",
            super::super::NodeSelection::Required,
            requirement(
                "receipt.contract",
                super::super::EvidenceKind::Evidence,
                'd',
            ),
        ),
        leaf(
            "verify.receipt",
            super::super::NodeSelection::SelectedAlternative,
            requirement(
                "receipt.freshness",
                super::super::EvidenceKind::Evidence,
                'd',
            ),
        ),
        leaf(
            "verify.manual",
            super::super::NodeSelection::UnselectedAlternative,
            requirement("manual.review", super::super::EvidenceKind::Evidence, 'd'),
        ),
    ]
}

pub(super) fn plan(
    outcome: super::super::ObligationOutcome,
    satisfied: &[&str],
    remaining: &[&str],
) -> super::super::ObligationPlan {
    super::super::ObligationPlan {
        workflow_id: "cairn.verify".into(),
        workflow_version: 1,
        definition_id: "verify".into(),
        binding: h('7'),
        intent: h('8'),
        workflow_policy: h('a'),
        predicate: h('9'),
        subject: h('b'),
        context: h('c'),
        selected_alternatives: alloc::collections::BTreeMap::from([(
            "verify.trace".into(),
            "receipt".into(),
        )]),
        nodes: plan_nodes(),
        observations_supplied: !satisfied.is_empty(),
        evaluation: super::super::ObligationEvaluation {
            outcome,
            proved: outcome == super::super::ObligationOutcome::Proved,
            successful_delivery: outcome == super::super::ObligationOutcome::Proved,
            satisfied: satisfied
                .iter()
                .map(|id| alloc::string::String::from(*id))
                .collect(),
            remaining: remaining
                .iter()
                .map(|id| super::super::RemainingCondition {
                    id: alloc::string::String::from(*id),
                    kind: "evidence".into(),
                    state: "unknown".into(),
                    reason: "observation missing".into(),
                })
                .collect(),
            report: h('f'),
        },
    }
}

fn default_readiness() -> super::super::ReadinessFacts {
    super::super::ReadinessFacts {
        receipt: h('8'),
        input: h('9'),
        policy: h('a'),
        source: h('0'),
        evidence: h('1'),
        valid: true,
        classification: "blocked".into(),
        stages: alloc::vec![super::super::StageReadiness {
            stage: "completion".into(),
            state: super::super::StageState::Blocked,
            decision: h('2'),
        }],
        blockers: alloc::vec![super::super::StableBlocker {
            id: "completion.missing-results".into(),
            stage: "completion".into(),
            code: "missing_results".into(),
            target: "sample".into(),
        }],
        advisory_actions: alloc::vec::Vec::new(),
    }
}

fn default_units() -> alloc::vec::Vec<super::super::WorkUnitFact> {
    alloc::vec![super::super::WorkUnitFact {
        task: Some("t1".into()),
        state: super::super::UnitState::Complete,
        references: alloc::vec![
            super::super::WorkReference {
                kind: super::super::ReferenceKind::Requirement,
                id: "kiln.sample".into(),
                scope: super::super::ReferenceScope::Change,
            },
            super::super::WorkReference {
                kind: super::super::ReferenceKind::Acceptance,
                id: "kiln.sample".into(),
                scope: super::super::ReferenceScope::Task("t1".into()),
            },
        ],
        verification_contracts: alloc::vec::Vec::new(),
    }]
}

pub(super) fn snapshot(
    snapshot: char,
    obligations: char,
    section: super::super::ObligationSection,
) -> super::super::AdmittedSelectedWork {
    super::super::AdmittedSelectedWork {
        snapshot: h(snapshot),
        intake: super::super::IntakeProfile::TypedSnapshotV1,
        producer_schema: "cairn.selected-work.v1".into(),
        selection: super::super::WorkSelection {
            change: "sample".into(),
            task: Some("t1".into()),
        },
        cohort: super::super::SelectedWorkCohort {
            source: h('0'),
            intent: h('1'),
            context: h('c'),
            verification_subject: h('b'),
            dependencies: h('2'),
            obligations: h(obligations),
            selection: h('3'),
            observation: h(obligations),
        },
        source: super::super::SourceFacts {
            revision_kind: super::super::SourceRevisionKind::Projection,
            revision: "0".repeat(64),
            artifacts: alloc::vec::Vec::new(),
        },
        policy: h('a'),
        profile: "spec-driven".into(),
        profile_identity: h('4'),
        completion: super::super::CompletionInputs {
            state: super::super::FactState::Ready,
            contract: Some(h('5')),
            results: None,
            subject: Some(h('b')),
        },
        context: super::super::ContextFacts {
            selection: h('6'),
            portable: h('7'),
            entries: alloc::vec::Vec::new(),
        },
        readiness: default_readiness(),
        units: default_units(),
        remaining: alloc::vec![super::super::RemainingWorkFact {
            kind: super::super::RemainingKind::Completion,
            state: super::super::FactState::Blocked,
            subject: None,
        }],
        dependencies: alloc::vec::Vec::new(),
        enumeration: super::super::EnumerationFacts {
            complete: true,
            observed: 1,
            total: Some(1),
        },
        obligations: section,
    }
}
