//! Obligation guidance projection and audience-restricted display.

use alloc::string::ToString;

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BriefState {
    Satisfied,
    Remaining,
    /// Unselected alternatives and nodes outside the selected path.
    NotContributing,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObligationBrief {
    pub id: alloc::string::String,
    pub kind: super::super::model::ObligationNodeKind,
    pub selection: super::super::model::NodeSelection,
    pub obligation: crate::types::ContentId,
    pub guidance: crate::types::ContentId,
    pub condition: crate::types::ContentId,
    pub predicates: alloc::vec::Vec<alloc::string::String>,
    pub evidence_owners: alloc::collections::BTreeSet<alloc::string::String>,
    pub state: BriefState,
    pub remaining_reason: Option<alloc::string::String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuidanceAvailability {
    Exported,
    NotSelected,
}

/// Presentation-free obligation projection of one admitted snapshot.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObligationGuidanceProjection {
    pub schema: alloc::string::String,
    pub snapshot: crate::types::ContentId,
    pub obligations_cohort: crate::types::ContentId,
    pub verification_subject: crate::types::ContentId,
    pub availability: GuidanceAvailability,
    pub definition: Option<alloc::string::String>,
    pub outcome: Option<super::super::model::ObligationOutcome>,
    pub successful_delivery: bool,
    pub obligations: alloc::vec::Vec<ObligationBrief>,
    pub identity: crate::types::ContentId,
}

/// The single projection every surface carries for one admitted snapshot.
// r[impl kiln.selected_work.completion.scenario.surfaces]
pub fn guidance_projection(
    snapshot: &super::super::model::AdmittedSelectedWork,
) -> crate::types::CoreResult<ObligationGuidanceProjection> {
    let mut projection = ObligationGuidanceProjection {
        schema: super::super::model::OBLIGATION_GUIDANCE_SCHEMA.into(),
        snapshot: snapshot.snapshot.clone(),
        obligations_cohort: snapshot.cohort.obligations.clone(),
        verification_subject: snapshot.cohort.verification_subject.clone(),
        availability: GuidanceAvailability::NotSelected,
        definition: None,
        outcome: None,
        successful_delivery: false,
        obligations: alloc::vec::Vec::new(),
        identity: snapshot.snapshot.clone(),
    };
    if let Some(plan) = snapshot.plan() {
        projection.availability = GuidanceAvailability::Exported;
        projection.definition = Some(plan.definition_id.clone());
        projection.outcome = Some(plan.evaluation.outcome);
        projection.successful_delivery = plan.evaluation.successful_delivery;
        projection.obligations = plan_briefs(plan);
    }
    // The identity covers every field except itself.
    projection.identity = encode_identity(
        super::super::model::OBLIGATION_GUIDANCE_SCHEMA,
        &(
            &projection.snapshot,
            &projection.obligations_cohort,
            &projection.verification_subject,
            projection.availability,
            &projection.definition,
            &projection.outcome,
            projection.successful_delivery,
            &projection.obligations,
        ),
    )?;
    Ok(projection)
}

fn plan_briefs(plan: &super::super::model::ObligationPlan) -> alloc::vec::Vec<ObligationBrief> {
    let satisfied: alloc::collections::BTreeSet<&str> = plan
        .evaluation
        .satisfied
        .iter()
        .map(alloc::string::String::as_str)
        .collect();
    let remaining: alloc::collections::BTreeMap<&str, &super::super::model::RemainingCondition> =
        plan.evaluation
            .remaining
            .iter()
            .map(|item| (item.id.as_str(), item))
            .collect();
    plan.nodes
        .iter()
        .map(|node| brief_for_node(node, &satisfied, &remaining))
        .collect()
}

fn brief_for_node(
    node: &super::super::model::ObligationNode,
    satisfied: &alloc::collections::BTreeSet<&str>,
    remaining: &alloc::collections::BTreeMap<&str, &super::super::model::RemainingCondition>,
) -> ObligationBrief {
    let reason = remaining.get(node.id.as_str());
    let state = if !node.selection.contributes() {
        BriefState::NotContributing
    } else if satisfied.contains(node.id.as_str()) && reason.is_none() {
        BriefState::Satisfied
    } else {
        BriefState::Remaining
    };
    ObligationBrief {
        id: node.id.clone(),
        kind: node.kind,
        selection: node.selection,
        obligation: node.obligation.clone(),
        guidance: node.guidance.clone(),
        condition: node.condition.clone(),
        predicates: node
            .evidence
            .iter()
            .map(|item| item.predicate.clone())
            .collect(),
        evidence_owners: node
            .evidence
            .iter()
            .map(|item| item.owner.clone())
            .collect(),
        state,
        remaining_reason: reason.map(|item| item.reason.clone()),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisplayCoverage {
    Restricted,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DisplayObligation {
    pub id: alloc::string::String,
    pub state: BriefState,
}

/// Audience-filtered display. It has no conversion into an admitted snapshot
/// and is never accepted as producer input.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestrictedSelectedWorkDisplay {
    pub schema: alloc::string::String,
    pub coverage: DisplayCoverage,
    pub audience: alloc::string::String,
    pub snapshot: crate::types::ContentId,
    pub change: alloc::string::String,
    pub task: Option<alloc::string::String>,
    pub obligations: alloc::vec::Vec<DisplayObligation>,
    pub redacted: alloc::vec::Vec<alloc::string::String>,
}

// r[impl kiln.selected_work.display]
pub fn restricted_display(
    snapshot: &super::super::model::AdmittedSelectedWork,
    audience: &str,
) -> crate::types::CoreResult<RestrictedSelectedWorkDisplay> {
    let guidance = guidance_projection(snapshot)?;
    Ok(RestrictedSelectedWorkDisplay {
        schema: super::super::model::SELECTED_WORK_DISPLAY_SCHEMA.into(),
        coverage: DisplayCoverage::Restricted,
        audience: audience.into(),
        snapshot: snapshot.snapshot.clone(),
        change: snapshot.selection.change.clone(),
        task: snapshot.selection.task.clone(),
        obligations: guidance
            .obligations
            .into_iter()
            .map(|brief| DisplayObligation {
                id: brief.id,
                state: brief.state,
            })
            .collect(),
        redacted: ["cohort", "source", "context", "readiness", "evidence"]
            .into_iter()
            .map(alloc::string::String::from)
            .collect(),
    })
}

pub(super) fn encode_identity(
    domain: &str,
    value: &impl serde::Serialize,
) -> crate::types::CoreResult<crate::types::ContentId> {
    let bytes = serde_json::to_vec(&(domain, value)).map_err(|_| {
        crate::hopper::backlog::refusal(
            "selected_work_encoding",
            "selected_work.identity",
            "selected-work identity encoding failed",
        )
    })?;
    crate::types::ContentId::from_blake3_hex(blake3::hash(&bytes).to_hex().to_string())
}
