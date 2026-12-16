//! Bounded equality-saturation (Egglog-style) semantic checker adapter for Kiln.
//!
//! Plugs directly behind `kiln_review_core::semantic_merge` and `kiln_impl_core::proof_evidence`
//! without adding heavy dependencies or provider coupling to `kiln-core`:
//! - Four-version `(O, A, B, M)` semantic merge checking (`merge`)
//! - Evaluated Nickel / Lattice workflow refactor equivalence (`equivalence`)
//! - Deterministic BLAKE3 proof receipts (`receipt`)

pub mod commutative_commit;
pub mod egraph;
pub mod equivalence;
pub mod ir;
pub mod merge;
pub mod receipt;

pub use commutative_commit::{
    CommutativeMergeOutcome, CostModelSpec, EClassDiffWitness, EGGLOG_COST_MODEL_DOMAIN,
    EGGLOG_RECIPE_DIGEST_DOMAIN, EGGLOG_RECIPE_SCHEMA_V1, EGGLOG_TREE_ID_DOMAIN, EgglogRecipeV1,
    EgglogRewriteRuleSpec, ExprMismatchWitness, ExprPattern, MaterializedEgglogCommit,
    SaturationBudget, SaturationLimitKind, diff_eclasses, expr_to_sexpr, expr_tree_id,
    extract_best, materialize_egglog_recipe, merge_commutative_egglog_commits,
};

pub use egraph::{
    DEFAULT_MAX_ECLASSES, DEFAULT_MAX_ENODES, DEFAULT_MAX_ROUNDS, EClassId, EGraph, ENode,
    MAX_EXPR_DEPTH, SaturationBounds, SaturationStats,
};
pub use equivalence::{check_expr_equivalence, check_workflow_equivalence};
pub use ir::{Expr, lower_workflow_json};
pub use merge::{MergeQuartet, check_json_semantic_merge, check_semantic_merge};
pub use receipt::{EGGLOG_PROOF_NON_CLAIM, EGGLOG_PROOF_RECEIPT_SCHEMA, EgglogProofReceipt};

pub(crate) fn lowering_exhausted_receipt(
    graph: &EGraph,
    kind: &str,
    bound: kiln_review_core::semantic_merge::ExhaustionBound,
) -> EgglogProofReceipt {
    let stats = SaturationStats {
        rounds: 0,
        eclasses: graph.eclass_count(),
        enodes: graph.enode_count(),
        rules_fired: 0,
        exhausted: Some(bound),
    };
    EgglogProofReceipt::build(
        kind,
        kiln_review_core::semantic_merge::CheckerVerdict::Exhausted(bound),
        &stats,
        vec![format!("lowering_exhausted:{bound:?}")],
    )
}

#[cfg(test)]
mod tests {
    use kiln_review_core::semantic_merge::{
        CheckerIdentity, CheckerVerdict, EvidenceKind, ExhaustionBound, RequestBinding,
        attempt_binding,
    };
    use kiln_types::{Alias, ContentId, ProviderProfileId};
    use serde_json::json;

    use super::*;

    fn cid(ch: char) -> ContentId {
        ContentId::from_blake3_hex(ch.to_string().repeat(64)).unwrap_or_else(|_| unreachable!())
    }

    #[test]
    fn workflow_refactor_equivalence_proves_algebraic_and_set_invariance() {
        let old = json!({
            "workflow": "kiln-ui-core-delivery",
            "nodes": {
                "publish_gate": {
                    "kind": "test",
                    "depends_on": ["test_no_std", "policy_audit"],
                    "guard": {
                        "$op": "not",
                        "inner": {
                            "$op": "or",
                            "left": { "$op": "var", "name": "stale" },
                            "right": { "$op": "var", "name": "blocked" }
                        }
                    }
                }
            }
        });
        // Refactored: reordered depends_on with duplicate, transparent wrapper, De Morgan rewrite
        let refactored = json!({
            "nodes": {
                "publish_gate": {
                    "guard": {
                        "$wrapper": "let_pass",
                        "value": {
                            "$op": "and",
                            "left": { "$op": "not", "inner": { "$op": "var", "name": "blocked" } },
                            "right": { "$op": "not", "inner": { "$op": "var", "name": "stale" } }
                        }
                    },
                    "depends_on": ["policy_audit", "test_no_std", "policy_audit"],
                    "kind": { "$wrapper": "identity", "value": "test" }
                }
            },
            "workflow": "kiln-ui-core-delivery"
        });

        let receipt = check_workflow_equivalence(&old, &refactored, SaturationBounds::default());
        assert_eq!(receipt.schema, EGGLOG_PROOF_RECEIPT_SCHEMA);
        assert_eq!(receipt.verdict, CheckerVerdict::Verified);
        assert!(receipt.counterexamples.is_empty());
        assert!(receipt.exhausted.is_none());
        assert!(receipt.rules_fired > 0);
        // Deterministic digest across repeated runs
        let receipt2 = check_workflow_equivalence(&old, &refactored, SaturationBounds::default());
        assert_eq!(receipt.proof_digest, receipt2.proof_digest);
    }

    #[test]
    fn workflow_equivalence_detects_behavioral_drift_and_rejects_unsupported_json() {
        let old = json!({
            "workflow": "kiln-gate",
            "depends_on": ["compile", "test"],
            "allow_merge": { "$op": "and", "left": { "$op": "var", "name": "tests_ok" }, "right": { "$op": "var", "name": "verifier_ok" } }
        });
        let drifted = json!({
            "workflow": "kiln-gate",
            "depends_on": ["compile"],
            "allow_merge": { "$op": "or", "left": { "$op": "var", "name": "tests_ok" }, "right": { "$op": "var", "name": "verifier_ok" } }
        });
        let receipt = check_workflow_equivalence(&old, &drifted, SaturationBounds::default());
        assert_eq!(receipt.verdict, CheckerVerdict::Counterexample);
        assert!(
            receipt
                .counterexamples
                .contains(&"drift:depends_on".to_owned())
        );
        assert!(
            receipt
                .counterexamples
                .contains(&"drift:allow_merge".to_owned())
        );

        // Negative: floating-point number is refused fail-closed as Unsupported.
        let bad = json!({ "threshold": 0.75 });
        let unsupported = check_workflow_equivalence(&old, &bad, SaturationBounds::default());
        assert_eq!(unsupported.verdict, CheckerVerdict::Unsupported);
    }

    #[test]
    fn four_version_semantic_merge_verifies_disjoint_and_catches_dropped_or_conflicting_edits() {
        let base = json!({
            "depends_on": ["fetch", "compile"],
            "retry_budget": { "$op": "add", "left": 1, "right": 2 },
            "policy_gate": { "$op": "var", "name": "require_smoke" }
        });
        // Variant A adds a test dependency; Variant B refactors retry_budget to 4 + 0
        let variant_a = json!({
            "depends_on": ["compile", "fetch", "test_no_std"],
            "retry_budget": 3,
            "policy_gate": { "$op": "var", "name": "require_smoke" }
        });
        let variant_b = json!({
            "depends_on": ["fetch", "compile"],
            "retry_budget": { "$op": "add", "left": 4, "right": 0 },
            "policy_gate": { "$op": "var", "name": "require_smoke" }
        });
        // Clean candidate M preserves both A's depends_on and B's retry_budget (= 4)
        let good_candidate = json!({
            "depends_on": ["test_no_std", "fetch", "compile"],
            "retry_budget": { "$op": "mul", "left": 2, "right": 2 },
            "policy_gate": { "$wrapper": "identity", "value": { "$op": "var", "name": "require_smoke" } }
        });

        let ok = check_json_semantic_merge(
            &base,
            &variant_a,
            &variant_b,
            &good_candidate,
            SaturationBounds::default(),
        );
        assert_eq!(ok.verdict, CheckerVerdict::Verified);
        assert!(ok.counterexamples.is_empty());

        // Negative 1: Candidate silently drops Variant B's edit -> Counterexample
        let dropped_b = json!({
            "depends_on": ["test_no_std", "fetch", "compile"],
            "retry_budget": 3,
            "policy_gate": { "$op": "var", "name": "require_smoke" }
        });
        let bad_drop = check_json_semantic_merge(
            &base,
            &variant_a,
            &variant_b,
            &dropped_b,
            SaturationBounds::default(),
        );
        assert_eq!(bad_drop.verdict, CheckerVerdict::Counterexample);
        assert_eq!(
            bad_drop.counterexamples,
            vec!["dropped_variant_b:retry_budget"]
        );

        // Negative 2: Both A and B change policy_gate incompatibly -> semantic_conflict
        let conflict_a = json!({
            "depends_on": ["fetch", "compile"],
            "retry_budget": 3,
            "policy_gate": true
        });
        let conflict_b = json!({
            "depends_on": ["fetch", "compile"],
            "retry_budget": 3,
            "policy_gate": false
        });
        let bad_conflict = check_json_semantic_merge(
            &base,
            &conflict_a,
            &conflict_b,
            &conflict_a,
            SaturationBounds::default(),
        );
        assert_eq!(bad_conflict.verdict, CheckerVerdict::Counterexample);
        assert_eq!(
            bad_conflict.counterexamples,
            vec!["semantic_conflict:policy_gate"]
        );
    }

    #[test]
    fn tight_bounds_fail_closed_with_exhausted_verdict() {
        let base = json!({
            "expr": { "$op": "and", "left": { "$op": "var", "name": "a" }, "right": { "$op": "var", "name": "b" } }
        });
        let tiny_mem = SaturationBounds {
            max_rounds: 8,
            max_enodes: 2,
            max_eclasses: 2,
        };
        let mem_receipt = check_workflow_equivalence(&base, &base, tiny_mem);
        assert_eq!(
            mem_receipt.verdict,
            CheckerVerdict::Exhausted(ExhaustionBound::Memory)
        );
        assert_eq!(mem_receipt.exhausted, Some(ExhaustionBound::Memory));

        let zero_steps = SaturationBounds {
            max_rounds: 0,
            max_enodes: 128,
            max_eclasses: 128,
        };
        let step_receipt = check_workflow_equivalence(&base, &base, zero_steps);
        assert_eq!(
            step_receipt.verdict,
            CheckerVerdict::Exhausted(ExhaustionBound::Steps)
        );
    }

    #[test]
    fn receipt_binds_into_kiln_core_semantic_merge_checker_observation() {
        let base = json!({ "k": 1 });
        let receipt =
            check_json_semantic_merge(&base, &base, &base, &base, SaturationBounds::default());
        let binding = RequestBinding {
            base: cid('1'),
            variant_a: cid('2'),
            variant_b: cid('3'),
            candidate: cid('4'),
            candidate_supply: cid('5'),
            subject: cid('6'),
            property: cid('7'),
            assumptions: cid('8'),
            dependencies: cid('9'),
            model: cid('a'),
            checker: cid('b'),
            policy: cid('c'),
            bounds: cid('d'),
            identity: cid('e'),
        };
        let attempt = attempt_binding(&binding.identity, 1).unwrap_or_else(|_| unreachable!());
        let checker = CheckerIdentity {
            producer_profile: ProviderProfileId::new("egglog-semantic-v1")
                .unwrap_or_else(|_| unreachable!()),
            checker: cid('0'),
            toolchain: cid('1'),
            semantic_profile: Alias::new("egglog-quartet-v1").unwrap_or_else(|_| unreachable!()),
            receipt_profile: Alias::new("kiln-egglog-receipt-v1")
                .unwrap_or_else(|_| unreachable!()),
        };
        let cov = vec![Alias::new("policy_gate").unwrap_or_else(|_| unreachable!())];
        let obs = receipt
            .to_checker_observation(&attempt, binding.clone(), checker, cov)
            .unwrap_or_else(|_| unreachable!());
        assert_eq!(obs.evidence_kind, EvidenceKind::SemanticCheckerReceipt);
        assert_eq!(obs.verdict, CheckerVerdict::Verified);
        assert_eq!(obs.binding, binding);
        assert!(obs.output_complete);
        assert_eq!(obs.receipt, Some(receipt.proof_digest));
        assert_eq!(obs.artifacts.len(), 1);
    }
}
