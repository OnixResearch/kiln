//! Four-version `(O, A, B, M)` semantic merge checker using bounded equality saturation.

use std::collections::BTreeSet;

use kiln_review_core::semantic_merge::CheckerVerdict;
use serde_json::Value;

use crate::egraph::{EGraph, SaturationBounds, SaturationStats};
use crate::ir::{Expr, lower_workflow_json};
use crate::receipt::EgglogProofReceipt;

/// Frozen four-version expression quartet `(base O, variant A, variant B, candidate M)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergeQuartet {
    pub base: Expr,
    pub variant_a: Expr,
    pub variant_b: Expr,
    pub candidate: Expr,
}

/// Evaluate whether candidate merge `M` semantically preserves `A` and `B`
/// relative to base `O` under bounded equality saturation.
///
/// Rules (fail-closed):
/// - If `A` and `B` are both `Record`s (and `O`, `M` are `Record`s), every key
///   in the union of all four records is verified independently:
///   - Unchanged keys (`A[k] == O[k]` and `B[k] == O[k]`) must preserve `O[k]` in `M[k]`.
///   - One-sided edits (`A[k] == O[k]` -> `M[k] == B[k]`; `B[k] == O[k]` -> `M[k] == A[k]`).
///   - Agreed edits (`A[k] == B[k]`) must preserve `A[k]` in `M[k]`.
///   - Conflicting edits (`A[k] != O[k]`, `B[k] != O[k]`, `A[k] != B[k]`) emit
///     an explicit `Counterexample` (`conflict:<key>`) fail-closed!
/// - For non-record expressions, checks the exact four-version preservation law.
/// - Exceeding any saturation bound returns `Exhausted(...)` fail-closed.
#[must_use]
pub fn check_semantic_merge(
    quartet: &MergeQuartet,
    bounds: SaturationBounds,
) -> EgglogProofReceipt {
    let mut graph = EGraph::new(bounds);
    let mut counterexamples = Vec::new();

    if let (
        Expr::Record { fields: o_map },
        Expr::Record { fields: a_map },
        Expr::Record { fields: b_map },
        Expr::Record { fields: m_map },
    ) = (
        &quartet.base,
        &quartet.variant_a,
        &quartet.variant_b,
        &quartet.candidate,
    ) {
        let mut keys: BTreeSet<&str> = BTreeSet::new();
        for k in o_map
            .keys()
            .chain(a_map.keys())
            .chain(b_map.keys())
            .chain(m_map.keys())
        {
            keys.insert(k.as_str());
        }

        let mut inserted = Vec::with_capacity(keys.len());
        for key in keys {
            let absent = Expr::Str {
                value: "__kiln_absent__".to_owned(),
            };
            let o_expr = o_map.get(key).unwrap_or(&absent);
            let a_expr = a_map.get(key).unwrap_or(&absent);
            let b_expr = b_map.get(key).unwrap_or(&absent);
            let m_expr = m_map.get(key).unwrap_or(&absent);

            let o_id = match o_expr.insert(&mut graph) {
                Ok(id) => id,
                Err(bound) => return exhausted_receipt(&graph, bound),
            };
            let a_id = match a_expr.insert(&mut graph) {
                Ok(id) => id,
                Err(bound) => return exhausted_receipt(&graph, bound),
            };
            let b_id = match b_expr.insert(&mut graph) {
                Ok(id) => id,
                Err(bound) => return exhausted_receipt(&graph, bound),
            };
            let m_id = match m_expr.insert(&mut graph) {
                Ok(id) => id,
                Err(bound) => return exhausted_receipt(&graph, bound),
            };
            inserted.push((key.to_owned(), o_id, a_id, b_id, m_id));
        }

        let stats = graph.saturate();
        if let Some(bound) = stats.exhausted {
            return EgglogProofReceipt::build(
                "semantic_merge_quartet",
                CheckerVerdict::Exhausted(bound),
                &stats,
                vec![format!("saturation_exhausted:{bound:?}")],
            );
        }

        for (key, o_id, a_id, b_id, m_id) in inserted {
            let a_eq_o = graph.equiv(a_id, o_id);
            let b_eq_o = graph.equiv(b_id, o_id);
            let a_eq_b = graph.equiv(a_id, b_id);
            if a_eq_o && b_eq_o {
                if !graph.equiv(m_id, o_id) {
                    counterexamples.push(format!("spurious_change:{key}"));
                }
            } else if a_eq_o {
                if !graph.equiv(m_id, b_id) {
                    counterexamples.push(format!("dropped_variant_b:{key}"));
                }
            } else if b_eq_o {
                if !graph.equiv(m_id, a_id) {
                    counterexamples.push(format!("dropped_variant_a:{key}"));
                }
            } else if a_eq_b {
                if !graph.equiv(m_id, a_id) {
                    counterexamples.push(format!("diverged_from_agreed:{key}"));
                }
            } else {
                counterexamples.push(format!("semantic_conflict:{key}"));
            }
        }

        let verdict = if counterexamples.is_empty() {
            CheckerVerdict::Verified
        } else {
            CheckerVerdict::Counterexample
        };
        return EgglogProofReceipt::build(
            "semantic_merge_quartet",
            verdict,
            &stats,
            counterexamples,
        );
    }

    let o_id = match quartet.base.insert(&mut graph) {
        Ok(id) => id,
        Err(bound) => return exhausted_receipt(&graph, bound),
    };
    let a_id = match quartet.variant_a.insert(&mut graph) {
        Ok(id) => id,
        Err(bound) => return exhausted_receipt(&graph, bound),
    };
    let b_id = match quartet.variant_b.insert(&mut graph) {
        Ok(id) => id,
        Err(bound) => return exhausted_receipt(&graph, bound),
    };
    let m_id = match quartet.candidate.insert(&mut graph) {
        Ok(id) => id,
        Err(bound) => return exhausted_receipt(&graph, bound),
    };
    let stats = graph.saturate();
    if let Some(bound) = stats.exhausted {
        return EgglogProofReceipt::build(
            "semantic_merge_quartet",
            CheckerVerdict::Exhausted(bound),
            &stats,
            vec![format!("saturation_exhausted:{bound:?}")],
        );
    }

    let a_eq_o = graph.equiv(a_id, o_id);
    let b_eq_o = graph.equiv(b_id, o_id);
    let a_eq_b = graph.equiv(a_id, b_id);
    if a_eq_o && b_eq_o {
        if !graph.equiv(m_id, o_id) {
            counterexamples.push("spurious_change:root".to_owned());
        }
    } else if a_eq_o {
        if !graph.equiv(m_id, b_id) {
            counterexamples.push("dropped_variant_b:root".to_owned());
        }
    } else if b_eq_o {
        if !graph.equiv(m_id, a_id) {
            counterexamples.push("dropped_variant_a:root".to_owned());
        }
    } else if a_eq_b {
        if !graph.equiv(m_id, a_id) {
            counterexamples.push("diverged_from_agreed:root".to_owned());
        }
    } else {
        counterexamples.push("semantic_conflict:root".to_owned());
    }

    let verdict = if counterexamples.is_empty() {
        CheckerVerdict::Verified
    } else {
        CheckerVerdict::Counterexample
    };
    EgglogProofReceipt::build("semantic_merge_quartet", verdict, &stats, counterexamples)
}

/// Convenience entry point for checking four evaluated Nickel / Lattice JSON
/// documents `(base, variant_a, variant_b, candidate)`.
#[must_use]
pub fn check_json_semantic_merge(
    base: &Value,
    variant_a: &Value,
    variant_b: &Value,
    candidate: &Value,
    bounds: SaturationBounds,
) -> EgglogProofReceipt {
    let parsed = (|| -> Result<MergeQuartet, String> {
        Ok(MergeQuartet {
            base: lower_workflow_json(base)?,
            variant_a: lower_workflow_json(variant_a)?,
            variant_b: lower_workflow_json(variant_b)?,
            candidate: lower_workflow_json(candidate)?,
        })
    })();
    match parsed {
        Ok(quartet) => check_semantic_merge(&quartet, bounds),
        Err(reason) => EgglogProofReceipt::build(
            "semantic_merge_quartet",
            CheckerVerdict::Unsupported,
            &SaturationStats {
                rounds: 0,
                eclasses: 0,
                enodes: 0,
                rules_fired: 0,
                exhausted: None,
            },
            vec![format!("unsupported_input:{reason}")],
        ),
    }
}

fn exhausted_receipt(
    graph: &EGraph,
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
        "semantic_merge_quartet",
        CheckerVerdict::Exhausted(bound),
        &stats,
        vec![format!("lowering_exhausted:{bound:?}")],
    )
}
