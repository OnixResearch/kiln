//! Workflow / evaluated-Nickel refactor equivalence checker.
//!
//! Proves whether two workflow/policy documents (`old` vs `new`) are
//! semantically equivalent under algebraic and structural rewrite laws
//! (reordered `depends_on`/grant sets, De Morgan / boolean simplifications,
//! no-op wrappers, key-order invariance), failing closed on drift or exhaustion.

use std::collections::BTreeSet;

use kiln_review_core::semantic_merge::CheckerVerdict;
use serde_json::Value;

use crate::egraph::{EGraph, SaturationBounds, SaturationStats};
use crate::ir::{Expr, lower_workflow_json};
use crate::receipt::EgglogProofReceipt;

/// Check whether two typed expressions are semantically equivalent under
/// bounded equality saturation.
#[must_use]
pub fn check_expr_equivalence(
    old: &Expr,
    new: &Expr,
    bounds: SaturationBounds,
) -> EgglogProofReceipt {
    let mut graph = EGraph::new(bounds);
    let mut counterexamples = Vec::new();

    if let (Expr::Record { fields: old_map }, Expr::Record { fields: new_map }) = (old, new) {
        let mut keys: BTreeSet<&str> = BTreeSet::new();
        for k in old_map.keys().chain(new_map.keys()) {
            keys.insert(k.as_str());
        }
        let absent = Expr::Str {
            value: "__kiln_absent__".to_owned(),
        };
        let mut pairs = Vec::with_capacity(keys.len());
        for key in keys {
            let old_id = match old_map.get(key).unwrap_or(&absent).insert(&mut graph) {
                Ok(id) => id,
                Err(bound) => return exhausted_receipt(&graph, bound),
            };
            let new_id = match new_map.get(key).unwrap_or(&absent).insert(&mut graph) {
                Ok(id) => id,
                Err(bound) => return exhausted_receipt(&graph, bound),
            };
            pairs.push((key.to_owned(), old_id, new_id));
        }

        let stats = graph.saturate();
        if let Some(bound) = stats.exhausted {
            return EgglogProofReceipt::build(
                "workflow_equivalence",
                CheckerVerdict::Exhausted(bound),
                &stats,
                vec![format!("saturation_exhausted:{bound:?}")],
            );
        }

        for (key, old_id, new_id) in pairs {
            if !graph.equiv(old_id, new_id) {
                counterexamples.push(format!("drift:{key}"));
            }
        }
        let verdict = if counterexamples.is_empty() {
            CheckerVerdict::Verified
        } else {
            CheckerVerdict::Counterexample
        };
        return EgglogProofReceipt::build("workflow_equivalence", verdict, &stats, counterexamples);
    }

    let old_id = match old.insert(&mut graph) {
        Ok(id) => id,
        Err(bound) => return exhausted_receipt(&graph, bound),
    };
    let new_id = match new.insert(&mut graph) {
        Ok(id) => id,
        Err(bound) => return exhausted_receipt(&graph, bound),
    };
    let stats = graph.saturate();
    if let Some(bound) = stats.exhausted {
        return EgglogProofReceipt::build(
            "workflow_equivalence",
            CheckerVerdict::Exhausted(bound),
            &stats,
            vec![format!("saturation_exhausted:{bound:?}")],
        );
    }

    let verdict = if graph.equiv(old_id, new_id) {
        CheckerVerdict::Verified
    } else {
        counterexamples.push("drift:root".to_owned());
        CheckerVerdict::Counterexample
    };
    EgglogProofReceipt::build("workflow_equivalence", verdict, &stats, counterexamples)
}

/// Check semantic equivalence of two evaluated Nickel / Lattice workflow or
/// policy JSON documents.
#[must_use]
pub fn check_workflow_equivalence(
    old_json: &Value,
    new_json: &Value,
    bounds: SaturationBounds,
) -> EgglogProofReceipt {
    let parsed = (|| -> Result<(Expr, Expr), String> {
        Ok((
            lower_workflow_json(old_json)?,
            lower_workflow_json(new_json)?,
        ))
    })();
    match parsed {
        Ok((old, new)) => check_expr_equivalence(&old, &new, bounds),
        Err(reason) => EgglogProofReceipt::build(
            "workflow_equivalence",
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
        "workflow_equivalence",
        CheckerVerdict::Exhausted(bound),
        &stats,
        vec![format!("lowering_exhausted:{bound:?}")],
    )
}
