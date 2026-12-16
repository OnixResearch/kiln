//! Deterministic, bounded e-graph and equality-saturation kernel.
//!
//! Pure functional core: zero I/O, zero clocks, zero non-deterministic hashing.
//! Every node, e-class, and saturation round is strictly bounded and fails
//! closed with [`kiln_review_core::semantic_merge::ExhaustionBound`] when exceeded.

use std::collections::{BTreeMap, BTreeSet};

use kiln_review_core::semantic_merge::ExhaustionBound;
use serde::{Deserialize, Serialize};

/// Default maximum saturation rounds before reporting `Exhausted(Steps)`.
pub const DEFAULT_MAX_ROUNDS: usize = 16;
/// Default maximum e-nodes admitted into one e-graph before `Exhausted(Memory)`.
pub const DEFAULT_MAX_ENODES: usize = 4_096;
/// Default maximum e-classes admitted into one e-graph before `Exhausted(Memory)`.
pub const DEFAULT_MAX_ECLASSES: usize = 2_048;
/// Maximum expression nesting depth accepted during lowering.
pub const MAX_EXPR_DEPTH: usize = 64;

/// Named saturation bounds for one equality-saturation run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaturationBounds {
    pub max_rounds: usize,
    pub max_enodes: usize,
    pub max_eclasses: usize,
}

impl Default for SaturationBounds {
    fn default() -> Self {
        Self {
            max_rounds: DEFAULT_MAX_ROUNDS,
            max_enodes: DEFAULT_MAX_ENODES,
            max_eclasses: DEFAULT_MAX_ECLASSES,
        }
    }
}

/// Identifier of an equivalence class inside an [`EGraph`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EClassId(pub usize);

/// Canonical operator + child e-class tuple stored inside an [`EGraph`].
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ENode {
    Int(i64),
    Bool(bool),
    Str(String),
    Var(String),
    Not(EClassId),
    And(EClassId, EClassId),
    Or(EClassId, EClassId),
    Add(EClassId, EClassId),
    Mul(EClassId, EClassId),
    /// Commutative, idempotent set node (e.g., `depends_on` or capability sets).
    Set(Vec<EClassId>),
    /// Transparent semantic wrapper (e.g., `identity`, `group`, `let_pass`).
    Wrapper(String, EClassId),
    /// Deterministic key-sorted record node.
    Record(Vec<(String, EClassId)>),
}

impl ENode {
    pub(crate) fn canonicalize_readonly(&self, graph: &EGraph) -> Self {
        match self {
            Self::Int(v) => Self::Int(*v),
            Self::Bool(v) => Self::Bool(*v),
            Self::Str(s) => Self::Str(s.clone()),
            Self::Var(v) => Self::Var(v.clone()),
            Self::Not(a) => Self::Not(graph.find_readonly(*a)),
            Self::And(a, b) => Self::And(graph.find_readonly(*a), graph.find_readonly(*b)),
            Self::Or(a, b) => Self::Or(graph.find_readonly(*a), graph.find_readonly(*b)),
            Self::Add(a, b) => Self::Add(graph.find_readonly(*a), graph.find_readonly(*b)),
            Self::Mul(a, b) => Self::Mul(graph.find_readonly(*a), graph.find_readonly(*b)),
            Self::Set(items) => {
                let mut norm: Vec<EClassId> =
                    items.iter().map(|id| graph.find_readonly(*id)).collect();
                norm.sort();
                norm.dedup();
                Self::Set(norm)
            }
            Self::Wrapper(tag, inner) => Self::Wrapper(tag.clone(), graph.find_readonly(*inner)),
            Self::Record(fields) => {
                let mut norm: Vec<(String, EClassId)> = fields
                    .iter()
                    .map(|(k, id)| (k.clone(), graph.find_readonly(*id)))
                    .collect();
                norm.sort_by(|left, right| left.0.cmp(&right.0));
                Self::Record(norm)
            }
        }
    }

    fn canonicalize(&self, graph: &mut EGraph) -> Self {
        match self {
            Self::Int(v) => Self::Int(*v),
            Self::Bool(v) => Self::Bool(*v),
            Self::Str(s) => Self::Str(s.clone()),
            Self::Var(v) => Self::Var(v.clone()),
            Self::Not(a) => Self::Not(graph.find(*a)),
            Self::And(a, b) => Self::And(graph.find(*a), graph.find(*b)),
            Self::Or(a, b) => Self::Or(graph.find(*a), graph.find(*b)),
            Self::Add(a, b) => Self::Add(graph.find(*a), graph.find(*b)),
            Self::Mul(a, b) => Self::Mul(graph.find(*a), graph.find(*b)),
            Self::Set(items) => {
                let mut norm: Vec<EClassId> = items.iter().map(|id| graph.find(*id)).collect();
                norm.sort();
                norm.dedup();
                Self::Set(norm)
            }
            Self::Wrapper(tag, inner) => Self::Wrapper(tag.clone(), graph.find(*inner)),
            Self::Record(fields) => {
                let mut norm: Vec<(String, EClassId)> = fields
                    .iter()
                    .map(|(k, id)| (k.clone(), graph.find(*id)))
                    .collect();
                norm.sort_by(|left, right| left.0.cmp(&right.0));
                Self::Record(norm)
            }
        }
    }
}

/// Summary statistics from one bounded saturation run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaturationStats {
    pub rounds: usize,
    pub eclasses: usize,
    pub enodes: usize,
    pub rules_fired: usize,
    pub exhausted: Option<ExhaustionBound>,
}

/// Deterministic bounded e-graph with union-find and congruence closure.
#[derive(Clone, Debug)]
pub struct EGraph {
    parents: Vec<EClassId>,
    classes: BTreeMap<EClassId, BTreeSet<ENode>>,
    hashcons: BTreeMap<ENode, EClassId>,
    bounds: SaturationBounds,
    total_enodes: usize,
}

/// Fine-grained e-graph capacity limit reached during node insertion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EGraphBudgetError {
    ENodes,
    EClasses,
}

impl EGraph {
    /// Construct an empty e-graph with explicit bounds.
    #[must_use]
    pub fn new(bounds: SaturationBounds) -> Self {
        Self {
            parents: Vec::new(),
            classes: BTreeMap::new(),
            hashcons: BTreeMap::new(),
            bounds,
            total_enodes: 0,
        }
    }

    /// Configured saturation bounds for this e-graph.
    #[must_use]
    pub const fn bounds(&self) -> SaturationBounds {
        self.bounds
    }

    /// Immutable canonical representative lookup (without path compression).
    #[must_use]
    pub fn find_readonly(&self, id: EClassId) -> EClassId {
        let mut root = id;
        while let Some(&parent) = self.parents.get(root.0) {
            if parent == root {
                break;
            }
            root = parent;
        }
        root
    }

    /// Immutable equivalence check between two e-class IDs.
    #[must_use]
    pub fn equiv_readonly(&self, a: EClassId, b: EClassId) -> bool {
        self.find_readonly(a) == self.find_readonly(b)
    }

    /// Read-only access to active canonical e-classes and their e-nodes.
    #[must_use]
    pub fn classes(&self) -> &BTreeMap<EClassId, BTreeSet<ENode>> {
        &self.classes
    }

    /// Read-only access to the e-nodes inside the canonical class of `id`.
    #[must_use]
    pub fn nodes_in_class(&self, id: EClassId) -> Option<&BTreeSet<ENode>> {
        let root = self.find_readonly(id);
        self.classes.get(&root)
    }

    /// Read-only hashcons lookup of a single e-node.
    #[must_use]
    pub fn lookup_node(&self, node: &ENode) -> Option<EClassId> {
        let canon = node.canonicalize_readonly(self);
        self.hashcons
            .get(&canon)
            .map(|&id| self.find_readonly(id))
    }

    /// Canonical representative of `id` with path compression.
    pub fn find(&mut self, id: EClassId) -> EClassId {
        let mut root = id;
        while let Some(&parent) = self.parents.get(root.0) {
            if parent == root {
                break;
            }
            root = parent;
        }
        let mut cur = id;
        while let Some(slot) = self.parents.get_mut(cur.0) {
            let next = *slot;
            if next == root {
                break;
            }
            *slot = root;
            cur = next;
        }
        root
    }

    /// Check whether `a` and `b` occupy the same equivalence class.
    pub fn equiv(&mut self, a: EClassId, b: EClassId) -> bool {
        self.find(a) == self.find(b)
    }

    /// Insert a node into the e-graph, distinguishing e-node vs e-class limit exhaustion.
    pub(crate) fn add_checked(&mut self, node: ENode) -> Result<EClassId, EGraphBudgetError> {
        let canon = node.canonicalize(self);
        if let Some(&existing) = self.hashcons.get(&canon) {
            return Ok(self.find(existing));
        }
        if self.total_enodes >= self.bounds.max_enodes {
            return Err(EGraphBudgetError::ENodes);
        }
        if self.classes.len() >= self.bounds.max_eclasses {
            return Err(EGraphBudgetError::EClasses);
        }
        let id = EClassId(self.parents.len());
        self.parents.push(id);
        let mut set = BTreeSet::new();
        set.insert(canon.clone());
        self.classes.insert(id, set);
        self.hashcons.insert(canon, id);
        self.total_enodes = self.total_enodes.saturating_add(1);
        Ok(id)
    }

    /// Run one round of the built-in algebraic rules, distinguishing e-node vs e-class exhaustion.
    pub(crate) fn apply_builtin_round(&mut self) -> Result<(usize, bool), EGraphBudgetError> {
        let mut rules_fired = 0_usize;
        let mut changed = false;
        let snapshot: Vec<(EClassId, Vec<ENode>)> = self
            .classes
            .iter()
            .map(|(id, nodes)| (*id, nodes.iter().cloned().collect()))
            .collect();

        for (class_id, nodes) in snapshot {
            let class_root = self.find(class_id);
            for node in nodes {
                match self.apply_rules(class_root, &node) {
                    Ok(fired) => {
                        if fired > 0 {
                            rules_fired = rules_fired.saturating_add(fired);
                            changed = true;
                        }
                    }
                    Err(_) => {
                        return if self.total_enodes >= self.bounds.max_enodes {
                            Err(EGraphBudgetError::ENodes)
                        } else {
                            Err(EGraphBudgetError::EClasses)
                        };
                    }
                }
            }
        }
        Ok((rules_fired, changed))
    }

    /// Insert a node into the e-graph, respecting configured bounds.
    ///
    /// # Errors
    /// Returns [`ExhaustionBound::Memory`] if e-class or e-node limits are reached.
    pub fn add(&mut self, node: ENode) -> Result<EClassId, ExhaustionBound> {
        self.add_checked(node).map_err(|_| ExhaustionBound::Memory)
    }

    /// Merge two e-classes. Returns `true` if they were previously distinct.
    pub fn union(&mut self, a: EClassId, b: EClassId) -> bool {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra == rb {
            return false;
        }
        let (keep, drop) = if ra < rb { (ra, rb) } else { (rb, ra) };
        if let Some(slot) = self.parents.get_mut(drop.0) {
            *slot = keep;
        }
        if let Some(dropped_nodes) = self.classes.remove(&drop) {
            self.classes.entry(keep).or_default().extend(dropped_nodes);
        }
        true
    }

    /// Restore congruence invariants across all e-classes and hashcons entries.
    pub fn rebuild(&mut self) {
        loop {
            let mut merged = false;
            let snapshot: Vec<(EClassId, Vec<ENode>)> = self
                .classes
                .iter()
                .map(|(id, nodes)| (*id, nodes.iter().cloned().collect()))
                .collect();
            self.hashcons.clear();
            let mut rebuilt: BTreeMap<EClassId, BTreeSet<ENode>> = BTreeMap::new();
            let mut pending_unions: Vec<(EClassId, EClassId)> = Vec::new();

            for (raw_id, nodes) in snapshot {
                let id = self.find(raw_id);
                let bucket = rebuilt.entry(id).or_default();
                for node in nodes {
                    let canon = node.canonicalize(self);
                    if let Some(&other) = self.hashcons.get(&canon) {
                        let other_root = self.find(other);
                        if other_root != id {
                            pending_unions.push((id, other_root));
                        }
                    } else {
                        self.hashcons.insert(canon.clone(), id);
                    }
                    bucket.insert(canon);
                }
            }
            self.classes = rebuilt;
            self.total_enodes = self.classes.values().map(BTreeSet::len).sum();

            for (left, right) in pending_unions {
                if self.union(left, right) {
                    merged = true;
                }
            }
            if !merged {
                break;
            }
        }
    }

    /// Number of active canonical e-classes.
    #[must_use]
    pub fn eclass_count(&self) -> usize {
        self.classes.len()
    }

    /// Number of active canonical e-nodes.
    #[must_use]
    pub fn enode_count(&self) -> usize {
        self.total_enodes
    }

    /// Run bounded algebraic + workflow equality saturation until fixed point or exhaustion.
    pub fn saturate(&mut self) -> SaturationStats {
        let mut rounds = 0_usize;
        let mut rules_fired = 0_usize;

        while rounds < self.bounds.max_rounds {
            rounds = rounds.saturating_add(1);
            let mut changed = false;
            let snapshot: Vec<(EClassId, Vec<ENode>)> = self
                .classes
                .iter()
                .map(|(id, nodes)| (*id, nodes.iter().cloned().collect()))
                .collect();

            for (class_id, nodes) in snapshot {
                let class_root = self.find(class_id);
                for node in nodes {
                    match self.apply_rules(class_root, &node) {
                        Ok(fired) => {
                            if fired > 0 {
                                rules_fired = rules_fired.saturating_add(fired);
                                changed = true;
                            }
                        }
                        Err(bound) => {
                            self.rebuild();
                            return SaturationStats {
                                rounds,
                                eclasses: self.eclass_count(),
                                enodes: self.enode_count(),
                                rules_fired,
                                exhausted: Some(bound),
                            };
                        }
                    }
                }
            }

            self.rebuild();
            if !changed {
                return SaturationStats {
                    rounds,
                    eclasses: self.eclass_count(),
                    enodes: self.enode_count(),
                    rules_fired,
                    exhausted: None,
                };
            }
        }

        SaturationStats {
            rounds,
            eclasses: self.eclass_count(),
            enodes: self.enode_count(),
            rules_fired,
            exhausted: Some(ExhaustionBound::Steps),
        }
    }

    fn class_nodes(&self, id: EClassId) -> Vec<ENode> {
        self.classes
            .get(&id)
            .map(|set| set.iter().cloned().collect())
            .unwrap_or_default()
    }

    fn apply_rules(&mut self, class: EClassId, node: &ENode) -> Result<usize, ExhaustionBound> {
        let mut fired = 0_usize;
        match node {
            // Transparent workflow / Nickel wrapper elimination: wrapper(x) == x
            ENode::Wrapper(tag, inner)
                if matches!(tag.as_str(), "identity" | "group" | "let_pass" | "noop") =>
            {
                if self.union(class, *inner) {
                    fired += 1;
                }
            }
            // Boolean negation laws: !true == false, !false == true, !!x == x, De Morgan
            ENode::Not(inner) => {
                let inner_root = self.find(*inner);
                for child in self.class_nodes(inner_root) {
                    match child {
                        ENode::Bool(b) => {
                            let inv = self.add(ENode::Bool(!b))?;
                            if self.union(class, inv) {
                                fired += 1;
                            }
                        }
                        ENode::Not(x) => {
                            if self.union(class, x) {
                                fired += 1;
                            }
                        }
                        ENode::And(a, b) => {
                            let na = self.add(ENode::Not(a))?;
                            let nb = self.add(ENode::Not(b))?;
                            let dm = self.add(ENode::Or(na, nb))?;
                            if self.union(class, dm) {
                                fired += 1;
                            }
                        }
                        ENode::Or(a, b) => {
                            let na = self.add(ENode::Not(a))?;
                            let nb = self.add(ENode::Not(b))?;
                            let dm = self.add(ENode::And(na, nb))?;
                            if self.union(class, dm) {
                                fired += 1;
                            }
                        }
                        _ => {}
                    }
                }
            }
            // Boolean AND: comm, idempotence, identity(true), annihilator(false), assoc
            ENode::And(a, b) => {
                let ra = self.find(*a);
                let rb = self.find(*b);
                if ra == rb && self.union(class, ra) {
                    fired += 1;
                }
                let swapped = self.add(ENode::And(rb, ra))?;
                if self.union(class, swapped) {
                    fired += 1;
                }
                for child in self.class_nodes(ra) {
                    match child {
                        ENode::Bool(true) if self.union(class, rb) => fired += 1,
                        ENode::Bool(false) => {
                            let f = self.add(ENode::Bool(false))?;
                            if self.union(class, f) {
                                fired += 1;
                            }
                        }
                        ENode::And(x, y) => {
                            let yr = self.add(ENode::And(y, rb))?;
                            let assoc = self.add(ENode::And(x, yr))?;
                            if self.union(class, assoc) {
                                fired += 1;
                            }
                        }
                        _ => {}
                    }
                }
            }
            // Boolean OR: comm, idempotence, identity(false), annihilator(true), assoc
            ENode::Or(a, b) => {
                let ra = self.find(*a);
                let rb = self.find(*b);
                if ra == rb && self.union(class, ra) {
                    fired += 1;
                }
                let swapped = self.add(ENode::Or(rb, ra))?;
                if self.union(class, swapped) {
                    fired += 1;
                }
                for child in self.class_nodes(ra) {
                    match child {
                        ENode::Bool(false) if self.union(class, rb) => fired += 1,
                        ENode::Bool(true) => {
                            let t = self.add(ENode::Bool(true))?;
                            if self.union(class, t) {
                                fired += 1;
                            }
                        }
                        ENode::Or(x, y) => {
                            let yr = self.add(ENode::Or(y, rb))?;
                            let assoc = self.add(ENode::Or(x, yr))?;
                            if self.union(class, assoc) {
                                fired += 1;
                            }
                        }
                        _ => {}
                    }
                }
            }
            // Integer ADD: comm, identity(0), constant folding, assoc
            ENode::Add(a, b) => {
                let ra = self.find(*a);
                let rb = self.find(*b);
                let swapped = self.add(ENode::Add(rb, ra))?;
                if self.union(class, swapped) {
                    fired += 1;
                }
                let b_nodes = self.class_nodes(rb);
                for child in self.class_nodes(ra) {
                    match child {
                        ENode::Int(0) if self.union(class, rb) => fired += 1,
                        ENode::Int(va) => {
                            for bn in &b_nodes {
                                if let ENode::Int(vb) = bn
                                    && let Some(sum) = va.checked_add(*vb)
                                {
                                    let folded = self.add(ENode::Int(sum))?;
                                    if self.union(class, folded) {
                                        fired += 1;
                                    }
                                }
                            }
                        }
                        ENode::Add(x, y) => {
                            let yr = self.add(ENode::Add(y, rb))?;
                            let assoc = self.add(ENode::Add(x, yr))?;
                            if self.union(class, assoc) {
                                fired += 1;
                            }
                        }
                        _ => {}
                    }
                }
            }
            // Integer MUL: comm, identity(1), annihilator(0), constant folding, assoc
            ENode::Mul(a, b) => {
                let ra = self.find(*a);
                let rb = self.find(*b);
                let swapped = self.add(ENode::Mul(rb, ra))?;
                if self.union(class, swapped) {
                    fired += 1;
                }
                let b_nodes = self.class_nodes(rb);
                for child in self.class_nodes(ra) {
                    match child {
                        ENode::Int(1) if self.union(class, rb) => fired += 1,
                        ENode::Int(0) => {
                            let z = self.add(ENode::Int(0))?;
                            if self.union(class, z) {
                                fired += 1;
                            }
                        }
                        ENode::Int(va) => {
                            for bn in &b_nodes {
                                if let ENode::Int(vb) = bn
                                    && let Some(prod) = va.checked_mul(*vb)
                                {
                                    let folded = self.add(ENode::Int(prod))?;
                                    if self.union(class, folded) {
                                        fired += 1;
                                    }
                                }
                            }
                        }
                        ENode::Mul(x, y) => {
                            let yr = self.add(ENode::Mul(y, rb))?;
                            let assoc = self.add(ENode::Mul(x, yr))?;
                            if self.union(class, assoc) {
                                fired += 1;
                            }
                        }
                        _ => {}
                    }
                }
            }
            // Nested Set flattening: Set([Set([a, b]), c]) == Set([a, b, c])
            ENode::Set(items) => {
                let mut flattened: Vec<EClassId> = Vec::new();
                let mut saw_nested = false;
                for &item in items {
                    let root = self.find(item);
                    let nested = self.class_nodes(root).into_iter().find_map(|n| match n {
                        ENode::Set(inner) => Some(inner),
                        _ => None,
                    });
                    if let Some(inner) = nested {
                        saw_nested = true;
                        flattened.extend(inner);
                    } else {
                        flattened.push(root);
                    }
                }
                if saw_nested {
                    let flat_node = self.add(ENode::Set(flattened))?;
                    if self.union(class, flat_node) {
                        fired += 1;
                    }
                }
            }
            _ => {}
        }
        Ok(fired)
    }
}
