//! Algebraic, policy, and workflow expression IR + JSON lowering.

use std::collections::BTreeMap;

use kiln_review_core::semantic_merge::ExhaustionBound;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::egraph::{EClassId, EGraph, ENode, MAX_EXPR_DEPTH};

/// Typed expression lowered into an [`EGraph`] for semantic merge or workflow equivalence.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Expr {
    Int { value: i64 },
    Bool { value: bool },
    Str { value: String },
    Var { name: String },
    Not { inner: Box<Self> },
    And { left: Box<Self>, right: Box<Self> },
    Or { left: Box<Self>, right: Box<Self> },
    Add { left: Box<Self>, right: Box<Self> },
    Mul { left: Box<Self>, right: Box<Self> },
    Set { items: Vec<Self> },
    Wrapper { tag: String, inner: Box<Self> },
    Record { fields: BTreeMap<String, Self> },
}

impl Expr {
    /// Insert this expression recursively into `graph` up to [`MAX_EXPR_DEPTH`].
    ///
    /// # Errors
    /// Returns [`ExhaustionBound::Steps`] when nesting exceeds [`MAX_EXPR_DEPTH`]
    /// or [`ExhaustionBound::Memory`] if e-graph limits are reached.
    pub fn insert(&self, graph: &mut EGraph) -> Result<EClassId, ExhaustionBound> {
        self.insert_depth(graph, 0)
    }

    fn insert_depth(&self, graph: &mut EGraph, depth: usize) -> Result<EClassId, ExhaustionBound> {
        if depth > MAX_EXPR_DEPTH {
            return Err(ExhaustionBound::Steps);
        }
        let next = depth.saturating_add(1);
        match self {
            Self::Int { value } => graph.add(ENode::Int(*value)),
            Self::Bool { value } => graph.add(ENode::Bool(*value)),
            Self::Str { value } => graph.add(ENode::Str(value.clone())),
            Self::Var { name } => graph.add(ENode::Var(name.clone())),
            Self::Not { inner } => {
                let id = inner.insert_depth(graph, next)?;
                graph.add(ENode::Not(id))
            }
            Self::And { left, right } => {
                let l = left.insert_depth(graph, next)?;
                let r = right.insert_depth(graph, next)?;
                graph.add(ENode::And(l, r))
            }
            Self::Or { left, right } => {
                let l = left.insert_depth(graph, next)?;
                let r = right.insert_depth(graph, next)?;
                graph.add(ENode::Or(l, r))
            }
            Self::Add { left, right } => {
                let l = left.insert_depth(graph, next)?;
                let r = right.insert_depth(graph, next)?;
                graph.add(ENode::Add(l, r))
            }
            Self::Mul { left, right } => {
                let l = left.insert_depth(graph, next)?;
                let r = right.insert_depth(graph, next)?;
                graph.add(ENode::Mul(l, r))
            }
            Self::Set { items } => {
                let mut ids = Vec::with_capacity(items.len());
                for item in items {
                    ids.push(item.insert_depth(graph, next)?);
                }
                graph.add(ENode::Set(ids))
            }
            Self::Wrapper { tag, inner } => {
                let id = inner.insert_depth(graph, next)?;
                graph.add(ENode::Wrapper(tag.clone(), id))
            }
            Self::Record { fields } => {
                let mut pairs = Vec::with_capacity(fields.len());
                for (k, v) in fields {
                    pairs.push((k.clone(), v.insert_depth(graph, next)?));
                }
                graph.add(ENode::Record(pairs))
            }
        }
    }
}

/// Lower an evaluated Nickel / Lattice workflow or policy JSON document into
/// canonical [`Expr`] form.
///
/// Recognizes `depends_on` and `grants` arrays as order-independent sets,
/// transparent wrapper objects (`{ "$wrapper": "identity"|"group"|"let_pass"|"noop", "value": ... }`),
/// and structured algebraic objects (`{ "$op": "and"|"or"|"not"|"add"|"mul", ... }`).
///
/// # Errors
/// Returns a diagnostic if the JSON exceeds [`MAX_EXPR_DEPTH`] or contains
/// unsupported floats/malformed `$op` forms.
pub fn lower_workflow_json(value: &Value) -> Result<Expr, String> {
    lower_json_depth(value, None, 0)
}

fn lower_json_depth(value: &Value, field_hint: Option<&str>, depth: usize) -> Result<Expr, String> {
    if depth > MAX_EXPR_DEPTH {
        return Err("workflow JSON exceeds maximum expression depth".to_owned());
    }
    let next = depth.saturating_add(1);
    match value {
        Value::Null => Ok(Expr::Str {
            value: "null".to_owned(),
        }),
        Value::Bool(b) => Ok(Expr::Bool { value: *b }),
        Value::Number(n) => n
            .as_i64()
            .map(|v| Expr::Int { value: v })
            .ok_or_else(|| "unsupported non-integer number in workflow JSON".to_owned()),
        Value::String(s) => Ok(Expr::Str { value: s.clone() }),
        Value::Array(items) => {
            let lowered: Result<Vec<Expr>, String> = items
                .iter()
                .map(|item| lower_json_depth(item, None, next))
                .collect();
            let lowered = lowered?;
            let is_set_field = matches!(
                field_hint,
                Some(
                    "depends_on" | "grants" | "capabilities" | "permitted_effects" | "assumptions"
                )
            );
            if is_set_field {
                Ok(Expr::Set { items: lowered })
            } else {
                let mut fields = BTreeMap::new();
                for (idx, item) in lowered.into_iter().enumerate() {
                    fields.insert(format!("#{idx:04}"), item);
                }
                Ok(Expr::Record { fields })
            }
        }
        Value::Object(map) => {
            if let (Some(Value::String(tag)), Some(inner)) = (map.get("$wrapper"), map.get("value"))
                && map.len() == 2
            {
                return Ok(Expr::Wrapper {
                    tag: tag.clone(),
                    inner: Box::new(lower_json_depth(inner, field_hint, next)?),
                });
            }
            if let Some(Value::String(op)) = map.get("$op") {
                return lower_explicit_op(op, map, next);
            }
            let mut fields = BTreeMap::new();
            for (k, v) in map {
                fields.insert(k.clone(), lower_json_depth(v, Some(k.as_str()), next)?);
            }
            Ok(Expr::Record { fields })
        }
    }
}

fn lower_explicit_op(
    op: &str,
    map: &serde_json::Map<String, Value>,
    depth: usize,
) -> Result<Expr, String> {
    match op {
        "var" => {
            let name = map
                .get("name")
                .and_then(Value::as_str)
                .ok_or_else(|| "$op=var requires string name".to_owned())?;
            Ok(Expr::Var {
                name: name.to_owned(),
            })
        }
        "not" => {
            let inner = map
                .get("inner")
                .ok_or_else(|| "$op=not requires inner".to_owned())?;
            Ok(Expr::Not {
                inner: Box::new(lower_json_depth(inner, None, depth)?),
            })
        }
        "and" | "or" | "add" | "mul" => {
            let left = map
                .get("left")
                .ok_or_else(|| format!("$op={op} requires left"))?;
            let right = map
                .get("right")
                .ok_or_else(|| format!("$op={op} requires right"))?;
            let l = Box::new(lower_json_depth(left, None, depth)?);
            let r = Box::new(lower_json_depth(right, None, depth)?);
            match op {
                "and" => Ok(Expr::And { left: l, right: r }),
                "or" => Ok(Expr::Or { left: l, right: r }),
                "add" => Ok(Expr::Add { left: l, right: r }),
                _ => Ok(Expr::Mul { left: l, right: r }),
            }
        }
        _ => Err(format!("unsupported $op '{op}' in workflow JSON")),
    }
}
