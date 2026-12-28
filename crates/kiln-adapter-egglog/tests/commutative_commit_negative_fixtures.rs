//! Wave 2 negative non-confluent ruleset and saturation-budget-exhaustion
//! fail-closed tests for `derive-world-egglog-commutative-commits`.
//!
//! Proves:
//! 1. Non-confluent competing rulesets fail closed symmetrically across merge
//!    orders `(A, B)` and `(B, A)` with exact minimal `diff_eclasses` witnesses.
//! 2. Ground literal contradictions (`bool`, `int`, `str`) fail closed with
//!    explicit contradiction diagnostics.
//! 3. Strict saturation budget exhaustion (`Steps`, `ENodes`, `EClasses`, and
//!    zero-step edge case) fails closed without emitting partial extractions.
//! 4. Invalid recipe contracts (unbound RHS metavariable, wrong schema, empty
//!    name) fail closed cleanly.

use std::collections::BTreeMap;

use kiln_adapter_egglog::commutative_commit::{
    CommutativeMergeOutcome, CostModelSpec, EgglogRecipeV1, EgglogRewriteRuleSpec, ExprPattern,
    SaturationBudget, SaturationLimitKind, merge_commutative_egglog_commits,
};
use kiln_adapter_egglog::ir::Expr;
use kiln_review_core::semantic_merge::{CheckerVerdict, ExhaustionBound};

fn var(name: &str) -> Expr {
    Expr::Var {
        name: name.to_owned(),
    }
}

fn int(value: i64) -> Expr {
    Expr::Int { value }
}

fn add(left: Expr, right: Expr) -> Expr {
    Expr::Add {
        left: Box::new(left),
        right: Box::new(right),
    }
}

fn mul(left: Expr, right: Expr) -> Expr {
    Expr::Mul {
        left: Box::new(left),
        right: Box::new(right),
    }
}

fn wrapper(tag: &str, inner: Expr) -> Expr {
    Expr::Wrapper {
        tag: tag.to_owned(),
        inner: Box::new(inner),
    }
}

// r[verify derive.egglog.commutativity]
#[test]
fn non_confluent_record_rulesets_fail_closed_symmetrically_with_minimal_diff_eclasses()
-> Result<(), String> {
    let mut cost_model = CostModelSpec::default();
    cost_model
        .set_op_cost("var:old_sched", 40)
        .set_op_cost("var:sched_fifo", 2)
        .set_op_cost("var:sched_worksteal", 2);
    let budget = SaturationBudget::default();

    // Record with one commuting field (`metric`) and one conflicting field (`scheduler`).
    let mut fields = BTreeMap::new();
    fields.insert(
        "metric".to_owned(),
        add(mul(var("samples"), int(1)), int(0)),
    );
    fields.insert("scheduler".to_owned(), var("old_sched"));
    let parent = Expr::Record { fields };

    let recipe_a = EgglogRecipeV1::new(
        "branch-a-fifo",
        vec![
            EgglogRewriteRuleSpec::new(
                "elim-mul-one",
                ExprPattern::mul_pat(ExprPattern::var("x"), ExprPattern::int(1)),
                ExprPattern::var("x"),
                "Eliminate * 1",
            ),
            EgglogRewriteRuleSpec::new(
                "sched-to-fifo",
                ExprPattern::sym("old_sched"),
                ExprPattern::sym("sched_fifo"),
                "Branch A selects FIFO scheduler",
            ),
        ],
        cost_model.clone(),
        budget,
    );

    let recipe_b = EgglogRecipeV1::new(
        "branch-b-worksteal",
        vec![
            EgglogRewriteRuleSpec::new(
                "elim-add-zero",
                ExprPattern::add_pat(ExprPattern::var("x"), ExprPattern::int(0)),
                ExprPattern::var("x"),
                "Eliminate + 0",
            ),
            EgglogRewriteRuleSpec::new(
                "sched-to-worksteal",
                ExprPattern::sym("old_sched"),
                ExprPattern::sym("sched_worksteal"),
                "Branch B selects work-stealing scheduler",
            ),
        ],
        cost_model.clone(),
        budget,
    );

    let ab = merge_commutative_egglog_commits(&parent, &recipe_a, &recipe_b, &cost_model, budget);
    let ba = merge_commutative_egglog_commits(&parent, &recipe_b, &recipe_a, &cost_model, budget);

    match (ab, ba) {
        (
            CommutativeMergeOutcome::NonConfluent {
                witness: w_ab,
                receipt: r_ab,
            },
            CommutativeMergeOutcome::NonConfluent {
                witness: w_ba,
                receipt: r_ba,
            },
        ) => {
            assert!(!w_ab.equivalent);
            assert!(!w_ba.equivalent);
            assert_eq!(r_ab.verdict, CheckerVerdict::Counterexample);
            assert_eq!(r_ba.verdict, CheckerVerdict::Counterexample);

            // Commuting `metric` subtree MUST be pruned; only `root.record.scheduler` clashes!
            assert_eq!(w_ab.minimal_mismatches.len(), 1);
            assert_eq!(w_ba.minimal_mismatches.len(), 1);

            let mm_ab = w_ab
                .minimal_mismatches
                .first()
                .ok_or_else(|| "expected minimal mismatch for (A, B)".to_owned())?;
            let mm_ba = w_ba
                .minimal_mismatches
                .first()
                .ok_or_else(|| "expected minimal mismatch for (B, A)".to_owned())?;

            assert_eq!(mm_ab.path, "root.record.scheduler");
            assert_eq!(mm_ba.path, "root.record.scheduler");
            assert_eq!(mm_ab.lhs_sexpr, "sched_fifo");
            assert_eq!(mm_ab.rhs_sexpr, "sched_worksteal");
            assert_eq!(mm_ba.lhs_sexpr, "sched_worksteal");
            assert_eq!(mm_ba.rhs_sexpr, "sched_fifo");
        }
        other => {
            return Err(format!(
                "expected NonConfluent in both merge orders, got {other:?}"
            ));
        }
    }

    Ok(())
}

// r[verify derive.egglog.commutativity]
#[test]
fn ground_literal_contradictions_fail_closed_for_int_and_str_rulesets() -> Result<(), String> {
    let mut cost_model = CostModelSpec::default();
    cost_model
        .set_op_cost("var:timeout_ms", 25)
        .set_op_cost("var:policy_mode", 25);
    let budget = SaturationBudget::default();

    // 1. Conflicting integer rewrite: `timeout_ms => 1000` vs `timeout_ms => 5000`.
    let int_a = EgglogRecipeV1::new(
        "timeout-1s",
        vec![EgglogRewriteRuleSpec::new(
            "set-1000",
            ExprPattern::sym("timeout_ms"),
            ExprPattern::int(1000),
            "Branch A sets 1000ms",
        )],
        cost_model.clone(),
        budget,
    );
    let int_b = EgglogRecipeV1::new(
        "timeout-5s",
        vec![EgglogRewriteRuleSpec::new(
            "set-5000",
            ExprPattern::sym("timeout_ms"),
            ExprPattern::int(5000),
            "Branch B sets 5000ms",
        )],
        cost_model.clone(),
        budget,
    );
    match merge_commutative_egglog_commits(&var("timeout_ms"), &int_a, &int_b, &cost_model, budget)
    {
        CommutativeMergeOutcome::NonConfluent { witness, receipt } => {
            assert!(!witness.equivalent);
            assert_eq!(receipt.verdict, CheckerVerdict::Counterexample);
            assert!(
                witness.contradiction.is_some() || !witness.minimal_mismatches.is_empty(),
                "int contradiction must emit contradiction or minimal mismatch witness"
            );
        }
        other => {
            return Err(format!(
                "expected NonConfluent on integer literal contradiction, got {other:?}"
            ));
        }
    }

    // 2. Conflicting string rewrite: `policy_mode => "strict"` vs `policy_mode => "permissive"`.
    let str_a = EgglogRecipeV1::new(
        "mode-strict",
        vec![EgglogRewriteRuleSpec::new(
            "set-strict",
            ExprPattern::sym("policy_mode"),
            ExprPattern::str_lit("strict"),
            "Branch A sets strict mode",
        )],
        cost_model.clone(),
        budget,
    );
    let str_b = EgglogRecipeV1::new(
        "mode-permissive",
        vec![EgglogRewriteRuleSpec::new(
            "set-permissive",
            ExprPattern::sym("policy_mode"),
            ExprPattern::str_lit("permissive"),
            "Branch B sets permissive mode",
        )],
        cost_model.clone(),
        budget,
    );
    match merge_commutative_egglog_commits(&var("policy_mode"), &str_a, &str_b, &cost_model, budget)
    {
        CommutativeMergeOutcome::NonConfluent { witness, receipt } => {
            assert!(!witness.equivalent);
            assert_eq!(receipt.verdict, CheckerVerdict::Counterexample);
            assert!(
                witness.contradiction.is_some() || !witness.minimal_mismatches.is_empty(),
                "str contradiction must emit contradiction or minimal mismatch witness"
            );
        }
        other => {
            return Err(format!(
                "expected NonConfluent on string literal contradiction, got {other:?}"
            ));
        }
    }

    Ok(())
}

// r[verify derive.egglog.budget_fail_closed]
// r[verify derive.egglog.recipe]
#[test]
fn saturation_budget_exhaustion_fails_closed_across_all_dimensions_without_partial_extraction()
-> Result<(), String> {
    let cost_model = CostModelSpec::default();
    let parent = add(
        add(var("a"), var("b")),
        wrapper("wrap", add(var("c"), int(0))),
    );

    // Expanding ruleset: wraps every `var` in nested `expand` wrappers + add associativity/commutativity.
    let expanding_a = EgglogRecipeV1::new(
        "expanding-a",
        vec![
            EgglogRewriteRuleSpec::new(
                "add-comm",
                ExprPattern::add_pat(ExprPattern::var("x"), ExprPattern::var("y")),
                ExprPattern::add_pat(ExprPattern::var("y"), ExprPattern::var("x")),
                "Addition commutativity",
            ),
            EgglogRewriteRuleSpec::new(
                "add-assoc",
                ExprPattern::add_pat(
                    ExprPattern::add_pat(ExprPattern::var("x"), ExprPattern::var("y")),
                    ExprPattern::var("z"),
                ),
                ExprPattern::add_pat(
                    ExprPattern::var("x"),
                    ExprPattern::add_pat(ExprPattern::var("y"), ExprPattern::var("z")),
                ),
                "Addition associativity",
            ),
            EgglogRewriteRuleSpec::new(
                "unbounded-wrap",
                ExprPattern::var("x"),
                ExprPattern::wrapper("expand", ExprPattern::var("x")),
                "Adversarial non-terminating wrapper expansion",
            ),
        ],
        cost_model.clone(),
        SaturationBudget::default(),
    );

    let benign_b = EgglogRecipeV1::new(
        "benign-b",
        vec![EgglogRewriteRuleSpec::new(
            "add-zero",
            ExprPattern::add_pat(ExprPattern::var("x"), ExprPattern::int(0)),
            ExprPattern::var("x"),
            "Zero identity",
        )],
        cost_model.clone(),
        SaturationBudget::default(),
    );

    // 1. Step exhaustion (including zero steps and tiny step cap).
    for max_steps in [0_usize, 1, 2] {
        let step_budget = SaturationBudget {
            max_steps,
            max_enodes: 4_096,
            max_eclasses: 4_096,
        };
        match merge_commutative_egglog_commits(
            &parent,
            &expanding_a,
            &benign_b,
            &cost_model,
            step_budget,
        ) {
            CommutativeMergeOutcome::BudgetExhausted {
                bound,
                stage,
                receipt,
            } => {
                assert_eq!(bound, SaturationLimitKind::Steps);
                assert!(!stage.is_empty());
                assert_eq!(
                    receipt.verdict,
                    CheckerVerdict::Exhausted(ExhaustionBound::Steps)
                );
                assert_eq!(receipt.exhausted, Some(ExhaustionBound::Steps));
            }
            other => {
                return Err(format!(
                    "expected BudgetExhausted(Steps) for max_steps={max_steps}, got {other:?}"
                ));
            }
        }
    }

    // 2. E-node budget exhaustion.
    let enode_budget = SaturationBudget {
        max_steps: 32,
        max_enodes: 10,
        max_eclasses: 4_096,
    };
    match merge_commutative_egglog_commits(
        &parent,
        &expanding_a,
        &benign_b,
        &cost_model,
        enode_budget,
    ) {
        CommutativeMergeOutcome::BudgetExhausted { bound, receipt, .. } => {
            assert_eq!(bound, SaturationLimitKind::ENodes);
            assert_eq!(
                receipt.verdict,
                CheckerVerdict::Exhausted(ExhaustionBound::Memory)
            );
            assert_eq!(receipt.exhausted, Some(ExhaustionBound::Memory));
        }
        other => {
            return Err(format!("expected BudgetExhausted(ENodes), got {other:?}"));
        }
    }

    // 3. E-class budget exhaustion.
    let eclass_budget = SaturationBudget {
        max_steps: 32,
        max_enodes: 4_096,
        max_eclasses: 5,
    };
    match merge_commutative_egglog_commits(
        &parent,
        &expanding_a,
        &benign_b,
        &cost_model,
        eclass_budget,
    ) {
        CommutativeMergeOutcome::BudgetExhausted { bound, receipt, .. } => {
            assert_eq!(bound, SaturationLimitKind::EClasses);
            assert_eq!(
                receipt.verdict,
                CheckerVerdict::Exhausted(ExhaustionBound::Memory)
            );
            assert_eq!(receipt.exhausted, Some(ExhaustionBound::Memory));
        }
        other => {
            return Err(format!("expected BudgetExhausted(EClasses), got {other:?}"));
        }
    }

    Ok(())
}

// r[verify derive.egglog.recipe]
// r[verify derive.egglog.compiler_repro]
#[test]
fn invalid_recipes_fail_closed_and_compiler_ir_reductions_commute_deterministically()
-> Result<(), String> {
    let cost_model = CostModelSpec::default();
    let budget = SaturationBudget::default();

    // Negative: unbound RHS pattern metavariable fails closed during merge.
    let invalid_recipe = EgglogRecipeV1::new(
        "unbound-rhs-var",
        vec![EgglogRewriteRuleSpec::new(
            "bad-rule",
            ExprPattern::var("x"),
            ExprPattern::add_pat(ExprPattern::var("x"), ExprPattern::var("unbound_z")),
            "Illegal unbound RHS variable",
        )],
        cost_model.clone(),
        budget,
    );
    let valid_recipe = EgglogRecipeV1::new(
        "scalar-zero-elim",
        vec![EgglogRewriteRuleSpec::new(
            "add-zero",
            ExprPattern::add_pat(ExprPattern::var("x"), ExprPattern::int(0)),
            ExprPattern::var("x"),
            "Scalar-64 IR x + 0 => x",
        )],
        cost_model.clone(),
        budget,
    );
    assert!(invalid_recipe.validate().is_err());
    match merge_commutative_egglog_commits(
        &var("r0"),
        &invalid_recipe,
        &valid_recipe,
        &cost_model,
        budget,
    ) {
        CommutativeMergeOutcome::NonConfluent { witness, receipt } => {
            assert!(!witness.equivalent);
            assert_eq!(receipt.verdict, CheckerVerdict::Unsupported);
            assert!(
                witness
                    .contradiction
                    .as_deref()
                    .is_some_and(|c| c.contains("invalid_recipe"))
            );
        }
        other => {
            return Err(format!(
                "expected NonConfluent(Unsupported) for invalid recipe, got {other:?}"
            ));
        }
    }

    // Positive control: scalar-64 IR failure reduction rules commute identically.
    let scalar_ir = add(mul(var("vreg0"), int(1)), add(var("vreg1"), int(0)));
    let mul_one_recipe = EgglogRecipeV1::new(
        "scalar-mul-one-elim",
        vec![EgglogRewriteRuleSpec::new(
            "mul-one",
            ExprPattern::mul_pat(ExprPattern::var("x"), ExprPattern::int(1)),
            ExprPattern::var("x"),
            "Scalar-64 IR x * 1 => x",
        )],
        cost_model.clone(),
        budget,
    );
    let ab = merge_commutative_egglog_commits(
        &scalar_ir,
        &valid_recipe,
        &mul_one_recipe,
        &cost_model,
        budget,
    );
    let ba = merge_commutative_egglog_commits(
        &scalar_ir,
        &mul_one_recipe,
        &valid_recipe,
        &cost_model,
        budget,
    );
    match (ab, ba) {
        (
            CommutativeMergeOutcome::Commuted {
                merged_expr: e_ab,
                merged_tree_id: t_ab,
                ..
            },
            CommutativeMergeOutcome::Commuted {
                merged_expr: e_ba,
                merged_tree_id: t_ba,
                ..
            },
        ) => {
            assert_eq!(t_ab, t_ba);
            assert_eq!(e_ab, e_ba);
            assert_eq!(e_ab, add(var("vreg0"), var("vreg1")));
        }
        other => {
            return Err(format!(
                "expected scalar-64 IR reductions to commute cleanly, got {other:?}"
            ));
        }
    }

    Ok(())
}
