//! Frozen fixture comparison receipt verification test.

use alloc::string::ToString;

const CASES: &str = include_str!("../../../../../../fixtures/plan-review/cases.json");
const EXPECTED: &str = include_str!("../../../../../../fixtures/plan-review/expected.json");

type CaseMutation = fn(&mut super::super::PlanCases);

fn load_cases() -> super::super::PlanCases {
    serde_json::from_str(CASES).unwrap_or_else(|error| unreachable!("{error:?}"))
}

fn case_refusal_mutations() -> [(&'static str, CaseMutation); 5] {
    [
        ("schema", |cases| cases.schema = "kiln.other.v1".to_string()),
        ("no cases", |cases| cases.cases.clear()),
        ("duplicate case", |cases| {
            if let Some(first) = cases.cases.first().cloned() {
                cases.cases.push(first);
            }
        }),
        ("decision past the revisions", |cases| {
            if let Some(case) = cases.cases.first_mut() {
                case.decisions.push(super::super::CaseDecision {
                    revision: 9,
                    verdict: super::super::PlanVerdict::Accepted,
                });
            }
        }),
        ("self-review", |cases| {
            cases.reviewer = super::fixtures::AUTHOR.to_string();
        }),
    ]
}

// r[verify kiln.implementation.plan_review.comparison] r[verify kiln.implementation.plan_review.comparison.scenario.frozen]
#[test]
fn frozen_cases_produce_the_committed_receipt() {
    let receipt = super::super::plan_review_receipt(&load_cases())
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    let expected: serde_json::Value =
        serde_json::from_str(EXPECTED).unwrap_or_else(|_| unreachable!());
    assert_eq!(
        serde_json::to_value(&receipt).unwrap_or_else(|_| unreachable!()),
        expected
    );
    let outcomes: alloc::vec::Vec<(&str, alloc::string::String)> = receipt
        .results
        .iter()
        .map(|result| {
            let outcome = match &result.outcome {
                super::super::CaseOutcome::Changed { .. } => "changed".to_string(),
                super::super::CaseOutcome::Prevented { .. } => "prevented".to_string(),
                super::super::CaseOutcome::Unchanged { .. } => "unchanged".to_string(),
                super::super::CaseOutcome::Unavailable { reason } => {
                    alloc::format!("unavailable {reason:?}")
                }
            };
            (result.id.as_str(), outcome)
        })
        .collect();
    assert_eq!(
        outcomes,
        alloc::vec![
            ("overwrite-branch", "changed".to_string()),
            ("unverified-layers", "prevented".to_string()),
            ("comment-only", "unchanged".to_string()),
            ("never-reviewed", "unavailable NotReviewed".to_string()),
            ("captured-agent-plan", "unavailable MissingPlan".to_string()),
        ]
    );
    assert_eq!(
        receipt.counts,
        super::super::CaseCounts {
            changed: 1,
            prevented: 1,
            unchanged: 1,
            unavailable: 2,
        }
    );
    for (name, change) in case_refusal_mutations() {
        let mut changed = load_cases();
        change(&mut changed);
        assert!(
            super::super::plan_review_receipt(&changed).is_err(),
            "{name} admitted"
        );
    }
}
