//! Work references, unit facts, enumeration, and obligation graph types.

#[derive(
    Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ReferenceKind {
    /// A native `r[...]` requirement reference.
    Requirement,
    /// A native `a[...]` acceptance-criterion reference.
    Acceptance,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "task", rename_all = "snake_case")]
pub enum ReferenceScope {
    Change,
    Task(alloc::string::String),
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkReference {
    pub kind: ReferenceKind,
    pub id: alloc::string::String,
    pub scope: ReferenceScope,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnitState {
    Ready,
    Blocked,
    Complete,
    Unavailable,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkUnitFact {
    pub task: Option<alloc::string::String>,
    pub state: UnitState,
    pub references: alloc::vec::Vec<WorkReference>,
    pub verification_contracts: alloc::vec::Vec<alloc::string::String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemainingKind {
    Implementation,
    Completion,
    Sync,
    Archive,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemainingWorkFact {
    pub kind: RemainingKind,
    pub state: super::header::FactState,
    pub subject: Option<alloc::string::String>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnumerationFacts {
    pub complete: bool,
    pub observed: u32,
    pub total: Option<u32>,
}

#[derive(
    Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ObligationNodeKind {
    Evidence,
    AllOf,
    AnyOf,
    Applicable,
    Temporal,
    Exception,
}

/// Producer selection state, ordered by restriction.
#[derive(
    Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum NodeSelection {
    Required,
    SelectedAlternative,
    Conditional,
    SelectionMissing,
    UnselectedAlternative,
}

impl NodeSelection {
    /// Only these states can contribute to completion.
    #[must_use]
    pub const fn contributes(self) -> bool {
        matches!(
            self,
            Self::Required | Self::SelectedAlternative | Self::Conditional
        )
    }
}

#[derive(
    Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceKind {
    Evidence,
    Applicability,
}

/// One exact native predicate reference supplied by the producer.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvidenceRequirement {
    pub predicate: alloc::string::String,
    pub kind: EvidenceKind,
    pub requirement_id: alloc::string::String,
    pub owner: alloc::string::String,
    pub accepted_revision: crate::types::ContentId,
    pub reference: crate::types::ContentId,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObligationNode {
    pub id: alloc::string::String,
    pub kind: ObligationNodeKind,
    pub parent: Option<alloc::string::String>,
    pub alternative: Option<alloc::string::String>,
    pub children: alloc::vec::Vec<alloc::string::String>,
    pub selection: NodeSelection,
    pub conditions: alloc::vec::Vec<alloc::string::String>,
    pub evidence: alloc::vec::Vec<EvidenceRequirement>,
    pub obligation: crate::types::ContentId,
    pub guidance: crate::types::ContentId,
    pub condition: crate::types::ContentId,
}

impl ObligationNode {
    /// A leaf that names native evidence and can contribute to completion.
    #[must_use]
    pub fn contributing_leaf(&self) -> bool {
        self.children.is_empty()
            && self.selection.contributes()
            && !self.evidence.is_empty()
            && matches!(
                self.kind,
                ObligationNodeKind::Evidence | ObligationNodeKind::Applicable
            )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObligationOutcome {
    Proved,
    ExceptionAccepted,
    Unsatisfied,
    Blocked,
    Abandoned,
    Unknown,
    Unsupported,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemainingCondition {
    pub id: alloc::string::String,
    pub kind: alloc::string::String,
    pub state: alloc::string::String,
    pub reason: alloc::string::String,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObligationEvaluation {
    pub outcome: ObligationOutcome,
    pub proved: bool,
    pub successful_delivery: bool,
    pub satisfied: alloc::vec::Vec<alloc::string::String>,
    pub remaining: alloc::vec::Vec<RemainingCondition>,
    pub report: crate::types::ContentId,
}

/// The producer's exported obligation plan for one definition.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObligationPlan {
    pub workflow_id: alloc::string::String,
    pub workflow_version: u32,
    pub definition_id: alloc::string::String,
    pub binding: crate::types::ContentId,
    pub intent: crate::types::ContentId,
    pub workflow_policy: crate::types::ContentId,
    pub predicate: crate::types::ContentId,
    pub subject: crate::types::ContentId,
    pub context: crate::types::ContentId,
    pub selected_alternatives:
        alloc::collections::BTreeMap<alloc::string::String, alloc::string::String>,
    pub nodes: alloc::vec::Vec<ObligationNode>,
    pub observations_supplied: bool,
    pub evaluation: ObligationEvaluation,
}

impl ObligationPlan {
    #[must_use]
    pub fn node(&self, id: &str) -> Option<&ObligationNode> {
        self.nodes.iter().find(|node| node.id == id)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "state", content = "plan", rename_all = "snake_case")]
pub enum ObligationSection {
    /// No definition was selected; this is not an empty satisfied set.
    NotSelected,
    Exported(alloc::boxed::Box<ObligationPlan>),
}
