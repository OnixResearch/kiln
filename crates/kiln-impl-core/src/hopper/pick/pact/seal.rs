//! Immutable per-attempt snapshot contracts and observation transition classification.

/// The exact snapshot and guidance supplied to one attempt. Immutable.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttemptSnapshotContract {
    pub schema: alloc::string::String,
    pub attempt: crate::types::ContentId,
    pub work: crate::types::ContentId,
    /// Kiln-owned integration target bound to the attempt, when resolved.
    pub target: Option<crate::types::ContentId>,
    pub snapshot: super::super::model::AdmittedSelectedWork,
    pub guidance: super::view::ObligationGuidanceProjection,
    pub identity: crate::types::ContentId,
}

// r[impl kiln.selected_work.attempts]
pub fn bind_attempt(
    attempt: crate::types::ContentId,
    work: crate::types::ContentId,
    target: Option<crate::types::ContentId>,
    snapshot: super::super::model::AdmittedSelectedWork,
) -> crate::types::CoreResult<AttemptSnapshotContract> {
    attempt.validate()?;
    work.validate()?;
    snapshot.validate()?;
    let guidance = super::view::guidance_projection(&snapshot)?;
    let identity = super::view::encode_identity(
        super::super::model::SELECTED_WORK_CONTRACT_SCHEMA,
        &(&attempt, &work, &target, &snapshot, &guidance.identity),
    )?;
    Ok(AttemptSnapshotContract {
        schema: super::super::model::SELECTED_WORK_CONTRACT_SCHEMA.into(),
        attempt,
        work,
        target,
        snapshot,
        guidance,
        identity,
    })
}

impl AttemptSnapshotContract {
    /// Recompute the guidance and contract identity from retained bytes.
    pub fn verify(&self) -> crate::types::CoreResult<()> {
        let guidance = super::view::guidance_projection(&self.snapshot)?;
        let identity = super::view::encode_identity(
            super::super::model::SELECTED_WORK_CONTRACT_SCHEMA,
            &(
                &self.attempt,
                &self.work,
                &self.target,
                &self.snapshot,
                &guidance.identity,
            ),
        )?;
        if self.schema != super::super::model::SELECTED_WORK_CONTRACT_SCHEMA
            || guidance != self.guidance
            || identity != self.identity
        {
            return Err(crate::hopper::backlog::refusal(
                "selected_work_contract_tampered",
                "selected_work.contract",
                "retained attempt contract does not match its exact snapshot",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransitionKind {
    Unchanged,
    /// Only the evaluation or observation changed; the contract stands and a
    /// fresh evaluation is available.
    Refresh,
    /// The contract no longer describes current work; a new attempt contract
    /// must be admitted.
    Replan,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectedWorkTransition {
    pub kind: TransitionKind,
    pub contract: crate::types::ContentId,
    pub from_snapshot: crate::types::ContentId,
    pub to_snapshot: crate::types::ContentId,
    pub changed: alloc::vec::Vec<super::super::model::CohortField>,
}

/// Classify a later observation against a bound contract. Pure: the contract
/// is not modified.
// r[impl kiln.selected_work.attempts.scenario.replan]
#[must_use]
pub fn classify_observation(
    contract: &AttemptSnapshotContract,
    observed: &super::super::model::AdmittedSelectedWork,
    observed_target: Option<&crate::types::ContentId>,
) -> SelectedWorkTransition {
    let bound = &contract.snapshot;
    let mut changed = changed_cohort_fields(bound, observed);
    if contract.target.as_ref() != observed_target {
        changed.push(super::super::model::CohortField::Target);
    }
    let kind = if changed.is_empty() && bound.snapshot == observed.snapshot {
        TransitionKind::Unchanged
    } else if changed.iter().any(|field| field.requires_replan()) {
        TransitionKind::Replan
    } else {
        TransitionKind::Refresh
    };
    SelectedWorkTransition {
        kind,
        contract: contract.identity.clone(),
        from_snapshot: bound.snapshot.clone(),
        to_snapshot: observed.snapshot.clone(),
        changed,
    }
}

fn changed_cohort_fields(
    bound: &super::super::model::AdmittedSelectedWork,
    observed: &super::super::model::AdmittedSelectedWork,
) -> alloc::vec::Vec<super::super::model::CohortField> {
    let pairs = [
        (
            super::super::model::CohortField::Source,
            &bound.cohort.source,
            &observed.cohort.source,
        ),
        (
            super::super::model::CohortField::Intent,
            &bound.cohort.intent,
            &observed.cohort.intent,
        ),
        (
            super::super::model::CohortField::Context,
            &bound.cohort.context,
            &observed.cohort.context,
        ),
        (
            super::super::model::CohortField::VerificationSubject,
            &bound.cohort.verification_subject,
            &observed.cohort.verification_subject,
        ),
        (
            super::super::model::CohortField::Dependencies,
            &bound.cohort.dependencies,
            &observed.cohort.dependencies,
        ),
        (
            super::super::model::CohortField::Obligations,
            &bound.cohort.obligations,
            &observed.cohort.obligations,
        ),
        (
            super::super::model::CohortField::Selection,
            &bound.cohort.selection,
            &observed.cohort.selection,
        ),
        (
            super::super::model::CohortField::Observation,
            &bound.cohort.observation,
            &observed.cohort.observation,
        ),
        (
            super::super::model::CohortField::Policy,
            &bound.policy,
            &observed.policy,
        ),
        (
            super::super::model::CohortField::Profile,
            &bound.profile_identity,
            &observed.profile_identity,
        ),
    ];
    let mut changed = alloc::vec::Vec::with_capacity(pairs.len().saturating_add(1));
    for (field, before, after) in pairs {
        if before != after {
            changed.push(field);
        }
    }
    changed
}
