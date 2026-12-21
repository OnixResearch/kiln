//! Algebraic E-Graph Commutative Commits (`mantle.vcs.egglog-recipe.v1`).
//!
//! Pure functional core mirroring `onix_egglog` (`research-lab`) bounded
//! equality saturation, deterministic bottom-up `CostModel` extraction,
//! minimal `diff_eclasses` conflict witness localization, and pairwise
//! commutativity verification over `kiln-adapter-egglog`'s `EGraph`.

use std::collections::{BTreeMap, BTreeSet};

use kiln_review_core::semantic_merge::{CheckerVerdict, ExhaustionBound};
use kiln_types::{ContentId, push_framed_bytes};
use serde::{Deserialize, Serialize};

use crate::egraph::{
    DEFAULT_MAX_ECLASSES, DEFAULT_MAX_ENODES, DEFAULT_MAX_ROUNDS, EClassId, EGraph,
    EGraphBudgetError, ENode, MAX_EXPR_DEPTH, SaturationBounds, SaturationStats,
};
use crate::ir::Expr;
use crate::receipt::EgglogProofReceipt;

/// Canonical schema version for declarative Egglog commit recipes.
pub const EGGLOG_RECIPE_SCHEMA_V1: &str = "mantle.vcs.egglog-recipe.v1";
/// Domain separation tag for canonical Egglog expression `tree_id` digests.
pub const EGGLOG_TREE_ID_DOMAIN: &str = "mantle.vcs.egglog-tree.v1";
/// Domain separation tag for canonical Egglog recipe digests.
pub const EGGLOG_RECIPE_DIGEST_DOMAIN: &str = "mantle.vcs.egglog-recipe.v1";
/// Domain separation tag for canonical `CostModelSpec` digests.
pub const EGGLOG_COST_MODEL_DOMAIN: &str = "mantle.vcs.egglog-cost-model.v1";

/// Strict saturation resource limits for one Egglog commit materialization.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaturationBudget {
    pub max_steps: usize,
    pub max_enodes: usize,
    pub max_eclasses: usize,
}

impl Default for SaturationBudget {
    fn default() -> Self {
        Self {
            max_steps: DEFAULT_MAX_ROUNDS,
            max_enodes: DEFAULT_MAX_ENODES,
            max_eclasses: DEFAULT_MAX_ECLASSES,
        }
    }
}

impl From<SaturationBudget> for SaturationBounds {
    fn from(budget: SaturationBudget) -> Self {
        Self {
            max_rounds: budget.max_steps,
            max_enodes: budget.max_enodes,
            max_eclasses: budget.max_eclasses,
        }
    }
}

impl From<SaturationBounds> for SaturationBudget {
    fn from(bounds: SaturationBounds) -> Self {
        Self {
            max_steps: bounds.max_rounds,
            max_enodes: bounds.max_enodes,
            max_eclasses: bounds.max_eclasses,
        }
    }
}

/// Specific saturation budget dimension that caused fail-closed exhaustion.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SaturationLimitKind {
    Steps,
    ENodes,
    EClasses,
}

impl SaturationLimitKind {
    /// Map into Kiln's coarse [`ExhaustionBound`] for proof receipt reporting.
    #[must_use]
    pub const fn to_exhaustion_bound(self) -> ExhaustionBound {
        match self {
            Self::Steps => ExhaustionBound::Steps,
            Self::ENodes | Self::EClasses => ExhaustionBound::Memory,
        }
    }

    /// Stable machine-readable tag for counterexample / diagnostic strings.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Steps => "steps",
            Self::ENodes => "enodes",
            Self::EClasses => "eclasses",
        }
    }
}

impl From<EGraphBudgetError> for SaturationLimitKind {
    fn from(err: EGraphBudgetError) -> Self {
        match err {
            EGraphBudgetError::ENodes => Self::ENodes,
            EGraphBudgetError::EClasses => Self::EClasses,
        }
    }
}

/// Deterministic integer cost model for bottom-up minimal-cost AST extraction
/// (mirroring `onix_egglog::CostModel`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CostModelSpec {
    pub default_cost: u64,
    pub op_costs: BTreeMap<String, u64>,
}

impl Default for CostModelSpec {
    fn default() -> Self {
        let mut op_costs = BTreeMap::new();
        for (op, cost) in [
            ("int", 1_u64),
            ("bool", 1),
            ("str", 1),
            ("var", 2),
            ("not", 3),
            ("set", 4),
            ("record", 4),
            ("and", 5),
            ("or", 5),
            ("add", 6),
            ("mul", 10),
            ("wrapper", 12),
        ] {
            op_costs.insert(op.to_owned(), cost);
        }
        Self {
            default_cost: 8,
            op_costs,
        }
    }
}

impl CostModelSpec {
    /// Construct a cost model with a custom default operator cost and empty override map.
    #[must_use]
    pub const fn with_default_cost(default_cost: u64) -> Self {
        Self {
            default_cost,
            op_costs: BTreeMap::new(),
        }
    }

    /// Override the integer cost of an operator key (e.g., `"add"`, `"mul"`,
    /// `"var:legacy"`, `"wrapper:identity"`).
    pub fn set_op_cost(&mut self, op: impl Into<String>, cost: u64) -> &mut Self {
        self.op_costs.insert(op.into(), cost);
        self
    }

    /// Deterministic operator cost for an [`ENode`], checking fine-grained
    /// symbol/tag overrides first and falling back to the operator kind and `default_cost`.
    #[must_use]
    pub fn node_cost(&self, node: &ENode) -> u64 {
        let base_key = enode_op_tag(node);
        let specific_key = match node {
            ENode::Var(name) => Some(format!("var:{name}")),
            ENode::Wrapper(tag, _) => Some(format!("wrapper:{tag}")),
            ENode::Int(v) => Some(format!("int:{v}")),
            ENode::Bool(b) => Some(format!("bool:{b}")),
            ENode::Str(s) => Some(format!("str:{s}")),
            _ => None,
        };
        if let Some(key) = specific_key
            && let Some(&cost) = self.op_costs.get(&key)
        {
            return cost;
        }
        self.op_costs
            .get(base_key)
            .copied()
            .unwrap_or(self.default_cost)
    }

    /// Deterministic domain-separated BLAKE3 digest of this cost model specification.
    #[must_use]
    pub fn canonical_digest(&self) -> ContentId {
        let mut framed = Vec::new();
        let _ = push_framed_bytes(&mut framed, EGGLOG_COST_MODEL_DOMAIN.as_bytes(), "domain");
        let _ = push_framed_bytes(
            &mut framed,
            &self.default_cost.to_be_bytes(),
            "default_cost",
        );
        for (op, cost) in &self.op_costs {
            let _ = push_framed_bytes(&mut framed, op.as_bytes(), "op");
            let _ = push_framed_bytes(&mut framed, &cost.to_be_bytes(), "cost");
        }
        blake3_content_id(&framed)
    }
}

/// Declarative pattern language for Egglog rewrite rules over [`Expr`] / [`ENode`].
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "pat", rename_all = "snake_case")]
pub enum ExprPattern {
    /// Pattern metavariable (`?x`) matching any e-class; repeated uses require e-class equality.
    Var {
        name: String,
    },
    /// Exact integer literal match / construction.
    Int {
        value: i64,
    },
    /// Exact boolean literal match / construction.
    Bool {
        value: bool,
    },
    /// Exact string literal match / construction.
    Str {
        value: String,
    },
    /// Exact `Expr::Var` symbol match / construction.
    Sym {
        name: String,
    },
    Not {
        inner: Box<Self>,
    },
    And {
        left: Box<Self>,
        right: Box<Self>,
    },
    Or {
        left: Box<Self>,
        right: Box<Self>,
    },
    Add {
        left: Box<Self>,
        right: Box<Self>,
    },
    Mul {
        left: Box<Self>,
        right: Box<Self>,
    },
    Wrapper {
        tag: String,
        inner: Box<Self>,
    },
    /// Exact-key record pattern.
    Record {
        fields: BTreeMap<String, Self>,
    },
}

impl ExprPattern {
    /// Pattern metavariable `?name`.
    #[must_use]
    pub fn var(name: impl Into<String>) -> Self {
        Self::Var { name: name.into() }
    }

    /// Exact expression variable symbol `Expr::Var { name }`.
    #[must_use]
    pub fn sym(name: impl Into<String>) -> Self {
        Self::Sym { name: name.into() }
    }

    /// Exact integer literal pattern.
    #[must_use]
    pub const fn int(value: i64) -> Self {
        Self::Int { value }
    }

    /// Exact boolean literal pattern.
    #[must_use]
    pub const fn bool_lit(value: bool) -> Self {
        Self::Bool { value }
    }

    /// Exact string literal pattern.
    #[must_use]
    pub fn str_lit(value: impl Into<String>) -> Self {
        Self::Str {
            value: value.into(),
        }
    }

    /// Negation pattern.
    #[must_use]
    pub fn not_pat(inner: Self) -> Self {
        Self::Not {
            inner: Box::new(inner),
        }
    }

    /// Conjunction pattern.
    #[must_use]
    pub fn and_pat(left: Self, right: Self) -> Self {
        Self::And {
            left: Box::new(left),
            right: Box::new(right),
        }
    }

    /// Disjunction pattern.
    #[must_use]
    pub fn or_pat(left: Self, right: Self) -> Self {
        Self::Or {
            left: Box::new(left),
            right: Box::new(right),
        }
    }

    /// Addition pattern.
    #[must_use]
    pub fn add_pat(left: Self, right: Self) -> Self {
        Self::Add {
            left: Box::new(left),
            right: Box::new(right),
        }
    }

    /// Multiplication pattern.
    #[must_use]
    pub fn mul_pat(left: Self, right: Self) -> Self {
        Self::Mul {
            left: Box::new(left),
            right: Box::new(right),
        }
    }

    /// Wrapper pattern.
    #[must_use]
    pub fn wrapper(tag: impl Into<String>, inner: Self) -> Self {
        Self::Wrapper {
            tag: tag.into(),
            inner: Box::new(inner),
        }
    }

    /// Record pattern with deterministic key ordering.
    #[must_use]
    pub fn record(fields: BTreeMap<String, Self>) -> Self {
        Self::Record { fields }
    }

    /// Collect every pattern metavariable name occurring in this pattern.
    pub fn collect_vars(&self, out: &mut BTreeSet<String>) {
        match self {
            Self::Var { name } => {
                out.insert(name.clone());
            }
            Self::Int { .. } | Self::Bool { .. } | Self::Str { .. } | Self::Sym { .. } => {}
            Self::Not { inner } | Self::Wrapper { inner, .. } => inner.collect_vars(out),
            Self::And { left, right }
            | Self::Or { left, right }
            | Self::Add { left, right }
            | Self::Mul { left, right } => {
                left.collect_vars(out);
                right.collect_vars(out);
            }
            Self::Record { fields } => {
                for pat in fields.values() {
                    pat.collect_vars(out);
                }
            }
        }
    }

    /// Render this pattern in canonical Egglog `.egg` S-expression syntax.
    #[must_use]
    pub fn to_egg_sexpr(&self) -> String {
        match self {
            Self::Var { name } => format!("?{name}"),
            Self::Int { value } => format!("(int {value})"),
            Self::Bool { value } => format!("(bool {value})"),
            Self::Str { value } => format!("(str {value:?})"),
            Self::Sym { name } => format!("(var {name})"),
            Self::Not { inner } => format!("(not {})", inner.to_egg_sexpr()),
            Self::And { left, right } => {
                format!("(and {} {})", left.to_egg_sexpr(), right.to_egg_sexpr())
            }
            Self::Or { left, right } => {
                format!("(or {} {})", left.to_egg_sexpr(), right.to_egg_sexpr())
            }
            Self::Add { left, right } => {
                format!("(add {} {})", left.to_egg_sexpr(), right.to_egg_sexpr())
            }
            Self::Mul { left, right } => {
                format!("(mul {} {})", left.to_egg_sexpr(), right.to_egg_sexpr())
            }
            Self::Wrapper { tag, inner } => {
                format!("(wrapper {tag} {})", inner.to_egg_sexpr())
            }
            Self::Record { fields } => {
                let pairs: Vec<String> = fields
                    .iter()
                    .map(|(k, v)| format!("({k} {})", v.to_egg_sexpr()))
                    .collect();
                format!("(record {})", pairs.join(" "))
            }
        }
    }
}

/// One declarative Egglog rewrite rule `lhs => rhs` with optional Datalog guard tokens.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EgglogRewriteRuleSpec {
    pub name: String,
    pub lhs: ExprPattern,
    pub rhs: ExprPattern,
    #[serde(default)]
    pub required_facts: Vec<String>,
    #[serde(default)]
    pub rationale: String,
}

impl EgglogRewriteRuleSpec {
    /// Construct a new unconditional rewrite rule.
    #[must_use]
    pub fn new(
        name: impl Into<String>,
        lhs: ExprPattern,
        rhs: ExprPattern,
        rationale: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            lhs,
            rhs,
            required_facts: Vec::new(),
            rationale: rationale.into(),
        }
    }

    /// Attach Datalog guard fact tokens required for this rule to fire.
    #[must_use]
    pub fn with_required_facts(mut self, facts: impl IntoIterator<Item = String>) -> Self {
        self.required_facts = facts.into_iter().collect();
        self.required_facts.sort();
        self.required_facts.dedup();
        self
    }

    /// Validate that the rule has a non-empty name and no unbound pattern metavariables in `rhs`.
    ///
    /// # Errors
    /// Returns a diagnostic if the rule is malformed.
    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return Err("egglog rewrite rule name must be non-empty".to_owned());
        }
        let mut lhs_vars = BTreeSet::new();
        let mut rhs_vars = BTreeSet::new();
        self.lhs.collect_vars(&mut lhs_vars);
        self.rhs.collect_vars(&mut rhs_vars);
        for var in &rhs_vars {
            if !lhs_vars.contains(var) {
                return Err(format!(
                    "rule '{}' references unbound rhs pattern variable '?{var}'",
                    self.name
                ));
            }
        }
        Ok(())
    }

    /// Render the rule in canonical `.egg` rewrite syntax.
    #[must_use]
    pub fn to_egg_sexpr(&self) -> String {
        if self.required_facts.is_empty() {
            format!(
                "(rewrite {} {} :name {:?})",
                self.lhs.to_egg_sexpr(),
                self.rhs.to_egg_sexpr(),
                self.name
            )
        } else {
            let guards = self.required_facts.join(" ");
            format!(
                "(rewrite {} {} :when ({guards}) :name {:?})",
                self.lhs.to_egg_sexpr(),
                self.rhs.to_egg_sexpr(),
                self.name
            )
        }
    }

    fn canonicalize(&self) -> Self {
        let mut facts = self.required_facts.clone();
        facts.sort();
        facts.dedup();
        Self {
            name: self.name.clone(),
            lhs: self.lhs.clone(),
            rhs: self.rhs.clone(),
            required_facts: facts,
            rationale: self.rationale.clone(),
        }
    }
}

/// First-class `mantle.vcs.egglog-recipe.v1` commit recipe contract.
// r[impl derive.egglog.recipe]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EgglogRecipeV1 {
    pub schema_version: String,
    pub recipe_name: String,
    pub rules: Vec<EgglogRewriteRuleSpec>,
    #[serde(default)]
    pub guard_facts: BTreeSet<String>,
    pub cost_model: CostModelSpec,
    pub budget: SaturationBudget,
    /// When `true`, also applies `EGraph`'s built-in algebraic/workflow laws alongside `rules`.
    #[serde(default)]
    pub include_builtin_laws: bool,
}

impl EgglogRecipeV1 {
    /// Construct a new `mantle.vcs.egglog-recipe.v1` recipe.
    #[must_use]
    pub fn new(
        recipe_name: impl Into<String>,
        rules: Vec<EgglogRewriteRuleSpec>,
        cost_model: CostModelSpec,
        budget: SaturationBudget,
    ) -> Self {
        Self {
            schema_version: EGGLOG_RECIPE_SCHEMA_V1.to_owned(),
            recipe_name: recipe_name.into(),
            rules,
            guard_facts: BTreeSet::new(),
            cost_model,
            budget,
            include_builtin_laws: false,
        }
    }

    /// Attach active Datalog guard facts to this recipe.
    #[must_use]
    pub fn with_guard_facts(mut self, facts: impl IntoIterator<Item = String>) -> Self {
        self.guard_facts = facts.into_iter().collect();
        self
    }

    /// Enable or disable `EGraph`'s built-in algebraic/workflow laws.
    #[must_use]
    pub const fn with_builtin_laws(mut self, enabled: bool) -> Self {
        self.include_builtin_laws = enabled;
        self
    }

    /// Validate schema version, recipe name, and every rewrite rule fail-closed.
    ///
    /// # Errors
    /// Returns a diagnostic if the recipe violates the contract.
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != EGGLOG_RECIPE_SCHEMA_V1 {
            return Err(format!(
                "invalid egglog recipe schema '{}'; expected '{EGGLOG_RECIPE_SCHEMA_V1}'",
                self.schema_version
            ));
        }
        if self.recipe_name.trim().is_empty() {
            return Err("egglog recipe_name must be non-empty".to_owned());
        }
        for rule in &self.rules {
            rule.validate()?;
        }
        Ok(())
    }

    /// Canonical deduplicated & sorted list of rewrite rules for order-independent execution.
    #[must_use]
    pub fn canonical_rules(&self) -> Vec<EgglogRewriteRuleSpec> {
        let mut set = BTreeSet::new();
        for rule in &self.rules {
            set.insert(rule.canonicalize());
        }
        set.into_iter().collect()
    }

    /// Compute a symmetric, order-independent union recipe `R_A ∪ R_B`.
    #[must_use]
    pub fn union(&self, other: &Self, cost_model: CostModelSpec, budget: SaturationBudget) -> Self {
        let mut merged_rules = BTreeSet::new();
        for rule in &self.rules {
            merged_rules.insert(rule.canonicalize());
        }
        for rule in &other.rules {
            merged_rules.insert(rule.canonicalize());
        }
        let mut merged_facts = self.guard_facts.clone();
        merged_facts.extend(other.guard_facts.iter().cloned());

        let (first_name, second_name) = if self.recipe_name <= other.recipe_name {
            (&self.recipe_name, &other.recipe_name)
        } else {
            (&other.recipe_name, &self.recipe_name)
        };

        Self {
            schema_version: EGGLOG_RECIPE_SCHEMA_V1.to_owned(),
            recipe_name: format!("merge({first_name},{second_name})"),
            rules: merged_rules.into_iter().collect(),
            guard_facts: merged_facts,
            cost_model,
            budget,
            include_builtin_laws: self.include_builtin_laws || other.include_builtin_laws,
        }
    }

    /// Deterministic BLAKE3 digest over the canonicalized recipe contents (order-independent over rules).
    #[must_use]
    pub fn recipe_digest(&self) -> ContentId {
        let mut framed = Vec::new();
        let _ = push_framed_bytes(
            &mut framed,
            EGGLOG_RECIPE_DIGEST_DOMAIN.as_bytes(),
            "domain",
        );
        let _ = push_framed_bytes(&mut framed, self.schema_version.as_bytes(), "schema");
        let _ = push_framed_bytes(&mut framed, self.recipe_name.as_bytes(), "name");
        let _ = push_framed_bytes(
            &mut framed,
            &[u8::from(self.include_builtin_laws)],
            "builtin",
        );
        let _ = push_framed_bytes(
            &mut framed,
            &self.budget.max_steps.to_be_bytes(),
            "max_steps",
        );
        let _ = push_framed_bytes(
            &mut framed,
            &self.budget.max_enodes.to_be_bytes(),
            "max_enodes",
        );
        let _ = push_framed_bytes(
            &mut framed,
            &self.budget.max_eclasses.to_be_bytes(),
            "max_eclasses",
        );
        let cost_digest = self.cost_model.canonical_digest();
        let _ = push_framed_bytes(&mut framed, cost_digest.as_str().as_bytes(), "cost_model");
        for fact in &self.guard_facts {
            let _ = push_framed_bytes(&mut framed, fact.as_bytes(), "guard_fact");
        }
        for rule in self.canonical_rules() {
            let _ = push_framed_bytes(&mut framed, rule.to_egg_sexpr().as_bytes(), "rule_sexpr");
        }
        blake3_content_id(&framed)
    }
}

/// One localized structural mismatch inside an [`EClassDiffWitness`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExprMismatchWitness {
    pub path: String,
    pub lhs_sexpr: String,
    pub rhs_sexpr: String,
}

/// Minimal `diff_eclasses` conflict witness (mirroring `onix_egglog::EClassDiff`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EClassDiffWitness {
    pub equivalent: bool,
    pub lhs_class: usize,
    pub rhs_class: usize,
    pub lhs_best_sexpr: Option<String>,
    pub rhs_best_sexpr: Option<String>,
    pub shared_ops: BTreeSet<String>,
    pub lhs_only_ops: BTreeSet<String>,
    pub rhs_only_ops: BTreeSet<String>,
    pub minimal_mismatches: Vec<ExprMismatchWitness>,
    pub contradiction: Option<String>,
}

/// Result of materializing one Egglog recipe against an input expression.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterializedEgglogCommit {
    pub extracted_expr: Expr,
    pub tree_id: ContentId,
    pub cost: u64,
    pub stats: SaturationStats,
}

/// Fail-closed outcome of merging two concurrent Egglog commit recipes `(R_A, R_B)`.
// r[impl derive.egglog.commutativity]
// r[impl derive.egglog.budget_fail_closed]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum CommutativeMergeOutcome {
    /// `R_A` and `R_B` commuted cleanly: `extract(sat(extract(sat(T, R_A)), R_B))`,
    /// `extract(sat(extract(sat(T, R_B)), R_A))`, and `extract(sat(T, R_A ∪ R_B))`
    /// landed in the same e-class with zero literal contradictions.
    Commuted {
        merged_expr: Expr,
        merged_tree_id: ContentId,
        merged_cost: u64,
        merged_recipe: EgglogRecipeV1,
        receipt: EgglogProofReceipt,
        stats: SaturationStats,
    },
    /// Rulesets are non-confluent or contradictory; fails closed with minimal `diff_eclasses` witness.
    NonConfluent {
        witness: EClassDiffWitness,
        receipt: EgglogProofReceipt,
    },
    /// Strict step, e-node, or e-class saturation budget was exhausted; fails closed without partial extraction.
    BudgetExhausted {
        bound: SaturationLimitKind,
        stage: String,
        receipt: EgglogProofReceipt,
    },
}

impl CommutativeMergeOutcome {
    /// Borrow the deterministic BLAKE3 proof receipt attached to this outcome.
    #[must_use]
    pub const fn receipt(&self) -> &EgglogProofReceipt {
        match self {
            Self::Commuted { receipt, .. }
            | Self::NonConfluent { receipt, .. }
            | Self::BudgetExhausted { receipt, .. } => receipt,
        }
    }
}

/// Compute a canonical, order-independent BLAKE3 `tree_id` for an [`Expr`].
// r[impl derive.egglog.recipe]
#[must_use]
pub fn expr_tree_id(expr: &Expr) -> ContentId {
    let mut framed = Vec::new();
    let _ = push_framed_bytes(&mut framed, EGGLOG_TREE_ID_DOMAIN.as_bytes(), "domain");
    encode_expr_canonical(expr, &mut framed);
    blake3_content_id(&framed)
}

/// Render an [`Expr`] as a canonical S-expression string for deterministic witnesses.
#[must_use]
pub fn expr_to_sexpr(expr: &Expr) -> String {
    match expr {
        Expr::Int { value } => value.to_string(),
        Expr::Bool { value } => value.to_string(),
        Expr::Str { value } => format!("{value:?}"),
        Expr::Var { name } => name.clone(),
        Expr::Not { inner } => format!("(not {})", expr_to_sexpr(inner)),
        Expr::And { left, right } => {
            format!("(and {} {})", expr_to_sexpr(left), expr_to_sexpr(right))
        }
        Expr::Or { left, right } => {
            format!("(or {} {})", expr_to_sexpr(left), expr_to_sexpr(right))
        }
        Expr::Add { left, right } => {
            format!("(add {} {})", expr_to_sexpr(left), expr_to_sexpr(right))
        }
        Expr::Mul { left, right } => {
            format!("(mul {} {})", expr_to_sexpr(left), expr_to_sexpr(right))
        }
        Expr::Set { items } => {
            let mut rendered: Vec<String> = items.iter().map(expr_to_sexpr).collect();
            rendered.sort();
            rendered.dedup();
            format!("(set {})", rendered.join(" "))
        }
        Expr::Wrapper { tag, inner } => format!("(wrapper {tag} {})", expr_to_sexpr(inner)),
        Expr::Record { fields } => {
            let parts: Vec<String> = fields
                .iter()
                .map(|(k, v)| format!("({k} {})", expr_to_sexpr(v)))
                .collect();
            format!("(record {})", parts.join(" "))
        }
    }
}

/// Extract the minimal-cost canonical [`Expr`] from `graph` for `root` using bottom-up
/// fixpoint DP over `cost_model`, with deterministic `ENode: Ord` tie-breaking.
// r[impl derive.egglog.recipe]
#[must_use]
pub fn extract_best(
    graph: &EGraph,
    cost_model: &CostModelSpec,
    root: EClassId,
) -> Option<(u64, Expr)> {
    let mut best: BTreeMap<EClassId, (u64, ENode)> = BTreeMap::new();

    loop {
        let mut changed = false;
        for (&cid, nodes) in graph.classes() {
            let class_root = graph.find_readonly(cid);
            for node in nodes {
                let children = enode_children(node);
                // Guard against direct self-loops `cid -> cid`.
                if children
                    .iter()
                    .any(|&child| graph.find_readonly(child) == class_root)
                {
                    continue;
                }
                let mut total = cost_model.node_cost(node);
                let mut all_ready = true;
                for child in children {
                    let croot = graph.find_readonly(child);
                    if let Some(&(child_cost, _)) = best.get(&croot) {
                        total = total.saturating_add(child_cost);
                    } else {
                        all_ready = false;
                        break;
                    }
                }
                if !all_ready {
                    continue;
                }
                let replace = match best.get(&class_root) {
                    None => true,
                    Some((cur_cost, cur_node)) => {
                        total < *cur_cost || (total == *cur_cost && node < cur_node)
                    }
                };
                if replace {
                    best.insert(class_root, (total, node.clone()));
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    let target = graph.find_readonly(root);
    let (cost, _) = best.get(&target)?;
    let mut visiting = BTreeSet::new();
    let expr = reconstruct_expr(graph, target, &best, &mut visiting, 0)?;
    Some((*cost, expr))
}

/// Compute a minimal localized `diff_eclasses` conflict witness between two e-classes,
/// pruning any sub-expressions whose e-classes have already unified.
// r[impl derive.egglog.commutativity]
#[must_use]
pub fn diff_eclasses(
    graph: &EGraph,
    cost_model: &CostModelSpec,
    lhs: EClassId,
    rhs: EClassId,
) -> EClassDiffWitness {
    let lhs_class = graph.find_readonly(lhs);
    let rhs_class = graph.find_readonly(rhs);
    let lhs_best = extract_best(graph, cost_model, lhs_class).map(|(_, e)| e);
    let rhs_best = extract_best(graph, cost_model, rhs_class).map(|(_, e)| e);

    let lhs_ops = collect_class_ops(graph, lhs_class);
    let rhs_ops = collect_class_ops(graph, rhs_class);
    let shared_ops: BTreeSet<String> = lhs_ops.intersection(&rhs_ops).cloned().collect();
    let lhs_only_ops: BTreeSet<String> = lhs_ops.difference(&rhs_ops).cloned().collect();
    let rhs_only_ops: BTreeSet<String> = rhs_ops.difference(&lhs_ops).cloned().collect();

    if lhs_class == rhs_class {
        return EClassDiffWitness {
            equivalent: true,
            lhs_class: lhs_class.0,
            rhs_class: rhs_class.0,
            lhs_best_sexpr: lhs_best.as_ref().map(expr_to_sexpr),
            rhs_best_sexpr: rhs_best.as_ref().map(expr_to_sexpr),
            shared_ops,
            lhs_only_ops,
            rhs_only_ops,
            minimal_mismatches: Vec::new(),
            contradiction: None,
        };
    }

    let mut minimal_mismatches = Vec::new();
    if let (Some(l_expr), Some(r_expr)) = (&lhs_best, &rhs_best) {
        collect_minimal_mismatches(graph, "root", l_expr, r_expr, &mut minimal_mismatches);
    }

    EClassDiffWitness {
        equivalent: false,
        lhs_class: lhs_class.0,
        rhs_class: rhs_class.0,
        lhs_best_sexpr: lhs_best.as_ref().map(expr_to_sexpr),
        rhs_best_sexpr: rhs_best.as_ref().map(expr_to_sexpr),
        shared_ops,
        lhs_only_ops,
        rhs_only_ops,
        minimal_mismatches,
        contradiction: None,
    }
}

/// Run bounded equality saturation and deterministic `CostModel` extraction for one
/// [`EgglogRecipeV1`] on `input_expr`.
///
/// # Errors
/// Fails closed on budget exhaustion (`Err((limit_kind, stats))`).
// r[impl derive.egglog.recipe]
// r[impl derive.egglog.budget_fail_closed]
pub fn materialize_egglog_recipe(
    input_expr: &Expr,
    recipe: &EgglogRecipeV1,
    cost_model: &CostModelSpec,
    budget: SaturationBudget,
) -> Result<MaterializedEgglogCommit, (SaturationLimitKind, SaturationStats)> {
    let (graph, root_id, stats) = run_bounded_saturation(
        input_expr,
        &recipe.canonical_rules(),
        &recipe.guard_facts,
        budget,
        recipe.include_builtin_laws,
    )?;
    let Some((cost, extracted_expr)) = extract_best(&graph, cost_model, root_id) else {
        let exhausted_stats = SaturationStats {
            exhausted: Some(ExhaustionBound::Steps),
            ..stats
        };
        return Err((SaturationLimitKind::Steps, exhausted_stats));
    };
    let tree_id = expr_tree_id(&extracted_expr);
    Ok(MaterializedEgglogCommit {
        extracted_expr,
        tree_id,
        cost,
        stats,
    })
}

/// Pairwise commutativity verification and order-independent semantic merge of two
/// concurrent Egglog commit recipes `(recipe_a, recipe_b)` against `parent_expr`.
///
/// Verifies that:
/// - `E_AB = extract_M(sat(extract_M(sat(T, R_A)), R_B))`
/// - `E_BA = extract_M(sat(extract_M(sat(T, R_B)), R_A))`
/// - `E_U  = extract_M(sat(T, R_A ∪ R_B))`
///
/// All three must land in the exact same e-class with zero literal contradictions
/// under strict step, e-node, and e-class budgets.
// r[impl derive.egglog.commutativity]
// r[impl derive.egglog.budget_fail_closed]
#[must_use]
pub fn merge_commutative_egglog_commits(
    parent_expr: &Expr,
    recipe_a: &EgglogRecipeV1,
    recipe_b: &EgglogRecipeV1,
    cost_model: &CostModelSpec,
    bounds: SaturationBudget,
) -> CommutativeMergeOutcome {
    if let Err(reason) = recipe_a.validate() {
        return invalid_recipe_outcome("recipe_a", reason);
    }
    if let Err(reason) = recipe_b.validate() {
        return invalid_recipe_outcome("recipe_b", reason);
    }

    let merged_recipe = recipe_a.union(recipe_b, cost_model.clone(), bounds);
    let merged_rules = merged_recipe.canonical_rules();

    // 1. Sequential path A -> B: extract_M(sat(extract_M(sat(T, R_A)), R_B))
    let mat_a = match materialize_egglog_recipe(parent_expr, recipe_a, cost_model, bounds) {
        Ok(mat) => mat,
        Err((limit, stats)) => return budget_exhausted_outcome(limit, "saturate_a", &stats),
    };
    let mat_ab =
        match materialize_egglog_recipe(&mat_a.extracted_expr, recipe_b, cost_model, bounds) {
            Ok(mat) => mat,
            Err((limit, stats)) => {
                return budget_exhausted_outcome(limit, "saturate_a_then_b", &stats);
            }
        };

    // 2. Sequential path B -> A: extract_M(sat(extract_M(sat(T, R_B)), R_A))
    let mat_b = match materialize_egglog_recipe(parent_expr, recipe_b, cost_model, bounds) {
        Ok(mat) => mat,
        Err((limit, stats)) => return budget_exhausted_outcome(limit, "saturate_b", &stats),
    };
    let mat_ba =
        match materialize_egglog_recipe(&mat_b.extracted_expr, recipe_a, cost_model, bounds) {
            Ok(mat) => mat,
            Err((limit, stats)) => {
                return budget_exhausted_outcome(limit, "saturate_b_then_a", &stats);
            }
        };

    // 3. Union path R_A ∪ R_B: extract_M(sat(T, R_A ∪ R_B))
    let (mut union_graph, t_id, u_stats) = match run_bounded_saturation(
        parent_expr,
        &merged_rules,
        &merged_recipe.guard_facts,
        bounds,
        merged_recipe.include_builtin_laws,
    ) {
        Ok(res) => res,
        Err((limit, stats)) => return budget_exhausted_outcome(limit, "saturate_union", &stats),
    };

    // Fail closed if R_A ∪ R_B created a ground-literal contradiction in any e-class
    // (e.g., unifying `true == false` or `1 == 2`).
    if let Some((contradiction_desc, lhs_sexpr, rhs_sexpr, cid)) =
        find_literal_contradiction(&union_graph)
    {
        let witness = EClassDiffWitness {
            equivalent: false,
            lhs_class: cid.0,
            rhs_class: cid.0,
            lhs_best_sexpr: Some(lhs_sexpr.clone()),
            rhs_best_sexpr: Some(rhs_sexpr.clone()),
            shared_ops: collect_class_ops(&union_graph, cid),
            lhs_only_ops: BTreeSet::new(),
            rhs_only_ops: BTreeSet::new(),
            minimal_mismatches: vec![ExprMismatchWitness {
                path: "root".to_owned(),
                lhs_sexpr,
                rhs_sexpr,
            }],
            contradiction: Some(contradiction_desc.clone()),
        };
        let receipt = EgglogProofReceipt::build(
            "commutative_egglog_merge",
            CheckerVerdict::Counterexample,
            &u_stats,
            vec![format!("literal_contradiction:{contradiction_desc}")],
        );
        return CommutativeMergeOutcome::NonConfluent { witness, receipt };
    }

    let Some((merged_cost, e_u)) = extract_best(&union_graph, cost_model, t_id) else {
        let exhausted_stats = SaturationStats {
            exhausted: Some(ExhaustionBound::Steps),
            ..u_stats
        };
        return budget_exhausted_outcome(
            SaturationLimitKind::Steps,
            "extract_union",
            &exhausted_stats,
        );
    };

    // 4. Confluence verification without using `T` as an intermediate bridge:
    //    Insert `E_AB`, `E_BA`, `E_U` into a clean e-graph and saturate under `R_A ∪ R_B`.
    //    All three MUST unify into a single e-class.
    let mut check_graph = EGraph::new(bounds.into());
    let id_ab = match insert_expr_checked(&mat_ab.extracted_expr, &mut check_graph, 0) {
        Ok(id) => id,
        Err(limit) => {
            return budget_exhausted_outcome(
                limit,
                "verify_confluence_insert_ab",
                &snapshot_exhausted_stats(&check_graph, 0, 0, limit),
            );
        }
    };
    let id_ba = match insert_expr_checked(&mat_ba.extracted_expr, &mut check_graph, 0) {
        Ok(id) => id,
        Err(limit) => {
            return budget_exhausted_outcome(
                limit,
                "verify_confluence_insert_ba",
                &snapshot_exhausted_stats(&check_graph, 0, 0, limit),
            );
        }
    };
    let id_u = match insert_expr_checked(&e_u, &mut check_graph, 0) {
        Ok(id) => id,
        Err(limit) => {
            return budget_exhausted_outcome(
                limit,
                "verify_confluence_insert_union",
                &snapshot_exhausted_stats(&check_graph, 0, 0, limit),
            );
        }
    };

    if let Err((limit, stats)) = saturate_egraph_with_rules(
        &mut check_graph,
        &merged_rules,
        &merged_recipe.guard_facts,
        bounds,
        merged_recipe.include_builtin_laws,
    ) {
        return budget_exhausted_outcome(limit, "verify_confluence", &stats);
    }

    // Check pairwise equivalence of (E_AB, E_BA, E_U) in `check_graph`.
    let ab_eq_ba = check_graph.equiv(id_ab, id_ba);
    let ab_eq_u = check_graph.equiv(id_ab, id_u);
    let ba_eq_u = check_graph.equiv(id_ba, id_u);

    if !(ab_eq_ba && ab_eq_u && ba_eq_u) {
        let (lhs_id, rhs_id, label) = if !ab_eq_ba {
            (id_ab, id_ba, "non_confluent:ab_vs_ba")
        } else if !ab_eq_u {
            (id_ab, id_u, "non_confluent:ab_vs_union")
        } else {
            (id_ba, id_u, "non_confluent:ba_vs_union")
        };
        let witness = diff_eclasses(&check_graph, cost_model, lhs_id, rhs_id);
        let mut counterexamples = vec![label.to_owned()];
        for mm in &witness.minimal_mismatches {
            counterexamples.push(format!(
                "mismatch:{}:{}!={}",
                mm.path, mm.lhs_sexpr, mm.rhs_sexpr
            ));
        }
        let receipt = EgglogProofReceipt::build(
            "commutative_egglog_merge",
            CheckerVerdict::Counterexample,
            &u_stats,
            counterexamples,
        );
        return CommutativeMergeOutcome::NonConfluent { witness, receipt };
    }

    // Also verify soundness inside `union_graph`: `E_AB` and `E_BA` belong to `T`'s class.
    let u_id_ab = match insert_expr_checked(&mat_ab.extracted_expr, &mut union_graph, 0) {
        Ok(id) => id,
        Err(limit) => {
            return budget_exhausted_outcome(
                limit,
                "verify_union_soundness_ab",
                &snapshot_exhausted_stats(&union_graph, u_stats.rounds, u_stats.rules_fired, limit),
            );
        }
    };
    let u_id_ba = match insert_expr_checked(&mat_ba.extracted_expr, &mut union_graph, 0) {
        Ok(id) => id,
        Err(limit) => {
            return budget_exhausted_outcome(
                limit,
                "verify_union_soundness_ba",
                &snapshot_exhausted_stats(&union_graph, u_stats.rounds, u_stats.rules_fired, limit),
            );
        }
    };
    if !union_graph.equiv(t_id, u_id_ab) || !union_graph.equiv(t_id, u_id_ba) {
        let mismatch_rhs = if !union_graph.equiv(t_id, u_id_ab) {
            u_id_ab
        } else {
            u_id_ba
        };
        let witness = diff_eclasses(&union_graph, cost_model, t_id, mismatch_rhs);
        let receipt = EgglogProofReceipt::build(
            "commutative_egglog_merge",
            CheckerVerdict::Counterexample,
            &u_stats,
            vec!["non_confluent:union_equivalence_broken".to_owned()],
        );
        return CommutativeMergeOutcome::NonConfluent { witness, receipt };
    }

    // Canonical order-independent tree digest and receipt derived solely from `G_U` & `E_U`.
    let merged_tree_id = expr_tree_id(&e_u);
    let receipt = EgglogProofReceipt::build(
        "commutative_egglog_merge",
        CheckerVerdict::Verified,
        &u_stats,
        Vec::new(),
    );

    CommutativeMergeOutcome::Commuted {
        merged_expr: e_u,
        merged_tree_id,
        merged_cost,
        merged_recipe,
        receipt,
        stats: u_stats,
    }
}

// ---------------------------------------------------------------------------
// Internal bounded saturation, e-matching, instantiation & diff helpers
// ---------------------------------------------------------------------------

fn run_bounded_saturation(
    input_expr: &Expr,
    rules: &[EgglogRewriteRuleSpec],
    guard_facts: &BTreeSet<String>,
    budget: SaturationBudget,
    include_builtin_laws: bool,
) -> Result<(EGraph, EClassId, SaturationStats), (SaturationLimitKind, SaturationStats)> {
    let mut graph = EGraph::new(budget.into());
    let root_id = match insert_expr_checked(input_expr, &mut graph, 0) {
        Ok(id) => id,
        Err(limit) => {
            let stats = snapshot_exhausted_stats(&graph, 0, 0, limit);
            return Err((limit, stats));
        }
    };
    let stats =
        saturate_egraph_with_rules(&mut graph, rules, guard_facts, budget, include_builtin_laws)?;
    Ok((graph, root_id, stats))
}

fn saturate_egraph_with_rules(
    graph: &mut EGraph,
    rules: &[EgglogRewriteRuleSpec],
    guard_facts: &BTreeSet<String>,
    budget: SaturationBudget,
    include_builtin_laws: bool,
) -> Result<SaturationStats, (SaturationLimitKind, SaturationStats)> {
    if budget.max_steps == 0 {
        return Err((
            SaturationLimitKind::Steps,
            snapshot_exhausted_stats(graph, 0, 0, SaturationLimitKind::Steps),
        ));
    }

    let mut rounds = 0_usize;
    let mut rules_fired = 0_usize;

    while rounds < budget.max_steps {
        rounds = rounds.saturating_add(1);
        let mut changed = false;

        if include_builtin_laws {
            match graph.apply_builtin_round() {
                Ok((builtin_fired, builtin_changed)) => {
                    rules_fired = rules_fired.saturating_add(builtin_fired);
                    if builtin_changed {
                        changed = true;
                    }
                }
                Err(err) => {
                    graph.rebuild();
                    let limit = SaturationLimitKind::from(err);
                    return Err((
                        limit,
                        snapshot_exhausted_stats(graph, rounds, rules_fired, limit),
                    ));
                }
            }
        }

        // Stage all matches for this round before mutating (semi-naive round semantics).
        let mut planned: Vec<(EClassId, &ExprPattern, BTreeMap<String, EClassId>)> = Vec::new();
        for rule in rules {
            if !rule
                .required_facts
                .iter()
                .all(|req| guard_facts.contains(req))
            {
                continue;
            }
            for (matched_class, subst) in ematch(graph, &rule.lhs) {
                planned.push((matched_class, &rule.rhs, subst));
            }
        }

        for (lhs_class, rhs_pat, subst) in planned {
            let before_nodes = graph.enode_count();
            let rhs_id = match instantiate_pattern(graph, rhs_pat, &subst, 0) {
                Ok(id) => id,
                Err(limit) => {
                    graph.rebuild();
                    return Err((
                        limit,
                        snapshot_exhausted_stats(graph, rounds, rules_fired, limit),
                    ));
                }
            };
            if graph.enode_count() > before_nodes {
                changed = true;
            }
            if graph.union(lhs_class, rhs_id) {
                rules_fired = rules_fired.saturating_add(1);
                changed = true;
            }
        }

        graph.rebuild();

        if graph.enode_count() > budget.max_enodes {
            return Err((
                SaturationLimitKind::ENodes,
                snapshot_exhausted_stats(graph, rounds, rules_fired, SaturationLimitKind::ENodes),
            ));
        }
        if graph.eclass_count() > budget.max_eclasses {
            return Err((
                SaturationLimitKind::EClasses,
                snapshot_exhausted_stats(graph, rounds, rules_fired, SaturationLimitKind::EClasses),
            ));
        }

        if !changed {
            return Ok(SaturationStats {
                rounds,
                eclasses: graph.eclass_count(),
                enodes: graph.enode_count(),
                rules_fired,
                exhausted: None,
            });
        }
    }

    Err((
        SaturationLimitKind::Steps,
        snapshot_exhausted_stats(graph, rounds, rules_fired, SaturationLimitKind::Steps),
    ))
}

fn insert_expr_checked(
    expr: &Expr,
    graph: &mut EGraph,
    depth: usize,
) -> Result<EClassId, SaturationLimitKind> {
    if depth > MAX_EXPR_DEPTH {
        return Err(SaturationLimitKind::Steps);
    }
    let next = depth.saturating_add(1);
    let node = match expr {
        Expr::Int { value } => ENode::Int(*value),
        Expr::Bool { value } => ENode::Bool(*value),
        Expr::Str { value } => ENode::Str(value.clone()),
        Expr::Var { name } => ENode::Var(name.clone()),
        Expr::Not { inner } => ENode::Not(insert_expr_checked(inner, graph, next)?),
        Expr::And { left, right } => ENode::And(
            insert_expr_checked(left, graph, next)?,
            insert_expr_checked(right, graph, next)?,
        ),
        Expr::Or { left, right } => ENode::Or(
            insert_expr_checked(left, graph, next)?,
            insert_expr_checked(right, graph, next)?,
        ),
        Expr::Add { left, right } => ENode::Add(
            insert_expr_checked(left, graph, next)?,
            insert_expr_checked(right, graph, next)?,
        ),
        Expr::Mul { left, right } => ENode::Mul(
            insert_expr_checked(left, graph, next)?,
            insert_expr_checked(right, graph, next)?,
        ),
        Expr::Set { items } => {
            let mut ids = Vec::with_capacity(items.len());
            for item in items {
                ids.push(insert_expr_checked(item, graph, next)?);
            }
            ENode::Set(ids)
        }
        Expr::Wrapper { tag, inner } => {
            ENode::Wrapper(tag.clone(), insert_expr_checked(inner, graph, next)?)
        }
        Expr::Record { fields } => {
            let mut pairs = Vec::with_capacity(fields.len());
            for (k, v) in fields {
                pairs.push((k.clone(), insert_expr_checked(v, graph, next)?));
            }
            ENode::Record(pairs)
        }
    };
    graph.add_checked(node).map_err(SaturationLimitKind::from)
}

fn ematch(graph: &EGraph, pat: &ExprPattern) -> Vec<(EClassId, BTreeMap<String, EClassId>)> {
    let mut results = Vec::new();
    for &cid in graph.classes().keys() {
        let mut substs = vec![BTreeMap::new()];
        match_in_class(graph, pat, cid, &mut substs);
        for subst in substs {
            results.push((cid, subst));
        }
    }
    results
}

fn match_in_class(
    graph: &EGraph,
    pat: &ExprPattern,
    cid: EClassId,
    substs: &mut Vec<BTreeMap<String, EClassId>>,
) {
    let root = graph.find_readonly(cid);
    if let ExprPattern::Var { name } = pat {
        let mut next = Vec::new();
        for mut subst in substs.drain(..) {
            if let Some(&existing) = subst.get(name) {
                if graph.find_readonly(existing) == root {
                    next.push(subst);
                }
            } else {
                subst.insert(name.clone(), root);
                next.push(subst);
            }
        }
        *substs = next;
        return;
    }

    let Some(nodes) = graph.nodes_in_class(root) else {
        substs.clear();
        return;
    };

    let mut out = Vec::new();
    for node in nodes {
        match (pat, node) {
            (ExprPattern::Int { value: pv }, ENode::Int(nv)) if pv == nv => {
                out.extend(substs.iter().cloned());
            }
            (ExprPattern::Bool { value: pv }, ENode::Bool(nv)) if pv == nv => {
                out.extend(substs.iter().cloned());
            }
            (ExprPattern::Str { value: pv }, ENode::Str(nv)) if pv == nv => {
                out.extend(substs.iter().cloned());
            }
            (ExprPattern::Sym { name: pn }, ENode::Var(nn)) if pn == nn => {
                out.extend(substs.iter().cloned());
            }
            (ExprPattern::Not { inner }, ENode::Not(child)) => {
                let mut branch = substs.clone();
                match_in_class(graph, inner, *child, &mut branch);
                out.extend(branch);
            }
            (ExprPattern::Wrapper { tag: pt, inner }, ENode::Wrapper(nt, child)) if pt == nt => {
                let mut branch = substs.clone();
                match_in_class(graph, inner, *child, &mut branch);
                out.extend(branch);
            }
            (ExprPattern::And { left, right }, ENode::And(a, b))
            | (ExprPattern::Or { left, right }, ENode::Or(a, b))
            | (ExprPattern::Add { left, right }, ENode::Add(a, b))
            | (ExprPattern::Mul { left, right }, ENode::Mul(a, b)) => {
                let mut branch = substs.clone();
                match_in_class(graph, left, *a, &mut branch);
                if !branch.is_empty() {
                    match_in_class(graph, right, *b, &mut branch);
                }
                out.extend(branch);
            }
            (ExprPattern::Record { fields: pfields }, ENode::Record(nfields))
                if pfields.len() == nfields.len() =>
            {
                let mut branch = substs.clone();
                let mut keys_match = true;
                for ((pk, ppat), (nk, nid)) in pfields.iter().zip(nfields.iter()) {
                    if pk != nk {
                        keys_match = false;
                        break;
                    }
                    match_in_class(graph, ppat, *nid, &mut branch);
                    if branch.is_empty() {
                        break;
                    }
                }
                if keys_match {
                    out.extend(branch);
                }
            }
            _ => {}
        }
    }
    *substs = out;
}

fn instantiate_pattern(
    graph: &mut EGraph,
    pat: &ExprPattern,
    subst: &BTreeMap<String, EClassId>,
    depth: usize,
) -> Result<EClassId, SaturationLimitKind> {
    if depth > MAX_EXPR_DEPTH {
        return Err(SaturationLimitKind::Steps);
    }
    let next = depth.saturating_add(1);
    let node = match pat {
        ExprPattern::Var { name } => {
            let Some(&id) = subst.get(name) else {
                return Err(SaturationLimitKind::Steps);
            };
            return Ok(graph.find(id));
        }
        ExprPattern::Int { value } => ENode::Int(*value),
        ExprPattern::Bool { value } => ENode::Bool(*value),
        ExprPattern::Str { value } => ENode::Str(value.clone()),
        ExprPattern::Sym { name } => ENode::Var(name.clone()),
        ExprPattern::Not { inner } => ENode::Not(instantiate_pattern(graph, inner, subst, next)?),
        ExprPattern::And { left, right } => ENode::And(
            instantiate_pattern(graph, left, subst, next)?,
            instantiate_pattern(graph, right, subst, next)?,
        ),
        ExprPattern::Or { left, right } => ENode::Or(
            instantiate_pattern(graph, left, subst, next)?,
            instantiate_pattern(graph, right, subst, next)?,
        ),
        ExprPattern::Add { left, right } => ENode::Add(
            instantiate_pattern(graph, left, subst, next)?,
            instantiate_pattern(graph, right, subst, next)?,
        ),
        ExprPattern::Mul { left, right } => ENode::Mul(
            instantiate_pattern(graph, left, subst, next)?,
            instantiate_pattern(graph, right, subst, next)?,
        ),
        ExprPattern::Wrapper { tag, inner } => {
            ENode::Wrapper(tag.clone(), instantiate_pattern(graph, inner, subst, next)?)
        }
        ExprPattern::Record { fields } => {
            let mut pairs = Vec::with_capacity(fields.len());
            for (k, v) in fields {
                pairs.push((k.clone(), instantiate_pattern(graph, v, subst, next)?));
            }
            ENode::Record(pairs)
        }
    };
    graph.add_checked(node).map_err(SaturationLimitKind::from)
}

fn find_literal_contradiction(graph: &EGraph) -> Option<(String, String, String, EClassId)> {
    for (&cid, nodes) in graph.classes() {
        let mut ints: BTreeSet<i64> = BTreeSet::new();
        let mut bools: BTreeSet<bool> = BTreeSet::new();
        let mut strs: BTreeSet<&str> = BTreeSet::new();
        for node in nodes {
            match node {
                ENode::Int(v) => {
                    ints.insert(*v);
                }
                ENode::Bool(b) => {
                    bools.insert(*b);
                }
                ENode::Str(s) => {
                    strs.insert(s.as_str());
                }
                _ => {}
            }
        }
        if ints.len() >= 2 {
            let mut iter = ints.iter();
            if let (Some(&first), Some(&second)) = (iter.next(), iter.next()) {
                return Some((
                    format!("int_contradiction:{first}!={second}"),
                    first.to_string(),
                    second.to_string(),
                    cid,
                ));
            }
        }
        if bools.len() >= 2 {
            let mut iter = bools.iter();
            if let (Some(&first), Some(&second)) = (iter.next(), iter.next()) {
                return Some((
                    format!("bool_contradiction:{first}!={second}"),
                    first.to_string(),
                    second.to_string(),
                    cid,
                ));
            }
        }
        if strs.len() >= 2 {
            let mut iter = strs.iter();
            if let (Some(&first), Some(&second)) = (iter.next(), iter.next()) {
                return Some((
                    format!("str_contradiction:{first:?}!={second:?}"),
                    format!("{first:?}"),
                    format!("{second:?}"),
                    cid,
                ));
            }
        }
    }
    None
}

fn enode_children(node: &ENode) -> Vec<EClassId> {
    match node {
        ENode::Int(_) | ENode::Bool(_) | ENode::Str(_) | ENode::Var(_) => Vec::new(),
        ENode::Not(a) | ENode::Wrapper(_, a) => vec![*a],
        ENode::And(a, b) | ENode::Or(a, b) | ENode::Add(a, b) | ENode::Mul(a, b) => vec![*a, *b],
        ENode::Set(items) => items.clone(),
        ENode::Record(fields) => fields.iter().map(|(_, id)| *id).collect(),
    }
}

fn enode_op_tag(node: &ENode) -> &'static str {
    match node {
        ENode::Int(_) => "int",
        ENode::Bool(_) => "bool",
        ENode::Str(_) => "str",
        ENode::Var(_) => "var",
        ENode::Not(_) => "not",
        ENode::And(_, _) => "and",
        ENode::Or(_, _) => "or",
        ENode::Add(_, _) => "add",
        ENode::Mul(_, _) => "mul",
        ENode::Set(_) => "set",
        ENode::Wrapper(_, _) => "wrapper",
        ENode::Record(_) => "record",
    }
}

fn reconstruct_expr(
    graph: &EGraph,
    cid: EClassId,
    best: &BTreeMap<EClassId, (u64, ENode)>,
    visiting: &mut BTreeSet<EClassId>,
    depth: usize,
) -> Option<Expr> {
    if depth > MAX_EXPR_DEPTH {
        return None;
    }
    let root = graph.find_readonly(cid);
    if !visiting.insert(root) {
        return None;
    }
    let (_, node) = best.get(&root)?;
    let next = depth.saturating_add(1);
    let result = match node {
        ENode::Int(v) => Some(Expr::Int { value: *v }),
        ENode::Bool(v) => Some(Expr::Bool { value: *v }),
        ENode::Str(s) => Some(Expr::Str { value: s.clone() }),
        ENode::Var(name) => Some(Expr::Var { name: name.clone() }),
        ENode::Not(a) => Some(Expr::Not {
            inner: Box::new(reconstruct_expr(graph, *a, best, visiting, next)?),
        }),
        ENode::And(a, b) => Some(Expr::And {
            left: Box::new(reconstruct_expr(graph, *a, best, visiting, next)?),
            right: Box::new(reconstruct_expr(graph, *b, best, visiting, next)?),
        }),
        ENode::Or(a, b) => Some(Expr::Or {
            left: Box::new(reconstruct_expr(graph, *a, best, visiting, next)?),
            right: Box::new(reconstruct_expr(graph, *b, best, visiting, next)?),
        }),
        ENode::Add(a, b) => Some(Expr::Add {
            left: Box::new(reconstruct_expr(graph, *a, best, visiting, next)?),
            right: Box::new(reconstruct_expr(graph, *b, best, visiting, next)?),
        }),
        ENode::Mul(a, b) => Some(Expr::Mul {
            left: Box::new(reconstruct_expr(graph, *a, best, visiting, next)?),
            right: Box::new(reconstruct_expr(graph, *b, best, visiting, next)?),
        }),
        ENode::Set(items) => {
            let mut out = Vec::with_capacity(items.len());
            for &item in items {
                out.push(reconstruct_expr(graph, item, best, visiting, next)?);
            }
            Some(Expr::Set { items: out })
        }
        ENode::Wrapper(tag, inner) => Some(Expr::Wrapper {
            tag: tag.clone(),
            inner: Box::new(reconstruct_expr(graph, *inner, best, visiting, next)?),
        }),
        ENode::Record(fields) => {
            let mut map = BTreeMap::new();
            for (k, id) in fields {
                map.insert(
                    k.clone(),
                    reconstruct_expr(graph, *id, best, visiting, next)?,
                );
            }
            Some(Expr::Record { fields: map })
        }
    };
    visiting.remove(&root);
    result
}

fn collect_class_ops(graph: &EGraph, cid: EClassId) -> BTreeSet<String> {
    graph
        .nodes_in_class(cid)
        .map(|nodes| nodes.iter().map(|n| enode_op_tag(n).to_owned()).collect())
        .unwrap_or_default()
}

fn lookup_expr_readonly(graph: &EGraph, expr: &Expr) -> Option<EClassId> {
    let node = match expr {
        Expr::Int { value } => ENode::Int(*value),
        Expr::Bool { value } => ENode::Bool(*value),
        Expr::Str { value } => ENode::Str(value.clone()),
        Expr::Var { name } => ENode::Var(name.clone()),
        Expr::Not { inner } => ENode::Not(lookup_expr_readonly(graph, inner)?),
        Expr::And { left, right } => ENode::And(
            lookup_expr_readonly(graph, left)?,
            lookup_expr_readonly(graph, right)?,
        ),
        Expr::Or { left, right } => ENode::Or(
            lookup_expr_readonly(graph, left)?,
            lookup_expr_readonly(graph, right)?,
        ),
        Expr::Add { left, right } => ENode::Add(
            lookup_expr_readonly(graph, left)?,
            lookup_expr_readonly(graph, right)?,
        ),
        Expr::Mul { left, right } => ENode::Mul(
            lookup_expr_readonly(graph, left)?,
            lookup_expr_readonly(graph, right)?,
        ),
        Expr::Set { items } => {
            let mut ids = Vec::with_capacity(items.len());
            for item in items {
                ids.push(lookup_expr_readonly(graph, item)?);
            }
            ENode::Set(ids)
        }
        Expr::Wrapper { tag, inner } => {
            ENode::Wrapper(tag.clone(), lookup_expr_readonly(graph, inner)?)
        }
        Expr::Record { fields } => {
            let mut pairs = Vec::with_capacity(fields.len());
            for (k, v) in fields {
                pairs.push((k.clone(), lookup_expr_readonly(graph, v)?));
            }
            ENode::Record(pairs)
        }
    };
    graph.lookup_node(&node)
}

fn collect_minimal_mismatches(
    graph: &EGraph,
    path: &str,
    lhs: &Expr,
    rhs: &Expr,
    out: &mut Vec<ExprMismatchWitness>,
) {
    if lhs == rhs {
        return;
    }
    // Prune any sub-expression pair whose e-classes already unified in the e-graph.
    if let (Some(l_id), Some(r_id)) = (
        lookup_expr_readonly(graph, lhs),
        lookup_expr_readonly(graph, rhs),
    ) && graph.equiv_readonly(l_id, r_id)
    {
        return;
    }

    match (lhs, rhs) {
        (Expr::Not { inner: l }, Expr::Not { inner: r }) => {
            collect_minimal_mismatches(graph, &format!("{path}.not[0]"), l, r, out);
        }
        (Expr::Wrapper { tag: lt, inner: li }, Expr::Wrapper { tag: rt, inner: ri })
            if lt == rt =>
        {
            collect_minimal_mismatches(graph, &format!("{path}.wrapper({lt})[0]"), li, ri, out);
        }
        (
            Expr::And {
                left: ll,
                right: lr,
            },
            Expr::And {
                left: rl,
                right: rr,
            },
        ) => {
            collect_minimal_mismatches(graph, &format!("{path}.and[0]"), ll, rl, out);
            collect_minimal_mismatches(graph, &format!("{path}.and[1]"), lr, rr, out);
        }
        (
            Expr::Or {
                left: ll,
                right: lr,
            },
            Expr::Or {
                left: rl,
                right: rr,
            },
        ) => {
            collect_minimal_mismatches(graph, &format!("{path}.or[0]"), ll, rl, out);
            collect_minimal_mismatches(graph, &format!("{path}.or[1]"), lr, rr, out);
        }
        (
            Expr::Add {
                left: ll,
                right: lr,
            },
            Expr::Add {
                left: rl,
                right: rr,
            },
        ) => {
            collect_minimal_mismatches(graph, &format!("{path}.add[0]"), ll, rl, out);
            collect_minimal_mismatches(graph, &format!("{path}.add[1]"), lr, rr, out);
        }
        (
            Expr::Mul {
                left: ll,
                right: lr,
            },
            Expr::Mul {
                left: rl,
                right: rr,
            },
        ) => {
            collect_minimal_mismatches(graph, &format!("{path}.mul[0]"), ll, rl, out);
            collect_minimal_mismatches(graph, &format!("{path}.mul[1]"), lr, rr, out);
        }
        (Expr::Record { fields: lf }, Expr::Record { fields: rf }) => {
            let mut keys: BTreeSet<&str> = BTreeSet::new();
            for k in lf.keys().chain(rf.keys()) {
                keys.insert(k.as_str());
            }
            for key in keys {
                let child_path = format!("{path}.record.{key}");
                match (lf.get(key), rf.get(key)) {
                    (Some(lv), Some(rv)) => {
                        collect_minimal_mismatches(graph, &child_path, lv, rv, out);
                    }
                    (Some(lv), None) => out.push(ExprMismatchWitness {
                        path: child_path,
                        lhs_sexpr: expr_to_sexpr(lv),
                        rhs_sexpr: "<absent>".to_owned(),
                    }),
                    (None, Some(rv)) => out.push(ExprMismatchWitness {
                        path: child_path,
                        lhs_sexpr: "<absent>".to_owned(),
                        rhs_sexpr: expr_to_sexpr(rv),
                    }),
                    (None, None) => {}
                }
            }
        }
        _ => {
            out.push(ExprMismatchWitness {
                path: path.to_owned(),
                lhs_sexpr: expr_to_sexpr(lhs),
                rhs_sexpr: expr_to_sexpr(rhs),
            });
        }
    }
}

fn encode_expr_canonical(expr: &Expr, out: &mut Vec<u8>) {
    match expr {
        Expr::Int { value } => {
            let _ = push_framed_bytes(out, b"int", "tag");
            let _ = push_framed_bytes(out, &value.to_be_bytes(), "int");
        }
        Expr::Bool { value } => {
            let _ = push_framed_bytes(out, b"bool", "tag");
            let _ = push_framed_bytes(out, &[u8::from(*value)], "bool");
        }
        Expr::Str { value } => {
            let _ = push_framed_bytes(out, b"str", "tag");
            let _ = push_framed_bytes(out, value.as_bytes(), "str");
        }
        Expr::Var { name } => {
            let _ = push_framed_bytes(out, b"var", "tag");
            let _ = push_framed_bytes(out, name.as_bytes(), "var");
        }
        Expr::Not { inner } => {
            let _ = push_framed_bytes(out, b"not", "tag");
            encode_expr_canonical(inner, out);
        }
        Expr::And { left, right } => {
            let _ = push_framed_bytes(out, b"and", "tag");
            encode_expr_canonical(left, out);
            encode_expr_canonical(right, out);
        }
        Expr::Or { left, right } => {
            let _ = push_framed_bytes(out, b"or", "tag");
            encode_expr_canonical(left, out);
            encode_expr_canonical(right, out);
        }
        Expr::Add { left, right } => {
            let _ = push_framed_bytes(out, b"add", "tag");
            encode_expr_canonical(left, out);
            encode_expr_canonical(right, out);
        }
        Expr::Mul { left, right } => {
            let _ = push_framed_bytes(out, b"mul", "tag");
            encode_expr_canonical(left, out);
            encode_expr_canonical(right, out);
        }
        Expr::Set { items } => {
            let _ = push_framed_bytes(out, b"set", "tag");
            let mut encoded_items: Vec<Vec<u8>> = items
                .iter()
                .map(|item| {
                    let mut buf = Vec::new();
                    encode_expr_canonical(item, &mut buf);
                    buf
                })
                .collect();
            encoded_items.sort();
            encoded_items.dedup();
            let count = u32::try_from(encoded_items.len()).unwrap_or(u32::MAX);
            let _ = push_framed_bytes(out, &count.to_be_bytes(), "set_len");
            for item_bytes in encoded_items {
                let _ = push_framed_bytes(out, &item_bytes, "set_item");
            }
        }
        Expr::Wrapper { tag, inner } => {
            let _ = push_framed_bytes(out, b"wrapper", "tag");
            let _ = push_framed_bytes(out, tag.as_bytes(), "wrapper_tag");
            encode_expr_canonical(inner, out);
        }
        Expr::Record { fields } => {
            let _ = push_framed_bytes(out, b"record", "tag");
            let count = u32::try_from(fields.len()).unwrap_or(u32::MAX);
            let _ = push_framed_bytes(out, &count.to_be_bytes(), "record_len");
            for (k, v) in fields {
                let _ = push_framed_bytes(out, k.as_bytes(), "field_key");
                encode_expr_canonical(v, out);
            }
        }
    }
}

fn blake3_content_id(bytes: &[u8]) -> ContentId {
    let mut hasher = blake3::Hasher::new();
    hasher.update(bytes);
    kiln_ci_core::monorepo::finish(hasher)
}

fn snapshot_exhausted_stats(
    graph: &EGraph,
    rounds: usize,
    rules_fired: usize,
    limit: SaturationLimitKind,
) -> SaturationStats {
    SaturationStats {
        rounds,
        eclasses: graph.eclass_count(),
        enodes: graph.enode_count(),
        rules_fired,
        exhausted: Some(limit.to_exhaustion_bound()),
    }
}

fn budget_exhausted_outcome(
    bound: SaturationLimitKind,
    stage: &str,
    stats: &SaturationStats,
) -> CommutativeMergeOutcome {
    let coarse = bound.to_exhaustion_bound();
    let receipt = EgglogProofReceipt::build(
        "commutative_egglog_merge",
        CheckerVerdict::Exhausted(coarse),
        stats,
        vec![format!("budget_exhausted:{stage}:{}", bound.as_str())],
    );
    CommutativeMergeOutcome::BudgetExhausted {
        bound,
        stage: stage.to_owned(),
        receipt,
    }
}

fn invalid_recipe_outcome(which: &str, reason: String) -> CommutativeMergeOutcome {
    let stats = SaturationStats {
        rounds: 0,
        eclasses: 0,
        enodes: 0,
        rules_fired: 0,
        exhausted: None,
    };
    let witness = EClassDiffWitness {
        equivalent: false,
        lhs_class: 0,
        rhs_class: 0,
        lhs_best_sexpr: None,
        rhs_best_sexpr: None,
        shared_ops: BTreeSet::new(),
        lhs_only_ops: BTreeSet::new(),
        rhs_only_ops: BTreeSet::new(),
        minimal_mismatches: Vec::new(),
        contradiction: Some(format!("invalid_recipe:{which}:{reason}")),
    };
    let receipt = EgglogProofReceipt::build(
        "commutative_egglog_merge",
        CheckerVerdict::Unsupported,
        &stats,
        vec![format!("invalid_recipe:{which}:{reason}")],
    );
    CommutativeMergeOutcome::NonConfluent { witness, receipt }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn commuting_algebraic_rulesets_yield_bit_identical_merged_tree_id_regardless_of_order() {
        let cost_model = CostModelSpec::default();
        let budget = SaturationBudget::default();

        // Parent AST: (x * 1) + let_pass(y + 0)
        let parent = add(
            mul(var("x"), int(1)),
            wrapper("let_pass", add(var("y"), int(0))),
        );

        // Recipe A: eliminates multiplicative identity + addition commutativity
        let recipe_a = EgglogRecipeV1::new(
            "elim-mul-one",
            vec![
                EgglogRewriteRuleSpec::new(
                    "mul-one-right",
                    ExprPattern::mul_pat(ExprPattern::var("a"), ExprPattern::int(1)),
                    ExprPattern::var("a"),
                    "Eliminate multiplicative identity on right",
                ),
                EgglogRewriteRuleSpec::new(
                    "add-comm",
                    ExprPattern::add_pat(ExprPattern::var("a"), ExprPattern::var("b")),
                    ExprPattern::add_pat(ExprPattern::var("b"), ExprPattern::var("a")),
                    "Addition commutativity",
                ),
            ],
            cost_model.clone(),
            budget,
        );

        // Recipe B: eliminates additive identity + strips transparent let_pass wrapper
        let recipe_b = EgglogRecipeV1::new(
            "elim-add-zero-and-wrapper",
            vec![
                EgglogRewriteRuleSpec::new(
                    "add-zero-right",
                    ExprPattern::add_pat(ExprPattern::var("a"), ExprPattern::int(0)),
                    ExprPattern::var("a"),
                    "Eliminate additive identity on right",
                ),
                EgglogRewriteRuleSpec::new(
                    "strip-let-pass",
                    ExprPattern::wrapper("let_pass", ExprPattern::var("a")),
                    ExprPattern::var("a"),
                    "Strip transparent let_pass wrapper",
                ),
            ],
            cost_model.clone(),
            budget,
        );

        let ab =
            merge_commutative_egglog_commits(&parent, &recipe_a, &recipe_b, &cost_model, budget);
        let ba =
            merge_commutative_egglog_commits(&parent, &recipe_b, &recipe_a, &cost_model, budget);

        match (ab, ba) {
            (
                CommutativeMergeOutcome::Commuted {
                    merged_expr: expr_ab,
                    merged_tree_id: tree_ab,
                    merged_cost: cost_ab,
                    merged_recipe: recipe_ab,
                    receipt: receipt_ab,
                    ..
                },
                CommutativeMergeOutcome::Commuted {
                    merged_expr: expr_ba,
                    merged_tree_id: tree_ba,
                    merged_cost: cost_ba,
                    merged_recipe: recipe_ba,
                    receipt: receipt_ba,
                    ..
                },
            ) => {
                assert_eq!(tree_ab, tree_ba, "merged_tree_id must be order-independent");
                assert_eq!(expr_ab, expr_ba, "extracted AST must be order-independent");
                assert_eq!(cost_ab, cost_ba);
                assert_eq!(recipe_ab.recipe_digest(), recipe_ba.recipe_digest());
                assert_eq!(receipt_ab.verdict, CheckerVerdict::Verified);
                assert_eq!(receipt_ab.proof_digest, receipt_ba.proof_digest);
                // Minimum-cost extraction yields `(add x y)` (cost 6 + 2 + 2 = 10)
                assert_eq!(expr_ab, add(var("x"), var("y")));
                assert_eq!(cost_ab, 10);
            }
            other => {
                assert!(
                    matches!(
                        other,
                        (
                            CommutativeMergeOutcome::Commuted { .. },
                            CommutativeMergeOutcome::Commuted { .. }
                        )
                    ),
                    "expected both merge orders to commute cleanly, got {other:?}"
                );
            }
        }
    }

    #[test]
    fn commuting_guarded_record_refactors_commute_across_fields() {
        let mut cost_model = CostModelSpec::default();
        cost_model
            .set_op_cost("var:old_api", 20)
            .set_op_cost("var:new_api", 3);
        let budget = SaturationBudget::default();

        let mut fields = BTreeMap::new();
        fields.insert("api".to_owned(), var("old_api"));
        fields.insert(
            "guard".to_owned(),
            wrapper("identity", Expr::Bool { value: true }),
        );
        let parent = Expr::Record { fields };

        let recipe_a = EgglogRecipeV1::new(
            "migrate-api",
            vec![
                EgglogRewriteRuleSpec::new(
                    "rename-api",
                    ExprPattern::sym("old_api"),
                    ExprPattern::sym("new_api"),
                    "Guarded API migration",
                )
                .with_required_facts(["sound:api_v2".to_owned()]),
            ],
            cost_model.clone(),
            budget,
        )
        .with_guard_facts(["sound:api_v2".to_owned()]);

        let recipe_b = EgglogRecipeV1::new(
            "strip-identity",
            vec![EgglogRewriteRuleSpec::new(
                "strip-id",
                ExprPattern::wrapper("identity", ExprPattern::var("v")),
                ExprPattern::var("v"),
                "Strip identity wrapper",
            )],
            cost_model.clone(),
            budget,
        );

        let ab =
            merge_commutative_egglog_commits(&parent, &recipe_a, &recipe_b, &cost_model, budget);
        let ba =
            merge_commutative_egglog_commits(&parent, &recipe_b, &recipe_a, &cost_model, budget);

        match (ab, ba) {
            (
                CommutativeMergeOutcome::Commuted {
                    merged_expr: expr_ab,
                    merged_tree_id: tree_ab,
                    ..
                },
                CommutativeMergeOutcome::Commuted {
                    merged_expr: expr_ba,
                    merged_tree_id: tree_ba,
                    ..
                },
            ) => {
                assert_eq!(tree_ab, tree_ba);
                assert_eq!(expr_ab, expr_ba);
                let mut expected_fields = BTreeMap::new();
                expected_fields.insert("api".to_owned(), var("new_api"));
                expected_fields.insert("guard".to_owned(), Expr::Bool { value: true });
                assert_eq!(
                    expr_ab,
                    Expr::Record {
                        fields: expected_fields
                    }
                );
            }
            other => {
                assert!(
                    matches!(
                        other,
                        (
                            CommutativeMergeOutcome::Commuted { .. },
                            CommutativeMergeOutcome::Commuted { .. }
                        )
                    ),
                    "expected guarded record refactor to commute cleanly, got {other:?}"
                );
            }
        }
    }

    #[test]
    fn non_confluent_competing_rulesets_fail_closed_with_exact_diff_eclasses_witness() {
        let mut cost_model = CostModelSpec::default();
        cost_model
            .set_op_cost("var:legacy", 30)
            .set_op_cost("var:target_a", 2)
            .set_op_cost("var:target_b", 2);
        let budget = SaturationBudget::default();

        // Left child `(a + b)` commutes cleanly; right child `legacy` suffers a competing rename.
        let parent = add(add(var("a"), var("b")), var("legacy"));

        let recipe_a = EgglogRecipeV1::new(
            "rename-to-a",
            vec![
                EgglogRewriteRuleSpec::new(
                    "add-comm",
                    ExprPattern::add_pat(ExprPattern::var("x"), ExprPattern::var("y")),
                    ExprPattern::add_pat(ExprPattern::var("y"), ExprPattern::var("x")),
                    "Addition commutativity",
                ),
                EgglogRewriteRuleSpec::new(
                    "legacy-to-a",
                    ExprPattern::sym("legacy"),
                    ExprPattern::sym("target_a"),
                    "Branch A renames legacy -> target_a",
                ),
            ],
            cost_model.clone(),
            budget,
        );

        let recipe_b = EgglogRecipeV1::new(
            "rename-to-b",
            vec![EgglogRewriteRuleSpec::new(
                "legacy-to-b",
                ExprPattern::sym("legacy"),
                ExprPattern::sym("target_b"),
                "Branch B renames legacy -> target_b",
            )],
            cost_model.clone(),
            budget,
        );

        let outcome =
            merge_commutative_egglog_commits(&parent, &recipe_a, &recipe_b, &cost_model, budget);

        match outcome {
            CommutativeMergeOutcome::NonConfluent { witness, receipt } => {
                assert!(!witness.equivalent);
                assert_eq!(receipt.verdict, CheckerVerdict::Counterexample);
                // Equivalent `(add a b)` subtree is pruned; only the exact conflicting leaf remains!
                assert_eq!(witness.minimal_mismatches.len(), 1);
                if let Some(mm) = witness.minimal_mismatches.first() {
                    assert_eq!(mm.path, "root.add[1]");
                    assert_eq!(mm.lhs_sexpr, "target_a");
                    assert_eq!(mm.rhs_sexpr, "target_b");
                }
            }
            other => {
                assert!(
                    matches!(other, CommutativeMergeOutcome::NonConfluent { .. }),
                    "expected NonConfluent with minimal witness, got {other:?}"
                );
            }
        }
    }

    #[test]
    fn contradictory_ground_literal_rulesets_fail_closed_with_contradiction_witness() {
        let mut cost_model = CostModelSpec::default();
        cost_model.set_op_cost("var:policy_flag", 20);
        let budget = SaturationBudget::default();

        let parent = var("policy_flag");
        let recipe_a = EgglogRecipeV1::new(
            "allow-policy",
            vec![EgglogRewriteRuleSpec::new(
                "flag-true",
                ExprPattern::sym("policy_flag"),
                ExprPattern::bool_lit(true),
                "Branch A sets flag true",
            )],
            cost_model.clone(),
            budget,
        );
        let recipe_b = EgglogRecipeV1::new(
            "deny-policy",
            vec![EgglogRewriteRuleSpec::new(
                "flag-false",
                ExprPattern::sym("policy_flag"),
                ExprPattern::bool_lit(false),
                "Branch B sets flag false",
            )],
            cost_model.clone(),
            budget,
        );

        let outcome =
            merge_commutative_egglog_commits(&parent, &recipe_a, &recipe_b, &cost_model, budget);
        match outcome {
            CommutativeMergeOutcome::NonConfluent { witness, receipt } => {
                assert!(!witness.equivalent);
                assert_eq!(receipt.verdict, CheckerVerdict::Counterexample);
                assert_eq!(
                    witness.contradiction.as_deref(),
                    Some("bool_contradiction:false!=true")
                );
            }
            other => {
                assert!(
                    matches!(other, CommutativeMergeOutcome::NonConfluent { .. }),
                    "expected NonConfluent on literal contradiction, got {other:?}"
                );
            }
        }
    }

    #[test]
    fn tiny_step_enode_eclass_bounds_fail_closed_with_budget_exhausted() {
        let cost_model = CostModelSpec::default();
        let parent = add(
            mul(var("x"), int(1)),
            wrapper("let_pass", add(var("y"), int(0))),
        );
        // Associativity + commutativity grows the e-graph across multiple steps/nodes/classes.
        let recipe_a = EgglogRecipeV1::new(
            "assoc-rule",
            vec![
                EgglogRewriteRuleSpec::new(
                    "add-comm",
                    ExprPattern::add_pat(ExprPattern::var("a"), ExprPattern::var("b")),
                    ExprPattern::add_pat(ExprPattern::var("b"), ExprPattern::var("a")),
                    "Commutativity",
                ),
                EgglogRewriteRuleSpec::new(
                    "mul-one",
                    ExprPattern::mul_pat(ExprPattern::var("a"), ExprPattern::int(1)),
                    ExprPattern::var("a"),
                    "Mul identity",
                ),
            ],
            cost_model.clone(),
            SaturationBudget::default(),
        );
        let recipe_b = EgglogRecipeV1::new(
            "wrapper-rule",
            vec![EgglogRewriteRuleSpec::new(
                "strip-wrapper",
                ExprPattern::wrapper("let_pass", ExprPattern::var("a")),
                ExprPattern::var("a"),
                "Strip wrapper",
            )],
            cost_model.clone(),
            SaturationBudget::default(),
        );

        // 1. Step exhaustion: max_steps = 1 cannot observe fixpoint after firing rules on round 1.
        let tiny_steps = SaturationBudget {
            max_steps: 1,
            max_enodes: 1_024,
            max_eclasses: 1_024,
        };
        let step_out = merge_commutative_egglog_commits(
            &parent,
            &recipe_a,
            &recipe_b,
            &cost_model,
            tiny_steps,
        );
        match step_out {
            CommutativeMergeOutcome::BudgetExhausted { bound, receipt, .. } => {
                assert_eq!(bound, SaturationLimitKind::Steps);
                assert_eq!(
                    receipt.verdict,
                    CheckerVerdict::Exhausted(ExhaustionBound::Steps)
                );
                assert_eq!(receipt.exhausted, Some(ExhaustionBound::Steps));
            }
            other => {
                assert!(
                    matches!(other, CommutativeMergeOutcome::BudgetExhausted { .. }),
                    "expected BudgetExhausted(Steps), got {other:?}"
                );
            }
        }

        // 2. E-node exhaustion: max_enodes = 3 while max_eclasses = 1024.
        let tiny_enodes = SaturationBudget {
            max_steps: 16,
            max_enodes: 3,
            max_eclasses: 1_024,
        };
        let enode_out = merge_commutative_egglog_commits(
            &parent,
            &recipe_a,
            &recipe_b,
            &cost_model,
            tiny_enodes,
        );
        match enode_out {
            CommutativeMergeOutcome::BudgetExhausted { bound, receipt, .. } => {
                assert_eq!(bound, SaturationLimitKind::ENodes);
                assert_eq!(
                    receipt.verdict,
                    CheckerVerdict::Exhausted(ExhaustionBound::Memory)
                );
                assert_eq!(receipt.exhausted, Some(ExhaustionBound::Memory));
            }
            other => {
                assert!(
                    matches!(other, CommutativeMergeOutcome::BudgetExhausted { .. }),
                    "expected BudgetExhausted(ENodes), got {other:?}"
                );
            }
        }

        // 3. E-class exhaustion: max_eclasses = 3 while max_enodes = 1024.
        let tiny_eclasses = SaturationBudget {
            max_steps: 16,
            max_enodes: 1_024,
            max_eclasses: 3,
        };
        let eclass_out = merge_commutative_egglog_commits(
            &parent,
            &recipe_a,
            &recipe_b,
            &cost_model,
            tiny_eclasses,
        );
        match eclass_out {
            CommutativeMergeOutcome::BudgetExhausted { bound, receipt, .. } => {
                assert_eq!(bound, SaturationLimitKind::EClasses);
                assert_eq!(
                    receipt.verdict,
                    CheckerVerdict::Exhausted(ExhaustionBound::Memory)
                );
                assert_eq!(receipt.exhausted, Some(ExhaustionBound::Memory));
            }
            other => {
                assert!(
                    matches!(other, CommutativeMergeOutcome::BudgetExhausted { .. }),
                    "expected BudgetExhausted(EClasses), got {other:?}"
                );
            }
        }
    }

    #[test]
    fn recipe_contract_serde_roundtrip_order_independent_digest_and_validation() {
        let r1 = EgglogRewriteRuleSpec::new(
            "r1",
            ExprPattern::add_pat(ExprPattern::var("x"), ExprPattern::int(0)),
            ExprPattern::var("x"),
            "Zero identity",
        );
        let r2 = EgglogRewriteRuleSpec::new(
            "r2",
            ExprPattern::mul_pat(ExprPattern::var("x"), ExprPattern::int(1)),
            ExprPattern::var("x"),
            "One identity",
        );

        let rec_12 = EgglogRecipeV1::new(
            "identities",
            vec![r1.clone(), r2.clone()],
            CostModelSpec::default(),
            SaturationBudget::default(),
        );
        let rec_21 = EgglogRecipeV1::new(
            "identities",
            vec![r2, r1],
            CostModelSpec::default(),
            SaturationBudget::default(),
        );

        assert!(rec_12.validate().is_ok());
        assert_eq!(rec_12.recipe_digest(), rec_21.recipe_digest());

        let json = serde_json::to_string(&rec_12).unwrap_or_default();
        let decoded: Result<EgglogRecipeV1, _> = serde_json::from_str(&json);
        assert_eq!(decoded.ok(), Some(rec_12));

        // Negative: unbound RHS pattern variable fails validation.
        let bad_rule = EgglogRewriteRuleSpec::new(
            "bad",
            ExprPattern::var("x"),
            ExprPattern::var("unbound_y"),
            "Invalid",
        );
        assert!(bad_rule.validate().is_err());

        // Negative: wrong schema fails validation fail-closed.
        let mut wrong_schema = rec_21;
        wrong_schema.schema_version = "mantle.vcs.egglog-recipe.v999".to_owned();
        assert!(wrong_schema.validate().is_err());
    }
}
