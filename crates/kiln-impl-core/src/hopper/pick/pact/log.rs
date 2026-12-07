//! Per-member selected-work observation history and unified surface projection.

/// One member's latest selected-work read.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SelectedWorkObservation {
    NotObserved,
    /// The read failed, was refused or has an unknown outcome. This is never
    /// an empty obligation set.
    Unavailable {
        reason: alloc::string::String,
        refusal: Option<alloc::string::String>,
    },
    Admitted {
        snapshot: alloc::boxed::Box<super::super::model::AdmittedSelectedWork>,
        target: Option<crate::types::ContentId>,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoricalContract {
    pub contract: super::seal::AttemptSnapshotContract,
    pub superseded_by: crate::types::ContentId,
    pub transition: super::seal::TransitionKind,
}

/// Current versus historical contracts and the latest observation of one
/// campaign member.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectedWorkHistory {
    pub intake: super::super::model::IntakeProfile,
    pub latest: SelectedWorkObservation,
    pub current: Option<super::seal::AttemptSnapshotContract>,
    pub historical: alloc::vec::Vec<HistoricalContract>,
    pub transitions: alloc::vec::Vec<super::seal::SelectedWorkTransition>,
}

impl Default for SelectedWorkHistory {
    fn default() -> Self {
        Self::new(super::super::model::IntakeProfile::TypedSnapshotV1)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Currency {
    Current,
    Historical,
}

impl SelectedWorkHistory {
    #[must_use]
    pub const fn new(intake: super::super::model::IntakeProfile) -> Self {
        Self {
            intake,
            latest: SelectedWorkObservation::NotObserved,
            current: None,
            historical: alloc::vec::Vec::new(),
            transitions: alloc::vec::Vec::new(),
        }
    }

    /// Record a later observation. Returns the transition against the bound
    /// contract, if any; the bound contract is never modified.
    pub fn observe(
        &mut self,
        observation: SelectedWorkObservation,
    ) -> crate::types::CoreResult<Option<super::seal::SelectedWorkTransition>> {
        if self.intake != super::super::model::IntakeProfile::TypedSnapshotV1 {
            return Err(crate::hopper::backlog::refusal(
                "selected_work_legacy_profile",
                "selected_work.intake",
                "the legacy compatibility profile does not record typed snapshots",
            ));
        }
        let transition = match (&observation, &self.current) {
            (SelectedWorkObservation::Admitted { snapshot, target }, Some(contract)) => {
                snapshot.validate()?;
                Some(super::seal::classify_observation(
                    contract,
                    snapshot,
                    target.as_ref(),
                ))
            }
            (SelectedWorkObservation::Admitted { snapshot, .. }, None) => {
                snapshot.validate()?;
                None
            }
            (SelectedWorkObservation::Unavailable { reason, .. }, _) if reason.is_empty() => {
                return Err(crate::hopper::backlog::refusal(
                    "selected_work_unavailable_reason",
                    "selected_work.observation",
                    "an unavailable observation needs its reason",
                ));
            }
            _ => None,
        };
        if let Some(transition) = &transition
            && transition.kind != super::seal::TransitionKind::Unchanged
        {
            self.push_transition(transition.clone())?;
        }
        self.latest = observation;
        Ok(transition)
    }

    /// Bind a new attempt to the latest admitted snapshot. An in-flight
    /// contract is never rewritten: rebinding needs a new attempt identity and
    /// moves the previous contract to history.
    pub fn bind(
        &mut self,
        contract: super::seal::AttemptSnapshotContract,
    ) -> crate::types::CoreResult<()> {
        contract.verify()?;
        let SelectedWorkObservation::Admitted { snapshot, target } = &self.latest else {
            return Err(crate::hopper::backlog::refusal(
                "selected_work_unobserved",
                "selected_work.contract",
                "an attempt contract needs a current admitted snapshot",
            ));
        };
        if **snapshot != contract.snapshot || *target != contract.target {
            return Err(crate::hopper::backlog::refusal(
                "selected_work_stale_contract",
                "selected_work.contract",
                "an attempt contract must bind the latest admitted snapshot and target",
            ));
        }
        if let Some(previous) = self.current.take() {
            if previous.attempt == contract.attempt {
                let is_identical = previous.identity == contract.identity;
                self.current = Some(previous);
                return if is_identical {
                    Ok(())
                } else {
                    Err(crate::hopper::backlog::refusal(
                        "selected_work_in_flight",
                        "selected_work.contract",
                        "an in-flight attempt contract cannot be rewritten",
                    ))
                };
            }
            let transition =
                super::seal::classify_observation(&previous, snapshot, target.as_ref()).kind;
            if self.historical.len() >= super::super::model::MAX_SELECTED_WORK_HISTORY {
                self.current = Some(previous);
                return Err(history_bound());
            }
            self.historical.push(HistoricalContract {
                contract: previous,
                superseded_by: contract.identity.clone(),
                transition,
            });
        }
        self.current = Some(contract);
        Ok(())
    }

    #[must_use]
    pub fn contract_for(
        &self,
        attempt: &crate::types::ContentId,
    ) -> Option<(Currency, &super::seal::AttemptSnapshotContract)> {
        if let Some(current) = self.current.as_ref().filter(|c| &c.attempt == attempt) {
            return Some((Currency::Current, current));
        }
        self.historical
            .iter()
            .rev()
            .find(|item| &item.contract.attempt == attempt)
            .map(|item| (Currency::Historical, &item.contract))
    }

    /// The one projection every operator and worker surface carries.
    pub fn surface(&self) -> crate::types::CoreResult<SelectedWorkSurface> {
        let (observation, latest_snapshot, latest_guidance) = match &self.latest {
            SelectedWorkObservation::NotObserved => (SurfaceObservation::NotObserved, None, None),
            SelectedWorkObservation::Unavailable { .. } => {
                (SurfaceObservation::Unavailable, None, None)
            }
            SelectedWorkObservation::Admitted { snapshot, .. } => (
                SurfaceObservation::Admitted,
                Some(snapshot.snapshot.clone()),
                Some(super::view::guidance_projection(snapshot)?),
            ),
        };
        let unavailable_reason = match &self.latest {
            SelectedWorkObservation::Unavailable { reason, refusal } => {
                Some(refusal.clone().unwrap_or_else(|| reason.clone()))
            }
            SelectedWorkObservation::NotObserved | SelectedWorkObservation::Admitted { .. } => None,
        };
        Ok(SelectedWorkSurface {
            intake: self.intake,
            observation,
            unavailable_reason,
            latest_snapshot,
            current_contract: self.current.as_ref().map(|c| c.identity.clone()),
            current_attempt: self.current.as_ref().map(|c| c.attempt.clone()),
            guidance: self
                .current
                .as_ref()
                .map(|c| c.guidance.clone())
                .or(latest_guidance),
            pending_transition: self.transitions.last().cloned(),
            historical_contracts: self
                .historical
                .iter()
                .map(|item| item.contract.identity.clone())
                .collect(),
        })
    }

    fn push_transition(
        &mut self,
        transition: super::seal::SelectedWorkTransition,
    ) -> crate::types::CoreResult<()> {
        if self.transitions.len() >= super::super::model::MAX_SELECTED_WORK_HISTORY {
            return Err(history_bound());
        }
        self.transitions.push(transition);
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceObservation {
    NotObserved,
    Unavailable,
    Admitted,
}

/// What worker context, campaign inspection and the UI show for one member.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectedWorkSurface {
    pub intake: super::super::model::IntakeProfile,
    pub observation: SurfaceObservation,
    pub unavailable_reason: Option<alloc::string::String>,
    pub latest_snapshot: Option<crate::types::ContentId>,
    pub current_contract: Option<crate::types::ContentId>,
    pub current_attempt: Option<crate::types::ContentId>,
    /// The bound contract's guidance, or the latest admitted snapshot's when
    /// no attempt is bound yet.
    pub guidance: Option<super::view::ObligationGuidanceProjection>,
    pub pending_transition: Option<super::seal::SelectedWorkTransition>,
    pub historical_contracts: alloc::vec::Vec<crate::types::ContentId>,
}

fn history_bound() -> crate::types::Diagnostic {
    crate::hopper::backlog::refusal(
        "selected_work_history_bound",
        "selected_work.history",
        "selected-work history exceeds its retained bound",
    )
}
