//! Admitted selected-work snapshot record and structural validation.

/// One admitted complete trusted snapshot mapped into Kiln vocabulary.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdmittedSelectedWork {
    /// BLAKE3 over the exact admitted producer wire bytes.
    pub snapshot: crate::types::ContentId,
    pub intake: super::header::IntakeProfile,
    pub producer_schema: alloc::string::String,
    pub selection: super::header::WorkSelection,
    pub cohort: super::header::SelectedWorkCohort,
    pub source: super::header::SourceFacts,
    pub policy: crate::types::ContentId,
    pub profile: alloc::string::String,
    pub profile_identity: crate::types::ContentId,
    pub completion: super::header::CompletionInputs,
    pub context: super::header::ContextFacts,
    pub readiness: super::header::ReadinessFacts,
    pub units: alloc::vec::Vec<super::graph::WorkUnitFact>,
    pub remaining: alloc::vec::Vec<super::graph::RemainingWorkFact>,
    pub dependencies: alloc::vec::Vec<super::header::DependencyFact>,
    pub enumeration: super::graph::EnumerationFacts,
    pub obligations: super::graph::ObligationSection,
}

impl AdmittedSelectedWork {
    /// Every unit is complete and only completion, sync or archive remains.
    #[must_use]
    pub fn completion_only(&self) -> bool {
        self.units
            .iter()
            .all(|unit| unit.state == super::graph::UnitState::Complete)
            && !self
                .remaining
                .iter()
                .any(|item| item.kind == super::graph::RemainingKind::Implementation)
            && self
                .remaining
                .iter()
                .any(|item| item.kind == super::graph::RemainingKind::Completion)
    }

    #[must_use]
    pub fn stage(&self, stage: &str) -> Option<&super::header::StageReadiness> {
        self.readiness
            .stages
            .iter()
            .find(|item| item.stage == stage)
    }

    #[must_use]
    pub fn references(&self) -> alloc::collections::BTreeSet<&super::graph::WorkReference> {
        self.units
            .iter()
            .flat_map(|unit| unit.references.iter())
            .collect()
    }

    #[must_use]
    pub fn plan(&self) -> Option<&super::graph::ObligationPlan> {
        match &self.obligations {
            super::graph::ObligationSection::NotSelected => None,
            super::graph::ObligationSection::Exported(plan) => Some(plan),
        }
    }

    /// Structural checks Kiln relies on after the producer's admission.
    pub fn validate(&self) -> crate::types::CoreResult<()> {
        if self.intake != super::header::IntakeProfile::TypedSnapshotV1
            || self.selection.change.is_empty()
            || !self.enumeration.complete
        {
            return Err(crate::hopper::backlog::refusal(
                "selected_work_incomplete",
                "selected_work",
                "only a complete typed snapshot is an admitted selected-work record",
            ));
        }
        if let Some(plan) = self.plan()
            && (plan.subject != self.cohort.verification_subject
                || plan.context != self.cohort.context
                || plan.workflow_policy != self.policy)
        {
            return Err(crate::hopper::backlog::refusal(
                "selected_work_crossed_subject",
                "selected_work.obligations",
                "obligation plan names another subject, context or policy",
            ));
        }
        Ok(())
    }
}
